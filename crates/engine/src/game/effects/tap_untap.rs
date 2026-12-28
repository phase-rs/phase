use crate::game::object_reads::Reader;
use std::collections::HashSet;

use crate::game::replacement::{self, ReplacementResult};
use crate::types::ability::{
    Effect, EffectError, EffectKind, EffectScope, ResolvedAbility, TapStateChange,
    TargetChoiceTiming, TargetFilter, TargetRef,
};
use crate::types::counter::CounterType;
use crate::types::events::GameEvent;
use crate::types::game_state::{GameState, WaitingFor};
use crate::types::identifiers::{ObjectId, TrackedSetId};
use crate::types::player::PlayerId;
use crate::types::proposed_event::ProposedEvent;
use crate::types::resolved_commands::ResolvedObjectStatus;
use crate::types::zones::Zone;

/// CR 608.2c: evaluate a chosen-group reader against one already-bound group
/// member. The member is supplied by the group binding, so a `ParentTarget`
/// leg is true by construction; the remaining filter legs still read the
/// member's live characteristics and controller.
fn chosen_group_member_matches(
    state: &GameState,
    ability: &ResolvedAbility,
    object_id: ObjectId,
    filter: &TargetFilter,
) -> bool {
    match filter.chosen_group_member_matcher() {
        crate::types::ability::ChosenGroupMemberMatcher::ParentTarget => true,
        crate::types::ability::ChosenGroupMemberMatcher::And(filters) => filters
            .iter()
            .all(|filter| chosen_group_member_matches(state, ability, object_id, filter)),
        crate::types::ability::ChosenGroupMemberMatcher::Or(filters) => filters
            .iter()
            .any(|filter| chosen_group_member_matches(state, ability, object_id, filter)),
        crate::types::ability::ChosenGroupMemberMatcher::Not(filter) => {
            !chosen_group_member_matches(state, ability, object_id, filter)
        }
        crate::types::ability::ChosenGroupMemberMatcher::Shared(filter) => {
            let ctx = crate::game::filter::FilterContext::from_ability(ability);
            crate::game::filter::matches_target_filter(state, object_id, filter, &ctx)
        }
    }
}

/// CR 603.7e + CR 608.2c: Resolve the objects a `Tap`/`Untap` effect acts on.
///
/// - `SelfRef` → the source object — the printed-name "tap ~"/"untap ~"
///   anaphor that always refers to the source regardless of `ability.targets`.
///   A chained "untap him"/"untap it" anaphor after a `SelfRef`-subject head
///   (The Incredible Hulk: "put a +1/+1 counter on him ... untap him") is
///   rewritten from `ParentTarget` to `SelfRef` at parse time by
///   `lower::patch_self_ref_head_tap_anaphor`, so it arrives here as
///   `SelfRef` and binds the source. Resolving the anaphor at parse time (where
///   the head's subject is still visible) is mandatory: by resolution time the
///   discriminator is erased — a declined "up to one target" anaphor (Tyvar
///   Kell) reaches the `_` arm with the SAME empty `ability.targets`, and per
///   CR 608.2b that case must do nothing, so a blanket source fallback here
///   would wrongly untap the source.
/// - `TrackedSet` → the chain's tracked object set published by a preceding
///   effect (e.g. `ChooseObjectsIntoTrackedSet`'s "untap those creatures"
///   tail). The `TrackedSetId(0)` sentinel binds to the highest tracked-set
///   id — the set the most recent effect in this chain published — exactly
///   as `grant_permission::resolve` binds it. Empty sets are not skipped: an
///   empty current set means the preceding effect affected nothing.
/// - `TriggeringSource` / `EventTarget` with no chosen target → the object
///   the trigger event names (CR 608.2k), if it is still on the battlefield.
/// - Any other filter → the ability's chosen targets (object refs only).
pub(super) fn tap_untap_target_ids(
    state: &GameState,
    ability: &ResolvedAbility,
    effect_target: &TargetFilter,
) -> Vec<ObjectId> {
    match effect_target {
        // CR 400.7: empty when the source left and returned before resolution.
        TargetFilter::SelfRef => ability.self_ref_binding(state).into_iter().collect(),
        // CR 700.2 + CR 608.2c: "highest id" == "the set the currently-resolving
        // instruction published" — the ordering argument is written once, on
        // `effects::publish_tracked_set`. Deliberately not routed through
        // `targeting::resolve_tracked_set_id`: that authority SKIPS empty sets, and
        // under mode scoping not skipping is the correct semantics here.
        #[expect(clippy::disallowed_methods, reason = "latest tracked set id")]
        TargetFilter::TrackedSet {
            id: TrackedSetId(0),
        } => state
            .tracked_object_sets
            .iter()
            .max_by_key(|(id, _)| id.0)
            .map(|(_, objects)| objects.clone())
            .unwrap_or_default(),
        TargetFilter::TrackedSet { id } => state
            .tracked_object_sets
            .get(id)
            .cloned()
            .unwrap_or_default(),
        // CR 608.2k + CR 603.2: "tap that creature" / "untap it" in a triggered
        // ability names the object its trigger event referred to (the damage
        // recipient of "deals combat damage to a creature" — Kashi-Tribe
        // Warriors), not a declared target, so `ability.targets` is empty.
        // Resolve the event-subject anaphors through the shared
        // permanent-referent authority: only the incarnation the event recorded
        // (CR 400.7), and only while it is a phased-in permanent (CR 110.1 +
        // CR 701.26a + CR 702.26b). With no published event, both anaphors
        // name nothing; when a published event names no source object,
        // `TriggeringSource` names the Aura/Equipment source's attached host
        // (CR 301.5a + CR 303.4b). Gated on empty
        // targets so a chosen target keeps priority (CR 608.2b), and so a
        // delayed trigger whose referents were pinned into `targets`
        // (CR 603.7c) keeps the pinned-target arm below.
        filter if ability.targets.is_empty() && super::EVENT_SUBJECT_ANAPHORS.contains(filter) => {
            crate::game::targeting::resolve_event_referent_permanents_for(state, ability, filter)
        }
        // CR 608.2c + CR 115.10a: a chosen-group reader can narrow the
        // previously announced group ("the chosen permanents you control").
        // Resolve the filter against the full bound occurrence list so its
        // controller/type predicate selects the appropriate subset instead of
        // applying the tap state to every member of the group.
        filter if ability.reads_chosen_group.is_some() => ability
            .live_object_targets(state)
            .iter()
            .filter_map(|target| match target {
                TargetRef::Object(id)
                    if chosen_group_member_matches(state, ability, *id, filter) =>
                {
                    Some(*id)
                }
                _ => None,
            })
            .collect(),
        // CR 400.7 + CR 603.7c: a delayed tap/untap whose pinned referent became
        // a new object taps nothing. This arm is a RAW read that never reaches
        // `resolved_targets`, so the targeting chokepoint cannot see this pin.
        //
        // SUBSTITUTION-ONLY, and that is verified rather than assumed against
        // the decision rule: there is no source fallback below this arm, an
        // empty vector simply skips `resolve_set_tap_state`'s resolution loop,
        // and control falls to that function's UNCONDITIONAL
        // `EffectResolved` push (`:135-139`). An emptied list is already a
        // clean no-op that emits the event, so no early return is needed.
        //
        // No slot carve-out applies: this arm enumerates every object ref via
        // `filter_map` and never hands the list to `effect_object_targets`'s
        // positional indexer, so a filtered list cannot renumber a
        // `ParentTargetSlot`.
        _ => ability
            .live_object_targets(state)
            .iter()
            .filter_map(|t| match t {
                TargetRef::Object(id) => Some(*id),
                TargetRef::Player(_) => None,
            })
            .collect(),
    }
}

/// CR 701.26a (tap) / CR 701.26b (untap): Resolve `Effect::SetTapState`.
///
/// The `scope` field is load-bearing and genuinely divergent:
/// - `EffectScope::Single` (legacy `Tap`/`Untap`) resolves a single chosen or
///   source permanent through the target/SelfRef/TrackedSet/resolution-prompt
///   path (`resolve_single`).
/// - `EffectScope::All` (legacy `TapAll`/`UntapAll`) iterates every permanent
///   matching the population filter (`resolve_all`).
///
/// `state: TapStateChange` selects the tap/untap polarity within each scope.
pub fn resolve_set_tap_state(
    game_state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let Effect::SetTapState {
        target,
        scope,
        state,
    } = &ability.effect
    else {
        return Err(EffectError::MissingParam("SetTapState".to_string()));
    };
    match scope {
        EffectScope::Single => resolve_single(game_state, ability, target, *state, events),
        EffectScope::All => resolve_all(game_state, ability, target, *state, events),
    }
}

/// CR 701.26a/b + CR 608.2c: Single-permanent tap/untap (legacy
/// `Effect::Tap`/`Effect::Untap`). The subject is resolved from the effect's
/// own `target` filter — `SelfRef` (the printed-name "tap ~"/"untap ~" anaphor)
/// and `TrackedSet` ("tap/untap those creatures") resolve regardless of
/// `ability.targets`, so chained tap/untap sub-abilities don't inherit the
/// parent's targets via chain propagation in
/// `effects::mod.rs::resolve_ability_chain` (issue #323 class). `SelfRef` is
/// also the runtime path for trigger shapes like Ragost's untap-self (CR 603.4
/// intervening-if + CR 514 end step); `TrackedSet` is the chain-unified
/// "untap those creatures" tail of a `ChooseObjectsIntoTrackedSet` chain
/// (CR 603.7e — Magnetic Mountain / Dream Tides / Thelon's Curse).
fn resolve_single(
    state: &mut GameState,
    ability: &ResolvedAbility,
    target: &TargetFilter,
    change: TapStateChange,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let effect_kind = match change {
        TapStateChange::Tap => EffectKind::Tap,
        TapStateChange::Untap => EffectKind::Untap,
    };
    if prompt_resolution_tap_untap_choice(state, ability, target, effect_kind, events) {
        return Ok(());
    }
    let player = tapping_player(state, ability);
    let mut seen = HashSet::new();
    let target_ids = tap_untap_target_ids(state, ability, target)
        .into_iter()
        .filter(|object_id| seen.insert(*object_id));
    for obj_id in target_ids {
        let outcome = match change {
            TapStateChange::Tap => {
                process_one_tap(state, player, obj_id, ability.source_id, events)?
            }
            TapStateChange::Untap => process_one_untap(state, obj_id, events)?,
        };
        if let TapUntapOutcome::NeedsChoice(player) = outcome {
            state.set_waiting_for(crate::game::replacement::replacement_choice_waiting_for(
                player, state,
            ));
            return Ok(());
        };
    }

    events.push(GameEvent::EffectResolved {
        kind: EffectKind::from(&ability.effect),
        source_id: ability.source_id,
        subject: None,
    });

    Ok(())
}

pub(crate) enum TapUntapOutcome {
    Complete,
    NeedsChoice(PlayerId),
}

/// CR 608.2c + CR 608.2d: the player who carries out this tap instruction: the
/// one it names ("they may tap"), otherwise the ability's controller.
fn tapping_player(state: &GameState, ability: &ResolvedAbility) -> PlayerId {
    ability
        .optional_player
        .as_ref()
        .and_then(|filter| {
            crate::game::targeting::resolve_effect_player_ref(state, ability, filter)
        })
        .unwrap_or(ability.controller)
}

/// CR 701.26a: `player` taps `object_id` because of an effect of `source_id`.
pub(crate) fn process_one_tap(
    state: &mut GameState,
    player: PlayerId,
    object_id: ObjectId,
    source_id: ObjectId,
    events: &mut Vec<GameEvent>,
) -> Result<TapUntapOutcome, EffectError> {
    // CR 701.26a + CR 508.1f: an effect can't tap a permanent with a "can't become
    // tapped" restriction (Ood Sphere's ruling: goaded creatures "can't be tapped
    // by effects"). The tap simply doesn't happen — return Complete as the
    // `Prevented` arm below does. Attacker declaration (CR 508.1f) never routes
    // here, so a restricted creature still taps by attacking.
    if crate::game::restrictions::object_cant_tap(state, object_id) {
        return Ok(TapUntapOutcome::Complete);
    }
    let proposed = ProposedEvent::Tap {
        object_id,
        applied: HashSet::new(),
    };

    match replacement::replace_event(state, proposed, events) {
        ReplacementResult::Execute(event) => {
            if let ProposedEvent::Tap { object_id, .. } = event {
                if crate::game::object_state::resolve_and_apply_object_edit(
                    state,
                    object_id,
                    ResolvedObjectStatus::Tapped,
                    true,
                )
                .map_err(|_| EffectError::ObjectNotFound(object_id))?
                {
                    events.push(GameEvent::permanent_tapped(
                        state,
                        object_id,
                        Some(player),
                        Some(source_id),
                    ));
                }
            }
            Ok(TapUntapOutcome::Complete)
        }
        ReplacementResult::Prevented => Ok(TapUntapOutcome::Complete),
        ReplacementResult::NeedsChoice(player) => Ok(TapUntapOutcome::NeedsChoice(player)),
    }
}

