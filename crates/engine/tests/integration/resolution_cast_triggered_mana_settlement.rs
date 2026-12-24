//! CR 608.2g + CR 605.4a: a spell cast during a resolution is not an
//! announcement completion for the settlement pass. When its payment pauses on
//! an accepted triggered-mana occurrence's decision, the answering action
//! resumes the payment on the old path: the announcement settlement wrapper
//! that places the announcer's triggers and hands the announcer priority is
//! reserved for casts made from a priority window (CR 117.3c). The terminal
//! Ripple boundary is a separate settlement, proven by the two rows below.
//!
//! Thalia, Guardian of Thraben increases the total cost of Surging Flame's free
//! Ripple cast by {1} (CR 601.2f; CR 118.9d applies that increase to the free
//! cast's alternative cost). The free cast itself is Ripple's CR 702.60a.
//! Paying that tax from a Mountain raises the Synthetic Opponent-May Observer's
//! `OpponentMayChoice`, whose answer is the `engine_payment_choices` arm under
//! test.
//!
//! Both rows are enabled witnesses of the terminal-Ripple boundary this arm
//! now implements (CR 603.3b + CR 608.2g). The `final_cast` marker on
//! `pending_resolution_completion`, cross-checked against the paused external
//! `pending_cast`, proves the resumed cast is the one the batch awaits; the
//! settlement helper then places that cast's observers above both spells and
//! hands the active player priority (CR 117.3b + CR 117.5). The first row
//! proves the active player keeps priority; the second proves the batch is
//! placed before that priority window opens. The resolution-owned exclusion in
//! `casting::priority_announcement_in_flight_recipient`, which the
//! `OpponentMayChoice` call site reads, is discriminated by the two nonactive
//! Ripple rows: without it ordinary announcement settlement returns priority to
//! the non-active caster instead of the active player. The cascade row in
//! `departure_completed_announcement_settlement` exercises the shared
//! exclusion through a different caller (the concession path).
//!
//! The `ChooseManaColor` `ResolvingEffect` arm of `engine.rs` has no row here:
//! a cast payment never reaches it with a `Priority` wait. Automatic payment
//! pre-selects an echo body's type (no prompt), and a manual payment resumes to
//! `ManaPayment`, so that arm's `!resolution_live` guard cannot be discriminated
//! from a cast made during a resolution.
//!
//! No printed card carries an opponent-owned optional mana-added trigger: a
//! census of `data/card-data.json` (regenerated 2026-11-30) finds zero cards whose
//! text lets an opponent add mana when mana is added or a permanent is tapped
//! for mana. The nearest printed optional mana trigger is Snowfall ("Whenever an
//! Island is tapped for mana, its controller may add an additional {U}. ..."),
//! where the Island's controller — not an opponent — elects, so it reaches the
//! optional-effect wrapper, not `handle_opponent_may_choice`. The rows below
//! therefore use a clearly synthetic observer to reach the opponent-may prompt:
//! they pin the engine's handling of the class (a resolution-owned terminal
//! Ripple hit paused on an accepted triggered-mana occurrence), not a printed
//! card.
//!
//! Printed cards use fixture faces verified against MTGJSON `AtomicCards.json`.
//! Mogg Sentry is the printed cast observer; only the opponent-may mana
//! observer is synthetic.

