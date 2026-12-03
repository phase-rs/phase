//! CR 608.2c + CR 611.2c + CR 509.1b: Distortion Strike — "Target creature
//! gets +1/+0 until end of turn and can't be blocked this turn." The evasion
//! remainder binds the pumped target (affected ParentTarget); parsed
//! subject-less it installs nothing and the creature stays blockable.
//!
//! Drives verbatim Oracle text through the cast pipeline, then proves both
//! halves behaviorally: blocking the bears is rejected while the same wall
//! can block a decoy attacker, and 3 damage lands from the unblocked bears.
//! REVERT-FAIL: with the unbound parse the wall→bears block is accepted, so
//! the rejection assertion fails (and the damage assertion flips with it).

use super::rules::{GameScenario, Phase, P0, P1};
use engine::game::combat::AttackTarget;
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;

/// Distortion Strike — verbatim Oracle text (Scryfall).
const DISTORTION_STRIKE: &str = concat!(
    "Target creature gets +1/+0 until end of turn and can't be blocked this turn.\n",
    "Rebound (If you cast this spell from your hand, exile it as it resolves. ",
    "At the beginning of your next upkeep, you may cast this card from exile ",
    "without paying its mana cost.)",
);

#[test]
fn distortion_strike_pumps_and_makes_unblockable() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    // Decoy attacker: blockable, so the DeclareBlockers prompt opens (with
    // only an unblockable attacker the engine skips declaring entirely).
    let giant = scenario.add_creature(P0, "Hill Giant", 3, 3).id();
    let wall = scenario.add_creature(P1, "Wall of Omens", 0, 4).id();
    let strike = {
        let mut b = scenario.add_spell_to_hand(P0, "Distortion Strike", false);
        b.from_oracle_text_with_keywords(&["Rebound"], DISTORTION_STRIKE);
        b.id()
    };
    let mut runner = scenario.build();

    // Cast targeting the bears; the pump + evasion resolve (CR 608.2c).
    runner.cast(strike).target_object(bears).resolve();
    runner.advance_until_stack_empty();
    assert!(runner.state().stack.is_empty(), "the spell must resolve");

    // Attack with the pumped bears and the decoy giant.
    runner.advance_to_combat();
    runner
        .declare_attackers(&[
            (bears, AttackTarget::Player(P1)),
            (giant, AttackTarget::Player(P1)),
        ])
        .expect("declare attackers");
    for _ in 0..8 {
        match &runner.state().waiting_for {
            WaitingFor::DeclareBlockers { .. } => break,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("unexpected waiting state: {other:?}"),
        }
    }
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareBlockers { .. }
        ),
        "expected DeclareBlockers, got {:?}",
        runner.state().waiting_for
    );

    // The evasion half: blocking the bears is illegal (CR 509.1b).
    let blocked = runner.act(GameAction::DeclareBlockers {
        assignments: vec![(wall, bears)],
    });
    assert!(
        blocked.is_err(),
        "blocking an unblockable attacker must be rejected: {blocked:?}"
    );

    // Reach-guard: the same wall CAN block the decoy giant, so the rejection
    // above proves evasion rather than an inability to block at all.
    runner
        .act(GameAction::DeclareBlockers {
            assignments: vec![(wall, giant)],
        })
        .expect("blocking the decoy giant is legal");

    // The pumped power half lands as 3 combat damage from the unblocked bears
    // (CR 510.1b); the blocked giant deals none to P1.
    let outcome = runner.combat_damage();
    outcome.assert_life_delta(P1, -3);
}