/// CR 122.1d: A stun counter replaces untapping with removing one counter.
pub(crate) fn has_stun_counter(object: &crate::game::game_object::GameObject) -> bool {
    object
        .counters(Reader::Rule)
        .contains_key(&CounterType::Stun)
}

/// CR 122.1d + CR 701.26b: Apply an allowed untap transition to one permanent.
/// Shared by effect-driven untaps (`process_one_untap`) and the cost untap
/// action (`restrictions::untap_permanent_for_cost`) so stun-counter
/// replacement and the `PermanentUntapped` event stay single-authority.
/// CR 122.1d: "If a permanent with a stun counter on it would become untapped,
/// instead remove a stun counter from it." CR 101.2 keeps the permanent tapped
/// when counter removal is prohibited.
pub(crate) fn apply_untap_transition(
    state: &mut GameState,
    object_id: ObjectId,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let object = state
        .objects
        .get(&object_id)
        .ok_or(EffectError::ObjectNotFound(object_id))?;
    if has_stun_counter(object) {
        if !super::counters::counter_removal_blocked(state, object_id, &CounterType::Stun) {
            super::counters::apply_counter_removal(state, object_id, CounterType::Stun, 1, events);
        }
    } else if crate::game::object_state::resolve_and_apply_object_edit(
        state,
        object_id,
        ResolvedObjectStatus::Tapped,
        false,
    )
    .map_err(|_| EffectError::ObjectNotFound(object_id))?
    {
        events.push(GameEvent::PermanentUntapped { object_id });
    }
    Ok(())
}

pub(crate) fn process_one_untap(
    state: &mut GameState,
    object_id: ObjectId,
    events: &mut Vec<GameEvent>,
) -> Result<TapUntapOutcome, EffectError> {
    let proposed = ProposedEvent::Untap {
        object_id,
        applied: HashSet::new(),
    };

    match replacement::replace_event(state, proposed, events) {
        ReplacementResult::Execute(event) => {
            if let ProposedEvent::Untap { object_id, .. } = event {
                apply_untap_transition(state, object_id, events)?;
            }
            Ok(TapUntapOutcome::Complete)
        }
        ReplacementResult::Prevented => Ok(TapUntapOutcome::Complete),
        ReplacementResult::NeedsChoice(player) => Ok(TapUntapOutcome::NeedsChoice(player)),
    }
}

fn prompt_resolution_tap_untap_choice(
    state: &mut GameState,
    ability: &ResolvedAbility,
    target: &TargetFilter,
    effect_kind: EffectKind,
    events: &mut Vec<GameEvent>,
) -> bool {
    if ability.target_choice_timing != TargetChoiceTiming::Resolution || !ability.targets.is_empty()
    {
        return false;
    }
    let Some(spec) = ability.multi_target.as_ref() else {
        return false;
    };

    let ctx = crate::game::filter::FilterContext::from_ability(ability);
    let eligible: Vec<ObjectId> = state
        .battlefield
        .iter()
        .copied()
        .filter(|id| crate::game::filter::matches_target_filter(state, *id, target, &ctx))
        // CR 701.26a + CR 701.26b: only an untapped permanent can be tapped and
        // only a tapped permanent can be untapped. CR 608.2d: a player can't
        // choose an option the instruction can't carry out, so the offered
        // pool (and the bounds derived from it) excludes permanents already in
        // the requested tap state. Controller is deliberately not part of the
        // test: "You untap up to six lands" (Time Spiral) is open to any
        // player's tapped lands. CR 101.2: a permanent that can't become
        // tapped, or can't become untapped (Blossombind), is no legal pick
        // either, so it is left out of the pool and the bounds alike.
        .filter(|id| {
            state.objects.get(id).is_some_and(|obj| match effect_kind {
                EffectKind::Untap => {
                    obj.tapped && !crate::game::replacement::untap_would_be_prevented(state, *id)
                }
                EffectKind::Tap => {
                    !obj.tapped && !crate::game::restrictions::object_cant_tap(state, *id)
                }
                _ => true,
            })
        })
        .collect();
    let bounds = match crate::game::ability_utils::resolve_multi_target_bounds(
        state,
        ability,
        spec,
        eligible.len(),
    ) {
        Ok(bounds) => bounds,
        // CR 608.2b + CR 601.2c (issue #4961): `resolve_multi_target_bounds`
        // errors when the eligible pool is smaller than the selection's required
        // minimum. With zero eligible permanents that required tap/untap choice
        // is vacuously impossible, so resolve it here — the single reachable
        // no-candidate point — as a clean no-op. This keeps a resolution-time
        // `EffectZoneChoice` from ever being built over an empty pool (which is
        // the shape that wedges the game).
        //
        // But `resolve_multi_target_bounds` also errors *earlier* when the
        // target count still needs a resolved quantity (an unresolved `X` /
        // named-choice count, returned before the legal-target-count check).
        // That is not a no-candidate situation and must NOT be silently treated
        // as resolved — re-check the exact predicate and let it fall through to
        // the normal target path (`return false`) so the unresolved-choice
        // failure is preserved.
        Err(_) => {
            if crate::game::ability_utils::multi_target_needs_quantity_choice(state, ability, spec)
            {
                return false;
            }
            if eligible.is_empty() {
                events.push(GameEvent::EffectResolved {
                    kind: effect_kind,
                    source_id: ability.source_id,
                    subject: None,
                });
                return true;
            }
            // CR 609.3: a non-empty pool smaller than the required minimum does
            // as much as possible: every eligible permanent is picked.
            crate::game::ability_utils::MultiTargetBounds {
                min: eligible.len(),
                max: eligible.len(),
            }
        }
    };

    if bounds.max == 0 && bounds.min == 0 {
        events.push(GameEvent::EffectResolved {
            kind: EffectKind::from(&ability.effect),
            source_id: ability.source_id,
            subject: None,
        });
        return true;
    }

    state.set_waiting_for(WaitingFor::EffectZoneChoice {
        prior_choices: Default::default(),
        performed_by: None,
        player: crate::game::targeting::target_choosing_player(state, ability),
        cards: eligible,
        count: bounds.max,
        min_count: bounds.min,
        up_to: bounds.min != bounds.max,
        source_id: ability.source_id,
        effect_kind,
        zone: Zone::Battlefield,
        destination: None,
        enter_tapped: crate::types::zones::EtbTapState::Unspecified,
        enter_transformed: false,
        enters_under_player: None,
        enters_attacking: false,
        owner_library: false,
        track_exiled_by_source: false,
        face_down_in_exile: crate::types::ability::ExileConcealment::Public,
        // CR 708.2a: tap/untap selection is not a face-down entry.
        face_down_profile: None,
        with_entry_effect: None,
        enter_with_counters: vec![],
        conditional_enter_with_counters: vec![],
        count_param: 0,
        library_position: None,
        library_shuffle: crate::types::ability::LibraryShuffleMode::PerObject,
        mass_library_order: None,
        is_cost_payment: false,
        enters_modified_if: None,
        // Tap/untap selection performs no zone move, so no bounded-move
        // duration rides the round-trip.
        duration: None,
        privacy_zones: None,
        entry_withheld: None,
    });
    true
}

/// CR 608.2c: the permanents a mass "tap/untap all ..." instruction selects:
/// every battlefield permanent its filter matches, whether or not its status
/// changes. The resolver walks this set, and a following "they" names it.
fn mass_tap_state_selection(
    state: &GameState,
    ability: &ResolvedAbility,
    target: &TargetFilter,
) -> Vec<ObjectId> {
    let effective_filter = crate::game::effects::resolved_object_filter(state, ability, target);
    // CR 107.3a + CR 601.2b + CR 608.2h: bind created-token membership once per scan.
    let ctx = crate::game::filter::FilterContext::from_ability(ability);
    let last_created = crate::game::filter::scan_last_created(state, &effective_filter, &ctx);
    let ctx = ctx.scoped_to_last_created(&last_created);
    state
        .battlefield
        .iter()
        .filter(|id| {
            crate::game::filter::matches_target_filter(state, **id, &effective_filter, &ctx)
        })
        .copied()
        .collect()
}

/// CR 608.2c + CR 701.26a: the population a mass tap/untap instruction is
/// about to select, read on the board before it acts. Acting can change what
/// the filter matches (an untap that removes a creature's only stun counter
/// instead, CR 122.1d), so a following "they" binds this snapshot rather than
/// a rescan. Empty for every other instruction, whose referents are its events.
pub(crate) fn selection_before_resolution(
    state: &GameState,
    ability: &ResolvedAbility,
) -> Vec<ObjectId> {
    match &ability.effect {
        Effect::SetTapState {
            target,
            scope: EffectScope::All,
            ..
        } => mass_tap_state_selection(state, ability, target),
        _ => Vec::new(),
    }
}

