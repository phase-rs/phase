//! Runtime coverage for "of the creature type of your choice" on an object filter
//! (CR 608.2d): the player chooses a creature type while the spell or ability
//! resolves, and the effect applies to the creatures of that type at that moment
//! (CR 611.2c).
//!
//! Karona, False God is covered in `karona_false_god.rs`, because its proof needs
//! two choices on one object.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{ChoiceType, ChosenAttribute};
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

/// Witch's Vengeance {1}{B}{B} Sorcery — verbatim.
const WITCHS_VENGEANCE: &str =
    "Creatures of the creature type of your choice get -3/-3 until end of turn.";

/// Defensive Maneuvers {3}{W} Instant — verbatim.
const DEFENSIVE_MANEUVERS: &str =
    "Creatures of the creature type of your choice get +0/+4 until end of turn.";

/// Tribal Unity {X}{2}{G} Instant — verbatim.
const TRIBAL_UNITY: &str =
    "Creatures of the creature type of your choice get +X/+X until end of turn.";

/// Tribal Forcemage {1}{G} Creature — Elf Wizard 1/1 — verbatim.
const TRIBAL_FORCEMAGE: &str = "Morph {1}{G} (You may cast this card face down as a 2/2 creature \
     for {3}. Turn it face up any time for its morph cost.)\nWhen this creature is turned face \
     up, creatures of the creature type of your choice get +2/+2 and gain trample until end of \
     turn.";

/// Extinction {4}{B} Sorcery — verbatim.
const EXTINCTION: &str = "Destroy all creatures of the creature type of your choice.";

/// Riptide Chronologist {3}{U}{U} Creature — Human Wizard 1/3 — verbatim.
const RIPTIDE_CHRONOLOGIST: &str =
    "{U}, Sacrifice this creature: Untap all creatures of the creature type of your choice.";

/// Bloodline Shaman {1}{G} Creature — Elf Wizard Shaman 1/1 — verbatim.
const BLOODLINE_SHAMAN: &str = "{T}: Choose a creature type. Reveal the top card of your library. \
     If that card is a creature card of the chosen type, put it into your hand. Otherwise, put it \
     into your graveyard.";

/// Fervor {2}{R} Enchantment — verbatim.
const FERVOR: &str = "Creatures you control have haste. (They can attack and {T} as soon as they \
     come under your control.)";

/// Mistform Wall {2}{U} Creature — Illusion Wall 1/4 — verbatim.
const MISTFORM_WALL: &str = "This creature has defender as long as it's a Wall.\n{1}: This \
     creature becomes the creature type of your choice until end of turn.";

fn cost(shards: Vec<ManaCostShard>, generic: u32) -> ManaCost {
    ManaCost::Cost { shards, generic }
}

fn mana(ty: ManaType, count: usize) -> Vec<ManaUnit> {
    vec![ManaUnit::new(ty, ObjectId(0), false, vec![]); count]
}

fn creature(
    scenario: &mut GameScenario,
    player: PlayerId,
    name: &str,
    size: i32,
    subtypes: Vec<&str>,
) -> ObjectId {
    scenario
        .add_creature(player, name, size, size)
        .with_subtypes(subtypes)
        .id()
}

/// A free creature spell, so that a creature can enter the battlefield after the
/// effect under test began.
fn free_creature_in_hand(
    scenario: &mut GameScenario,
    name: &str,
    size: i32,
    subtypes: Vec<&str>,
) -> ObjectId {
    scenario
        .add_creature_to_hand(P0, name, size, size)
        .with_subtypes(subtypes)
        .with_mana_cost(cost(vec![], 0))
        .id()
}

/// `GameScenario` leaves the creature-type list empty; the chooser offers it.
fn build(scenario: GameScenario) -> GameRunner {
    let mut runner = scenario.build();
    runner.state_mut().all_creature_types = ["Elf", "Human", "Goblin", "Illusion", "Wall"]
        .iter()
        .map(|t| t.to_string())
        .collect();
    runner
}

fn pt(runner: &GameRunner, id: ObjectId) -> (Option<i32>, Option<i32>) {
    let obj = &runner.state().objects[&id];
    (obj.power(Reader::Outside), obj.toughness(Reader::Outside))
}

