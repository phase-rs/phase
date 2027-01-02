//! Mercenaries (Ice Age) — "{3}: The next time this creature would deal damage
//! to you this turn, prevent that damage. Any player may activate this ability."
//!
//! Misparse-backlog category #9 ("Wrong player/controller scope"): the "to you"
//! recipient of the prevention shield is the ABILITY'S CONTROLLER — and because
//! "Any player may activate this ability", the controller is whoever activated
//! it (CR 602.2a), NOT Mercenaries' static controller. Before the fix,
//! `parse_oneshot_damage_replacement` hardcoded `target: TargetFilter::Any` in
//! its prevention branch (and `parse_damage_target_phrase` had no "to you" arm),
//! so the shield had ZERO recipient restriction — it would prevent Mercenaries'
//! damage to ANY player.
//!
//! The fix parses "to you" → `Player { Controller }` and bridges it into
//! `Effect::PreventDamage { target: TargetFilter::Controller }`; at runtime
//! `resolve_player_for_context_ref` resolves `Controller` to the activator, and
//! `untargeted_damage_filter` installs the shield scoped to
//! `Player { Specific(activator) }` (CR 615.1a).
//!
//! This drives the REAL pipeline: build Mercenaries from verbatim Oracle text,
//! have the OPPONENT (P1) activate the ability through `apply()` (legal only via
//! `activator_filter = All` from "Any player may activate"), resolve it, then
//! push actual damage events through the production replacement pipeline
//! (`replace_event`).

use engine::game::replacement::{replace_event, ReplacementResult};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{AbilityKind, DamageTargetFilter, DamageTargetPlayerScope, TargetRef};
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::proposed_event::ProposedEvent;
use engine::types::zones::Zone;

// Verbatim Oracle text (data/card-data.json).
const MERCENARIES: &str = "{3}: The next time this creature would deal damage to you this turn, \
prevent that damage. Any player may activate this ability.";

/// Locate the runtime index of Mercenaries' activated ability.
fn activated_ability_index(runner: &GameRunner, id: ObjectId) -> usize {
    runner.state().objects[&id]
        .abilities
        .iter()
        .position(|a| a.kind == AbilityKind::Activated)
        .expect("Mercenaries must carry an activated ability")
}

/// Fund `player`'s mana pool with `n` units (the activation driver finalizes the
/// pool via PassPriority; source auto-tap is not modeled).
fn add_mana(runner: &mut GameRunner, player: PlayerId, n: usize) {
    for _ in 0..n {
        let unit = ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![]);
        runner.state_mut().players[usize::from(player.0)]
            .mana_pool
            .add(unit);
    }
}

/// Damage from `source` as it is now, naming its incarnation as production damage does.
fn damage_from(
    runner: &GameRunner,
    source: ObjectId,
    target: TargetRef,
    amount: u32,
) -> ProposedEvent {
    ProposedEvent::Damage {
        source_id: source,
        target,
        amount,
        is_combat: false,
        source_name: None,
        source_incarnation: Some(runner.state().objects[&source].incarnation),
        applied: Default::default(),
    }
}