/// CR 701.26a (tap) / CR 701.26b (untap): Mass tap/untap of every permanent
/// matching the filter (legacy `Effect::TapAll`/`Effect::UntapAll`). Unlike the
/// single scope this never declares targets — it iterates the resolved
/// population filter and applies the change to each matching permanent.
fn resolve_all(
    state: &mut GameState,
    ability: &ResolvedAbility,
    target: &TargetFilter,
    change: TapStateChange,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let matching = mass_tap_state_selection(state, ability, target);
    let player = tapping_player(state, ability);

    for obj_id in matching {
        let outcome = match change {
            TapStateChange::Tap => {
                process_one_tap(state, player, obj_id, ability.source_id, events)?
            }
            TapStateChange::Untap => process_one_untap(state, obj_id, events)?,
        };
        if let TapUntapOutcome::NeedsChoice(player) = outcome {
            state.set_waiting_for(replacement::replacement_choice_waiting_for(player, state));
            return Ok(());
        }
    }

    events.push(GameEvent::EffectResolved {
        kind: EffectKind::from(&ability.effect),
        source_id: ability.source_id,
        subject: None,
    });

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::zones::create_object;
    use crate::types::ability::{
        Effect, EffectScope, MultiTargetSpec, QuantityExpr, TapStateChange, TargetChoiceTiming,
        TargetFilter, TypeFilter, TypedFilter,
    };
    use crate::types::card_type::CoreType;
    use crate::types::identifiers::{CardId, ObjectId};
    use crate::types::player::PlayerId;
    use crate::types::zones::Zone;

    fn make_tap_ability(target: ObjectId) -> ResolvedAbility {
        ResolvedAbility::new(
            Effect::SetTapState {
                target: TargetFilter::Any,
                scope: EffectScope::Single,
                state: TapStateChange::Tap,
            },
            vec![TargetRef::Object(target)],
            ObjectId(100),
            PlayerId(0),
        )
    }

    fn make_untap_ability(target: ObjectId) -> ResolvedAbility {
        ResolvedAbility::new(
            Effect::SetTapState {
                target: TargetFilter::Any,
                scope: EffectScope::Single,
                state: TapStateChange::Untap,
            },
            vec![TargetRef::Object(target)],
            ObjectId(100),
            PlayerId(0),
        )
    }

    fn install_stun_duration(state: &mut GameState, object_id: ObjectId) -> u64 {
        use crate::types::ability::{ContinuousModification, Duration, StaticCondition};
        use crate::types::counter::CounterMatch;
        let controller = state.objects[&object_id].controller;
        state
            .add_transient_continuous_effect(
                object_id,
                controller,
                Duration::ForAsLongAs {
                    condition: StaticCondition::RecipientHasCounters {
                        counters: CounterMatch::OfType(CounterType::Stun),
                        minimum: 1,
                        maximum: None,
                    },
                },
                TargetFilter::SpecificObject { id: object_id },
                vec![ContinuousModification::AddPower { value: 1 }],
                None,
            )
            .expect("the fixture's duration begins")
    }

    #[test]
    fn tap_sets_tapped_true() {
        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Land".to_string(),
            Zone::Battlefield,
        );
        let mut events = Vec::new();

        resolve_set_tap_state(&mut state, &make_tap_ability(obj_id), &mut events).unwrap();

        assert!(state.objects[&obj_id].tapped);
        assert!(events
            .iter()
            .any(|e| matches!(e, GameEvent::PermanentTapped { .. })));
    }

    /// CR 701.26b: When a triggered ability has
    /// `Effect::Untap { target: SelfRef }` and the source is the trigger's
    /// own object (Ragost, Famished Paladin, Pristine Angel, etc.), the
    /// resolver must untap the source even when `ability.targets` is empty.
    /// SelfRef is a context-ref (no target slot is surfaced and the
    /// event-context resolver does not bind it), so the resolver itself
    /// must expand SelfRef to the source.
    #[test]
    fn untap_self_ref_with_empty_targets_untaps_source() {
        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Ragost".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&obj_id).unwrap().tapped = true;

        let ability = ResolvedAbility::new(
            Effect::SetTapState {
                target: TargetFilter::SelfRef,
                scope: EffectScope::Single,
                state: TapStateChange::Untap,
            },
            vec![], // empty — SelfRef must resolve via source_id
            obj_id,
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve_set_tap_state(&mut state, &ability, &mut events).unwrap();

        assert!(
            !state.objects[&obj_id].tapped,
            "SelfRef untap must untap the source object"
        );
        assert!(events
            .iter()
            .any(|e| matches!(e, GameEvent::PermanentUntapped { .. })));
    }

    /// CR 701.26a: Same SelfRef expansion for tap (e.g. "tap ~" triggered
    /// effects).
    #[test]
    fn tap_self_ref_with_empty_targets_taps_source() {
        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "SomeCreature".to_string(),
            Zone::Battlefield,
        );

        let ability = ResolvedAbility::new(
            Effect::SetTapState {
                target: TargetFilter::SelfRef,
                scope: EffectScope::Single,
                state: TapStateChange::Tap,
            },
            vec![],
            obj_id,
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve_set_tap_state(&mut state, &ability, &mut events).unwrap();

        assert!(
            state.objects[&obj_id].tapped,
            "SelfRef tap must tap the source object"
        );
    }

    /// CR 608.2b: a chained tap/untap anaphor that lowers to `ParentTarget` with
    /// an EMPTY `ability.targets` slot must be an inert NO-OP. This is the
    /// *declined optional-target* case — Tyvar Kell "Put a +1/+1 counter on up to
    /// one target Elf. Untap it." with no Elf chosen: the anaphor "it" has no
    /// referent, so per CR 608.2b the part of the effect that needs it doesn't
    /// happen. (Hulk's `SelfRef`-head "untap him" never reaches this arm — it is
    /// rewritten to `SelfRef` at parse time by
    /// `lower::patch_self_ref_head_tap_anaphor`, then binds the source via the
    /// `SelfRef` arm above.)
    ///
    /// Discrimination: this is the regression fence for the rejected
    /// `ParentTarget | None if ability.targets.is_empty() => source` arm —
    /// reintroduce it and the source is wrongly untapped AND a spurious
    /// `PermanentUntapped` event fires, flipping BOTH assertions red.
    #[test]
    fn untap_parent_target_with_empty_targets_is_noop() {
        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Tyvar Kell".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&obj_id).unwrap().tapped = true;

        let ability = ResolvedAbility::new(
            Effect::SetTapState {
                target: TargetFilter::ParentTarget,
                scope: EffectScope::Single,
                state: TapStateChange::Untap,
            },
            vec![], // declined optional target — the anaphor "it" has no referent
            obj_id,
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve_set_tap_state(&mut state, &ability, &mut events).unwrap();

        assert!(
            state.objects[&obj_id].tapped,
            "declined optional-target anaphor (ParentTarget + empty slot) must NOT untap the source (CR 608.2b)"
        );
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, GameEvent::PermanentUntapped { .. })),
            "no PermanentUntapped event may fire for a declined-optional no-op"
        );
    }

    /// NARROWNESS FENCE — guards against an OVER-BROAD "`ParentTarget` always →
    /// source" resolver arm. When a parent target WAS chosen, `ParentTarget`
    /// binds that object via the chosen-targets `_` arm, and the source must stay
    /// untouched. Discrimination: any arm that maps `ParentTarget` to the source
    /// regardless of `ability.targets` would untap the source here, flipping the
    /// second assertion red.
    #[test]
    fn untap_parent_target_with_chosen_object_does_not_untap_source() {
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Source".to_string(),
            Zone::Battlefield,
        );
        let other = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Other".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&source).unwrap().tapped = true;
        state.objects.get_mut(&other).unwrap().tapped = true;
        assert_ne!(source, other);

        let ability = ResolvedAbility::new(
            Effect::SetTapState {
                target: TargetFilter::ParentTarget,
                scope: EffectScope::Single,
                state: TapStateChange::Untap,
            },
            vec![TargetRef::Object(other)], // a parent target WAS chosen
            source,
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve_set_tap_state(&mut state, &ability, &mut events).unwrap();

        assert!(
            !state.objects[&other].tapped,
            "the chosen parent-target object must be untapped"
        );
        assert!(
            state.objects[&source].tapped,
            "the source must stay tapped: the empty-slot fallback must NOT fire when a target was chosen"
        );
    }

    /// CR 608.2b + CR 608.2k: class fence. A `SelfRef`-head → `TriggeringSource`
    /// sub-effect (synthetic shape: after the CR 608.2c named-source rebinding,
    /// Blistercoil Weird's "Untap it." parses to `SetTapState{SelfRef}`) with an
    /// EMPTY slot resolves
    /// the anaphor from the published trigger event. Here no event is published,
    /// so the anaphor names no object
    /// and per CR 608.2b it must stay an inert no-op — it must NOT untap the
    /// source.
    ///
    /// Discrimination: any over-broad arm mapping `ParentTarget`/`None`/
    /// `TriggeringSource` to the source on an empty slot would untap the source
    /// here and emit a spurious event, flipping both assertions red. This is
    /// the paired negative of
    /// `untap_triggering_source_reads_published_event_when_unhydrated`.
    #[test]
    fn untap_triggering_source_with_empty_targets_is_noop() {
        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Blistercoil Weird".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&obj_id).unwrap().tapped = true;

        let ability = ResolvedAbility::new(
            Effect::SetTapState {
                target: TargetFilter::TriggeringSource,
                scope: EffectScope::Single,
                state: TapStateChange::Untap,
            },
            vec![], // empty — no event-context object is materialized into the slot
            obj_id,
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve_set_tap_state(&mut state, &ability, &mut events).unwrap();

        assert!(
            state.objects[&obj_id].tapped,
            "TriggeringSource with no published event and no attached host must stay a no-op (source stays tapped)"
        );
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, GameEvent::PermanentUntapped { .. })),
            "no PermanentUntapped event may fire for a TriggeringSource no-op"
        );
    }

    /// Fixture for the Kashi-Tribe Warriors shape: a damage source and a
    /// damage recipient on the battlefield, with distinct incarnations, a
    /// published combat `DamageDealt` event naming the recipient, and the
    /// matching `DamageRecord` (same source, source incarnation, amount and
    /// combat-ness as the event) stamping the recipient's incarnation at
    /// damage time.
    fn event_target_damage_fixture() -> (GameState, ObjectId, ObjectId) {
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Kashi-Tribe Warriors".to_string(),
            Zone::Battlefield,
        );
        let recipient = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Wall of Wood".to_string(),
            Zone::Battlefield,
        );
        // Distinct epochs so the dealer's stamp can never stand in for the
        // recipient's.
        for _ in 0..3 {
            state.objects.get_mut(&source).unwrap().bump_incarnation();
        }
        let source_epoch = state.objects[&source].incarnation;
        let recipient_epoch = state.objects[&recipient].incarnation;
        assert_ne!(source_epoch, recipient_epoch, "fixture reach guard");
        state
            .damage_dealt_this_turn
            .push_back(crate::types::game_state::DamageRecord {
                source_id: source,
                source_incarnation: Some(source_epoch),
                target: TargetRef::Object(recipient),
                target_incarnation: Some(recipient_epoch),
                amount: 2,
                is_combat: true,
                ..Default::default()
            });
        state.current_trigger_event = Some(GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id: source,
            target: TargetRef::Object(recipient),
            amount: 2,
            is_combat: true,
            excess: 0,
            source_incarnation: Some(source_epoch),
            target_incarnation: None,
        });
        (state, source, recipient)
    }

    fn event_target_tap_ability(source: ObjectId, targets: Vec<TargetRef>) -> ResolvedAbility {
        ResolvedAbility::new(
            Effect::SetTapState {
                target: TargetFilter::EventTarget,
                scope: EffectScope::Single,
                state: TapStateChange::Tap,
            },
            targets,
            source,
            PlayerId(0),
        )
    }

    fn tapped_ids(events: &[GameEvent]) -> Vec<ObjectId> {
        events
            .iter()
            .filter_map(|e| match e {
                GameEvent::PermanentTapped { object_id, .. } => Some(*object_id),
                _ => None,
            })
            .collect()
    }

    /// CR 608.2k + CR 701.26a: "tap that creature" after "deals combat damage
    /// to a creature" (Kashi-Tribe Warriors) taps the damage recipient named
    /// by the trigger event, with no chosen target, and never the source.
    #[test]
    fn tap_event_target_with_empty_targets_taps_recipient_not_source() {
        let (mut state, source, recipient) = event_target_damage_fixture();
        let mut events = Vec::new();

        resolve_set_tap_state(
            &mut state,
            &event_target_tap_ability(source, vec![]),
            &mut events,
        )
        .unwrap();

        assert!(
            state.objects[&recipient].tapped,
            "the damage recipient must be tapped"
        );
        assert!(
            !state.objects[&source].tapped,
            "the trigger source is not the referent"
        );
        assert_eq!(tapped_ids(&events), vec![recipient]);
    }

    /// CR 400.7: a recipient that left the battlefield and returned before the
    /// trigger resolved is a new object and is not tapped. The positive
    /// reach-guard is `tap_event_target_with_empty_targets_taps_recipient_not_source`,
    /// which shares the fixture.
    #[test]
    fn tap_event_target_skips_recipient_that_changed_zones() {
        let (mut state, source, recipient) = event_target_damage_fixture();
        let stamped = state.objects[&recipient].incarnation;
        let mut zone_events = Vec::new();
        crate::game::zones::move_to_zone(&mut state, recipient, Zone::Exile, &mut zone_events);
        crate::game::zones::move_to_zone(
            &mut state,
            recipient,
            Zone::Battlefield,
            &mut zone_events,
        );
        assert_eq!(state.objects[&recipient].zone, Zone::Battlefield);
        assert_ne!(
            state.objects[&recipient].incarnation, stamped,
            "fixture reach guard: the blink must create a new incarnation"
        );
        let mut events = Vec::new();

        resolve_set_tap_state(
            &mut state,
            &event_target_tap_ability(source, vec![]),
            &mut events,
        )
        .unwrap();

        assert!(
            !state.objects[&recipient].tapped,
            "CR 400.7: the returned permanent is a new object and is not tapped"
        );
        assert!(tapped_ids(&events).is_empty(), "{events:?}");
    }

    /// CR 608.2b: a chosen target keeps priority over the trigger event.
    #[test]
    fn tap_event_target_with_chosen_target_ignores_event() {
        let (mut state, source, recipient) = event_target_damage_fixture();
        let other = create_object(
            &mut state,
            CardId(3),
            PlayerId(1),
            "Other".to_string(),
            Zone::Battlefield,
        );
        let mut events = Vec::new();

        resolve_set_tap_state(
            &mut state,
            &event_target_tap_ability(source, vec![TargetRef::Object(other)]),
            &mut events,
        )
        .unwrap();

        assert!(state.objects[&other].tapped, "the chosen target is tapped");
        assert!(
            !state.objects[&recipient].tapped,
            "the event recipient is not tapped when a target was chosen"
        );
        assert_eq!(tapped_ids(&events), vec![other]);
    }

    /// CR 608.2k: an unhydrated `TriggeringSource` ("untap it") with an empty
    /// slot reads the published trigger event's subject. The paired negative is
    /// `untap_triggering_source_with_empty_targets_is_noop` (no event).
    #[test]
    fn untap_triggering_source_reads_published_event_when_unhydrated() {
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Watcher".to_string(),
            Zone::Battlefield,
        );
        let tapped = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Tapped Creature".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&tapped).unwrap().tapped = true;
        state.objects.get_mut(&source).unwrap().tapped = true;
        state.current_trigger_event = Some(GameEvent::PermanentTapped {
            object_id: tapped,
            player: None,
            caused_by: None,
            incarnation: Some(state.objects[&tapped].incarnation),
            origin: None,
        });
        let ability = ResolvedAbility::new(
            Effect::SetTapState {
                target: TargetFilter::TriggeringSource,
                scope: EffectScope::Single,
                state: TapStateChange::Untap,
            },
            vec![],
            source,
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve_set_tap_state(&mut state, &ability, &mut events).unwrap();

        assert!(
            !state.objects[&tapped].tapped,
            "the event's subject must be untapped"
        );
        assert!(
            state.objects[&source].tapped,
            "the ability source is not the referent"
        );
    }

    #[test]
    fn untap_sets_tapped_false() {
        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Land".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&obj_id).unwrap().tapped = true;
        let mut events = Vec::new();

        resolve_set_tap_state(&mut state, &make_untap_ability(obj_id), &mut events).unwrap();

        assert!(!state.objects[&obj_id].tapped);
        assert!(events
            .iter()
            .any(|e| matches!(e, GameEvent::PermanentUntapped { .. })));
    }

    #[test]
    fn effect_untap_removes_one_stun_counter_and_leaves_permanent_tapped() {
        let mut state = GameState::new_two_player(42);
        let faerie = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Sleep-Cursed Faerie".to_string(),
            Zone::Battlefield,
        );
        let object = state.objects.get_mut(&faerie).unwrap();
        object.tapped = true;
        object
            .counters_mut(Reader::Outside)
            .insert(CounterType::Stun, 2);
        let duration_id = install_stun_duration(&mut state, faerie);
        let mut events = Vec::new();

        resolve_set_tap_state(&mut state, &make_untap_ability(faerie), &mut events).unwrap();

        let commands = state.resolved_rules_journal.entries().iter().filter(|entry| matches!(
            &entry.command,
            Some(crate::types::resolved_commands::ResolvedRulesCommand::ObjectCounter(command))
                if command.object.object_id == faerie
                    && command.counter_type == CounterType::Stun
                    && matches!(command.edit, crate::types::resolved_commands::ResolvedObjectCounterEdit::Remove { count: 1 })
        )).count();
        assert_eq!(
            commands, 1,
            "effect untap records exactly one accepted stun removal"
        );
        assert!(
            state
                .transient_continuous_effects
                .iter()
                .any(|effect| effect.id == duration_id),
            "one remaining stun counter keeps the duration true"
        );

        assert!(state.objects[&faerie].tapped);
        assert_eq!(
            state.objects[&faerie]
                .counters(Reader::Outside)
                .get(&CounterType::Stun),
            Some(&1)
        );
        assert!(events.iter().any(|event| matches!(event, GameEvent::CounterRemoved { object_id, counter_type: CounterType::Stun, count: 1, .. } if *object_id == faerie)));
        assert!(!events
            .iter()
            .any(|event| matches!(event, GameEvent::PermanentUntapped { object_id } if *object_id == faerie)));
    }

    #[test]
    fn effect_untap_blocked_stun_removal_has_no_counter_command() {
        use crate::types::ability::{ControllerRef, StaticDefinition};
        use crate::types::statics::StaticMode;

        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Fear of Sleep Paralysis".into(),
            Zone::Battlefield,
        );
        let def = StaticDefinition::new(StaticMode::CountersCantBeRemoved {
            counter_type: CounterType::Stun,
        })
        .affected(TargetFilter::Typed(
            TypedFilter::permanent().controller(ControllerRef::Opponent),
        ));
        state
            .objects
            .get_mut(&source)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Enchantment);
        state
            .objects
            .get_mut(&source)
            .unwrap()
            .static_definitions
            .push(def);
        let faerie = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Stunned Creature".into(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&faerie)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
        state.objects.get_mut(&faerie).unwrap().tapped = true;
        state
            .objects
            .get_mut(&faerie)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(CounterType::Stun, 1);
        let duration_id = install_stun_duration(&mut state, faerie);
        assert!(
            crate::game::effects::counters::counter_removal_blocked(
                &state,
                faerie,
                &CounterType::Stun,
            ),
            "fixture must activate the counter-removal prohibition"
        );
        let mut events = Vec::new();
        resolve_set_tap_state(&mut state, &make_untap_ability(faerie), &mut events).unwrap();
        assert_eq!(
            state.objects[&faerie]
                .counters(Reader::Outside)
                .get(&CounterType::Stun),
            Some(&1)
        );
        assert!(
            state
                .transient_continuous_effects
                .iter()
                .any(|effect| effect.id == duration_id),
            "a prohibited removal cannot expire the duration"
        );
        assert!(state.objects[&faerie].tapped);
        assert!(!events.iter().any(|event| matches!(event, GameEvent::CounterRemoved { object_id, .. } if *object_id == faerie)));
        assert_eq!(state.resolved_rules_journal.entries().iter().filter(|entry| matches!(&entry.command,
            Some(crate::types::resolved_commands::ResolvedRulesCommand::ObjectCounter(command))
                if command.object.object_id == faerie
        )).count(), 0, "blocked effect untap records no counter command");
    }

    #[test]
    fn effect_untap_final_stun_retires_started_duration() {
        let mut state = GameState::new_two_player(42);
        let faerie = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Stunned Creature".into(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&faerie).unwrap().tapped = true;
        state
            .objects
            .get_mut(&faerie)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(CounterType::Stun, 1);
        let duration_id = install_stun_duration(&mut state, faerie);
        let mut events = Vec::new();
        resolve_set_tap_state(&mut state, &make_untap_ability(faerie), &mut events).unwrap();
        assert_eq!(
            state.objects[&faerie]
                .counters(Reader::Outside)
                .get(&CounterType::Stun),
            None
        );
        assert_eq!(state.resolved_rules_journal.entries().iter().filter(|entry| matches!(&entry.command,
            Some(crate::types::resolved_commands::ResolvedRulesCommand::ObjectCounter(command))
                if command.object.object_id == faerie
                    && command.counter_type == CounterType::Stun
                    && matches!(command.edit, crate::types::resolved_commands::ResolvedObjectCounterEdit::Remove { count: 1 })
        )).count(), 1);
        assert!(state
            .transient_continuous_effects
            .iter()
            .all(|effect| effect.id != duration_id));
        assert_eq!(events.iter().filter(|event| matches!(event, GameEvent::CounterRemoved { object_id, counter_type: CounterType::Stun, count: 1, .. } if *object_id == faerie)).count(), 1);
    }

    #[test]
    fn resolution_timed_multi_untap_prompts_for_battlefield_lands() {
        let mut state = GameState::new_two_player(42);
        let land_a = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Island".to_string(),
            Zone::Battlefield,
        );
        let land_b = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Forest".to_string(),
            Zone::Battlefield,
        );
        // CR 701.26b: only tapped lands are legal untap picks; this untapped
        // land must be left out of the prompt and out of the bounds.
        let untapped_land = create_object(
            &mut state,
            CardId(4),
            PlayerId(0),
            "Plains".to_string(),
            Zone::Battlefield,
        );
        let creature = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Bear".to_string(),
            Zone::Battlefield,
        );
        for id in [land_a, land_b] {
            state.objects.get_mut(&id).unwrap().tapped = true;
        }
        state
            .objects
            .get_mut(&untapped_land)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Land);
        state
            .objects
            .get_mut(&land_a)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Land);
        state
            .objects
            .get_mut(&land_b)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Land);
        state
            .objects
            .get_mut(&creature)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        let mut ability = ResolvedAbility::new(
            Effect::SetTapState {
                target: TargetFilter::Typed(TypedFilter {
                    type_filters: vec![TypeFilter::Land],
                    controller: None,
                    properties: vec![],
                }),
                scope: EffectScope::Single,
                state: TapStateChange::Untap,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        ability.multi_target = Some(MultiTargetSpec::up_to(QuantityExpr::Fixed { value: 3 }));
        ability.target_choice_timing = TargetChoiceTiming::Resolution;
        let mut events = Vec::new();

        resolve_set_tap_state(&mut state, &ability, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::EffectZoneChoice {
                player,
                cards,
                count,
                min_count,
                up_to,
                effect_kind,
                zone,
                ..
            } => {
                assert_eq!(*player, PlayerId(0));
                assert_eq!(*count, 2);
                assert_eq!(*min_count, 0);
                assert!(*up_to);
                assert_eq!(*effect_kind, EffectKind::Untap);
                assert_eq!(*zone, Zone::Battlefield);
                assert!(cards.contains(&land_a));
                assert!(cards.contains(&land_b));
                assert!(!cards.contains(&creature));
                assert!(!cards.contains(&untapped_land));
            }
            other => panic!("expected EffectZoneChoice, got {other:?}"),
        }
        assert!(events.is_empty());
    }

    fn resolution_tap_choice_ability(seed_min: usize) -> ResolvedAbility {
        use crate::types::ability::{ControllerRef, TypeFilter, TypedFilter};

        let mut ability = ResolvedAbility::new(
            Effect::SetTapState {
                target: TargetFilter::Typed(
                    TypedFilter::new(TypeFilter::Creature)
                        .subtype("Zombie".to_string())
                        .controller(ControllerRef::You),
                ),
                scope: EffectScope::Single,
                state: TapStateChange::Tap,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        ability.multi_target = Some(MultiTargetSpec::fixed(seed_min, seed_min));
        ability.target_choice_timing = TargetChoiceTiming::Resolution;
        ability
    }

    /// Issue #4961: a resolution-time tap choice with a required minimum and
    /// zero eligible permanents must resolve as a no-op via the reachable
    /// no-candidate arm — `resolve_multi_target_bounds` errors first, so the
    /// handling lives in that `Err` branch, not after it. Without the branch the
    /// only thing preventing a wedge is the incidental empty-target fallthrough;
    /// this asserts the intended path emits `EffectResolved` and never installs a
    /// `WaitingFor` prompt.
    #[test]
    fn tap_untap_choice_with_no_eligible_permanents_does_not_deadlock() {
        let mut state = GameState::new_two_player(4961);
        let ability = resolution_tap_choice_ability(1);

        let mut events = Vec::new();
        resolve_set_tap_state(&mut state, &ability, &mut events).unwrap();

        assert!(
            !matches!(state.waiting_for, WaitingFor::EffectZoneChoice { .. }),
            "zero eligible tap targets must not wedge, got {:?}",
            state.waiting_for
        );
        assert!(
            events.iter().any(|e| matches!(
                e,
                GameEvent::EffectResolved {
                    kind: EffectKind::Tap,
                    ..
                }
            )),
            "no-op path must emit EffectResolved"
        );
    }

    /// Guard the normal path: when the eligible pool DOES satisfy the required
    /// minimum, the resolution-time choice must still be offered as an
    /// `EffectZoneChoice` prompt (the #4961 no-op fix must not swallow real
    /// selections).
    #[test]
    fn tap_untap_choice_with_eligible_permanents_still_prompts() {
        use crate::types::card_type::CoreType;

        let mut state = GameState::new_two_player(4961);
        let zombie = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Walking Corpse".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&zombie).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.card_types.subtypes.push("Zombie".to_string());
        }
        let ability = resolution_tap_choice_ability(1);

        let mut events = Vec::new();
        resolve_set_tap_state(&mut state, &ability, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::EffectZoneChoice {
                cards, min_count, ..
            } => {
                assert_eq!(cards, &vec![zombie]);
                assert_eq!(*min_count, 1);
            }
            other => panic!("expected an EffectZoneChoice prompt, got {other:?}"),
        }
    }

    /// Issue #4961 (matthewevans review): the no-candidate no-op must be scoped
    /// to the "not enough legal targets" empty-pool case. `resolve_multi_target_bounds`
    /// *also* errors earlier — before the legal-target-count check — when the
    /// target count still needs a resolved quantity (an unresolved `X`). That
    /// unresolved-quantity error must NOT be swallowed as a resolved no-op even
    /// when the pool is empty; it has to fall through to the normal target path
    /// (`return false`) so the unresolved choice is preserved rather than
    /// silently treated as done.
    #[test]
    fn tap_untap_choice_with_unresolved_x_count_is_not_treated_as_resolved() {
        use crate::types::ability::{ControllerRef, QuantityExpr, QuantityRef};

        let mut state = GameState::new_two_player(4961);
        let target = TargetFilter::Typed(
            TypedFilter::new(TypeFilter::Creature)
                .subtype("Zombie".to_string())
                .controller(ControllerRef::You),
        );
        let mut ability = ResolvedAbility::new(
            Effect::SetTapState {
                target: target.clone(),
                scope: EffectScope::Single,
                state: TapStateChange::Tap,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        // "tap X target creatures you control" with X not yet chosen: the count
        // is an unresolved variable, so bounds resolution fails on the quantity
        // gate rather than the empty-pool gate — even though no Zombie exists.
        ability.multi_target = Some(MultiTargetSpec::exact(QuantityExpr::Ref {
            qty: QuantityRef::Variable {
                name: "X".to_string(),
            },
        }));
        ability.target_choice_timing = TargetChoiceTiming::Resolution;
        ability.chosen_x = None;

        let mut events = Vec::new();
        let handled = prompt_resolution_tap_untap_choice(
            &mut state,
            &ability,
            &target,
            EffectKind::Tap,
            &mut events,
        );

        assert!(
            !handled,
            "unresolved-quantity error must not be handled as a no-op resolution"
        );
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, GameEvent::EffectResolved { .. })),
            "unresolved-quantity path must not emit a resolved event, got {events:?}"
        );
        assert!(
            !matches!(state.waiting_for, WaitingFor::EffectZoneChoice { .. }),
            "unresolved-quantity path must not install a zone choice, got {:?}",
            state.waiting_for
        );
    }

    #[test]
    fn untap_all_nonland_permanents_you_control() {
        use crate::types::ability::{ControllerRef, TypeFilter, TypedFilter};
        use crate::types::card_type::CoreType;

        let mut state = GameState::new_two_player(42);

        // 3 nonland permanents (tapped, controller P0)
        let creature1 = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Bear".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&creature1)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
        state.objects.get_mut(&creature1).unwrap().tapped = true;

        let creature2 = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Elf".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&creature2)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
        state.objects.get_mut(&creature2).unwrap().tapped = true;

        let artifact = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Signet".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&artifact)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Artifact);
        state.objects.get_mut(&artifact).unwrap().tapped = true;

        // 1 land (tapped, controller P0) — should NOT be untapped
        let land = create_object(
            &mut state,
            CardId(4),
            PlayerId(0),
            "Forest".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&land)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Land);
        state.objects.get_mut(&land).unwrap().tapped = true;

        let filter = TargetFilter::Typed(TypedFilter {
            type_filters: vec![
                TypeFilter::Permanent,
                TypeFilter::Non(Box::new(TypeFilter::Land)),
            ],
            controller: Some(ControllerRef::You),
            properties: vec![],
        });

        let ability = ResolvedAbility::new(
            Effect::SetTapState {
                target: filter,
                scope: EffectScope::All,
                state: TapStateChange::Untap,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve_set_tap_state(&mut state, &ability, &mut events).unwrap();

        // All 3 nonland permanents should be untapped
        assert!(
            !state.objects[&creature1].tapped,
            "creature1 should be untapped"
        );
        assert!(
            !state.objects[&creature2].tapped,
            "creature2 should be untapped"
        );
        assert!(
            !state.objects[&artifact].tapped,
            "artifact should be untapped"
        );
        // Land should remain tapped
        assert!(state.objects[&land].tapped, "land should remain tapped");
        // Should have 3 PermanentUntapped events
        let untap_count = events
            .iter()
            .filter(|e| matches!(e, GameEvent::PermanentUntapped { .. }))
            .count();
        assert_eq!(untap_count, 3);
    }

    #[test]
    fn tap_all_creatures() {
        use crate::types::ability::{TypeFilter, TypedFilter};
        use crate::types::card_type::CoreType;

        let mut state = GameState::new_two_player(42);

        let creature = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Bear".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&creature)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        let land = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Forest".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&land)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Land);

        let filter = TargetFilter::Typed(TypedFilter {
            type_filters: vec![TypeFilter::Creature],
            controller: None,
            properties: vec![],
        });

        let ability = ResolvedAbility::new(
            Effect::SetTapState {
                target: filter,
                scope: EffectScope::All,
                state: TapStateChange::Tap,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve_set_tap_state(&mut state, &ability, &mut events).unwrap();

        assert!(state.objects[&creature].tapped, "creature should be tapped");
        assert!(!state.objects[&land].tapped, "land should not be tapped");
    }

    /// Building-block test: `resolve_set_tap_state` routes every
    /// (scope, state) quadrant correctly. CR 701.26a (tap) / CR 701.26b (untap).
    #[test]
    fn set_tap_state_routes_all_four_quadrants() {
        use crate::types::ability::{ControllerRef, TypeFilter, TypedFilter};
        use crate::types::card_type::CoreType;

        // Helper: a single battlefield permanent in a known tap state.
        fn one_creature(tapped: bool) -> (GameState, ObjectId) {
            let mut state = GameState::new_two_player(42);
            let id = create_object(
                &mut state,
                CardId(1),
                PlayerId(0),
                "Bear".to_string(),
                Zone::Battlefield,
            );
            state
                .objects
                .get_mut(&id)
                .unwrap()
                .card_types
                .core_types
                .push(CoreType::Creature);
            state.objects.get_mut(&id).unwrap().tapped = tapped;
            (state, id)
        }

        let single = |state: TapStateChange, id: ObjectId| {
            ResolvedAbility::new(
                Effect::SetTapState {
                    target: TargetFilter::Any,
                    scope: EffectScope::Single,
                    state,
                },
                vec![TargetRef::Object(id)],
                ObjectId(100),
                PlayerId(0),
            )
        };
        let all = |state: TapStateChange| {
            ResolvedAbility::new(
                Effect::SetTapState {
                    target: TargetFilter::Typed(TypedFilter {
                        type_filters: vec![TypeFilter::Creature],
                        controller: Some(ControllerRef::You),
                        properties: vec![],
                    }),
                    scope: EffectScope::All,
                    state,
                },
                vec![],
                ObjectId(100),
                PlayerId(0),
            )
        };

        // (Single, Tap): untapped → tapped via the target path.
        let (mut state, id) = one_creature(false);
        resolve_set_tap_state(
            &mut state,
            &single(TapStateChange::Tap, id),
            &mut Vec::new(),
        )
        .unwrap();
        assert!(state.objects[&id].tapped, "Single/Tap must tap the target");

        // (Single, Untap): tapped → untapped via the target path.
        let (mut state, id) = one_creature(true);
        resolve_set_tap_state(
            &mut state,
            &single(TapStateChange::Untap, id),
            &mut Vec::new(),
        )
        .unwrap();
        assert!(
            !state.objects[&id].tapped,
            "Single/Untap must untap the target"
        );

        // (All, Tap): untapped → tapped via the population-filter path.
        let (mut state, id) = one_creature(false);
        resolve_set_tap_state(&mut state, &all(TapStateChange::Tap), &mut Vec::new()).unwrap();
        assert!(
            state.objects[&id].tapped,
            "All/Tap must tap each matching permanent"
        );

        // (All, Untap): tapped → untapped via the population-filter path.
        let (mut state, id) = one_creature(true);
        resolve_set_tap_state(&mut state, &all(TapStateChange::Untap), &mut Vec::new()).unwrap();
        assert!(
            !state.objects[&id].tapped,
            "All/Untap must untap each matching permanent"
        );
    }

    /// CR 701.26b + CR 614.6: Blossombind — "Enchanted creature can't become
    /// untapped" is the BROAD untap prohibition: it must stop EVERY untap, not
    /// just the untap step. This drives an actual untap-effect path
    /// (`resolve_set_tap_state` Single/Untap, i.e. "untap target creature"), which
    /// the untap-step turn-based-action loop never runs, and asserts the enchanted
    /// host stays tapped. The replacement is parsed from the real Oracle text and
    /// installed on an attached Aura, then consulted via `process_one_untap` →
    /// `replace_event`. Reverting the untap-prevention replacement (or its routing
    /// through the Priority-6e splitter) lets the host untap and flips this
    /// assertion. A `StaticMode::CantUntap` static — the previous modeling — would
    /// NOT discriminate here: `process_one_untap` never consults it.
    #[test]
    fn blossombind_enchanted_creature_cant_be_untapped_by_an_effect() {
        let mut state = GameState::new_two_player(42);

        let host = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Bound Bear".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&host).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.tapped = true;
        }

        let unbound = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Free Bear".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&unbound).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.tapped = true;
        }

        // Parse the real Blossombind static line; pull the Untap-prevention
        // replacement out of the cross-layer split and install it on an Aura.
        let parsed = crate::parser::parse_oracle_text(
            "Enchant creature\nWhen this Aura enters, tap enchanted creature.\nEnchanted creature can't become untapped and can't have counters put on it.",
            "Blossombind",
            &[],
            &["Enchantment".to_string()],
            &["Aura".to_string()],
        );
        assert!(
            parsed
                .replacements
                .iter()
                .any(|def| def.event == crate::types::replacements::ReplacementEvent::Untap),
            "Blossombind must yield an Untap-prevention replacement, got {:?}",
            parsed.replacements
        );

        let aura = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Blossombind".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&aura).unwrap();
            obj.card_types.core_types.push(CoreType::Enchantment);
            obj.card_types.subtypes.push("Aura".to_string());
            obj.replacement_definitions = parsed.replacements.clone().into();
            obj.attached_to = Some(host.into());
        }
        state.objects.get_mut(&host).unwrap().attachments.push(aura);

        // "Untap target creature" on the enchanted host — a real effect path,
        // distinct from the untap step. The prohibition must keep it tapped.
        let untap_host = ResolvedAbility::new(
            Effect::SetTapState {
                target: TargetFilter::Any,
                scope: EffectScope::Single,
                state: TapStateChange::Untap,
            },
            vec![TargetRef::Object(host)],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve_set_tap_state(&mut state, &untap_host, &mut events).unwrap();
        assert!(
            state.objects[&host].tapped,
            "an effect-driven untap of the enchanted creature must be prevented"
        );
        assert!(
            !events.iter().any(
                |e| matches!(e, GameEvent::PermanentUntapped { object_id } if *object_id == host)
            ),
            "no PermanentUntapped event should fire for the prevented host"
        );

        // A non-enchanted creature is untouched by the prohibition.
        let untap_other = ResolvedAbility::new(
            Effect::SetTapState {
                target: TargetFilter::Any,
                scope: EffectScope::Single,
                state: TapStateChange::Untap,
            },
            vec![TargetRef::Object(unbound)],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve_set_tap_state(&mut state, &untap_other, &mut events).unwrap();
        assert!(
            !state.objects[&unbound].tapped,
            "a non-enchanted creature must untap normally"
        );
    }

    /// CR 701.26b + CR 614.6 + CR 611.2b: Spider-Woman, Secret Agent end-to-end.
    /// Parses the real Oracle text, drives the ETB trigger through
    /// `resolve_ability_chain`, and asserts the full duration-bound can't-untap
    /// class:
    ///
    /// 1. The ETB taps the chosen opponent's creature.
    /// 2. While you control Spider-Woman, an *effect* untap ("untap target
    ///    creature") of that creature is prevented (broad prohibition — drives
    ///    `resolve_set_tap_state` Single/Untap, which the untap-step loop never
    ///    runs).
    /// 3. It also stays tapped through its controller's untap step
    ///    (`execute_untap`).
    /// 4. Once you no longer control Spider-Woman (it leaves play, CR 611.2b),
    ///    the prohibition lapses and the creature untaps.
    ///
    /// Revert-probe: reverting `stamp_for_as_long_as_controlled_gate` makes the
    /// installed replacement permanent (no `ControllerControlsSource` gate), so
    /// step 4's final `!tapped` assertion FAILS (the creature stays locked even
    /// after Spider-Woman is gone). Reverting the rider parser
    /// (`try_parse_cant_become_untapped_target_rider`) leaves the sub-ability an
    /// `Effect::Unimplemented`, so no replacement installs and step 2's "stays
    /// tapped" assertion FAILS (the effect untap succeeds). A shape-only assert on
    /// the parsed `AddTargetReplacement` would NOT discriminate either: it never
    /// drives the untap pipeline.
    #[test]
    fn spider_woman_secret_agent_cant_untap_for_as_long_as_controlled() {
        use crate::game::ability_utils::build_resolved_from_def_with_targets;
        use crate::game::effects::resolve_ability_chain;
        use crate::game::turns::execute_untap;
        use crate::types::events::GameEvent;

        let mut state = GameState::new_two_player(42);

        // Spider-Woman under our control (PlayerId 0).
        let spider_woman = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Spider-Woman, Secret Agent".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&spider_woman)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        // The opponent's creature (PlayerId 1), untapped to start.
        let foe_creature = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Opposing Bear".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&foe_creature)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        // Parse the real card and pull the ETB trigger's effect chain.
        let parsed = crate::parser::parse_oracle_text(
            "Flash\nWhen Spider-Woman enters, tap target creature an opponent controls. \
             That creature can't become untapped for as long as you control Spider-Woman.",
            "Spider-Woman, Secret Agent",
            &[],
            &["Creature".to_string()],
            &["Spider".to_string()],
        );
        let trigger = parsed
            .triggers
            .first()
            .expect("Spider-Woman must parse an ETB trigger");
        let execute = trigger
            .execute
            .as_deref()
            .expect("the ETB trigger must carry an effect chain");
        // The sub-ability rider must be the broad untap prohibition, not an
        // Unimplemented residue (parse-shape sanity — the discrimination is the
        // runtime assertions below).
        let sub = execute
            .sub_ability
            .as_deref()
            .expect("the tap clause must carry a can't-untap rider");
        assert!(
            matches!(*sub.effect, Effect::AddTargetReplacement { .. }),
            "rider must install a replacement, got {:?}",
            sub.effect
        );

        // Drive the ETB with the opponent's creature as the chosen target.
        let resolved = build_resolved_from_def_with_targets(
            execute,
            spider_woman,
            PlayerId(0),
            vec![TargetRef::Object(foe_creature)],
        );
        let mut events = Vec::new();
        resolve_ability_chain(&mut state, &resolved, &mut events, 0).unwrap();

        // 1. ETB tapped the opponent's creature.
        assert!(
            state.objects[&foe_creature].tapped,
            "the ETB must tap the chosen opponent's creature"
        );

        // 2. An effect untap is prevented while we control Spider-Woman.
        let mut events = Vec::new();
        resolve_set_tap_state(&mut state, &make_untap_ability(foe_creature), &mut events).unwrap();
        assert!(
            state.objects[&foe_creature].tapped,
            "an effect-driven untap must be prevented while we control Spider-Woman"
        );
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, GameEvent::PermanentUntapped { object_id } if *object_id == foe_creature)),
            "no PermanentUntapped event should fire for the locked creature"
        );

        // 3. It also stays tapped through its controller's untap step.
        state.active_player = PlayerId(1);
        let mut events = Vec::new();
        execute_untap(&mut state, &mut events);
        assert!(
            state.objects[&foe_creature].tapped,
            "the creature must stay tapped through its controller's untap step \
             while we control Spider-Woman"
        );

        // 4. CR 611.2b: once we no longer control Spider-Woman (it leaves play),
        // the prohibition lapses and an effect untap succeeds.
        crate::game::zones::move_to_zone(
            &mut state,
            spider_woman,
            Zone::Graveyard,
            &mut Vec::new(),
        );
        let mut events = Vec::new();
        resolve_set_tap_state(&mut state, &make_untap_ability(foe_creature), &mut events).unwrap();
        assert!(
            !state.objects[&foe_creature].tapped,
            "the prohibition must lapse once we no longer control Spider-Woman (CR 611.2b)"
        );
    }

    /// CR 611.2b presence sibling: Somnophore's untap lock states the
    /// PRESENCE wording — "doesn't untap during its controller's untap step
    /// for as long as Somnophore remains on the battlefield" — which lowers to
    /// a `GenericEffect` transient carrying `WhileHostOnBattlefield` since the
    /// second wording split. This is the PARITY pin for that split's shared
    /// exit leg: the new variant must keep ending on the host's actual
    /// battlefield exit exactly as the conflated variant did, or the split
    /// strands every presence-bound untap lock forever.
    ///
    /// Revert-probe: dropping `WhileHostOnBattlefield` from
    /// `Duration::ends_when_host_leaves_play`'s true arm leaves the transient
    /// un-pruned at the exit — the final "untaps once Somnophore is gone"
    /// assertion FAILS. The tapped assertions before it guard against the
    /// vacuous opposite (no lock installed at all). The phase-out leg of the
    /// same class is pinned by
    /// `a_phased_out_host_ends_the_presence_effect_and_spares_the_event_deadline`.
    #[test]
    fn somnophore_untap_lock_keeps_its_gate_under_the_presence_wording() {
        use crate::game::ability_utils::build_resolved_from_def_with_targets;
        use crate::game::effects::resolve_ability_chain;
        use crate::game::turns::execute_untap;

        let mut state = GameState::new_two_player(42);
        let somnophore = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Somnophore".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&somnophore)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
        let foe_creature = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Opposing Bear".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&foe_creature)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        let parsed = crate::parser::parse_oracle_text(
            "Flying\nWhenever Somnophore deals damage to a player, tap target \
             creature that player controls. That creature doesn't untap during \
             its controller's untap step for as long as Somnophore remains on \
             the battlefield.",
            "Somnophore",
            &["Flying".to_string()],
            &["Creature".to_string()],
            &["Illusion".to_string()],
        );
        let execute = parsed
            .triggers
            .first()
            .expect("Somnophore must parse a damage trigger")
            .execute
            .as_deref()
            .expect("the trigger must carry an effect chain");

        let resolved = build_resolved_from_def_with_targets(
            execute,
            somnophore,
            PlayerId(0),
            vec![TargetRef::Object(foe_creature)],
        );
        let mut events = Vec::new();
        resolve_ability_chain(&mut state, &resolved, &mut events, 0).unwrap();
        assert!(
            state.objects[&foe_creature].tapped,
            "reach-guard: the trigger must tap the chosen creature"
        );

        // The lock holds through its controller's untap step while Somnophore
        // is on the battlefield.
        state.active_player = PlayerId(1);
        let mut events = Vec::new();
        execute_untap(&mut state, &mut events);
        assert!(
            state.objects[&foe_creature].tapped,
            "the creature must stay tapped while Somnophore remains on the battlefield"
        );

        // CR 611.2b: once Somnophore leaves the battlefield, the stated
        // lifetime is over and the next untap step unlocks the creature.
        crate::game::zones::move_to_zone(&mut state, somnophore, Zone::Graveyard, &mut Vec::new());
        let mut events = Vec::new();
        execute_untap(&mut state, &mut events);
        assert!(
            !state.objects[&foe_creature].tapped,
            "the lock must lapse once Somnophore has left the battlefield"
        );
    }

    /// CR 611.2b control-swap sibling: the duration ends on a control CHANGE of
    /// Spider-Woman, not only when it leaves play (the Master Thief reading).
    /// Reverting the `ControllerControlsSource` controller comparison to read the
    /// host's controller would keep the lock after the swap and fail the final
    /// assertion.
    #[test]
    fn spider_woman_cant_untap_lapses_on_control_swap() {
        use crate::game::ability_utils::build_resolved_from_def_with_targets;
        use crate::game::effects::resolve_ability_chain;

        let mut state = GameState::new_two_player(42);
        let spider_woman = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Spider-Woman, Secret Agent".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&spider_woman)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
        let foe_creature = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Opposing Bear".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&foe_creature)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        let parsed = crate::parser::parse_oracle_text(
            "Flash\nWhen Spider-Woman enters, tap target creature an opponent controls. \
             That creature can't become untapped for as long as you control Spider-Woman.",
            "Spider-Woman, Secret Agent",
            &[],
            &["Creature".to_string()],
            &["Spider".to_string()],
        );
        let execute = parsed.triggers[0].execute.as_deref().unwrap();
        let resolved = build_resolved_from_def_with_targets(
            execute,
            spider_woman,
            PlayerId(0),
            vec![TargetRef::Object(foe_creature)],
        );
        resolve_ability_chain(&mut state, &resolved, &mut Vec::new(), 0).unwrap();
        assert!(state.objects[&foe_creature].tapped);

        // An opponent gains control of Spider-Woman: we no longer control it.
        state.objects.get_mut(&spider_woman).unwrap().controller = PlayerId(1);

        let mut events = Vec::new();
        resolve_set_tap_state(&mut state, &make_untap_ability(foe_creature), &mut events).unwrap();
        assert!(
            !state.objects[&foe_creature].tapped,
            "the prohibition must lapse once we lose control of Spider-Woman (CR 611.2b)"
        );
    }

    /// Shared scaffolding for the durability/lapse tests: installs the real
    /// Spider-Woman can't-untap lock on `foe`, returns `(spider_woman, foe)`.
    /// Drives the actual parsed ETB chain so the `ControllerControlsSource`
    /// replacement is installed exactly as production installs it (live + base).
    fn install_spider_woman_lock(state: &mut GameState) -> (ObjectId, ObjectId) {
        use crate::game::ability_utils::build_resolved_from_def_with_targets;
        use crate::game::effects::resolve_ability_chain;

        let spider_woman = create_object(
            state,
            CardId(1),
            PlayerId(0),
            "Spider-Woman, Secret Agent".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&spider_woman)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
        let foe_creature = create_object(
            state,
            CardId(2),
            PlayerId(1),
            "Opposing Bear".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&foe_creature)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        let parsed = crate::parser::parse_oracle_text(
            "Flash\nWhen Spider-Woman enters, tap target creature an opponent controls. \
             That creature can't become untapped for as long as you control Spider-Woman.",
            "Spider-Woman, Secret Agent",
            &[],
            &["Creature".to_string()],
            &["Spider".to_string()],
        );
        let execute = parsed.triggers[0].execute.as_deref().unwrap();
        let resolved = build_resolved_from_def_with_targets(
            execute,
            spider_woman,
            PlayerId(0),
            vec![TargetRef::Object(foe_creature)],
        );
        resolve_ability_chain(state, &resolved, &mut Vec::new(), 0).unwrap();
        assert!(state.objects[&foe_creature].tapped, "ETB must tap the foe");
        (spider_woman, foe_creature)
    }

    /// TEST D — CR 611.2b durability across a layer pass: the can't-untap lock
    /// must survive `evaluate_layers` (which rebuilds live `replacement_definitions`
    /// from `base_replacement_definitions`). Without the Step-2 base-push the live
    /// def is wiped on the reset (layers.rs ~1363) and the foe untaps.
    ///
    /// Discriminating: reverting the base-push makes the final `tapped` assertion
    /// fail (the effect-untap succeeds after the layer pass). Negative sibling:
    /// an unrelated non-`ControllerControlsSource` rider on a second object is NOT
    /// mirrored into that object's base store.
    #[test]
    fn spider_woman_cant_untap_survives_layer_pass() {
        use crate::types::ability::{Effect, ResolvedAbility};

        let mut state = GameState::new_two_player(42);
        let (spider_woman, foe_creature) = install_spider_woman_lock(&mut state);

        // Negative sibling — install a transient (non-gated) `Moved` rider on a
        // second object through the SAME production resolver
        // (`add_target_replacement::resolve`). Step 2's base-push is scoped to
        // `ControllerControlsSource`, so this rider must land live-only with an
        // EMPTY base store. Asserted immediately, before any `evaluate_layers`
        // one-time base sync (`sync_missing_base_characteristics`) could latch a
        // manually-seeded live def into base — this checks the production path,
        // not the test scaffold.
        let other = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Other Bear".to_string(),
            Zone::Battlefield,
        );
        let mut eot_rider = crate::types::ability::ReplacementDefinition::new(
            crate::types::replacements::ReplacementEvent::Moved,
        )
        .valid_card(TargetFilter::SelfRef)
        .destination_zone(Zone::Graveyard);
        eot_rider.expiry = Some(crate::types::ability::RestrictionExpiry::EndOfTurn);
        let other_install = ResolvedAbility::new(
            Effect::AddTargetReplacement {
                replacement: Box::new(eot_rider),
                target: TargetFilter::Any.into(),
            },
            vec![TargetRef::Object(other)],
            ObjectId(0),
            PlayerId(0),
        );
        crate::game::effects::add_target_replacement::resolve(
            &mut state,
            &other_install,
            &mut Vec::new(),
        )
        .unwrap();
        assert_eq!(
            state.objects[&other]
                .replacement_definitions
                .iter_all()
                .count(),
            1,
            "non-gated rider installs live"
        );
        assert!(
            state.objects[&other]
                .base_replacement_definitions
                .is_empty(),
            "a non-ControllerControlsSource rider must NOT be pushed to base (gate-scoping)"
        );

        // Mark the host as base-initialized so it matches a real battlefield
        // object. Otherwise `sync_missing_base_characteristics` (game_object.rs,
        // fires only when base is empty AND init == false) would latch the
        // manually-installed LIVE lock def into base before the live-from-base
        // reset (layers.rs ~1476) — masking the production base-push and making
        // this durability test non-discriminating (it would pass even with the
        // base-push reverted). Real battlefield hosts are already initialized,
        // so this makes the test depend on the production base-push alone.
        state
            .objects
            .get_mut(&foe_creature)
            .unwrap()
            .base_characteristics_initialized = true;

        // The layer pass rebuilds live defs from base.
        crate::game::layers::evaluate_layers(&mut state);

        // Spider-Woman is still in play under our control — the lock holds.
        let mut events = Vec::new();
        resolve_set_tap_state(&mut state, &make_untap_ability(foe_creature), &mut events).unwrap();
        assert!(
            state.objects[&foe_creature].tapped,
            "the can't-untap lock must survive a layer pass (CR 611.2b base durability)"
        );
        assert!(
            state.objects[&spider_woman].zone == Zone::Battlefield,
            "Spider-Woman remained in play for this case"
        );
    }

    /// TEST a — CR 611.2b control swap, then swap-back: a REAL Layer-2 control
    /// change (the path GainControl uses) of the captured source ends the lock
    /// permanently; regaining control must NOT revive it.
    ///
    /// Discriminating: reverting the Step-3 prune call inside `evaluate_layers`
    /// makes the swap-back re-tap case fail (the foe stays locked because the
    /// gated def is still present in base+live after the swap-back makes the gate
    /// true again).
    #[test]
    fn spider_woman_cant_untap_lapses_on_real_gain_control_no_revive() {
        use crate::types::ability::{ContinuousModification, Duration};

        let mut state = GameState::new_two_player(42);
        let (spider_woman, foe_creature) = install_spider_woman_lock(&mut state);

        // Durability sanity: still locked after a plain flush.
        crate::game::layers::evaluate_layers(&mut state);
        let mut events = Vec::new();
        resolve_set_tap_state(&mut state, &make_untap_ability(foe_creature), &mut events).unwrap();
        assert!(
            state.objects[&foe_creature].tapped,
            "lock holds before any control change"
        );

        // P1 gains control of Spider-Woman (the source) via the real Layer-2
        // ChangeController TCE path — routes through evaluate_layers, firing the
        // Step-3 prune. We do NOT mutate obj.controller directly (that would
        // bypass the prune and make the test vacuous).
        state.add_transient_continuous_effect(
            spider_woman,
            PlayerId(1),
            Duration::Permanent,
            TargetFilter::SpecificObject { id: spider_woman },
            vec![ContinuousModification::ChangeController],
            None,
        );
        crate::game::layers::evaluate_layers(&mut state);
        assert_eq!(
            state.objects[&spider_woman].controller,
            PlayerId(1),
            "Layer 2 must have flipped Spider-Woman's controller"
        );

        // Lock lapsed: the foe untaps.
        let mut events = Vec::new();
        resolve_set_tap_state(&mut state, &make_untap_ability(foe_creature), &mut events).unwrap();
        assert!(
            !state.objects[&foe_creature].tapped,
            "losing control of the source must lapse the lock (CR 611.2b)"
        );

        // Control of Spider-Woman returns to the installer (P0) via a second,
        // later-timestamp Layer-2 control TCE that overrides the first.
        state.add_transient_continuous_effect(
            spider_woman,
            PlayerId(0),
            Duration::Permanent,
            TargetFilter::SpecificObject { id: spider_woman },
            vec![ContinuousModification::ChangeController],
            None,
        );
        crate::game::layers::evaluate_layers(&mut state);
        assert_eq!(
            state.objects[&spider_woman].controller,
            PlayerId(0),
            "control must return to the installer"
        );

        // Re-tap the foe and attempt an effect untap: the lock is DEAD (pruned on
        // the swap), so it must NOT have revived — the foe untaps.
        state.objects.get_mut(&foe_creature).unwrap().tapped = true;
        let mut events = Vec::new();
        resolve_set_tap_state(&mut state, &make_untap_ability(foe_creature), &mut events).unwrap();
        assert!(
            !state.objects[&foe_creature].tapped,
            "the lock must NOT revive when control of the source returns (CR 611.2b ends permanently)"
        );
    }

    /// CR 702.26f + CR 611.2b: a "for as long as you control ~" duration that
    /// tracks the source ends when that source phases out (the effect can no
    /// longer see it), permanently — phasing the source back in must NOT revive
    /// the lock. CR 702.26b/d: phasing never changes the source's zone or
    /// controller, so only the phased-in requirement in the gate makes this lapse.
    ///
    /// Discriminating: reverting the gate's `&& o.is_phased_in()` conjunct leaves
    /// the gate true while the source is phased out (zone/controller unchanged by
    /// phasing, CR 702.26d), so the layer-pass prune never drops the gated def
    /// from base+live. The lock then survives phase-out and revives on phase-in,
    /// and the final `!tapped` assertion fails.
    #[test]
    fn spider_woman_cant_untap_dead_on_phase_out_no_revive() {
        use crate::game::game_object::PhaseOutCause;
        use crate::game::phasing::{phase_in_object, phase_out_object};

        let mut state = GameState::new_two_player(42);
        let (spider_woman, foe_creature) = install_spider_woman_lock(&mut state);

        // Negative baseline: with the source phased in, the lock HOLDS — proves the
        // phase-out (not a pre-broken lock) is what lapses the duration.
        crate::game::layers::evaluate_layers(&mut state);
        let mut events = Vec::new();
        resolve_set_tap_state(&mut state, &make_untap_ability(foe_creature), &mut events).unwrap();
        assert!(
            state.objects[&foe_creature].tapped,
            "lock holds while the source is phased in"
        );

        // Phase the SOURCE out via the production path (marks layers full). The
        // HOST (foe) stays phased in and its controller is unchanged — this isolates
        // the source-phase axis from the control-swap and zone-exit axes.
        let mut events = Vec::new();
        let phased = phase_out_object(
            &mut state,
            spider_woman,
            PhaseOutCause::Directly,
            &mut events,
        );
        assert_eq!(phased, vec![spider_woman], "source phased out");
        assert!(
            state.objects[&spider_woman].is_phased_out(),
            "source is phased out"
        );
        assert_eq!(
            state.objects[&spider_woman].zone,
            Zone::Battlefield,
            "CR 702.26d: phasing must not change zone"
        );
        assert_eq!(
            state.objects[&spider_woman].controller,
            PlayerId(0),
            "CR 702.26d: phasing must not change controller"
        );

        // Flush layers: the now-false gate makes prune_lapsed_controller_controls_source
        // drop the gated def from base+live (CR 611.2b permanent lapse).
        crate::game::layers::evaluate_layers(&mut state);

        // The lock lapsed: the foe untaps while the source is phased out.
        state.objects.get_mut(&foe_creature).unwrap().tapped = true;
        let mut events = Vec::new();
        resolve_set_tap_state(&mut state, &make_untap_ability(foe_creature), &mut events).unwrap();
        assert!(
            !state.objects[&foe_creature].tapped,
            "phasing out the source must lapse the lock (CR 702.26f + CR 611.2b)"
        );

        // Phase the source back in via the production path, then flush layers.
        let mut events = Vec::new();
        let back = phase_in_object(&mut state, spider_woman, &mut events);
        assert_eq!(back, vec![spider_woman], "source phased back in");
        assert!(
            state.objects[&spider_woman].is_phased_in(),
            "source is phased in again"
        );
        crate::game::layers::evaluate_layers(&mut state);

        // Re-tap the foe and attempt an effect untap: the lock is DEAD (pruned on
        // phase-out), so it must NOT revive on phase-in — the foe untaps.
        state.objects.get_mut(&foe_creature).unwrap().tapped = true;
        let mut events = Vec::new();
        resolve_set_tap_state(&mut state, &make_untap_ability(foe_creature), &mut events).unwrap();
        assert!(
            !state.objects[&foe_creature].tapped,
            "the lock must NOT revive when the source phases back in (CR 611.2b ends permanently)"
        );
    }

    /// TEST b — CR 611.2b + CR 400.7 source re-entry: the captured source leaving
    /// and re-entering as a new object (same storage ObjectId) ends the lock
    /// permanently; it must not revive on a same-ObjectId re-entry.
    ///
    /// Discriminating: reverting the Step-4 source-axis (`source == departed_id`)
    /// arm leaves the gated def in base+live, so after the round-trip the gate is
    /// true again (Spider-Woman back in play, controlled by installer) and the
    /// foe would stay locked — the final `!tapped` assertion fails.
    #[test]
    fn spider_woman_cant_untap_dead_on_source_reentry() {
        let mut state = GameState::new_two_player(42);
        let (spider_woman, foe_creature) = install_spider_woman_lock(&mut state);

        let inc_before = state.objects[&spider_woman].incarnation;

        // Round-trip the source through the graveyard and back (same ObjectId).
        crate::game::zones::move_to_zone(
            &mut state,
            spider_woman,
            Zone::Graveyard,
            &mut Vec::new(),
        );
        crate::game::zones::move_to_zone(
            &mut state,
            spider_woman,
            Zone::Battlefield,
            &mut Vec::new(),
        );
        // Re-establish controller and type for the re-entered incarnation.
        {
            let sw = state.objects.get_mut(&spider_woman).unwrap();
            sw.controller = PlayerId(0);
            if !sw.card_types.core_types.contains(&CoreType::Creature) {
                sw.card_types.core_types.push(CoreType::Creature);
            }
        }
        // Same storage ObjectId, strictly newer incarnation → a real re-entry.
        assert_eq!(
            state.objects[&spider_woman].zone,
            Zone::Battlefield,
            "source must be back on the battlefield"
        );
        assert!(
            state.objects[&spider_woman].incarnation > inc_before,
            "re-entry must bump the incarnation (CR 400.7 new object)"
        );

        crate::game::layers::evaluate_layers(&mut state);

        let mut events = Vec::new();
        resolve_set_tap_state(&mut state, &make_untap_ability(foe_creature), &mut events).unwrap();
        assert!(
            !state.objects[&foe_creature].tapped,
            "the lock must NOT revive on a same-ObjectId source re-entry (CR 611.2b + CR 400.7)"
        );
    }

    /// TEST c — CR 611.2b + CR 400.7 host blink (the B1 fix): the LOCKED HOST
    /// leaving and re-entering as a new object (same storage ObjectId) ends the
    /// lock — the re-entered creature is a new object and must not inherit the
    /// previous incarnation's can't-untap rider.
    ///
    /// Discriminating: reverting the Step-4 host-axis (`host_id == departed_id`)
    /// arm leaves the gated def on the re-entered host in base+live, so with
    /// Spider-Woman still in play the gate is true and the host would stay locked
    /// — the final `!tapped` assertion fails.
    #[test]
    fn spider_woman_cant_untap_dead_on_host_blink() {
        let mut state = GameState::new_two_player(42);
        let (_spider_woman, foe_creature) = install_spider_woman_lock(&mut state);

        let inc_before = state.objects[&foe_creature].incarnation;

        // Spider-Woman stays in play; the HOST (foe) is blinked.
        crate::game::zones::move_to_zone(
            &mut state,
            foe_creature,
            Zone::Graveyard,
            &mut Vec::new(),
        );
        crate::game::zones::move_to_zone(
            &mut state,
            foe_creature,
            Zone::Battlefield,
            &mut Vec::new(),
        );
        {
            let foe = state.objects.get_mut(&foe_creature).unwrap();
            foe.controller = PlayerId(1);
            if !foe.card_types.core_types.contains(&CoreType::Creature) {
                foe.card_types.core_types.push(CoreType::Creature);
            }
            // Re-tap so a successful untap is observable.
            foe.tapped = true;
        }
        assert_eq!(
            state.objects[&foe_creature].zone,
            Zone::Battlefield,
            "host must be back on the battlefield"
        );
        assert!(
            state.objects[&foe_creature].incarnation > inc_before,
            "host re-entry must bump the incarnation (CR 400.7 new object)"
        );

        crate::game::layers::evaluate_layers(&mut state);

        let mut events = Vec::new();
        resolve_set_tap_state(&mut state, &make_untap_ability(foe_creature), &mut events).unwrap();
        assert!(
            !state.objects[&foe_creature].tapped,
            "a blinked host re-enters as a new object — the lock must NOT carry over \
             (CR 611.2b + CR 400.7, B1 fix)"
        );
    }

    /// CR 707.2 / CR 611.2b: The "can't untap for as long as you control ~" lock
    /// is durably stored in the host's `base_replacement_definitions` ONLY so it
    /// survives a layer reset. It is a runtime continuous effect installed by
    /// another permanent, NOT a printed/defining characteristic — so it must NOT
    /// be exposed as a copiable value. A copy of the locked host (becomes-a-copy
    /// or a copy-token) must therefore NOT inherit the lock.
    ///
    /// Discriminating: with the `intrinsic_copiable_values` filter reverted to an
    /// unconditional `Arc::clone(&obj.base_replacement_definitions)`, the gated
    /// `ControllerControlsSource` def leaks into `CopiableValues` and the first
    /// assertion (`!gated_in_copiable`) fails. The companion printed (non-gated)
    /// `Moved` rider proves the filter is selective, not a blanket drop: it MUST
    /// still appear in the copiable values.
    #[test]
    fn locked_host_copiable_values_exclude_control_gated_lock() {
        use crate::game::printed_cards::intrinsic_copiable_values;
        use crate::types::ability::ReplacementCondition;
        use crate::types::ability::ReplacementDefinition;
        use crate::types::replacements::ReplacementEvent;

        let mut state = GameState::new_two_player(42);
        // Installs the real Spider-Woman lock: the host (foe) receives a
        // `ControllerControlsSource`-gated def in BOTH live and base stores via
        // the production resolver (add_target_replacement.rs).
        let (_spider_woman, foe_creature) = install_spider_woman_lock(&mut state);

        // Seed a PRINTED (non-gated) replacement directly into the same host's
        // base store, as a printed "enters tapped"-style `Moved` redirect would
        // appear. This is a copiable value and MUST survive the filter.
        let printed_rider = ReplacementDefinition::new(ReplacementEvent::Moved)
            .valid_card(TargetFilter::SelfRef)
            .destination_zone(Zone::Battlefield);
        {
            let foe = state.objects.get_mut(&foe_creature).unwrap();
            std::sync::Arc::make_mut(&mut foe.base_replacement_definitions)
                .push(printed_rider.clone());
        }

        // Sanity: the host's base store carries BOTH the gated lock and the
        // printed rider, so the filter has something selective to do.
        let foe = state.objects.get(&foe_creature).unwrap();
        assert!(
            foe.base_replacement_definitions.iter().any(|d| matches!(
                d.condition,
                Some(ReplacementCondition::ControllerControlsSource { .. })
            )),
            "fixture precondition: host base must carry the gated lock"
        );
        assert!(
            foe.base_replacement_definitions.contains(&printed_rider),
            "fixture precondition: host base must carry the printed rider"
        );

        let values = intrinsic_copiable_values(foe);

        let gated_in_copiable = values.replacement_definitions.iter().any(|d| {
            matches!(
                d.condition,
                Some(ReplacementCondition::ControllerControlsSource { .. })
            )
        });
        assert!(
            !gated_in_copiable,
            "CR 707.2: a ControllerControlsSource-gated runtime lock must NOT be a \
             copiable value (a copy of the locked host must not inherit the lock)"
        );
        assert!(
            values.replacement_definitions.contains(&printed_rider),
            "CR 707.2: a printed (non-gated) replacement IS a copiable value — the \
             filter must be selective, not a blanket drop"
        );
    }
    /// CR 611.2a at the install seam, both halves of the refusal.
    ///
    /// **Which durations the seam represents.** Only
    /// `Duration::WhileControllingHost` has an enforceable lifetime here: the
    /// gate it promises is `ReplacementCondition::ControllerControlsSource`,
    /// which ends on a control change. The presence reading
    /// (`WhileHostOnBattlefield`) and the event deadline
    /// (`UntilHostLeavesPlay`) both SURVIVE a control change while their source
    /// stays on the battlefield, so wearing that gate would end them early —
    /// a window shorter than printed, which CR 611.2a forbids exactly as much
    /// as a longer one. Both therefore classify `Unsupported` and are refused,
    /// on every replacement form including the bare untap rider.
    ///
    /// **How the refusal is delivered.** As a hard `EffectError`, not a
    /// successful no-op. The previous revision returned `None` here and every
    /// resolver arm turned that into `Ok(())` / `continue`, so a printed
    /// replacement resolved into nothing while the card reported as supported.
    /// The `unwrap_err` assertions below are the pin against that regressing:
    /// an `unwrap()` here would pass again the moment the seam goes quiet.
    ///
    /// All three call sites of `replacement_with_ability_expiry` are driven
    /// (floating `TargetFilter::None`, object target, player target), through
    /// the production resolver `add_target_replacement::resolve`.
    ///
    /// REVERT-PROBES (measured, see the PR table): mapping the two non-control
    /// durations back onto `GateControlled` reds the bare-untap-rider block;
    /// restoring `Ok(())`/`continue` in the resolver arms reds every
    /// `unwrap_err`; dropping the `host_gate_enforceable` check reds the
    /// non-untap block. The positive control (control wording, bare untap
    /// rider, installs WITH the gate) guards against a vacuous "refuses
    /// everything".
    #[test]
    fn host_duration_on_non_untap_replacement_fails_closed() {
        use crate::types::ability::{Duration, Effect, ReplacementCondition, ResolvedAbility};

        let host_durations = [
            Duration::WhileControllingHost,
            Duration::UntilHostLeavesPlay,
            Duration::WhileHostOnBattlefield,
        ];

        for duration in &host_durations {
            let mut state = GameState::new_two_player(42);
            let bear = create_object(
                &mut state,
                CardId(1),
                PlayerId(0),
                "Test Bear".to_string(),
                Zone::Battlefield,
            );

            // A `Moved` rider with NO parser-stamped expiry: exactly the shape
            // that would install lifetime-less under the reverted arm.
            let rider = crate::types::ability::ReplacementDefinition::new(
                crate::types::replacements::ReplacementEvent::Moved,
            )
            .valid_card(TargetFilter::SelfRef)
            .destination_zone(Zone::Graveyard);
            let mut install = ResolvedAbility::new(
                Effect::AddTargetReplacement {
                    replacement: Box::new(rider),
                    target: TargetFilter::Any.into(),
                },
                vec![TargetRef::Object(bear)],
                ObjectId(0),
                PlayerId(0),
            );
            install.duration = Some(duration.clone());
            crate::game::effects::add_target_replacement::resolve(
                &mut state,
                &install,
                &mut Vec::new(),
            )
            .expect_err(
                "an unenforceable host-bound duration must FAIL the resolution, \
                 not succeed with no effect",
            );
            assert_eq!(
                state.objects[&bear]
                    .replacement_definitions
                    .iter_all()
                    .count(),
                0,
                "{duration:?}: an unenforceable host-bound duration must refuse the install"
            );
            assert!(
                state.objects[&bear].base_replacement_definitions.is_empty(),
                "{duration:?}: nothing may reach the base store either"
            );

            // Floating (`TargetFilter::None`) path — same seam, other call site.
            let floating = crate::types::ability::ReplacementDefinition::new(
                crate::types::replacements::ReplacementEvent::DamageDone,
            );
            let mut float_install = ResolvedAbility::new(
                Effect::AddTargetReplacement {
                    replacement: Box::new(floating),
                    target: TargetFilter::None.into(),
                },
                vec![],
                ObjectId(0),
                PlayerId(0),
            );
            float_install.duration = Some(duration.clone());
            crate::game::effects::add_target_replacement::resolve(
                &mut state,
                &float_install,
                &mut Vec::new(),
            )
            .expect_err("the floating call site must fail loudly too");
            assert!(
                state.pending_damage_replacements.is_empty(),
                "{duration:?}: a floating rider with an unenforceable host-bound \
                 duration must not reach pending_damage_replacements"
            );

            // Player-target path — the third call site of the same seam.
            let player_rider = crate::types::ability::ReplacementDefinition::new(
                crate::types::replacements::ReplacementEvent::DamageDone,
            );
            let mut player_install = ResolvedAbility::new(
                Effect::AddTargetReplacement {
                    replacement: Box::new(player_rider),
                    target: TargetFilter::Any.into(),
                },
                vec![TargetRef::Player(PlayerId(1))],
                ObjectId(0),
                PlayerId(0),
            );
            player_install.duration = Some(duration.clone());
            crate::game::effects::add_target_replacement::resolve(
                &mut state,
                &player_install,
                &mut Vec::new(),
            )
            .expect_err("the player-target call site must fail loudly too");
            assert!(
                state.pending_damage_replacements.is_empty(),
                "{duration:?}: a player-target rider with an unenforceable \
                 host-bound duration must not reach pending_damage_replacements"
            );
        }

        // CR 611.2a, the duration axis on its own: the bare untap rider — the
        // ONE form the control gate can carry — is still refused under the two
        // NON-control host wordings, because the gate would end them at a
        // control change they are printed to survive.
        for duration in [
            Duration::UntilHostLeavesPlay,
            Duration::WhileHostOnBattlefield,
        ] {
            let mut state = GameState::new_two_player(42);
            let bear = create_object(
                &mut state,
                CardId(1),
                PlayerId(0),
                "Test Bear".to_string(),
                Zone::Battlefield,
            );
            let untap_rider = crate::types::ability::ReplacementDefinition::new(
                crate::types::replacements::ReplacementEvent::Untap,
            );
            let mut install = ResolvedAbility::new(
                Effect::AddTargetReplacement {
                    replacement: Box::new(untap_rider),
                    target: TargetFilter::Any.into(),
                },
                vec![TargetRef::Object(bear)],
                ObjectId(0),
                PlayerId(0),
            );
            install.duration = Some(duration.clone());
            crate::game::effects::add_target_replacement::resolve(
                &mut state,
                &install,
                &mut Vec::new(),
            )
            .expect_err("a non-control host wording must not be admitted through the CONTROL gate");
            assert_eq!(
                state.objects[&bear]
                    .replacement_definitions
                    .iter_all()
                    .count(),
                0,
                "{duration:?}: the bare untap rider must not install under a \
                 non-control host wording"
            );
        }

        // Positive control: the bare untap-prevention rider under the CONTROL
        // wording installs, carrying the control gate (not refused).
        let mut state = GameState::new_two_player(42);
        let bear = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Test Bear".to_string(),
            Zone::Battlefield,
        );
        let untap_rider = crate::types::ability::ReplacementDefinition::new(
            crate::types::replacements::ReplacementEvent::Untap,
        );
        let mut install = ResolvedAbility::new(
            Effect::AddTargetReplacement {
                replacement: Box::new(untap_rider),
                target: TargetFilter::Any.into(),
            },
            vec![TargetRef::Object(bear)],
            ObjectId(0),
            PlayerId(0),
        );
        install.duration = Some(Duration::WhileControllingHost);
        crate::game::effects::add_target_replacement::resolve(
            &mut state,
            &install,
            &mut Vec::new(),
        )
        .unwrap();
        let defs: Vec<_> = state.objects[&bear]
            .replacement_definitions
            .iter_all()
            .collect();
        assert_eq!(defs.len(), 1, "the bare untap rider must still install");
        assert!(
            matches!(
                defs[0].condition,
                Some(ReplacementCondition::ControllerControlsSource { .. })
            ),
            "…and it must carry the control gate, proving the refusal above is \
             the gate check, not a blanket drop"
        );
    }
}
