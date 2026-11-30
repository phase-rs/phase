//! CR 608.2g + CR 605.4a: a spell cast during a resolution is not an
//! announcement completion for the settlement pass. When its payment pauses on
//! an accepted triggered-mana occurrence's decision, the answering action
//! resumes the payment on the old path: the settlement wrapper that places the
//! announcer's triggers and hands the announcer priority is reserved for casts
//! made from a priority window (CR 117.3c).
//!
//! Witness: P0 casts Surging Flame (Ripple 4) and, once the Ripple trigger
//! resolves, casts the revealed Surging Flame as part of that resolution
//! (CR 702.60a + CR 608.2g). Thalia, Guardian of Thraben taxes the free cast by
//! {1} (CR 118.9d), so its payment taps P0's Mountain. A synthetic `optional_for`
//! mana-added observer then pauses that payment on `OpponentMayChoice`, whose
//! answer is the `engine_payment_choices` arm under test.
//!
//! The `ChooseManaColor` `ResolvingEffect` arm of `engine.rs` has no row here:
//! a cast payment never reaches it with a `Priority` wait. Automatic payment
//! pre-selects an echo body's type (no prompt), and a manual payment resumes to
//! `ManaPayment`, so that arm's `!resolution_live` guard cannot be discriminated
//! from a cast made during a resolution.
//!
//! Oracle text below is verbatim from `data/mtgjson/AtomicCards.json`; the
//! observers are synthetic and labelled as such.

use engine::database::CardDatabase;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{
    AbilityDefinition, AbilityKind, Effect, ManaProduction, OpponentMayScope, QuantityExpr,
    TargetRef, TriggerConstraint, TriggerDefinition, TriggerLimitSpend,
};
use engine::types::actions::{CastChoice, GameAction};
use engine::types::game_state::{CastPaymentMode, StackEntryKind, WaitingFor};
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
fn add_opponent_may_observer(scenario: &mut GameScenario) -> ObjectId {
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
        .add_creature(P0, "Synthetic Opponent-May Observer", 0, 0)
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
fn choose_player_target_if_pending(runner: &mut GameRunner) {
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Player(P1)),
            })
            .expect("choose the spell's player target");
    }
}

/// Drives P0's Surging Flame to the payment of its Ripple free cast. The
/// original cast pays {1}{R} plus Thalia's {1} from the pool; the free cast's
/// Thalia {1} can only come from the Mountain, whose tap raises the observer's
/// pause. Returns the runner positioned at that pause.
fn resolution_cast_paused_on_opponent_may(db: &'static CardDatabase) -> GameRunner {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        P0,
        (0..3)
            .map(|_| ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]))
            .collect(),
    );
    scenario.add_real_card(P1, "Thalia, Guardian of Thraben", Zone::Battlefield, db);
    scenario.add_enchantment_from_oracle(P1, "Synthetic Cast Observer", CAST_OBSERVER_ORACLE);
    scenario.add_basic_land(P0, ManaColor::Red);
    let observer = add_opponent_may_observer(&mut scenario);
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

    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast Surging Flame from hand");
    choose_player_target_if_pending(&mut runner);
    // CR 117.4: both players pass in turn; the cast observer's trigger and then
    // the Ripple trigger resolve before the reveal prompt appears.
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
    choose_player_target_if_pending(&mut runner);
    runner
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

/// F1b (CR 608.2g + CR 608.2d + CR 605.4a + CR 117.3c): the opponent's
/// `OpponentMayChoice` answer resumes a payment owned by a cast made during a
/// resolution. While that resolution is live the free cast's triggers are not
/// placed (CR 608.2g: they wait for the enclosing resolution to end), and the
/// answer is not an announcement completion, so it does not hand priority to
/// an announcer: the active player keeps it (CR 117.3b) with both spells still
/// on the stack.
///
/// Revert check: dropping the arm's `!resolution_live` guard routes the answer
/// through the announcement settlement while the resolution is live, which
/// places the free cast's triggers early, so the pre-answer/stack assertions
/// fail.
///
/// Whether the cast triggers are placed *before* that priority is the rules
/// question the ignored witness below carries; this row asserts only what the
/// engine supports today.
#[test]
fn resolution_cast_paused_on_an_opponent_may_choice_keeps_the_old_path() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut runner = resolution_cast_paused_on_opponent_may(db);
    // CR 608.2g: the resolution is live, so no trigger of the free cast has
    // been placed yet.
    assert_eq!(
        triggered_controllers(&runner),
        Vec::<PlayerId>::new(),
        "no early placement while the resolution is live: {:?}",
        runner.state().stack
    );
    answer_opponent_may(&mut runner);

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

/// Rules witness for the same board, kept ignored because the engine does not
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