fn has_trample(runner: &GameRunner, id: ObjectId) -> bool {
    runner.state().objects[&id]
        .keywords
        .contains(&Keyword::Trample)
}

fn zone(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

fn tapped(runner: &GameRunner, id: ObjectId) -> bool {
    runner.state().objects[&id].tapped
}

/// Assert that the game waits for `player` to choose a creature type, and offers
/// `creature_type`.
fn assert_creature_type_prompt(runner: &GameRunner, player: PlayerId, creature_type: &str) {
    match &runner.state().waiting_for {
        WaitingFor::NamedChoice {
            player: asked,
            choice_type: ChoiceType::CreatureType { .. },
            options,
            ..
        } => {
            assert_eq!(*asked, player, "the controller makes the choice");
            assert!(
                options.iter().any(|option| option == creature_type),
                "{creature_type} must be offered, got {options:?}"
            );
        }
        other => panic!("{player:?} must be asked for a creature type, got {other:?}"),
    }
}

/// Answer the creature type prompt of `player`. `choose_option` on a cast or an
/// activation would answer for whoever is asked.
fn choose(runner: &mut GameRunner, player: PlayerId, creature_type: &str) {
    assert_creature_type_prompt(runner, player, creature_type);
    runner
        .act(GameAction::ChooseOption {
            choice: creature_type.to_string(),
        })
        .expect("answer the creature type prompt");
    runner.advance_until_stack_empty();
    let active = runner.state().active_player;
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == active),
        "the choice must be asked once, and {active:?} gets priority, got {:?}",
        runner.state().waiting_for
    );
}

/// CR 608.2d + CR 611.2c, and the Witch's Vengeance rulings: the type is chosen on
/// resolution, one type reaches every creature that has it, and the affected set is
/// fixed at that moment.
#[test]
fn witchs_vengeance_shrinks_the_creatures_of_the_chosen_type_on_resolution() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let own_human_knight = creature(
        &mut scenario,
        P0,
        "Own Human Knight",
        5,
        vec!["Human", "Knight"],
    );
    // CR 702.11b: hexproof stops targeting, and this spell has no target.
    let hexproof_human = scenario
        .add_creature(P1, "Hexproof Human", 5, 5)
        .with_subtypes(vec!["Human"])
        .hexproof()
        .id();
    // CR 702.73a: a changeling is every creature type. Woodland Changeling's text.
    let changeling = scenario
        .add_creature(P1, "Woodland Changeling", 5, 5)
        .with_subtypes(vec!["Shapeshifter"])
        .from_oracle_text_with_keywords(
            &["Changeling"],
            "Changeling (This card is every creature type.)",
        )
        .id();
    let elf = creature(&mut scenario, P0, "Elf", 5, vec!["Elf"]);
    let mistform = scenario
        .add_creature_from_oracle(P0, "Mistform Wall", 1, 4, MISTFORM_WALL)
        .with_subtypes(vec!["Illusion", "Wall"])
        .id();
    let late_human = free_creature_in_hand(&mut scenario, "Late Human", 5, vec!["Human"]);
    // Another permanent's own answer must not be read.
    let decoy = scenario.add_creature(P0, "Decoy", 6, 6).id();

    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Witch's Vengeance", false, WITCHS_VENGEANCE)
        .with_mana_cost(cost(vec![ManaCostShard::Black, ManaCostShard::Black], 1))
        .id();
    scenario.with_mana_pool(P0, mana(ManaType::Black, 4));

    let mut runner = build(scenario);
    runner
        .state_mut()
        .objects
        .get_mut(&decoy)
        .unwrap()
        .chosen_attributes
        .push(ChosenAttribute::CreatureType("Elf".to_string()));

    // A target prompt would panic here: no target is declared.
    runner.cast(spell).resolve();
    assert_creature_type_prompt(&runner, P0, "Human");
    for id in [own_human_knight, hexproof_human, changeling, elf] {
        assert_eq!(
            pt(&runner, id),
            (Some(5), Some(5)),
            "nothing changes before the choice is made"
        );
    }

    choose(&mut runner, P0, "Human");
    for id in [own_human_knight, hexproof_human, changeling] {
        assert_eq!(pt(&runner, id), (Some(2), Some(2)), "a Human gets -3/-3");
    }
    assert_eq!(pt(&runner, elf), (Some(5), Some(5)), "an Elf is unchanged");
    assert_eq!(zone(&runner, spell), Zone::Graveyard);

    // CR 611.2c: a Human that enters later is not affected.
    runner.cast(late_human).resolve();
    assert_eq!(zone(&runner, late_human), Zone::Battlefield);
    assert_eq!(pt(&runner, late_human), (Some(5), Some(5)));

    // CR 611.2c: neither is a creature that becomes a Human later.
    runner
        .activate(mistform, 0)
        .choose_option("Human")
        .resolve();
    assert_eq!(
        runner.state().objects[&mistform].card_types.subtypes,
        ["Human"],
        "the later creature must really have become a Human"
    );
    assert_eq!(pt(&runner, mistform), (Some(1), Some(4)));
    assert_eq!(
        pt(&runner, own_human_knight),
        (Some(2), Some(2)),
        "the original set keeps -3/-3"
    );
}

