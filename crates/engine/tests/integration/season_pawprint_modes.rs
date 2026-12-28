use crate::support::shared_card_db;
use engine::game::keywords::has_keyword;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::ChoiceType;
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

fn gathering(scenario: &mut GameScenario) -> ObjectId {
    let mut pool = vec![ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![]); 2];
    pool.extend(vec![
        ManaUnit::new(
            ManaType::Colorless,
            ObjectId(0),
            false,
            vec![]
        );
        4
    ]);
    scenario.with_mana_pool(P0, pool);
    scenario.add_real_card(
        P0,
        "Season of Gathering",
        Zone::Hand,
        shared_card_db().expect("integration card fixture"),
    )
}

fn answer(runner: &mut GameRunner, choice: &str) {
    runner
        .act(GameAction::ChooseOption {
            choice: choice.to_owned(),
        })
        .unwrap();
}

fn assert_gathering_choice(runner: &GameRunner) {
    let WaitingFor::NamedChoice {
        player,
        options,
        choice_type,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected the mode's card-type prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert_eq!(
        choice_type,
        &ChoiceType::card_type_from(vec![CoreType::Artifact, CoreType::Enchantment])
    );
    assert_eq!(options, &["Artifact", "Enchantment"]);
}

fn assert_resolved(runner: &GameRunner) {
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

#[test]
fn gathering_enchantment_choice_destroys_enchantment_creatures_too() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = gathering(&mut scenario);
    let enchantment = scenario
        .add_enchantment_from_oracle(P1, "Enchantment", "")
        .id();
    let artifact = scenario.add_artifact_from_oracle(P1, "Artifact", "").id();
    let creature = scenario.add_creature(P0, "Creature", 2, 2).id();
    let enchantment_creature = scenario.add_creature(P0, "Enchantment Creature", 2, 2).id();
    let mut runner = scenario.build();
    let object = runner
        .state_mut()
        .objects
        .get_mut(&enchantment_creature)
        .unwrap();
    object.card_types.core_types.push(CoreType::Enchantment);
    object.base_card_types = object.card_types.clone();

    runner.cast(spell).modes(&[1]).resolve();
    assert_gathering_choice(&runner);
    answer(&mut runner, "Enchantment");
    assert_resolved(&runner);
    // CR 205.2b: Objects with more than one card type satisfy the criteria for
    // any effect that applies to any of their card types.
    for id in [enchantment, enchantment_creature] {
        assert_eq!(runner.state().objects[&id].zone, Zone::Graveyard);
    }
    for id in [artifact, creature] {
        assert_eq!(runner.state().objects[&id].zone, Zone::Battlefield);
    }
}

#[test]
fn gathering_repeated_sweep_uses_each_occurrences_answer() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = gathering(&mut scenario);
    let enchantment = scenario
        .add_enchantment_from_oracle(P0, "Enchantment", "")
        .id();
    let artifact = scenario.add_artifact_from_oracle(P1, "Artifact", "").id();
    let both = scenario
        .add_enchantment_from_oracle(P1, "Artifact Enchantment", "")
        .as_artifact()
        .id();
    let land = scenario.add_land(P1, "Land").id();
    let mut runner = scenario.build();

    // CR 700.2i + CR 107.18: Two selections of the two-pawprint mode total four
    // pawprints; the pawprint symbol does not represent a cost.
    runner.cast(spell).modes(&[1, 1]).resolve();
    assert_gathering_choice(&runner);
    answer(&mut runner, "Artifact");

    // CR 608.2c + CR 608.2d: The first destruction finishes before the second choice.
    assert_gathering_choice(&runner);
    for id in [artifact, both] {
        assert_eq!(runner.state().objects[&id].zone, Zone::Graveyard);
    }
    for id in [enchantment, land] {
        assert_eq!(runner.state().objects[&id].zone, Zone::Battlefield);
    }

    answer(&mut runner, "Enchantment");
    assert_resolved(&runner);
    assert_eq!(runner.state().objects[&enchantment].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&land].zone, Zone::Battlefield);
}

#[test]
fn gathering_chooses_shrouded_creature_during_resolution() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PostCombatMain);
    let spell = gathering(&mut scenario);
    let shrouded = scenario
        .add_creature(P0, "Shrouded", 2, 2)
        .with_keyword(Keyword::Shroud)
        .id();
    let other = scenario.add_creature(P0, "Other", 2, 2).id();
    let mut runner = scenario.build();

    // CR 115.10a + CR 601.2c: The cast commits without an announced target.
    let committed = runner.cast(spell).modes(&[0]).commit();
    assert!(matches!(
        committed.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert!(committed
        .state()
        .stack
        .back()
        .unwrap()
        .ability()
        .unwrap()
        .targets
        .is_empty());
    let outcome = committed.resolve();
    let WaitingFor::ChooseFromZoneChoice {
        player,
        cards,
        count,
        ..
    } = outcome.final_waiting_for()
    else {
        panic!(
            "expected a resolution choice, got {:?}",
            outcome.final_waiting_for()
        );
    };
    assert_eq!(*player, P0);
    assert_eq!(*count, 1);
    assert_eq!(cards.len(), 2);
    assert!(cards.contains(&shrouded) && cards.contains(&other));
    runner
        .act(GameAction::SelectCards {
            cards: vec![shrouded],
        })
        .unwrap();
    assert_resolved(&runner);

    let creature = &runner.state().objects[&shrouded];
    assert_eq!(
        creature
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1),
        Some(&1)
    );
    assert!(has_keyword(creature, &Keyword::Vigilance));
    assert!(has_keyword(creature, &Keyword::Trample));
    assert!(!runner.state().objects[&other]
        .counters(Reader::Outside)
        .contains_key(&CounterType::Plus1Plus1));

    // CR 514.2: The temporary grant expires during cleanup. The counter stays.
    let turn = runner.state().turn_number;
    runner.advance_to_phase(Phase::Upkeep);
    assert!(runner.state().turn_number > turn);
    let creature = &runner.state().objects[&shrouded];
    assert_eq!(
        creature
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1),
        Some(&1)
    );
    assert!(!has_keyword(creature, &Keyword::Vigilance));
    assert!(!has_keyword(creature, &Keyword::Trample));
}

