//! CR 205.1a + CR 105.3: "gets +2/+2, has intimidate, and is a black Zombie"
//! replaces the creature's types and colors along with the other grants.

use engine::game::combat::AttackTarget;
use engine::game::effects::attach::attach_to;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaColor, ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;

const NIM_DEATHMANTLE: &str = "Equipped creature gets +2/+2, has intimidate, and is a black Zombie. (A creature with intimidate can't be blocked except by artifact creatures and/or creatures that share a color with it.)\nWhenever a nontoken creature is put into your graveyard from the battlefield, you may pay {4}. If you do, return that card to the battlefield and attach this Equipment to it.\nEquip {4}";
const WEREWOLF_PACK_LEADER: &str = "Pack tactics — Whenever this creature attacks, if you attacked with creatures with total power 6 or greater this combat, draw a card.\n{3}{G}: Until end of turn, this creature has base power and toughness 5/3, gains trample, and is a Werewolf.";
const DE_EVOLVE: &str = "Enchant creature\nEnchanted creature gets -4/-0, can't block, and is a Salamander. (It loses all other creature types.)\nThreshold — At the beginning of each upkeep, if there are seven or more cards in your graveyard, exile enchanted creature.";
const DEMONIC_EMBRACE: &str = "Enchant creature\nEnchanted creature gets +3/+1, has flying, and is a Demon in addition to its other types.\nYou may cast this card from your graveyard by paying 3 life and discarding a card in addition to paying its other costs.";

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

/// CR 205.1a / CR 205.1b: De-evolve replaces the creature types of the creature
/// it enchants; Demonic Embrace, "in addition to its other types", adds one.
#[test]
fn auras_replace_or_add_creature_types_as_printed() {
    for (name, text, power, subtypes) in [
        ("De-evolve", DE_EVOLVE, -2, vec!["Salamander"]),
        ("Demonic Embrace", DEMONIC_EMBRACE, 5, vec!["Bear", "Demon"]),
    ] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let bear = scenario
            .add_creature(P1, "Grizzly Bears", 2, 2)
            .with_subtypes(vec!["Bear"])
            .id();
        let aura = scenario
            .add_enchantment_to_hand_from_oracle(P0, name, text)
            .with_subtypes(vec!["Aura"])
            .with_mana_cost(ManaCost::zero())
            .from_oracle_text_with_keywords(&["Enchant"], text)
            .id();
        let mut runner = scenario.build();
        runner.state_mut().all_creature_types =
            ["Bear", "Demon", "Salamander"].map(String::from).to_vec();

        runner.cast(aura).target_object(bear).resolve();
        assert_eq!(
            runner.state().objects[&aura].attached_to,
            Some(bear.into()),
            "{name} enchants the creature"
        );
        let enchanted = &runner.state().objects[&bear];
        assert_eq!(enchanted.power(Reader::Outside), Some(power), "{name}");
        assert_eq!(enchanted.card_types.core_types, vec![CoreType::Creature]);
        assert_eq!(enchanted.card_types.subtypes, subtypes, "{name}");
    }
}