/// CR 608.2d + CR 611.2a: Defensive Maneuvers raises toughness only, for the chosen type on
/// both sides, until end of turn.
#[test]
fn defensive_maneuvers_raises_only_the_toughness_of_the_chosen_type() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1] {
        scenario.with_library_top(player, &["Lib A", "Lib B", "Lib C"]);
    }
    let elf = creature(&mut scenario, P0, "Own Elf", 2, vec!["Elf"]);
    let opposing_elf = creature(&mut scenario, P1, "Opposing Elf", 3, vec!["Elf"]);
    let goblin = creature(&mut scenario, P0, "Goblin", 2, vec!["Goblin"]);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Defensive Maneuvers", true, DEFENSIVE_MANEUVERS)
        .with_mana_cost(cost(vec![ManaCostShard::White], 3))
        .id();
    scenario.with_mana_pool(P0, mana(ManaType::White, 4));

    let mut runner = build(scenario);
    runner.cast(spell).resolve();
    choose(&mut runner, P0, "Elf");
    assert_eq!(pt(&runner, elf), (Some(2), Some(6)));
    assert_eq!(pt(&runner, opposing_elf), (Some(3), Some(7)));
    assert_eq!(pt(&runner, goblin), (Some(2), Some(2)));

    runner.advance_to_combat();
    runner
        .declare_attackers(&[])
        .expect("declare no attackers (CR 508.1)");
    runner.advance_to_upkeep();
    assert_eq!(runner.state().active_player, P1, "the turn must have ended");
    assert_eq!(pt(&runner, elf), (Some(2), Some(2)));
    assert_eq!(pt(&runner, opposing_elf), (Some(3), Some(3)));
}

/// The value of X announced for the spell survives the creature-type choice made
/// while it resolves, and the boost ends at end of turn (CR 611.2a).
#[test]
fn tribal_unity_keeps_x_through_the_choice() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1] {
        scenario.with_library_top(player, &["Lib A", "Lib B", "Lib C"]);
    }

    let elf = creature(&mut scenario, P0, "Elf", 1, vec!["Elf"]);
    let goblin = creature(&mut scenario, P0, "Goblin", 1, vec!["Goblin"]);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Tribal Unity", true, TRIBAL_UNITY)
        .with_mana_cost(cost(vec![ManaCostShard::X, ManaCostShard::Green], 2))
        .id();
    // Exactly {X}{2}{G} with X = 2.
    scenario.with_mana_pool(P0, mana(ManaType::Green, 5));

    let mut runner = build(scenario);
    let outcome = runner.cast(spell).x(2).resolve();
    assert_eq!(outcome.mana_pool_total(P0), 0, "X must be paid for");
    choose(&mut runner, P0, "Elf");
    assert_eq!(pt(&runner, elf), (Some(3), Some(3)), "the Elf gets +2/+2");
    assert_eq!(pt(&runner, goblin), (Some(1), Some(1)));

    runner.advance_to_combat();
    runner
        .declare_attackers(&[])
        .expect("declare no attackers (CR 508.1)");
    runner.advance_to_upkeep();
    assert_eq!(runner.state().active_player, P1, "the turn must have ended");
    assert_eq!(pt(&runner, elf), (Some(1), Some(1)));
}