use engine::database::CardDatabase;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{
    AbilityDefinition, AbilityKind, CastingPermission, Effect, ManaProduction, OpponentMayScope,
    QuantityExpr, TargetRef, TriggerConstraint, TriggerDefinition, TriggerLimitSpend,
};
use engine::types::actions::{CastChoice, GameAction};
use engine::types::game_state::{CastPaymentMode, ManaAbilityResume, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::triggers::TriggerMode;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

/// Synthetic: a mana-added observer whose optional body belongs to the
/// opponent (`optional_for`), so its pause is an `OpponentMayChoice`.
fn add_opponent_may_observer(scenario: &mut GameScenario, controller: PlayerId) -> ObjectId {
    let mut body = AbilityDefinition::new(
        AbilityKind::Database,
        Effect::Mana {
            produced: ManaProduction::Colorless {
                count: QuantityExpr::Fixed { value: 1 },
            },
            restrictions: vec![],
            grants: vec![],
            expiry: None,
            target: None,
        },
    )
    .optional();
    body.optional_for = Some(OpponentMayScope::AnyOpponent);
    scenario
        .add_creature(controller, "Synthetic Opponent-May Observer", 0, 0)
        .as_enchantment()
        .with_trigger_definition(
            TriggerDefinition::new(TriggerMode::ManaAdded)
                .execute(body)
                .constraint(TriggerConstraint::OncePerTurn {
                    spent_by: TriggerLimitSpend::Triggering,
                })
                .trigger_zones(vec![Zone::Battlefield]),
        )
        .id()
}

/// The Surging spells target something; satisfy the CR 601.2c target prompt
/// with a player target when the announcement raises one.
fn choose_player_target_if_pending(runner: &mut GameRunner, player: PlayerId) {
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Player(player)),
            })
            .expect("choose the spell's player target");
    }
}

fn ripple_payment_scenario(caster: PlayerId) -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        caster,
        (0..3)
            .map(|_| ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]))
            .collect(),
    );
    scenario
}

/// The original same-seat board, used by the trigger-placement witness.
fn resolution_cast_paused_on_opponent_may(db: &'static CardDatabase) -> GameRunner {
    let mut scenario = ripple_payment_scenario(P0);
    scenario.add_real_card(P1, "Thalia, Guardian of Thraben", Zone::Battlefield, db);
    scenario.add_real_card(P1, "Mogg Sentry", Zone::Battlefield, db);
    scenario.add_basic_land(P0, ManaColor::Red);
    let observer = add_opponent_may_observer(&mut scenario, P0);
    let spell = scenario.add_real_card(P0, "Surging Flame", Zone::Hand, db);
    // The Ripple hit is the only card in P0's library, so the bottom pile is
    // empty and no ordering prompt follows the free cast.
    scenario.add_real_card(P0, "Surging Flame", Zone::Library, db);
    for _ in 0..5 {
        scenario.add_real_card(P1, "Swamp", Zone::Library, db);
    }
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    assert!(
        !runner.state().objects[&observer]
            .trigger_definitions
            .is_empty(),
        "REACH: the synthetic observer carries its mana-added trigger"
    );
    drive_ripple_cast_to_payment(&mut runner, spell, P1);
    runner
}

/// Cast from the pool, pass to Ripple, and take its free cast (CR 702.60a).
/// Thalia's {1} cost increase (CR 601.2f + CR 118.9d) on that free cast must
/// come from the Mountain, which can pause payment.
fn drive_ripple_cast_to_payment(runner: &mut GameRunner, spell: ObjectId, target: PlayerId) {
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast Surging Flame from hand");
    choose_player_target_if_pending(runner, target);
    // CR 117.4: pass in turn to resolve Ripple. On the timing board,
    // Mogg Sentry's trigger resolves before Ripple.
    for _ in 0..8 {
        if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            break;
        }
        runner.act(GameAction::PassPriority).expect("pass priority");
    }
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::RippleRevealChoice { .. }
        ),
        "REACH: the Ripple trigger resolved to its reveal prompt, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::RippleChoice {
            choice: CastChoice::Cast,
        })
        .expect("reveal the top card");
    runner
        .act(GameAction::RippleChoice {
            choice: CastChoice::Cast,
        })
        .expect("cast the revealed Surging Flame during the resolution");
    choose_player_target_if_pending(runner, target);
}

/// Drive the opponent-may answer and return the runner after it.
fn answer_opponent_may(runner: &mut GameRunner) {
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OpponentMayChoice { player, .. } if player == P1
        ),
        "REACH: the decision belongs to the opponent, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("P1 accepts the opponent-may mana body");
}

