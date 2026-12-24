//! She-Hulk, Wallbreaker: "Whenever a Hero you control becomes blocked, put
//! a +1/+1 counter on that Hero for each creature blocking it."
//!
//! CR 608.2k + CR 509.1g: in an observer trigger "it" names the trigger
//! event's subject (the blocked Hero), not the ability's source. The count
//! binds blockers of THAT Hero through the same event narrowing as the
//! sibling "that Hero" target, so the two can never diverge.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::counter::CounterType;
use engine::types::phase::Phase;
use engine::types::ObjectId;

use super::rules::run_combat;

const SHE_HULK_ORACLE: &str = "Trample\nOther Heroes you control have trample.\nWhenever a Hero you control becomes blocked, put a +1/+1 counter on that Hero for each creature blocking it.";

fn counters(runner: &GameRunner, id: ObjectId) -> u32 {
    runner
        .state()
        .objects
        .get(&id)
        .and_then(|o| {
            o.counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied()
        })
        .unwrap_or(0)
}

/// Another Hero blocked by three while She-Hulk stays back: the blocked Hero
/// gets three counters. With the old source-relative count She-Hulk's own
/// (zero) blockers were counted instead.
#[test]
fn blocked_ally_counts_its_own_blockers_not_she_hulks() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let she_hulk = scenario
        .add_creature_from_oracle(P0, "She-Hulk, Wallbreaker", 5, 5, SHE_HULK_ORACLE)
        .id();
    let hero = scenario
        .add_creature(P0, "Blocking Hero", 2, 2)
        .with_subtypes(vec!["Hero"])
        .id();
    let blockers: Vec<ObjectId> = (0..3).map(|_| scenario.add_vanilla(P1, 0, 4)).collect();
    let mut runner = scenario.build();

    let assignments: Vec<(ObjectId, ObjectId)> = blockers.iter().map(|b| (*b, hero)).collect();
    run_combat(&mut runner, vec![hero], assignments);
    runner.advance_until_stack_empty();

    assert_eq!(
        counters(&runner, hero),
        3,
        "three blockers put three counters on the blocked Hero"
    );
    assert_eq!(counters(&runner, she_hulk), 0, "She-Hulk was never blocked");
}

/// Mirror guard: when She-Hulk herself is blocked by two, source and event
/// subject coincide and she gets two counters (the previously-correct path).
#[test]
fn blocked_she_hulk_counts_her_own_blockers() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let she_hulk = scenario
        .add_creature_from_oracle(P0, "She-Hulk, Wallbreaker", 5, 5, SHE_HULK_ORACLE)
        .with_subtypes(vec!["Gamma", "Hero"])
        .id();
    let blockers: Vec<ObjectId> = (0..2).map(|_| scenario.add_vanilla(P1, 0, 4)).collect();
    let mut runner = scenario.build();

    let assignments: Vec<(ObjectId, ObjectId)> = blockers.iter().map(|b| (*b, she_hulk)).collect();
    run_combat(&mut runner, vec![she_hulk], assignments);
    runner.advance_until_stack_empty();

    assert_eq!(
        counters(&runner, she_hulk),
        2,
        "two blockers put two counters on She-Hulk"
    );
}