/// Discriminating regression: when the OPPONENT (P1) activates Mercenaries'
/// ability, the installed prevention shield scopes to P1 (the activator), not P0
/// (Mercenaries' static controller).
///
/// Revert-failing assertions:
///   - the installed shield's `damage_target_filter` is `Some(Player{Specific(P1)})`
///     — pre-fix (`target: Any`) it is `None` (no recipient restriction);
///   - Mercenaries' damage to P0 is NOT prevented (Execute) — pre-fix the
///     unrestricted shield WOULD prevent it (the negative that flips).
#[test]
fn opponent_activated_shield_scopes_to_activator_not_source_controller() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let merc = scenario
        .add_creature_from_oracle(P0, "Mercenaries", 2, 2, MERCENARIES)
        .id();
    let mut runner = scenario.build();

    // P1 (the opponent) activates the ability. Give P1 priority on their own turn
    // and fund the {3} cost. Activation is legal for P1 only because
    // "Any player may activate this ability" set `activator_filter = All`.
    runner.state_mut().active_player = P1;
    runner.state_mut().priority_player = P1;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P1 };
    add_mana(&mut runner, P1, 3);

    let idx = activated_ability_index(&runner, merc);
    runner.activate(merc, idx).resolve();

    // The installed prevention shield must scope its recipient to the ACTIVATOR
    // (P1). Pre-fix, `target: Any` yields `damage_target_filter = None`.
    //
    // STORAGE REPOINTED for issue #8485, not weakened. Mercenaries' clause is
    // SOURCE-scoped and untargeted, so `prevent_damage::resolve` now routes it to
    // `state.pending_damage_replacements` through
    // `effects::install_floating_damage_replacement` instead of hosting it on the
    // Mercenaries permanent. CR 113.7a: "Once activated or triggered, an ability
    // exists on the stack independently of its source. Destruction or removal of
    // the source after that time won't affect the ability." Both behavioral
    // assertions below are unchanged and still run through the production
    // replacement pipeline.
    let shields: Vec<&DamageTargetFilter> = runner
        .state()
        .pending_damage_replacements
        .iter()
        .filter_map(|r| r.damage_target_filter.as_ref())
        .collect();
    assert_eq!(
        shields.len(),
        1,
        "exactly one prevention shield with a recipient filter must be installed, got {shields:?}"
    );
    assert_eq!(
        shields[0],
        &DamageTargetFilter::Player {
            player: DamageTargetPlayerScope::Specific(P1),
        },
        "the shield must scope to the activator (P1), not Mercenaries' controller (P0)"
    );
    assert!(
        runner.state().objects[&merc]
            .replacement_definitions
            .as_slice()
            .is_empty(),
        "CR 113.7a: the shield must not ride on the Mercenaries permanent"
    );

    // CR 113.8 + CR 109.5: the install authority latches the ability's CONTROLLER,
    // and for an activated ability that is "the player who activated the ability"
    // (CR 109.5) — here P1, even though P0 controls the Mercenaries permanent. This
    // fixture predates issue #8485 and is not about the latch, which is exactly why
    // it is worth asserting here: it is an INDEPENDENT confirmation, from a
    // pre-existing multi-controller setup, that the pending scan's
    // `source_controller` reading is the activator and not the source permanent's
    // live controller.
    assert_eq!(
        runner.state().pending_damage_replacements[0].source_controller,
        Some(P1),
        "CR 113.8 + CR 109.5: the latched controller is the ACTIVATOR (P1), not the \
         Mercenaries permanent's controller (P0)"
    );
    // CR 113.7a: the host identity travels with the shield on `source_object`, so a
    // host-relative filter (Mercenaries' own "this creature" source reference) can
    // still resolve under the `ObjectId(0)` sentinel host.
    assert_eq!(
        runner.state().pending_damage_replacements[0].source_object,
        Some(merc),
        "the shield carries the Mercenaries permanent as its host anchor"
    );

    // Behavioral proof through the production replacement pipeline. Feed P0's
    // damage FIRST: the activator-scoped shield must NOT match it (this is the
    // assertion that flips under the pre-fix unrestricted shield, which would
    // prevent damage to anyone — and would also consume the one-shot here).
    let mut events = Vec::new();
    let damage = damage_from(&runner, merc, TargetRef::Player(P0), 3);
    let to_controller = replace_event(runner.state_mut(), damage, &mut events);
    assert!(
        matches!(to_controller, ReplacementResult::Execute(_)),
        "Mercenaries' damage to P0 (source controller) must NOT be prevented by an \
         activator(P1)-scoped shield, got {to_controller:?}"
    );

    // The shield DOES prevent Mercenaries' damage to the activator (P1).
    let damage = damage_from(&runner, merc, TargetRef::Player(P1), 2);
    let to_activator = replace_event(runner.state_mut(), damage, &mut events);
    assert!(
        matches!(to_activator, ReplacementResult::Prevented),
        "Mercenaries' damage to P1 (the activator, 'you') must be prevented, got {to_activator:?}"
    );
}

// Verbatim Oracle text (data/mtgjson/AtomicCards.json).
const EXCAVATION: &str =
    "{1}, Sacrifice a land: Draw a card. Any player may activate this ability.";

/// Discriminating guard: when the OPPONENT (P1) activates the controller's
/// (P0's) Excavation, "Draw a card" resolves for the ACTIVATOR (P1, CR
/// 602.2a), not the source's controller (P0). The narrow departure pin keeps
/// `controller`/`original_controller` on the activator, so every
/// `Controller`-relative consumer follows P1; restoring the broad
/// `set_trigger_source_recursive` helper overwrites both from the source's
/// live controller and redirects the draw to P0 (revert-flip).
#[test]
fn any_player_draw_follows_the_activator_not_the_source_controller() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let excav = scenario
        .add_enchantment_from_oracle(P0, "Excavation", EXCAVATION)
        .id();
    let land = scenario.add_basic_land(P1, ManaColor::Green);
    scenario.add_card_to_library_top(P1, "Draw Fodder");
    let mut runner = scenario.build();

    // P1 (the opponent) activates the ability. Give P1 priority on their own
    // turn and fund the {1} cost. Activation is legal for P1 only because
    // "Any player may activate this ability" sets `activator_filter = All`.
    runner.state_mut().active_player = P1;
    runner.state_mut().priority_player = P1;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P1 };
    add_mana(&mut runner, P1, 1);

    let p0_hand_before = runner.state().players[0].hand.len();
    let p1_hand_before = runner.state().players[1].hand.len();

    let idx = activated_ability_index(&runner, excav);
    runner
        .act(GameAction::ActivateAbility {
            source_id: excav,
            ability_index: idx,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("P1 must be able to activate P0's Excavation (any-player gate)");
    for _ in 0..16 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => break,
            WaitingFor::ManaPayment { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("auto mana payment must continue");
            }
            WaitingFor::PayCost { .. } => {
                runner
                    .act(GameAction::SelectCards { cards: vec![land] })
                    .expect("sacrificing P1's land must succeed");
            }
            other => panic!("unexpected prompt while paying: {other:?}"),
        }
    }
    assert_eq!(
        runner.state().stack.len(),
        1,
        "Excavation's ability is on the stack after P1 pays"
    );
    runner.advance_until_stack_empty();
    assert!(
        runner.state().stack.is_empty(),
        "the stack is empty after resolution"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "resolution must complete at Priority, got {}",
        runner.waiting_for_kind()
    );
    assert_eq!(
        runner.state().objects[&land].zone,
        Zone::Graveyard,
        "reach-guard: P1 paid the land sacrifice"
    );
    assert_eq!(
        runner.state().players[1].hand.len(),
        p1_hand_before + 1,
        "the ACTIVATOR (P1) draws the card"
    );
    assert_eq!(
        runner.state().players[0].hand.len(),
        p0_hand_before,
        "the source controller (P0) draws nothing"
    );
}