/// R1's board driven to P0's `OpponentMayChoice` over the mana body. Returns the
/// runner and `(original spell, Ripple hit, Mountain, observer)`.
fn nonactive_ripple_board_at_opponent_may(
    db: &'static CardDatabase,
) -> (GameRunner, ObjectId, ObjectId, ObjectId, ObjectId) {
    let mut scenario = ripple_payment_scenario(P1);
    scenario.add_real_card(P0, "Thalia, Guardian of Thraben", Zone::Battlefield, db);
    let mountain = scenario.add_real_card(P1, "Mountain", Zone::Battlefield, db);
    let observer = add_opponent_may_observer(&mut scenario, P1);
    let spell = scenario.add_real_card(P1, "Surging Flame", Zone::Hand, db);
    let hit = scenario.add_real_card(P1, "Surging Flame", Zone::Library, db);
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes to P1");
    drive_ripple_cast_to_payment(&mut runner, spell, P0);
    (runner, spell, hit, mountain, observer)
}

/// CR 608.2g + CR 117.3b: answering the mana prompt resumes P1's cast during
/// Ripple. Once the resolution completes the active player (P0) receives
/// priority, not the non-active caster. The terminal `final_cast` marker names
/// the Ripple hit this payment is completing, so the settlement wrapper runs
/// for this resolution cast.
#[test]
fn nonactive_ripple_cast_returns_active_priority_after_opponent_may_payment() {
    let db = shared_card_db().expect("printed Surging Flame, Thalia, and Mountain fixtures");
    let (mut runner, spell, hit, mountain, observer) = nonactive_ripple_board_at_opponent_may(db);

    let state = runner.state();
    assert!(
        matches!(
            &state.waiting_for,
            WaitingFor::OpponentMayChoice { player: P0, source_id, .. } if *source_id == observer
        ),
        "REACH: the mana observer asks P0, got {:?}",
        state.waiting_for
    );
    assert_eq!(state.active_player, P0, "REACH: P0 is still active");

    // The outer carrier is crate-private. Read its persisted shape, then decode
    // the public typed resume rather than inferring ownership from the prompt.
    let mut snapshot = serde_json::to_value(state).expect("the authoritative state serializes");
    let root = &mut snapshot["pending_triggered_mana_resume"]["outer_resume"];
    assert_eq!(
        root["type"], "Root",
        "REACH: the mana frame owns this pause"
    );
    let resume: ManaAbilityResume =
        serde_json::from_value(root["data"]["resume"].take()).expect("REACH: typed mana resume");
    assert!(
        matches!(
            resume,
            ManaAbilityResume::FinalizePendingManaPayment { player: P1 }
        ),
        "REACH: the mana frame resumes P1's automatic payment, got {resume:?}"
    );
    let pending = state
        .pending_cast
        .as_deref()
        .expect("REACH: a pending cast");
    assert_eq!(
        pending.object_id, hit,
        "REACH: payment is for the Ripple hit"
    );
    let completion = state
        .pending_resolution_completion
        .as_ref()
        .expect("REACH: terminal Ripple marker");
    assert_eq!(
        completion.final_cast,
        Some(hit),
        "REACH: captured cast id is the Ripple hit"
    );
    assert_eq!(pending.ability.controller, P1, "REACH: P1 is the caster");
    let permission = pending
        .casting_permission_index
        .expect("REACH: the pending cast elected a permission");
    assert!(
        matches!(
            state.objects[&hit].casting_permissions.get(permission.0),
            Some(CastingPermission::ExileWithAltCost {
                granted_to: Some(P1),
                resolution_cleanup: Some(cleanup),
                ..
            }) if cleanup.source_id == spell
        ),
        "REACH: the elected permission still carries the original Flame's Ripple cleanup"
    );
    assert!(
        state.objects[&mountain].tapped,
        "REACH: auto-payment tapped P1's Mountain"
    );
    assert!(
        state.stack.iter().any(|entry| {
            entry.id == spell
                && entry.controller == P1
                && matches!(
                    &entry.kind,
                    StackEntryKind::Spell {
                        ability: Some(_),
                        ..
                    }
                )
        }),
        "REACH: P1's original Flame has already committed"
    );
    assert!(
        state.stack.iter().any(|entry| {
            entry.id == hit
                && entry.controller == P1
                && matches!(&entry.kind, StackEntryKind::Spell { ability: None, .. })
        }),
        "REACH: P1's Ripple hit is on the stack as a pending announcement"
    );

    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("P0 accepts the opponent-may mana body");

    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P0
        ),
        "CR 608.2g + CR 117.3b: the active player keeps priority once the resolution finishes, got {:?}",
        runner.state().waiting_for
    );
    let spells = runner
        .state()
        .stack
        .iter()
        .filter(|entry| matches!(&entry.kind, StackEntryKind::Spell { .. }))
        .count();
    assert_eq!(
        spells,
        2,
        "REACH: the original spell and the free cast are both on the stack: {:?}",
        runner.state().stack
    );

    // The terminal settlement must have PLACED this cast's triggers, not left
    // them queued. The paused occurrence is a stackless triggered mana ability
    // (CR 605.4a), so the only trigger this board owns is the Ripple hit's own
    // cast trigger (CR 702.60a), and P1 is its controller.
    assert!(
        runner.state().deferred_triggers.is_empty(),
        "CR 603.3b: the settlement placed the cast's triggers instead of leaving them queued: {:?}",
        runner.state().deferred_triggers
    );
    assert!(
        runner.state().pending_trigger.is_none(),
        "CR 603.3b: no trigger construction is still in flight"
    );
    assert!(
        runner.state().pending_trigger_order.is_none(),
        "CR 603.3b: no trigger ordering pass is still outstanding"
    );
    assert_eq!(
        triggered_controllers(&runner),
        vec![P1],
        "CR 603.3b: the Ripple hit's own cast trigger is P1's: {:?}",
        runner.state().stack
    );
    assert_eq!(
        runner.state().stack.len(),
        3,
        "two spells plus the hit's cast trigger: {:?}",
        runner.state().stack
    );
    let first_trigger = runner
        .state()
        .stack
        .iter()
        .position(|entry| matches!(&entry.kind, StackEntryKind::TriggeredAbility { .. }))
        .expect("the hit's cast trigger is on the stack");
    assert!(
        runner
            .state()
            .stack
            .iter()
            .skip(first_trigger)
            .all(|entry| matches!(&entry.kind, StackEntryKind::TriggeredAbility { .. })),
        "every trigger sits above both spells: {:?}",
        runner.state().stack
    );
}

