//! Issue #9701: The Flood of Mars's attack trigger branches on the type of its
//! TARGET (`CR 608.2c`), so targeting a land puts a flood counter on it
//! (`CR 122.1`) and turns it into an Island in addition to its other types
//! (`CR 205.1b`) without making it a copy.
//!
//! The Flood of Mars (verbatim Oracle): "Islandwalk (...)\nWater Always Wins —
//! Whenever this creature attacks, put a flood counter on another target creature
//! or land. If it's a creature, it becomes a copy of this creature. If it's a
//! land, it becomes an Island in addition to its other types."
//!
//! Built from verbatim Oracle text through the live parser, guarding the land
//! branch while the creature branch stays open on #9701.

use engine::game::combat::AttackTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::game_state::{GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaColor;
use engine::types::phase::Phase;

const FLOOD_OF_MARS: &str = "Islandwalk (This creature can't be blocked as long as defending player controls an Island.)\nWater Always Wins — Whenever this creature attacks, put a flood counter on another target creature or land. If it's a creature, it becomes a copy of this creature. If it's a land, it becomes an Island in addition to its other types.";

/// The Flood of Mars attacks; its trigger targets the Plains and the stack is
/// resolved. Returns the runner and the targeted land.
fn flood_attacks_land_and_resolves() -> (GameRunner, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let flood = scenario
        .add_creature_from_oracle(P0, "The Flood of Mars", 3, 3, FLOOD_OF_MARS)
        .with_subtypes(vec!["Alien", "Zombie", "Horror"])
        .id();
    // Both a creature and a land are legal, so the target prompt is required.
    let _bear = scenario.add_creature(P0, "Target Bear", 2, 2).id();
    let plains = scenario.add_basic_land(P0, ManaColor::White);
    let target = plains;
    let mut runner = scenario.build();
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(flood, AttackTarget::Player(P1))])
        .expect("the Flood attacks");

    let mut targeted = false;
    for _ in 0..64 {
        let action = match &runner.state().waiting_for {
            WaitingFor::TriggerTargetSelection { .. } => {
                targeted = true;
                GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(target)),
                }
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() && targeted => break,
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
                order: (0..triggers.len()).collect(),
            },
            other => panic!("unexpected window while resolving the trigger: {other:?}"),
        };
        runner.act(action).expect("the drive's action is legal");
    }
    assert!(
        targeted,
        "reach guard: the attack trigger asked for a target"
    );
    assert!(
        runner.state().stack.is_empty(),
        "the trigger resolved fully"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "trigger resolution completes at Priority, got {:?}",
        runner.state().waiting_for
    );
    (runner, plains)
}

fn flood_counters(state: &GameState, id: ObjectId) -> u32 {
    state.objects[&id]
        .counters
        .get(&CounterType::Generic("flood".to_owned()))
        .copied()
        .unwrap_or(0)
}

#[test]
fn flood_of_mars_makes_a_target_land_an_island_but_not_a_copy() {
    let (runner, plains) = flood_attacks_land_and_resolves();
    let state = runner.state();
    let land = &state.objects[&plains];
    assert_eq!(
        flood_counters(state, plains),
        1,
        "CR 122.1: the flood counter"
    );
    // Positive reach guard: the land branch ran.
    let subtypes = &land.card_types.subtypes;
    assert!(
        subtypes.iter().any(|s| s == "Island"),
        "the land becomes an Island, got {subtypes:?}"
    );
    // CR 205.1b: "in addition to its other types" keeps Land and Plains.
    assert!(
        subtypes.iter().any(|s| s == "Plains"),
        "CR 205.1b: the land keeps its Plains subtype, got {subtypes:?}"
    );
    assert!(land.card_types.core_types.contains(&CoreType::Land));
    // A land is not a creature, so it does not become a copy.
    assert_eq!(land.name, "Plains", "the land does not become a copy");
    assert!(
        !land.card_types.core_types.contains(&CoreType::Creature),
        "the land does not become a creature"
    );
}
