//! Non-mutating action preview (issue #5468).
//!
//! Diffs the PUBLIC deltas an action would produce — life-total changes and
//! public-zone object transitions — so an embedder can drive hover-preview UX
//! ("this kills that", "you take 4") without committing the action. The caller
//! runs the action on a throwaway clone (never rendered) and passes the
//! before/after snapshots here.
//!
//! Hidden-information safety is guaranteed two ways: callers pass
//! `filter_state_for_viewer` outputs (hands/libraries/face-down identities
//! already redacted, including in `ZoneChange.name`), AND a transition is
//! surfaced only when at least one endpoint is a public zone — so a
//! fully-hidden hand↔library move (a draw) is never surfaced. CR 400.2 draws
//! the public/hidden zone line.

use serde::{Deserialize, Serialize};

use crate::ai_support::legal_actions_for_viewer;
use crate::game::engine::{
    action_rejection_for_engine_error, apply_for_simulation, check_actor_authorization,
    explicit_debug_permission_rejection, preflight_debug_action_with_rejection, shortcut_step,
    EngineError, ShortcutEvidence,
};
use crate::game::visibility::filter_action_rejection_for_viewer;
use crate::types::action_rejection::ActionRejection;
use crate::types::actions::GameAction;
use crate::types::events::GameEvent;
use crate::types::game_state::{CastPaymentMode, GameState, WaitingFor};
use crate::types::identifiers::ObjectId;
use crate::types::player::PlayerId;
use crate::types::zones::Zone;

/// A single object's public zone transition (e.g. `Battlefield → Graveyard` is a
/// death; `Stack → Graveyard` is a resolved/countered spell).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ZoneChange {
    pub object_id: ObjectId,
    pub name: String,
    pub controller: PlayerId,
    pub from: Zone,
    pub to: Zone,
}

/// A player's life-total change (`delta` is signed: negative = life lost).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LifeDelta {
    pub player: PlayerId,
    /// A move wider than `i32` saturates and keeps its sign.
    pub delta: i32,
}

/// An object that ceased to exist during the action (`from` = the public zone it
/// left). CR 111.7 / CR 704.5d: a token that leaves the battlefield/stack is
/// removed by state-based actions, so it is simply gone from the after-snapshot —
/// the headline "this kills that" case when the victim is a token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CeasedObject {
    pub object_id: ObjectId,
    pub name: String,
    pub controller: PlayerId,
    pub from: Zone,
}

/// The public, viewer-safe result of previewing an action.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PreviewDiff {
    pub life_deltas: Vec<LifeDelta>,
    pub zone_changes: Vec<ZoneChange>,
    /// Objects newly present in a public zone (e.g. a created token).
    pub created: Vec<ObjectId>,
    /// Objects that were in a public zone before and ceased to exist (e.g. a
    /// token that died), so they appear in neither `after.objects` nor
    /// `zone_changes`.
    pub ceased: Vec<CeasedObject>,
}

/// CR 400.2: a zone whose contents every player can see. Hand and Library are
/// hidden; every other zone is public.
fn zone_is_public(zone: Zone) -> bool {
    !matches!(zone, Zone::Hand | Zone::Library)
}