/// CR 608.2g + CR 117.3b: declining the opponent-may mana body produces no
/// mana, but the Mountain's R was already added, so the free cast (CR 702.60a)
/// still pays Thalia's {1} cost increase (CR 601.2f + CR 118.9d) and completes.
/// The terminal Ripple settlement then hands the active player priority with
/// both spells on the stack.
#[test]
fn nonactive_ripple_cast_declined_mana_body_returns_active_priority() {
    let db = shared_card_db().expect("printed Surging Flame, Thalia, and Mountain fixtures");
    let (mut runner, spell, hit, _mountain, _observer) = nonactive_ripple_board_at_opponent_may(db);
    runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .expect("P0 declines the opponent-may mana body");

    let state = runner.state();
    assert!(
        state.pending_cast.is_none(),
        "CR 608.2g: the free cast completed with the Mountain's already-added mana"
    );
    for (object_id, role) in [(spell, "original Flame"), (hit, "Ripple hit")] {
        assert!(
            state.stack.iter().any(|entry| entry.id == object_id),
            "CR 608.2g: the {role} is still on the stack: {:?}",
            state.stack
        );
    }
    assert!(
        matches!(
            state.waiting_for,
            WaitingFor::Priority { player } if player == P0
        ),
        "CR 608.2g + CR 117.3b: the active player keeps priority after a declined mana body, got {:?}",
        state.waiting_for
    );

    // "Declined" must not pass vacuously: the Ripple hit's announcement has to
    // be committed (ability Some), exactly as R1 asserts for the original
    // spell, not a reversed cast whose object merely stayed in place.
    assert!(
        state.stack.iter().any(|entry| {
            entry.id == hit
                && entry.controller == P1
                && matches!(
                    &entry.kind,
                    StackEntryKind::Spell {
                        ability: Some(_),
                        ..
                    }
                )
        }),
        "CR 601.2i + CR 608.2g: the declined row still committed the Ripple hit's announcement: {:?}",
        state.stack
    );

    // The terminal settlement must have PLACED the Ripple hit's own cast
    // trigger (CR 702.60a), not left it queued; the declined mana occurrence
    // produces no stack entry of its own.
    assert!(
        state.deferred_triggers.is_empty(),
        "CR 603.3b: the settlement placed the cast's triggers instead of leaving them queued: {:?}",
        state.deferred_triggers
    );
    assert!(
        state.pending_trigger.is_none(),
        "CR 603.3b: no trigger construction is still in flight"
    );
    assert!(
        state.pending_trigger_order.is_none(),
        "CR 603.3b: no trigger ordering pass is still outstanding"
    );
    assert_eq!(
        triggered_controllers(&runner),
        vec![P1],
        "CR 603.3b: the Ripple hit's own cast trigger is P1's: {:?}",
        runner.state().stack
    );
    assert_eq!(
        state.stack.len(),
        3,
        "two spells plus the hit's cast trigger: {:?}",
        state.stack
    );
    let first_trigger = state
        .stack
        .iter()
        .position(|entry| matches!(&entry.kind, StackEntryKind::TriggeredAbility { .. }))
        .expect("the hit's cast trigger is on the stack");
    assert!(
        state
            .stack
            .iter()
            .skip(first_trigger)
            .all(|entry| matches!(&entry.kind, StackEntryKind::TriggeredAbility { .. })),
        "every trigger sits above both spells: {:?}",
        state.stack
    );
}

