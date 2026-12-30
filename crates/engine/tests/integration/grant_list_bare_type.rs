//! CR 205.1a + CR 105.3: "gets +2/+2, has intimidate, and is a black Zombie"
//! replaces the creature's types and colors along with the other grants.

use engine::game::combat::AttackTarget;
use engine::game::effects::attach::attach_to;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;

const NIM_DEATHMANTLE: &str = "Equipped creature gets +2/+2, has intimidate, and is a black \
Zombie.\nEquip {4}";
const WEREWOLF_PACK_LEADER: &str = "{3}{G}: Until end of turn, this creature has base power and \
toughness 5/3, gains trample, and is a Werewolf.";

/// CR 702.13b: the equipped creature is black, so a creature sharing only its
/// printed color can't block it and a black one can.
#[test]
fn nim_deathmantle_makes_the_creature_a_black_zombie() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let goblin = scenario
        .add_creature(P0, "Goblin Piker", 2, 1)
        .with_subtypes(vec!["Goblin", "Warrior"])
        .with_color(vec![ManaColor::Red])
        .id();
    let mantle = scenario
        .add_artifact_from_oracle(P0, "Nim Deathmantle", NIM_DEATHMANTLE)
        .with_subtypes(vec!["Equipment"])
        .id();
    let red = scenario
        .add_creature(P1, "Hill Giant", 3, 3)
        .with_color(vec![ManaColor::Red])
        .id();
    let black = scenario
        .add_creature(P1, "Scathe Zombies", 2, 2)
        .with_color(vec![ManaColor::Black])
        .id();
    let mut runner = scenario.build();
    runner.state_mut().all_creature_types =
        ["Goblin", "Warrior", "Zombie"].map(String::from).to_vec();
    attach_to(runner.state_mut(), mantle, goblin);
    runner.state_mut().layers_dirty.mark_full();

    runner.advance_to_combat();
    runner
        .declare_attackers(&[(goblin, AttackTarget::Player(P1))])
        .expect("the equipped creature attacks");
    let equipped = &runner.state().objects[&goblin];
    assert_eq!(equipped.power(Reader::Outside), Some(4));
    assert_eq!(equipped.card_types.subtypes, vec!["Zombie".to_string()]);
    assert_eq!(equipped.color, vec![ManaColor::Black]);
    runner.pass_both_players();
    assert!(runner
        .act(GameAction::DeclareBlockers {
            assignments: vec![(red, goblin)],
        })
        .is_err());
    runner
        .act(GameAction::DeclareBlockers {
            assignments: vec![(black, goblin)],
        })
        .expect("a black creature blocks a black creature with intimidate");
}

/// CR 611.2a: the type change ends with the rest of the effect.
#[test]
fn werewolf_pack_leader_is_only_a_werewolf_until_end_of_turn() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let leader = scenario
        .add_creature_from_oracle(P0, "Werewolf Pack Leader", 3, 3, WEREWOLF_PACK_LEADER)
        .with_subtypes(vec!["Human", "Werewolf"])
        .id();
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![]); 4],
    );
    let mut runner = scenario.build();

    runner.state_mut().all_creature_types = ["Human", "Werewolf"].map(String::from).to_vec();

    runner.activate(leader, 0).resolve();
    let animated = &runner.state().objects[&leader];
    assert_eq!(animated.power(Reader::Outside), Some(5));
    assert!(animated.has_keyword(&Keyword::Trample));
    assert_eq!(animated.card_types.subtypes, vec!["Werewolf".to_string()]);

    runner.advance_to_combat();
    runner.declare_attackers(&[]).expect("nobody attacks");
    runner.advance_to_phase(Phase::Upkeep);
    assert_eq!(runner.state().phase, Phase::Upkeep);
    assert_eq!(
        runner.state().objects[&leader].card_types.subtypes,
        vec!["Human".to_string(), "Werewolf".to_string()]
    );
}