/// Diff two snapshots (before/after an action) into the PUBLIC deltas a viewer
/// could legitimately observe.
///
/// Callers MUST pass `filter_state_for_viewer` outputs, so any identity the
/// viewer may not see (opponents' hands, libraries, face-down cards) is already
/// redacted in the snapshots and in `ZoneChange.name`. On top of that, a
/// transition is only surfaced when at least ONE endpoint is a public zone: a
/// departure from a public zone is public information even if the destination is
/// hidden (a bounce), and an arrival into a public zone is public even if the
/// origin was hidden (a cast from hand, a mill). Only fully-hidden
/// hand↔library moves (draws, hand shuffles) are elided, since neither endpoint
/// is observable. Output ordering is deterministic (sorted by id).
pub fn compute_preview_diff(before: &GameState, after: &GameState) -> PreviewDiff {
    let mut life_deltas = Vec::new();
    for a in &after.players {
        if let Some(b) = before.players.iter().find(|p| p.id == a.id) {
            if a.life != b.life {
                life_deltas.push(LifeDelta {
                    player: a.id,
                    delta: a.life.saturating_sub(b.life),
                });
            }
        }
    }
    life_deltas.sort_by_key(|l| l.player.0);

    let mut zone_changes = Vec::new();
    let mut created = Vec::new();
    for (id, a) in &after.objects {
        match before.objects.get(id) {
            // Observable iff at least one endpoint is public (fully-hidden
            // hand↔library moves are elided).
            Some(b) if b.zone != a.zone && (zone_is_public(b.zone) || zone_is_public(a.zone)) => {
                zone_changes.push(ZoneChange {
                    object_id: *id,
                    name: a.name.clone(),
                    controller: a.controller,
                    from: b.zone,
                    to: a.zone,
                });
            }
            Some(_) => {}
            None if zone_is_public(a.zone) => created.push(*id),
            None => {}
        }
    }

    // Objects present before and gone after ceased to exist (CR 111.7 /
    // CR 704.5d — a token leaving battlefield/stack via SBAs). Only report those
    // that were in a public zone, so a token dying on the battlefield ("this
    // kills that") surfaces while a hidden-zone disappearance stays hidden.
    let mut ceased = Vec::new();
    for (id, b) in &before.objects {
        if !after.objects.contains_key(id) && zone_is_public(b.zone) {
            ceased.push(CeasedObject {
                object_id: *id,
                name: b.name.clone(),
                controller: b.controller,
                from: b.zone,
            });
        }
    }

    zone_changes.sort_by_key(|z| z.object_id.0);
    created.sort_by_key(|id| id.0);
    ceased.sort_by_key(|c| c.object_id.0);

    PreviewDiff {
        life_deltas,
        zone_changes,
        created,
        ceased,
    }
}

/// Simulates an ordinary action and returns only its viewer-safe public diff.
/// The original state is never mutated.
pub fn preview_action(
    state: &GameState,
    actor: PlayerId,
    action: &GameAction,
) -> Result<PreviewDiff, EngineError> {
    // A loop-shortcut answer is read from the offer's measured evidence, never performed or
    // taken, so its preview carries no public delta.
    if let Some(step) = shortcut_step(state, action, ShortcutEvidence::Measured) {
        check_actor_authorization(state, actor, action)?;
        return step.map(|_| PreviewDiff::default());
    }
    let before = crate::game::visibility::filter_state_for_viewer(state, actor);
    let mut projected = state.clone();
    apply_for_simulation(&mut projected, actor, action.clone())?;
    // The result of a secret vote would give away the ballots already cast.
    if crate::game::effects::vote::hides_ballots(state) {
        return Ok(PreviewDiff::default());
    }
    let after = crate::game::visibility::filter_state_for_viewer(&projected, actor);
    Ok(compute_preview_diff(&before, &after))
}

/// Viewer-safe form of [`preview_action`] with stable rejection metadata.
pub fn preview_action_with_rejection(
    state: &GameState,
    actor: PlayerId,
    action: &GameAction,
) -> Result<PreviewDiff, ActionRejection> {
    let related_object_ids = action.related_object_ids();
    if matches!(action, GameAction::Debug(_)) {
        if let Some(rejection) =
            explicit_debug_permission_rejection(state, actor, related_object_ids.clone())
        {
            return Err(rejection);
        }
    }
    preview_action(state, actor, action).map_err(|error| {
        filter_action_rejection_for_viewer(
            state,
            actor,
            &action_rejection_for_engine_error(&error, related_object_ids),
        )
    })
}