#[test]
fn grave_sifter_still_filters_the_graveyard_by_creature_subtype() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bear = scenario
        .add_creature_to_graveyard(P0, "Grizzly Bears", 2, 2)
        .with_subtypes(vec!["Bear"])
        .id();
    let giant = scenario
        .add_creature_to_graveyard(P0, "Hill Giant", 3, 3)
        .with_subtypes(vec!["Giant"])
        .id();
    let opponent_giant = scenario
        .add_creature_to_graveyard(P1, "Lowland Giant", 3, 3)
        .with_subtypes(vec!["Giant"])
        .id();
    let spell = scenario.add_creature_to_hand_from_oracle(
        P0, "Grave Sifter", 5, 7,
        "When this creature enters, each player chooses a creature type and returns any number of cards of that type from their graveyard to their hand.",
    ).with_mana_cost(ManaCost::zero()).id();
    let mut runner = scenario.build();
    runner.state_mut().all_creature_types = vec!["Bear".to_owned(), "Giant".to_owned()];

    runner.cast(spell).resolve();
    assert!(matches!(&runner.state().waiting_for,
        WaitingFor::NamedChoice { player: P0, choice_type: ChoiceType::CreatureType { .. }, options, .. }
            if options.iter().any(|option| option == "Bear")));
    answer(&mut runner, "Bear");
    assert!(matches!(
        &runner.state().waiting_for,
        WaitingFor::NamedChoice {
            player: P1,
            choice_type: ChoiceType::CreatureType { .. },
            ..
        }
    ));
    answer(&mut runner, "Giant");
    assert!(matches!(&runner.state().waiting_for,
        WaitingFor::ChooseFromZoneChoice { player: P0, cards, .. } if cards.as_slice() == [bear]));
    runner
        .act(GameAction::SelectCards { cards: vec![bear] })
        .unwrap();
    assert_eq!(runner.state().objects[&bear].zone, Zone::Graveyard);
    assert!(matches!(&runner.state().waiting_for,
        WaitingFor::ChooseFromZoneChoice { player: P1, cards, .. } if cards.as_slice() == [opponent_giant]));
    runner
        .act(GameAction::SelectCards {
            cards: vec![opponent_giant],
        })
        .unwrap();
    assert_resolved(&runner);
    assert_eq!(runner.state().objects[&bear].zone, Zone::Hand);
    assert_eq!(runner.state().objects[&giant].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&opponent_giant].zone, Zone::Hand);
}

#[test]
fn turnabout_uses_a_restricted_card_type_choice() {
    for (index, initially_tapped) in [(0, false), (1, true)] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let artifact = scenario.add_artifact_from_oracle(P1, "Artifact", "").id();
        let other_artifact = scenario
            .add_artifact_from_oracle(P0, "Other Artifact", "")
            .id();
        let creature = scenario.add_creature(P1, "Creature", 2, 2).id();
        let spell = scenario.add_spell_to_hand_from_oracle(
            P0, "Turnabout", true,
            "Choose artifact, creature, or land. Tap all untapped permanents of the chosen type target player controls, or untap all tapped permanents of that type that player controls.",
        ).with_mana_cost(ManaCost::zero()).id();
        let mut runner = scenario.build();
        for id in [artifact, other_artifact, creature] {
            runner.state_mut().objects.get_mut(&id).unwrap().tapped = initially_tapped;
        }
        runner.cast(spell).target_player(P1).resolve();

        let WaitingFor::NamedChoice {
            player,
            choice_type,
            options,
            ..
        } = &runner.state().waiting_for
        else {
            panic!(
                "expected Turnabout's card-type choice, got {:?}",
                runner.state().waiting_for
            );
        };
        assert_eq!(*player, P0);
        assert_eq!(
            choice_type,
            &ChoiceType::card_type_from(vec![
                CoreType::Artifact,
                CoreType::Creature,
                CoreType::Land
            ])
        );
        assert_eq!(options, &["Artifact", "Creature", "Land"]);
        answer(&mut runner, "Artifact");
        assert!(matches!(&runner.state().waiting_for,
            WaitingFor::ChooseOneOfBranch { player: P0, branches, .. } if branches.len() == 2));
        for id in [artifact, other_artifact, creature] {
            assert_eq!(runner.state().objects[&id].tapped, initially_tapped);
        }
        runner.act(GameAction::ChooseBranch { index }).unwrap();
        assert_resolved(&runner);
        assert_eq!(runner.state().objects[&artifact].tapped, !initially_tapped);
        assert_eq!(
            runner.state().objects[&other_artifact].tapped,
            initially_tapped
        );
        assert_eq!(runner.state().objects[&creature].tapped, initially_tapped);
    }
}