/// CR 608.2d + CR 611.2c: one choice covers both the boost and the granted keyword,
/// and it is asked when the creature is turned face up, not when it enters.
#[test]
fn tribal_forcemage_pumps_and_grants_trample_when_turned_face_up() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let elf = creature(&mut scenario, P0, "Elf", 2, vec!["Elf"]);
    let goblin = creature(&mut scenario, P0, "Goblin", 2, vec!["Goblin"]);
    let late_elf = free_creature_in_hand(&mut scenario, "Late Elf", 2, vec!["Elf"]);
    let forcemage = scenario
        .add_creature_to_hand_from_oracle(P0, "Tribal Forcemage", 1, 1, TRIBAL_FORCEMAGE)
        .with_subtypes(vec!["Elf", "Wizard"])
        .with_mana_cost(cost(vec![ManaCostShard::Green], 1))
        .id();
    // {3} to cast it face down and {1}{G} to turn it face up.
    scenario.with_mana_pool(P0, mana(ManaType::Green, 5));

    let mut runner = build(scenario);
    let card_id = runner.state().objects[&forcemage].card_id;
    runner
        .act(GameAction::PlayFaceDown {
            object_id: forcemage,
            card_id,
        })
        .expect("cast face down for {3}");
    runner.advance_until_stack_empty();
    assert!(runner.state().objects[&forcemage].face_down);
    assert_eq!(zone(&runner, forcemage), Zone::Battlefield);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "entering face down must ask nothing, got {:?}",
        runner.state().waiting_for
    );

    runner
        .act(GameAction::TurnFaceUp {
            object_id: forcemage,
            x: Some(0),
        })
        .expect("turn face up for {1}{G}");
    runner.advance_until_stack_empty();
    assert_creature_type_prompt(&runner, P0, "Elf");
    assert_eq!(pt(&runner, elf), (Some(2), Some(2)));

    choose(&mut runner, P0, "Elf");
    assert_eq!(pt(&runner, elf), (Some(4), Some(4)));
    assert!(has_trample(&runner, elf));
    assert_eq!(
        pt(&runner, forcemage),
        (Some(3), Some(3)),
        "Tribal Forcemage is an Elf too"
    );
    assert!(has_trample(&runner, forcemage));
    assert_eq!(pt(&runner, goblin), (Some(2), Some(2)));
    assert!(!has_trample(&runner, goblin));

    runner.cast(late_elf).resolve();
    assert_eq!(zone(&runner, late_elf), Zone::Battlefield);
    assert_eq!(pt(&runner, late_elf), (Some(2), Some(2)));
    assert!(!has_trample(&runner, late_elf));
}

/// CR 608.2d: a mass destruction reads the type chosen while it resolves.
#[test]
fn extinction_destroys_only_the_chosen_type_on_both_sides() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let own_elf = creature(&mut scenario, P0, "Own Elf", 2, vec!["Elf"]);
    let opposing_elf = creature(&mut scenario, P1, "Opposing Elf", 2, vec!["Elf"]);
    let opposing_goblin = creature(&mut scenario, P1, "Opposing Goblin", 2, vec!["Goblin"]);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Extinction", false, EXTINCTION)
        .with_mana_cost(cost(vec![ManaCostShard::Black], 4))
        .id();
    scenario.with_mana_pool(P0, mana(ManaType::Black, 5));

    let mut runner = build(scenario);
    runner.cast(spell).resolve();
    choose(&mut runner, P0, "Elf");

    assert_eq!(zone(&runner, own_elf), Zone::Graveyard);
    assert_eq!(zone(&runner, opposing_elf), Zone::Graveyard);
    assert_eq!(zone(&runner, opposing_goblin), Zone::Battlefield);
}

