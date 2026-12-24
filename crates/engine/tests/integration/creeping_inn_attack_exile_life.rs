//! CR 607.2a + CR 205.2a + CR 608.2c: Creeping Inn — "Whenever this creature
//! attacks, you may exile a creature card from your graveyard. If you do,
//! each opponent loses X life and you gain X life, where X is the number of
//! creature cards exiled with this creature."
//!
//! Drives the printed attack trigger through production combat twice: the
//! first attack links an earlier creature, the second attack's exile choice
//! links a new one, and both life effects count the narrowed pile — the
//! newly exiled and earlier linked creatures count, an unrelated exiled
//! creature does not. Life is captured around each trigger resolution so
//! combat damage cannot pollute the deltas. REVERT-FAIL: if the attack
//! continuation dropped the same-resolution exile, the second attack's
//! deltas read ±1 instead of ±2; if the count included unrelated exile
//! cards, the unrelated card would inflate both attacks' deltas.

use super::rules::{GameScenario, Phase, P0, P1};
use engine::game::combat::AttackTarget;
use engine::game::scenario::GameRunner;
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaCost;
use engine::types::zones::Zone;

/// Creeping Inn — verbatim Oracle text (Scryfall).
const INN_ORACLE: &str = concat!(
    "Whenever this creature attacks, you may exile a creature card from your graveyard. ",
    "If you do, each opponent loses X life and you gain X life, where X is the number ",
    "of creature cards exiled with this creature.\n",
    "{4}: This creature phases out.",
);

fn setup() -> (GameRunner, ObjectId, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let inn = scenario
        .add_creature(P0, "Creeping Inn", 3, 7)
        .as_artifact_creature()
        .with_subtypes(vec!["Horror", "Construct"])
        .with_mana_cost(ManaCost::NoCost)
        .from_oracle_text(INN_ORACLE)
        .id();
    let first = scenario
        .add_creature_to_graveyard(P0, "Grizzly Bears A", 2, 2)
        .id();
    let second = scenario
        .add_creature_to_graveyard(P0, "Grizzly Bears B", 2, 2)
        .id();
    // Unrelated: a creature card in exile with no link to the Inn. It must
    // never count toward X.
    scenario.add_creature_to_exile(P0, "Unrelated Bears", 2, 2);
    for i in 0..8 {
        scenario.add_card_to_library_top(P0, &format!("P0 Library Card {i}"));
        scenario.add_card_to_library_top(P1, &format!("P1 Library Card {i}"));
    }
    (scenario.build(), inn, first, second)
}

/// Attack with the Inn, accept the exile choice for `card`, and resolve the
/// trigger. Returns the (P1 life delta, P0 life delta) across the trigger
/// resolution alone, captured before combat damage.
fn attack_exiling(runner: &mut GameRunner, inn: ObjectId, card: ObjectId) -> (i32, i32) {
    runner.advance_to_combat();
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { player, .. } if player == P0
        ),
        "expected P0's DeclareAttackers prompt, got {:?}",
        runner.state().waiting_for
    );
    runner
        .declare_attackers(&[(inn, AttackTarget::Player(P1))])
        .expect("declaring the Inn attacking P1");
    let p0_before = runner.state().players[P0.0 as usize].life;
    let p1_before = runner.state().players[P1.0 as usize].life;
    let mut accepted = false;
    for _ in 0..24 {
        // Break only back at a priority window: the resolving trigger leaves
        // the stack while its own choice prompts are pending, so an empty
        // stack alone cannot end the loop.
        if accepted
            && runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            break;
        }
        match &runner.state().waiting_for {
            WaitingFor::OptionalEffectChoice { .. } => {
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept the exile choice");
                accepted = true;
            }
            WaitingFor::EffectZoneChoice { cards, .. } => {
                assert!(
                    cards.contains(&card),
                    "the graveyard choice must offer the intended card, got {cards:?}"
                );
                runner
                    .act(GameAction::SelectCards { cards: vec![card] })
                    .expect("exile the chosen graveyard card");
            }
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("unexpected waiting state: {other:?}"),
        }
    }
    assert!(accepted, "the exile choice must have been offered");
    assert!(
        runner.state().stack.is_empty(),
        "the trigger must resolve, stuck at {:?}",
        runner.state().waiting_for
    );
    let p0_after = runner.state().players[P0.0 as usize].life;
    let p1_after = runner.state().players[P1.0 as usize].life;
    // Finish the combat so the turn cycle can proceed (P1 has no blockers;
    // the unblocked Inn needs no damage assignment). Capture first: combat
    // damage must not pollute the trigger deltas.
    for _ in 0..16 {
        if runner.state().phase == Phase::PostCombatMain {
            break;
        }
        match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::DeclareBlockers { .. } => {
                runner
                    .act(GameAction::DeclareBlockers {
                        assignments: vec![],
                    })
                    .expect("P1 has no blockers");
            }
            other => panic!("unexpected waiting state while finishing combat: {other:?}"),
        }
    }
    assert_eq!(
        runner.state().phase,
        Phase::PostCombatMain,
        "combat must complete, stuck at {:?}",
        runner.state().waiting_for
    );
    (p1_after - p1_before, p0_after - p0_before)
}

/// Both attacks count exactly the linked pile: the first attack's same
/// resolution exile counts (±1, unrelated card excluded), and the second
/// attack counts the earlier link plus its own new exile (±2).
#[test]
fn creeping_inn_attack_counts_linked_pile_for_both_life_effects() {
    let (mut runner, inn, first, second) = setup();

    let (p1_first, p0_first) = attack_exiling(&mut runner, inn, first);
    assert_eq!(
        runner.state().objects[&first].zone,
        Zone::Exile,
        "the first attack must exile its choice"
    );
    assert_eq!(
        (p1_first, p0_first),
        (-1, 1),
        "X must be 1 after the first exile"
    );

    // Finish combat and cross to P0's next turn (P1 controls nothing, so
    // P1's combat auto-resolves with no prompt).
    runner.advance_to_combat();
    assert_eq!(runner.state().active_player, P0);

    let (p1_second, p0_second) = attack_exiling(&mut runner, inn, second);
    assert_eq!(
        runner.state().objects[&second].zone,
        Zone::Exile,
        "the second attack must exile its choice"
    );
    assert_eq!(
        (p1_second, p0_second),
        (-2, 2),
        "X must count the earlier link plus the same-resolution exile, excluding the unrelated card"
    );
}
