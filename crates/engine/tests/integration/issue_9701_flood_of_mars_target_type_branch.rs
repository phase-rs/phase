//! Issue #9701: The Flood of Mars's attack trigger branches on the type of its
//! TARGET (`CR 608.2c`). Targeting a creature puts a flood counter on it
//! (`CR 122.1`) and makes it a copy of The Flood of Mars (`CR 707.2`).
//! Targeting a land puts a flood counter on it and turns it into an Island in
//! addition to its other types (`CR 205.1b`) without making it a copy.
//!
//! The Flood of Mars (verbatim Oracle): "Islandwalk (...)\nWater Always Wins —
//! Whenever this creature attacks, put a flood counter on another target creature
//! or land. If it's a creature, it becomes a copy of this creature. If it's a
//! land, it becomes an Island in addition to its other types."
//!
//! Ruling (2023-10-13): "If the target is both a creature and a land as the
//! triggered ability resolves, it will become a copy of The Flood of Mars.
//! Excepting some very unusual cases, that copy won't be a land, so it won't
//! also become an Island."
//!
//! Built from verbatim Oracle text through the live parser; the other permanents
//! are real printed cards from the integration fixture.

use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::game_state::{GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::ManaColor;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const FLOOD_OF_MARS: &str = "Islandwalk (This creature can't be blocked as long as defending player controls an Island.)\nWater Always Wins — Whenever this creature attacks, put a flood counter on another target creature or land. If it's a creature, it becomes a copy of this creature. If it's a land, it becomes an Island in addition to its other types.";

/// The Flood of Mars attacks; its trigger targets the permanent `setup` returns
/// and the stack is resolved. Returns the runner, the Flood, the target, and the
/// legal targets the trigger's target prompt offered.
fn flood_attacks_and_resolves(
    setup: impl FnOnce(&mut GameScenario) -> ObjectId,
) -> (GameRunner, ObjectId, ObjectId, Vec<TargetRef>) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // The keyword names mirror MTGJSON's `keywords` list, which is how the
    // card-data pipeline recognizes the "Islandwalk (reminder)" line.
    let flood = scenario
        .add_creature(P0, "The Flood of Mars", 3, 3)
        .from_oracle_text_with_keywords(
            &["Islandwalk", "Landwalk", "Water Always Wins"],
            FLOOD_OF_MARS,
        )
        .with_subtypes(vec!["Alien", "Zombie", "Horror"])
        .id();
    let target = setup(&mut scenario);
    let mut runner = scenario.build();
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(flood, AttackTarget::Player(P1))])
        .expect("the Flood attacks");

    let mut targeted = false;
    let mut legal_targets = Vec::new();
    for _ in 0..64 {
        let action = match &runner.state().waiting_for {
            WaitingFor::TriggerTargetSelection { target_slots, .. } => {
                targeted = true;
                legal_targets = target_slots
                    .first()
                    .expect("the trigger declares one target")
                    .legal_targets
                    .clone();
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
    (runner, flood, target, legal_targets)
}

fn real_card(scenario: &mut GameScenario, name: &str) -> ObjectId {
    let db = crate::support::shared_card_db().expect("integration fixture loads");
    scenario.add_real_card(P0, name, Zone::Battlefield, db)
}

fn subtypes(state: &GameState, id: ObjectId) -> &[String] {
    &state.objects[&id].card_types.subtypes
}

fn has_islandwalk(keywords: &[Keyword]) -> bool {
    keywords
        .iter()
        .any(|k| matches!(k, Keyword::Landwalk(s) if s == "Island"))
}

fn has_subtype(state: &GameState, id: ObjectId, subtype: &str) -> bool {
    subtypes(state, id).iter().any(|s| s == subtype)
}

fn flood_counters(state: &GameState, id: ObjectId) -> u32 {
    state.objects[&id]
        .counters(Reader::Outside)
        .get(&CounterType::Generic("flood".to_owned()))
        .copied()
        .unwrap_or(0)
}

#[test]
fn flood_of_mars_makes_a_target_land_an_island_but_not_a_copy() {
    let (runner, _flood, plains, _legal) = flood_attacks_and_resolves(|scenario| {
        // Both a creature and a land are legal, so the target prompt is required.
        scenario.add_creature(P0, "Target Bear", 2, 2).id();
        scenario.add_basic_land(P0, ManaColor::White)
    });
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

#[test]
fn flood_of_mars_turns_a_target_creature_into_a_copy() {
    let mut sol_ring = None;
    let mut plains = None;
    let (runner, flood, bears, legal) = flood_attacks_and_resolves(|scenario| {
        sol_ring = Some(real_card(scenario, "Sol Ring"));
        plains = Some(scenario.add_basic_land(P0, ManaColor::White));
        real_card(scenario, "Grizzly Bears")
    });
    let (sol_ring, plains) = (sol_ring.unwrap(), plains.unwrap());
    // CR 115.1: "another target creature or land" — the creature and the land
    // are legal; the artifact and the source are not.
    assert!(legal.contains(&TargetRef::Object(bears)), "{legal:?}");
    assert!(legal.contains(&TargetRef::Object(plains)), "{legal:?}");
    assert!(!legal.contains(&TargetRef::Object(sol_ring)), "{legal:?}");
    assert!(!legal.contains(&TargetRef::Object(flood)), "{legal:?}");

    let state = runner.state();
    assert_eq!(
        flood_counters(state, bears),
        1,
        "reach guard: CR 122.1 the flood counter"
    );
    // CR 707.2: the target takes The Flood of Mars's copiable values.
    let copy = &state.objects[&bears];
    assert_eq!(copy.name, "The Flood of Mars");
    assert_eq!(copy.power(Reader::Outside), Some(3));
    assert_eq!(copy.toughness(Reader::Outside), Some(3));
    assert_eq!(subtypes(state, bears), ["Alien", "Zombie", "Horror"]);
    assert_eq!(copy.card_types.core_types, [CoreType::Creature]);
    assert!(
        has_islandwalk(&copy.keywords),
        "CR 702.14a: the copy has Islandwalk, got {:?}",
        copy.keywords
    );
    // The recipient is not the source: the Flood itself is unchanged.
    assert!(has_islandwalk(&state.objects[&flood].keywords));
    assert_eq!(flood_counters(state, flood), 0);
    assert_eq!(state.objects[&flood].name, "The Flood of Mars");
}

/// Ruling: a target that is both a creature and a land becomes a copy, and the
/// copy is not a land, so it does not become an Island (CR 707.2 + CR 613.1a
/// before CR 613.1d, then CR 608.2c's written order).
#[test]
fn flood_of_mars_ruling_creature_land_becomes_copy_without_island() {
    let (runner, _flood, arbor, _legal) = flood_attacks_and_resolves(|scenario| {
        scenario.add_basic_land(P0, ManaColor::White);
        real_card(scenario, "Dryad Arbor")
    });
    let state = runner.state();
    let copy = &state.objects[&arbor];
    assert_eq!(flood_counters(state, arbor), 1, "reach guard: the counter");
    assert!(copy.card_types.core_types.contains(&CoreType::Creature));
    assert_eq!(copy.name, "The Flood of Mars");
    assert!(
        !copy.card_types.core_types.contains(&CoreType::Land),
        "the copy is not a land, got {:?}",
        copy.card_types
    );
    for gone in ["Forest", "Dryad", "Island"] {
        assert!(
            !has_subtype(state, arbor, gone),
            "the copy has no {gone} subtype, got {:?}",
            subtypes(state, arbor)
        );
    }
}

/// Ruling's "unusual case": Ashaya, Soul of the Wild makes nontoken creatures
/// Forest lands in addition to their other types (CR 613.1d), which applies
/// after the copy effect (CR 613.1a). The copy is still a land when the land
/// branch is checked, so it also becomes an Island.
#[test]
fn flood_of_mars_ruling_layer4_land_grant_makes_the_copy_an_island_too() {
    let (runner, _flood, bears, _legal) = flood_attacks_and_resolves(|scenario| {
        real_card(scenario, "Ashaya, Soul of the Wild");
        real_card(scenario, "Grizzly Bears")
    });
    let state = runner.state();
    let copy = &state.objects[&bears];
    assert_eq!(flood_counters(state, bears), 1, "reach guard: the counter");
    assert_eq!(copy.name, "The Flood of Mars");
    let core_types = &copy.card_types.core_types;
    assert!(core_types.contains(&CoreType::Creature), "{core_types:?}");
    assert!(core_types.contains(&CoreType::Land), "{core_types:?}");
    for kept in ["Forest", "Island", "Alien"] {
        assert!(
            has_subtype(state, bears, kept),
            "the copy has the {kept} subtype, got {:?}",
            subtypes(state, bears)
        );
    }
}