/// CR 308.2 + CR 608.2d: kindred cards have creature types too, but Extinction
/// destroys only creatures. Bitterblossom is a Faerie, and its Faerie Rogue token is a
/// Faerie creature.
#[test]
fn extinction_leaves_a_kindred_enchantment_of_the_chosen_type() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bitterblossom = scenario.add_real_card(
        P1,
        "Bitterblossom",
        Zone::Battlefield,
        shared_card_db().expect("the committed card fixture"),
    );
    let spell = scenario
        .add_spell_to_hand_from_oracle(P1, "Extinction", false, EXTINCTION)
        .with_mana_cost(cost(vec![ManaCostShard::Black], 4))
        .id();
    for _ in 0..5 {
        scenario.add_basic_land(P1, ManaColor::Black);
    }
    scenario.with_library_top(P1, &["Library Card"]);

    let mut runner = build(scenario);
    runner
        .state_mut()
        .all_creature_types
        .push("Faerie".to_string());
    runner.advance_to_phase(Phase::Upkeep);
    runner.advance_until_stack_empty();
    let faeries = |runner: &GameRunner| -> Vec<ObjectId> {
        let state = runner.state();
        let is_faerie = |id: &ObjectId| {
            let types = &state.objects[id].card_types;
            types.subtypes.iter().any(|subtype| subtype == "Faerie")
        };
        state
            .battlefield
            .iter()
            .copied()
            .filter(is_faerie)
            .collect()
    };
    let before = faeries(&runner);
    assert_eq!(before.len(), 2, "Bitterblossom and its token are Faeries");
    assert!(before.contains(&bitterblossom));

    // `advance_to_phase` would hold the upkeep trigger a second time.
    for _ in 0..4 {
        if runner.state().phase != Phase::PreCombatMain {
            runner.pass_both_players();
        }
    }
    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    assert_eq!(runner.state().active_player, P1);
    assert_eq!(faeries(&runner), before, "the upkeep triggered once");
    runner.cast(spell).resolve();
    assert_creature_type_prompt(&runner, P1, "Faerie");
    assert_eq!(faeries(&runner), before, "nothing dies before the choice");

    choose(&mut runner, P1, "Faerie");
    assert_eq!(zone(&runner, spell), Zone::Graveyard, "Extinction resolved");
    assert_eq!(
        faeries(&runner),
        vec![bitterblossom],
        "only the token is a creature"
    );
}

/// CR 113.7a + CR 608.2d: the ability resolves after its source was sacrificed as a
/// cost, and still reads the type chosen while it resolves.
#[test]
fn riptide_chronologist_untaps_the_chosen_type_after_its_sacrifice() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let chronologist = scenario
        .add_creature_from_oracle(P0, "Riptide Chronologist", 1, 3, RIPTIDE_CHRONOLOGIST)
        .with_subtypes(vec!["Human", "Wizard"])
        .id();
    let own_elf = creature(&mut scenario, P0, "Own Elf", 2, vec!["Elf"]);
    let opposing_elf = creature(&mut scenario, P1, "Opposing Elf", 2, vec!["Elf"]);
    let own_goblin = creature(&mut scenario, P0, "Own Goblin", 2, vec!["Goblin"]);
    scenario.with_mana_pool(P0, mana(ManaType::Blue, 1));

    let mut runner = build(scenario);
    for id in [own_elf, opposing_elf, own_goblin] {
        runner.state_mut().objects.get_mut(&id).unwrap().tapped = true;
    }
    runner.activate(chronologist, 0).resolve();
    assert_eq!(
        zone(&runner, chronologist),
        Zone::Graveyard,
        "the source is gone before the choice is made"
    );
    choose(&mut runner, P0, "Elf");

    assert!(!tapped(&runner, own_elf));
    assert!(!tapped(&runner, opposing_elf));
    assert!(tapped(&runner, own_goblin), "a Goblin stays tapped");
}