/// Returns the mana sources the automatic payment path uses for `action`,
/// without changing the live game state.
///
/// This accepts only an exact, engine-offered automatic `CastSpell` action.
/// Simulating that action keeps the preview on the same payment path as a real
/// cast; this layer deliberately does not reconstruct casts or invoke the
/// payment resolver itself. If an X spell pauses to announce its value, the
/// drag preview continues with X = 0: drag has no announced X value, and zero
/// is the rules-defined default for an unchosen X outside the stack.
/// Other player choices still return an empty list because they determine the
/// final payment path.
pub fn preview_auto_payment_sources(
    state: &GameState,
    actor: PlayerId,
    action: &GameAction,
) -> Result<Vec<ObjectId>, EngineError> {
    let GameAction::CastSpell {
        object_id,
        payment_mode: CastPaymentMode::Auto,
        ..
    } = action
    else {
        return Ok(Vec::new());
    };

    if !legal_actions_for_viewer(state, actor)
        .0
        .iter()
        .any(|candidate| candidate == action)
    {
        return Ok(Vec::new());
    }

    let mut sim = state.clone();
    // Auto-pass is a convenience setting for future priority windows, not part
    // of casting payment. A preview must stop at the cast transaction rather
    // than continuing through unrelated automatic passes.
    crate::game::priority::clear_pass_automation_for_probe(&mut sim);
    let result = apply_for_simulation(&mut sim, actor, action.clone())?;
    // CR 107.3g: Before this card is cast, its unannounced {X} is 0. Preserve
    // that drag-time view by advancing the throwaway cast simulation at X=0.
    let mut events = result.events;
    if matches!(&result.waiting_for, WaitingFor::ChooseXValue { min: 0, .. }) {
        let x_result = apply_for_simulation(&mut sim, actor, GameAction::ChooseX { value: 0 })?;
        events.extend(x_result.events);
    }
    Ok(mana_source_ids_before_spell_cast(&events, *object_id))
}

/// Viewer-safe form of [`preview_auto_payment_sources`] with stable rejection
/// metadata. It preserves the legacy preview's no-mutation behavior.
pub fn preview_auto_payment_sources_with_rejection(
    state: &GameState,
    actor: PlayerId,
    action: &GameAction,
) -> Result<Vec<ObjectId>, ActionRejection> {
    if let GameAction::Debug(debug_action) = action {
        preflight_debug_action_with_rejection(state, actor, debug_action)?;
    }

    let related_object_ids = action.related_object_ids();
    preview_auto_payment_sources(state, actor, action).map_err(|error| {
        filter_action_rejection_for_viewer(
            state,
            actor,
            &action_rejection_for_engine_error(&error, related_object_ids),
        )
    })
}

