//! CR 705 + CR 608.2c: Sorcerer's Strongbox — "{2}, {T}: Flip a coin. If you
//! win the flip, sacrifice this artifact and draw three cards." BOTH win
//! conjuncts are gated: the draw must happen if and only if the flip is won
//! (previously it escaped the branch and resolved unconditionally).
//!
//! The flip is random, so the test asserts coherence with the observed
//! `CoinFlipped` event rather than pinning an outcome: sacrifice and the
//! three draws track `won` exactly. REVERT-FAIL: with the severed branch
//! the draw resolves on a loss too, breaking the iff.

use super::rules::{GameScenario, Phase, P0};
use engine::game::scenario::GameRunner;
use engine::types::ability::AbilityKind;
use engine::types::events::GameEvent;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::zones::Zone;

/// Sorcerer's Strongbox — verbatim Oracle text (Scryfall).
const STRONGBOX_ORACLE: &str =
    "{2}, {T}: Flip a coin. If you win the flip, sacrifice this artifact and draw three cards.";

fn generic_mana(n: usize) -> Vec<ManaUnit> {
    (0..n)
        .map(|_| ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]))
        .collect()
}

fn activated_index(runner: &GameRunner, source: ObjectId) -> usize {
    runner.state().objects[&source]
        .abilities
        .iter()
        .position(|a| matches!(a.kind, AbilityKind::Activated))
        .expect("the strongbox has one activated ability")
}

#[test]
fn strongbox_win_branch_sacrifices_and_draws_iff_won() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let box_ = scenario
        .add_artifact_from_oracle(P0, "Sorcerer's Strongbox", STRONGBOX_ORACLE)
        .id();
    for i in 0..10 {
        scenario.add_card_to_library_top(P0, &format!("Library Card {i}"));
    }
    scenario.with_mana_pool(P0, generic_mana(2));
    let mut runner = scenario.build();

    let idx = activated_index(&runner, box_);
    let outcome = runner.activate(box_, idx).resolve();
    runner.advance_until_stack_empty();
    assert!(
        runner.state().stack.is_empty(),
        "reach-guard: the activation must resolve"
    );

    let flips: Vec<bool> = outcome
        .events()
        .iter()
        .filter_map(|e| match e {
            GameEvent::CoinFlipped { won, .. } => Some(*won),
            _ => None,
        })
        .collect();
    assert_eq!(
        flips.len(),
        1,
        "reach-guard: exactly one flip must happen, got {flips:?}"
    );
    let won = flips[0];

    // Both conjuncts track the flip outcome exactly.
    assert_eq!(
        runner.state().objects[&box_].zone,
        if won {
            Zone::Graveyard
        } else {
            Zone::Battlefield
        },
        "the sacrifice half is win-gated"
    );
    assert_eq!(
        runner.state().players[P0.0 as usize].hand.len(),
        if won { 3 } else { 0 },
        "the draw half is win-gated"
    );
}