/// CR 117.5 + CR 603.3b: every ability that triggered since the last priority
/// (the Ripple hit's own cast trigger, then Mogg Sentry's trigger, in APNAP
/// order) is placed on the stack above both spells BEFORE the active player
/// receives priority (CR 117.3b). The exact stack length (two spells plus two
/// triggers) rejects a duplicate collection of the free cast's `SpellCast`.
#[test]
fn resolution_cast_triggers_are_placed_above_the_spells_before_priority() {
    let db = shared_card_db().expect("printed Surging Flame, Thalia, and Mogg Sentry fixtures");
    let mut runner = resolution_cast_paused_on_opponent_may(db);
    answer_opponent_may(&mut runner);

    assert_eq!(
        triggered_controllers(&runner),
        vec![P0, P1],
        "the cast triggers sit above the spells in APNAP order: {:?}",
        runner.state().stack
    );
    assert_eq!(
        runner.state().stack.len(),
        4,
        "two spells plus the two cast triggers, no duplicate collection: {:?}",
        runner.state().stack
    );
    let first_trigger = runner
        .state()
        .stack
        .iter()
        .position(|entry| matches!(&entry.kind, StackEntryKind::TriggeredAbility { .. }))
        .expect("a trigger is on the stack");
    assert!(
        runner
            .state()
            .stack
            .iter()
            .skip(first_trigger)
            .all(|entry| matches!(&entry.kind, StackEntryKind::TriggeredAbility { .. })),
        "every trigger is above both spells: {:?}",
        runner.state().stack
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P0
        ),
        "CR 117.3b: the active player receives priority once the triggers are placed, got {:?}",
        runner.state().waiting_for
    );
}

/// The controllers of the triggered abilities on the stack, bottom to top.
fn triggered_controllers(runner: &GameRunner) -> Vec<PlayerId> {
    runner
        .state()
        .stack
        .iter()
        .filter(|entry| matches!(&entry.kind, StackEntryKind::TriggeredAbility { .. }))
        .map(|entry| entry.controller)
        .collect()
}