/// CR 111.7 + CR 113.7a: a token copy sacrificed as the cost no longer exists when its
/// ability resolves. The ability still asks for a type and untaps the original.
#[test]
fn riptide_chronologist_token_untaps_the_chosen_type_after_it_ceased_to_exist() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PostCombatMain);
    let chronologist = scenario
        .add_creature_from_oracle(P0, "Riptide Chronologist", 1, 3, RIPTIDE_CHRONOLOGIST)
        .with_subtypes(vec!["Human", "Wizard"])
        .id();
    let goblin = creature(&mut scenario, P0, "Own Goblin", 2, vec!["Goblin"]);
    let quasiduplicate = scenario.add_real_card(
        P0,
        "Quasiduplicate",
        Zone::Hand,
        shared_card_db().expect("the committed card fixture"),
    );
    scenario.with_mana_pool(P0, mana(ManaType::Blue, 4));

    let mut runner = build(scenario);
    runner
        .state_mut()
        .all_creature_types
        .push("Wizard".to_string());
    for id in [chronologist, goblin] {
        runner.state_mut().objects.get_mut(&id).unwrap().tapped = true;
    }
    runner
        .cast(quasiduplicate)
        .target_object(chronologist)
        .resolve();
    let token = runner
        .state()
        .battlefield
        .iter()
        .copied()
        .find(|id| runner.state().objects[id].is_token)
        .expect("Quasiduplicate makes a token");
    runner.activate(token, 0).resolve();
    assert!(!runner.state().objects.contains_key(&token));
    choose(&mut runner, P0, "Wizard");

    assert!(!tapped(&runner, chronologist), "the original is a Wizard");
    assert!(tapped(&runner, goblin), "a Goblin stays tapped");
}

/// CR 607.2d: Species Specialist's trigger reads the type chosen as it entered. A type chosen
/// for an ability it was granted later is not that linked choice, and neither is the one
/// Extinction asks for.
#[test]
fn species_specialist_keeps_its_entry_choice_beside_a_granted_one() {
    let db = shared_card_db().expect("the committed card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Lib A", "Lib B", "Lib C", "Lib D"]);
    let specialist = scenario.add_real_card(P0, "Species Specialist", Zone::Hand, db);
    let cauldron = scenario.add_real_card(P0, "Agatha's Soul Cauldron", Zone::Battlefield, db);
    scenario.add_enchantment_from_oracle(P0, "Fervor", FERVOR);
    let shaman = scenario
        .add_creature_to_graveyard(P0, "Bloodline Shaman", 1, 1)
        .with_subtypes(vec!["Elf", "Wizard", "Shaman"])
        .from_oracle_text(BLOODLINE_SHAMAN)
        .id();
    let elf = creature(&mut scenario, P1, "Elf", 2, vec!["Elf"]);
    let goblin = creature(&mut scenario, P1, "Goblin", 2, vec!["Goblin"]);
    let extinctions = [0, 1].map(|_| {
        scenario
            .add_spell_to_hand_from_oracle(P0, "Extinction", false, EXTINCTION)
            .with_mana_cost(cost(vec![ManaCostShard::Black], 4))
            .id()
    });
    scenario.with_mana_pool(P0, mana(ManaType::Black, 4 + 2 * 5));

    let mut runner = build(scenario);
    runner.cast(specialist).choose_option("Elf").resolve();
    assert_eq!(zone(&runner, specialist), Zone::Battlefield);
    runner
        .activate(cauldron, 0)
        .target_objects(&[shaman, specialist])
        .resolve();
    assert_eq!(zone(&runner, shaman), Zone::Exile);
    let granted = runner.state().objects[&specialist].abilities.len();
    assert_eq!(granted, 1, "the Shaman's ability");
    runner
        .activate(specialist, 0)
        .choose_option("Goblin")
        .resolve();
    assert_eq!(
        runner.state().objects[&specialist].chosen_attributes,
        ["Elf", "Goblin"].map(|kind| ChosenAttribute::CreatureType(kind.to_string())),
        "both choices are on the Specialist"
    );

    // One draw is offered for the Elf, and none for the Goblin.
    for (spell, creature_type, dies, draws) in [
        (extinctions[0], "Goblin", goblin, false),
        (extinctions[1], "Elf", elf, true),
    ] {
        runner.cast(spell).commit();
        while zone(&runner, dies) == Zone::Battlefield {
            let action = match runner.state().waiting_for {
                WaitingFor::NamedChoice { player: P0, .. } => GameAction::ChooseOption {
                    choice: creature_type.to_string(),
                },
                WaitingFor::Priority { .. } => GameAction::PassPriority,
                ref other => panic!("unexpected choice: {other:?}"),
            };
            runner.act(action).expect("resolve Extinction");
        }
        assert_eq!(
            runner.state().stack.len(),
            usize::from(draws),
            "{creature_type}"
        );
    }
}
