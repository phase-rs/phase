//! Spined Sliver: "Whenever a Sliver becomes blocked, that Sliver gets +1/+1
//! until end of turn for each creature blocking it."
//!
//! Same class as She-Hulk, Wallbreaker (CR 608.2k + CR 509.1g): in an
//! observer BecomesBlocked trigger "it" names the trigger event's subject,
//! so the pump counts the blockers of THAT Sliver — not the source.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::phase::Phase;
use engine::types::ObjectId;

use super::rules::run_combat;

const SPINED_ORACLE: &str =
    "Whenever a Sliver becomes blocked, that Sliver gets +1/+1 until end of turn for each creature blocking it.";

fn power_toughness(runner: &GameRunner, id: ObjectId) -> (Option<i32>, Option<i32>) {
    let object = &runner.state().objects[&id];
    (
        object.power(Reader::Outside),
        object.toughness(Reader::Outside),
    )
}

#[test]
fn blocked_sliver_pumps_for_its_own_blockers() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
        .add_creature_from_oracle(P0, "Spined Sliver", 2, 2, SPINED_ORACLE)
        .with_subtypes(vec!["Sliver"])
        .id();
    let attacker = scenario
        .add_creature(P0, "Attacking Sliver", 2, 2)
        .with_subtypes(vec!["Sliver"])
        .id();
    let blockers: Vec<ObjectId> = (0..2).map(|_| scenario.add_vanilla(P1, 0, 4)).collect();
    let mut runner = scenario.build();

    let assignments: Vec<(ObjectId, ObjectId)> = blockers.iter().map(|b| (*b, attacker)).collect();
    run_combat(&mut runner, vec![attacker], assignments);
    runner.advance_until_stack_empty();

    // Two blockers: +2/+2 on the 2/2 until end of turn.
    assert_eq!(
        power_toughness(&runner, attacker),
        (Some(4), Some(4)),
        "blocked Sliver pumps for its own two blockers"
    );
}
