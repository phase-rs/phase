//! CR 608.2g + CR 605.4a: a spell cast during a resolution is not an
//! announcement completion for the settlement pass. When its payment pauses on
//! an accepted triggered-mana occurrence's decision, the answering action
//! resumes the payment on the old path: the settlement wrapper that places the
//! announcer's triggers and hands the announcer priority is reserved for casts
//! made from a priority window (CR 117.3c).
//!
//! Thalia, Guardian of Thraben taxes Surging Flame's Ripple free cast by {1}
//! (CR 702.60a + CR 118.9d). Paying that tax from a Mountain raises the Synthetic
//! Opponent-May Observer's `OpponentMayChoice`, whose answer is the
//! `engine_payment_choices` arm under test.
//!
//! Both rows here are `#[ignore]` witnesses of pre-existing gaps (CR 117.3b +
//! CR 608.2g; CR 117.5 + CR 603.3b); no enabled row here discriminates the
//! `!resolution_live` exclusion kept at the `OpponentMayChoice` call site. The
//! exclusion is discriminated on the concession path by the cascade row in
//! `departure_completed_announcement_settlement`.
//!
//! The `ChooseManaColor` `ResolvingEffect` arm of `engine.rs` has no row here:
//! a cast payment never reaches it with a `Priority` wait. Automatic payment
//! pre-selects an echo body's type (no prompt), and a manual payment resumes to
//! `ManaPayment`, so that arm's `!resolution_live` guard cannot be discriminated
//! from a cast made during a resolution.
//!
//! Printed cards use fixture faces verified against MTGJSON `AtomicCards.json`.
//! The observers are synthetic and labelled as such.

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

/// Synthetic: a targetless cast observer. Its trigger is the witness for
/// whether the free cast's triggers were placed by the settlement wrapper.
const CAST_OBSERVER_ORACLE: &str = "Whenever an opponent casts a spell, you gain 1 life.";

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

/// The original same-seat board, used only by the ignored timing witness.
fn resolution_cast_paused_on_opponent_may(db: &'static CardDatabase) -> GameRunner {
    let mut scenario = ripple_payment_scenario(P0);
    scenario.add_real_card(P1, "Thalia, Guardian of Thraben", Zone::Battlefield, db);
    scenario.add_enchantment_from_oracle(P1, "Synthetic Cast Observer", CAST_OBSERVER_ORACLE);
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

/// Cast from the pool, pass to Ripple, and take its free cast. Thalia's {1}
/// tax on the second cast must come from the Mountain, which can pause payment.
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
    // CR 117.4: pass in turn to resolve Ripple. On the timing board the
    // cast observer's trigger resolves before Ripple.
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

/// Witness of a pre-existing priority gap: answering the mana prompt resumes
/// P1's cast during Ripple. Once Ripple resolves, P0 should receive priority
/// (CR 608.2g + CR 117.3b), but the engine returns priority to P1 regardless
/// of whether the opponent-may handler filters out resolution-owned casts.
/// This row does not discriminate between those call-site choices.
#[test]
#[ignore = "engine gap: a resolution-owned cast by a non-active player returns Priority to that player instead of the active player (CR 117.3b + CR 608.2g)"]
fn nonactive_ripple_cast_returns_active_priority_after_opponent_may_payment() {
    let db = shared_card_db().expect("printed Surging Flame, Thalia, and Mountain fixtures");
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
}

/// Separate same-seat rules witness, kept ignored because the engine does not
/// meet it: CR 117.5 + CR 603.3b place every ability that triggered since the
/// last priority (the active player's Ripple trigger, then the opponent's cast
/// observer, in APNAP order) on the stack above both spells BEFORE the active
/// player receives priority (CR 117.3b). The engine instead returns `Priority`
/// to P0 with both trigger contexts still queued and places them on the next
/// priority action. Remove the `ignore` when that boundary places them.
#[test]
#[ignore = "engine bug: Priority is returned with the free cast's triggers still queued (CR 117.5 + CR 603.3b)"]
fn resolution_cast_triggers_are_placed_above_the_spells_before_priority() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut runner = resolution_cast_paused_on_opponent_may(db);
    answer_opponent_may(&mut runner);

    assert_eq!(
        triggered_controllers(&runner),
        vec![P0, P1],
        "the cast triggers sit above the spells in APNAP order: {:?}",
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