fn mana_source_ids_before_spell_cast(events: &[GameEvent], object_id: ObjectId) -> Vec<ObjectId> {
    let Some(spell_cast_index) = events.iter().position(|event| {
        matches!(event, GameEvent::SpellCast { object_id: cast_object_id, .. } if *cast_object_id == object_id)
    }) else {
        return Vec::new();
    };

    let mut sources = events
        .iter()
        .take(spell_cast_index)
        .filter_map(|event| match event {
            GameEvent::ManaAdded { source_id, .. } => Some(*source_id),
            _ => None,
        })
        .collect::<Vec<_>>();
    sources.sort_by_key(|source_id| source_id.0);
    sources.dedup();
    sources
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::combat::AttackTarget;
    use crate::game::game_object::GameObject;
    use crate::game::object_reads::Reader;
    use crate::game::scenario::{GameScenario, P0, P1};
    use crate::types::counter::CounterType;
    use crate::types::identifiers::CardId;
    use crate::types::phase::Phase;

    fn obj(id: u64, owner: u8, name: &str, zone: Zone) -> GameObject {
        GameObject::new(
            ObjectId(id),
            CardId(id),
            PlayerId(owner),
            name.to_string(),
            zone,
        )
    }

    #[test]
    fn reports_life_delta_and_public_zone_change() {
        let mut before = GameState::new_two_player(1);
        let mut after = before.clone();

        // A creature on the battlefield in `before` dies (→ graveyard) in `after`,
        // and player 1 loses 4 life.
        before
            .objects
            .insert(ObjectId(10), obj(10, 0, "Bear", Zone::Battlefield));
        after
            .objects
            .insert(ObjectId(10), obj(10, 0, "Bear", Zone::Graveyard));
        after.players[1].life = before.players[1].life - 4;

        let diff = compute_preview_diff(&before, &after);
        assert_eq!(
            diff.zone_changes,
            vec![ZoneChange {
                object_id: ObjectId(10),
                name: "Bear".to_string(),
                controller: PlayerId(0),
                from: Zone::Battlefield,
                to: Zone::Graveyard,
            }]
        );
        assert_eq!(
            diff.life_deltas,
            vec![LifeDelta {
                player: PlayerId(1),
                delta: -4,
            }]
        );
        assert!(diff.created.is_empty());
    }

    /// Two life totals at opposite `i32` limits differ by more than `i32`
    /// holds; the reported delta saturates at the limit in the change's
    /// direction instead of overflowing.
    #[test]
    fn life_delta_saturates_across_the_i32_range() {
        let mut low = GameState::new_two_player(1);
        let mut high = low.clone();
        low.players[0].life = i32::MIN;
        high.players[0].life = i32::MAX;

        assert_eq!(
            compute_preview_diff(&high, &low).life_deltas,
            vec![LifeDelta {
                player: PlayerId(0),
                delta: i32::MIN,
            }]
        );
        assert_eq!(
            compute_preview_diff(&low, &high).life_deltas,
            vec![LifeDelta {
                player: PlayerId(0),
                delta: i32::MAX,
            }]
        );
    }

    /// CR 510.2 + CR 119.3: previewing the pass that deals combat damage from
    /// two `i32::MAX`-power attackers to a player at `i32::MAX` life reports a
    /// loss of 2^32 - 2, saturated at `i32::MIN`. The real pass applies each
    /// source's loss separately (MAX, then 0, then -MAX). The attackers are two
    /// Grizzly Bears (a vanilla 2/2) with `u32::MAX` +1/+1 counters each, whose
    /// power saturates at `i32::MAX`.
    #[test]
    fn combat_preview_life_delta_past_i32_saturates() {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.with_life(P1, i32::MAX);
        let first = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
        let second = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
        for bears in [first, second] {
            scenario.with_counter(bears, CounterType::Plus1Plus1, u32::MAX);
        }
        let mut runner = scenario.build();
        crate::game::layers::evaluate_layers(runner.state_mut());
        for bears in [first, second] {
            assert_eq!(
                runner.state().objects[&bears].power(Reader::Outside),
                Some(i32::MAX),
                "reach guard: Grizzly Bears' power with u32::MAX counters"
            );
        }
        runner.advance_to_combat();
        runner
            .declare_attackers(&[
                (first, AttackTarget::Player(P1)),
                (second, AttackTarget::Player(P1)),
            ])
            .expect("both creatures attack P1");

        for (phase, priority) in [
            (Phase::DeclareAttackers, P0),
            (Phase::DeclareAttackers, P1),
            (Phase::DeclareBlockers, P0),
        ] {
            assert_eq!(runner.state().phase, phase);
            assert!(
                matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == priority),
                "expected {priority:?}'s priority in {phase:?}: {:?}",
                runner.state().waiting_for
            );
            let preview = preview_action(runner.state(), priority, &GameAction::PassPriority)
                .expect("an earlier pass previews");
            assert!(preview.life_deltas.is_empty());
            runner
                .act(GameAction::PassPriority)
                .expect("priority passes");
        }

        assert_eq!(runner.state().phase, Phase::DeclareBlockers);
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P1),
            "P1's pass is the last before combat damage: {:?}",
            runner.state().waiting_for
        );
        let diff = preview_action(runner.state(), P1, &GameAction::PassPriority)
            .expect("the damage pass previews");
        assert_eq!(
            diff.life_deltas,
            vec![LifeDelta {
                player: P1,
                delta: i32::MIN,
            }]
        );

        // Reach guard: the real pass deals both attackers' damage.
        let result = runner
            .act(GameAction::PassPriority)
            .expect("the damage pass applies");
        assert_eq!(runner.state().players[1].life, -i32::MAX);
        let losses: Vec<i32> = result
            .events
            .iter()
            .filter_map(|event| match event {
                GameEvent::LifeChanged {
                    player_id, amount, ..
                } if *player_id == P1 => Some(*amount),
                _ => None,
            })
            .collect();
        assert_eq!(losses, vec![-i32::MAX, -i32::MAX]);
    }

    #[test]
    fn reports_created_token_in_public_zone() {
        let before = GameState::new_two_player(1);
        let mut after = before.clone();
        after
            .objects
            .insert(ObjectId(20), obj(20, 0, "Soldier", Zone::Battlefield));

        let diff = compute_preview_diff(&before, &after);
        assert_eq!(diff.created, vec![ObjectId(20)]);
        assert!(diff.zone_changes.is_empty());
    }

    #[test]
    fn reports_public_endpoint_transitions_but_elides_pure_hidden_moves() {
        // Widened predicate (#5491 review): a transition with at least one PUBLIC
        // endpoint is observable and reported; only fully-hidden hand↔library
        // moves (draws) are elided. A creation into a hidden zone is not reported.
        let mut before = GameState::new_two_player(1);
        let mut after = before.clone();

        // Cast: hand → stack (arrival into a public zone) — REPORTED.
        before
            .objects
            .insert(ObjectId(31), obj(31, 0, "Bolt", Zone::Hand));
        after
            .objects
            .insert(ObjectId(31), obj(31, 0, "Bolt", Zone::Stack));
        // Bounce: battlefield → hand (departure from a public zone) — REPORTED.
        before
            .objects
            .insert(ObjectId(32), obj(32, 0, "Bear", Zone::Battlefield));
        after
            .objects
            .insert(ObjectId(32), obj(32, 0, "Bear", Zone::Hand));
        // Draw: library → hand (both hidden) — ELIDED.
        before
            .objects
            .insert(ObjectId(33), obj(33, 0, "Secret", Zone::Library));
        after
            .objects
            .insert(ObjectId(33), obj(33, 0, "Secret", Zone::Hand));
        // Milled into the library (hidden arrival) — not `created`.
        after
            .objects
            .insert(ObjectId(34), obj(34, 0, "Milled", Zone::Library));

        let diff = compute_preview_diff(&before, &after);
        let changed: Vec<u64> = diff.zone_changes.iter().map(|z| z.object_id.0).collect();
        assert_eq!(
            changed,
            vec![31, 32],
            "cast + bounce reported, draw elided: {:?}",
            diff.zone_changes
        );
        assert!(
            diff.created.is_empty(),
            "hidden-zone creation is not reported"
        );
    }

    #[test]
    fn reports_ceased_token_but_not_hidden_disappearance() {
        // #5491 review blocker: a token that dies (removed from `after.objects` by
        // state-based actions, CR 111.7 / 704.5d) must still surface — the headline
        // "this kills that" case. A disappearance from a hidden zone must not.
        let mut before = GameState::new_two_player(1);
        let after = before.clone();
        // These exist only in `before` → they ceased to exist during the action.
        before
            .objects
            .insert(ObjectId(40), obj(40, 0, "Zombie Token", Zone::Battlefield));
        before
            .objects
            .insert(ObjectId(41), obj(41, 0, "Milled Token", Zone::Library));

        let diff = compute_preview_diff(&before, &after);
        assert_eq!(
            diff.ceased,
            vec![CeasedObject {
                object_id: ObjectId(40),
                name: "Zombie Token".to_string(),
                controller: PlayerId(0),
                from: Zone::Battlefield,
            }],
            "public-zone token death surfaces; hidden-zone disappearance stays hidden",
        );
    }
}
