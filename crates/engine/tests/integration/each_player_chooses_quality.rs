use crate::support::shared_card_db;
use engine::game::filter::{matches_target_filter, FilterContext};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::visibility::filter_state_for_viewer;
use engine::types::ability::{ChoiceType, ChosenAttribute, Effect};
use engine::types::actions::GameAction;
use engine::types::format::FormatConfig;
use engine::types::game_state::{NamedChoicePurpose, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

fn setup(count: u8) -> GameScenario {
    let mut scenario = GameScenario::new_n_player(count, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for seat in 0..count {
        scenario.with_mana_pool(
            PlayerId(seat),
            [
                ManaType::Black,
                ManaType::White,
                ManaType::Colorless,
                ManaType::Blue,
            ]
            .into_iter()
            .flat_map(|kind| (0..8).map(move |_| ManaUnit::new(kind, ObjectId(0), false, vec![])))
            .collect(),
        );
    }
    scenario
}

fn choose(runner: &mut GameRunner, seat: PlayerId, answer: &str) {
    assert!(
        matches!(&runner.state().waiting_for,
        WaitingFor::NamedChoice { player, options, .. }
            if *player == seat && options.iter().any(|option| option == answer)),
        "expected {seat:?} to be offered {answer}, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseOption {
            choice: answer.into(),
        })
        .unwrap();
}

fn zone(runner: &GameRunner, id: ObjectId, expected: Zone) {
    assert_eq!(
        runner.state().objects.get(&id).expect("fixture card").zone,
        expected
    );
}

fn settled(runner: &GameRunner, spell: ObjectId) {
    zone(runner, spell, Zone::Graveyard);
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

// CR 101.4b + CR 105.2 + CR 110.2: evaluate the live object's color and controller
// after collecting all answers in APNAP order.
#[test]
fn selective_obliteration_reads_apnap_answers_and_live_colors_and_controller() {
    let fixture = shared_card_db().unwrap();
    let mut scenario = setup(2);
    let spell = scenario.add_real_card(P1, "Selective Obliteration", Zone::Hand, fixture);
    let quicken = scenario.add_real_card(P1, "Quicken", Zone::Hand, fixture);
    let ray = scenario.add_real_card(P1, "Ray of Command", Zone::Hand, fixture);
    let lace = scenario.add_real_card(P0, "Deathlace", Zone::Hand, fixture);
    let second_lace = scenario.add_real_card(P0, "Deathlace", Zone::Hand, fixture);
    let black = scenario.add_real_card(P0, "Vampire Nighthawk", Zone::Battlefield, fixture);
    let multicolor = scenario.add_real_card(P0, "Putrid Leech", Zone::Battlefield, fixture);
    let artifact = scenario.add_real_card(P0, "Sol Ring", Zone::Battlefield, fixture);
    let ordinary_land = scenario.add_real_card(P0, "Swamp", Zone::Battlefield, fixture);
    let colored_land = scenario.add_real_card(P1, "Forest", Zone::Battlefield, fixture);
    let matching_land = scenario.add_real_card(P0, "Forest", Zone::Battlefield, fixture);
    let opposing_green = scenario.add_real_card(P1, "Llanowar Elves", Zone::Battlefield, fixture);
    let opposing_black =
        scenario.add_real_card(P1, "Vampire Nighthawk", Zone::Battlefield, fixture);
    let stolen = scenario.add_real_card(P0, "Llanowar Elves", Zone::Battlefield, fixture);
    scenario.add_real_card(P1, "Forest", Zone::Library, fixture);
    let mut runner = scenario.build();

    runner
        .cast(lace)
        .target_object(colored_land)
        .resolve()
        .assert_zone(&[lace], Zone::Graveyard);
    assert_eq!(
        runner.state().objects[&colored_land].effective_colors(),
        [ManaColor::Black]
    );
    runner
        .cast(second_lace)
        .target_object(matching_land)
        .resolve()
        .assert_zone(&[second_lace], Zone::Graveyard);
    assert_eq!(
        runner.state().objects[&matching_land].effective_colors(),
        [ManaColor::Black]
    );
    runner.act(GameAction::PassPriority).unwrap();
    runner
        .cast(ray)
        .target_object(stolen)
        .resolve()
        .assert_zone(&[ray], Zone::Graveyard);
    assert_eq!(runner.state().objects[&stolen].controller, P1);
    assert_eq!(runner.state().objects[&stolen].owner, P0);
    runner.act(GameAction::PassPriority).unwrap();
    runner
        .cast(quicken)
        .resolve()
        .assert_zone(&[quicken], Zone::Graveyard);
    runner.act(GameAction::PassPriority).unwrap();
    runner.cast(spell).resolve();

    assert_eq!(runner.state().active_player, P0);
    choose(&mut runner, P0, "Black");
    zone(&runner, multicolor, Zone::Battlefield);
    let view = filter_state_for_viewer(runner.state(), P1);
    assert!(matches!(view.waiting_for,
        WaitingFor::NamedChoice { player: P1, prior_quality_choices, .. }
            if prior_quality_choices == [(P0, "Black".to_string())]));
    choose(&mut runner, P1, "Green");
    settled(&runner, spell);
    for id in [
        black,
        artifact,
        ordinary_land,
        matching_land,
        opposing_green,
        stolen,
    ] {
        zone(&runner, id, Zone::Battlefield);
    }
    for id in [multicolor, colored_land, opposing_black] {
        zone(&runner, id, Zone::Exile);
    }
    assert!(runner.state().players.iter().all(|player| player
        .chosen_attributes
        .iter()
        .all(|answer| !matches!(answer, ChosenAttribute::Color(_)))));
}

#[test]
fn selective_obliteration_without_controller_answer_does_not_match() {
    let fixture = shared_card_db().unwrap();
    let mut scenario = setup(2);
    let spell = scenario.add_real_card(P0, "Selective Obliteration", Zone::Hand, fixture);
    let earlier = scenario.add_real_card(P0, "Selective Obliteration", Zone::Hand, fixture);
    let candidate = scenario.add_real_card(P1, "Vampire Nighthawk", Zone::Battlefield, fixture);
    let mut runner = scenario.build();
    runner.cast(earlier).resolve();
    choose(&mut runner, P0, "Green");
    choose(&mut runner, P1, "Black");
    settled(&runner, earlier);
    zone(&runner, candidate, Zone::Battlefield);

    runner.cast(spell).resolve();
    choose(&mut runner, P0, "Black");
    assert!(matches!(&runner.state().waiting_for,
        WaitingFor::NamedChoice { player: P1, prior_quality_choices, .. }
            if prior_quality_choices == &[(P0, String::from("Black"))]));
    let consumer = fixture
        .get_face_by_name("Selective Obliteration")
        .unwrap()
        .abilities[0]
        .sub_ability
        .as_deref()
        .expect("mass exile follows choice");
    let Effect::ChangeZoneAll { target, .. } = &*consumer.effect else {
        panic!("expected mass exile");
    };
    assert!(!matches_target_filter(
        runner.state(),
        candidate,
        target,
        &FilterContext::from_source_with_controller(spell, P0)
    ));
    choose(&mut runner, P1, "Green");
    settled(&runner, spell);
    zone(&runner, candidate, Zone::Exile);
}

// CR 800.4g: the substitute answers for the departed seat before their own prompt.
#[test]
fn selective_obliteration_resumes_when_pending_seat_concedes() {
    let fixture = shared_card_db().unwrap();
    let mut scenario = setup(3);
    let spell = scenario.add_real_card(P0, "Selective Obliteration", Zone::Hand, fixture);
    let candidate = scenario.add_real_card(P2, "Vampire Nighthawk", Zone::Battlefield, fixture);
    let mut runner = scenario.build();
    runner.cast(spell).resolve();
    choose(&mut runner, P0, "Black");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::NamedChoice { player: P1, .. }
    ));
    runner.act(GameAction::Concede { player_id: P1 }).unwrap();
    // CR 800.4g: an opponent's choice goes to another opponent if possible.
    assert!(matches!(
        &runner.state().waiting_for,
        WaitingFor::NamedChoice {
            player: P0,
            options,
            substituted_quality: Some(_),
            ..
        } if options == &["2"]
    ));
    choose(&mut runner, P0, "2");
    assert!(matches!(
        &runner.state().waiting_for,
        WaitingFor::NamedChoice {
            player: P2,
            persist_player: Some(P1),
            ..
        }
    ));
    choose(&mut runner, P2, "White");
    assert!(matches!(&runner.state().waiting_for,
        WaitingFor::NamedChoice { player: P2, prior_quality_choices, .. }
            if prior_quality_choices == &[(P0, String::from("Black")), (P1, String::from("White"))]));
    choose(&mut runner, P2, "Green");
    settled(&runner, spell);
    zone(&runner, candidate, Zone::Exile);
}

#[test]
fn selective_obliteration_elects_a_substitute_when_a_queued_seat_concedes() {
    let fixture = shared_card_db().unwrap();
    let mut scenario = setup(3);
    let spell = scenario.add_real_card(P0, "Selective Obliteration", Zone::Hand, fixture);
    let green = scenario.add_real_card(P1, "Llanowar Elves", Zone::Battlefield, fixture);
    let white = scenario.add_real_card(P1, "Elite Vanguard", Zone::Battlefield, fixture);
    let mut runner = scenario.build();
    runner.cast(spell).resolve();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::NamedChoice { player: P0, .. }
    ));
    runner.act(GameAction::Concede { player_id: P2 }).unwrap();
    choose(&mut runner, P0, "Black");
    choose(&mut runner, P1, "Green");
    assert!(matches!(
        &runner.state().waiting_for,
        WaitingFor::NamedChoice {
            player: P0,
            options,
            persist_player: Some(P2),
            substituted_quality: Some(_),
            ..
        } if options == &["1"]
    ));
    choose(&mut runner, P0, "1");
    assert!(matches!(
        &runner.state().waiting_for,
        WaitingFor::NamedChoice {
            player: P1,
            persist_player: Some(P2),
            ..
        }
    ));
    choose(&mut runner, P1, "White");
    settled(&runner, spell);
    zone(&runner, green, Zone::Battlefield);
    zone(&runner, white, Zone::Exile);
}

// CR 701.19c + CR 702.73a: the destroy rider bypasses a live shield, and changeling matches either answer.
#[test]
fn harsh_mercy_spares_the_union_and_bypasses_regeneration() {
    let fixture = shared_card_db().unwrap();
    let mut scenario = setup(2);
    let spell = scenario.add_real_card(P0, "Harsh Mercy", Zone::Hand, fixture);
    let elf = scenario.add_real_card(P1, "Llanowar Elves", Zone::Battlefield, fixture);
    let goblin = scenario.add_real_card(P0, "Raging Goblin", Zone::Battlefield, fixture);
    let changeling = scenario.add_real_card(P1, "Universal Automaton", Zone::Battlefield, fixture);
    let skeleton = scenario.add_real_card(P0, "Drudge Skeletons", Zone::Battlefield, fixture);
    let mut runner = scenario.build();
    runner.activate(skeleton, 0).resolve();
    assert!(runner.state().objects[&skeleton]
        .replacement_definitions
        .iter_all()
        .any(|shield| shield.shield_kind.is_shield() && !shield.is_consumed));
    runner.cast(spell).resolve();
    choose(&mut runner, P0, "Elf");
    zone(&runner, skeleton, Zone::Battlefield);
    choose(&mut runner, P1, "Goblin");
    settled(&runner, spell);
    zone(&runner, skeleton, Zone::Graveyard);
    for id in [elf, goblin, changeling] {
        zone(&runner, id, Zone::Battlefield);
    }
}

#[test]
fn harsh_mercy_two_headed_giant_lets_each_team_choose_its_second_seat_first() {
    let fixture = shared_card_db().unwrap();
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::White, ObjectId(0), false, vec![]); 3],
    );
    let spell = scenario.add_real_card(P0, "Harsh Mercy", Zone::Hand, fixture);
    let elf = scenario.add_real_card(P1, "Llanowar Elves", Zone::Battlefield, fixture);
    let goblin = scenario.add_real_card(P0, "Raging Goblin", Zone::Battlefield, fixture);
    let zombie = scenario.add_real_card(P3, "Gravecrawler", Zone::Battlefield, fixture);
    let human = scenario.add_real_card(P2, "Elite Vanguard", Zone::Battlefield, fixture);
    let skeleton = scenario.add_real_card(P2, "Drudge Skeletons", Zone::Battlefield, fixture);
    let mut runner = scenario.build();
    runner.cast(spell).resolve();
    assert_eq!(runner.state().active_player, P0);

    // CR 805.6: each team can choose its second seat before its representative.
    for (team, second, options, first_answer, next_answer) in [
        (P0, P1, ["0", "1"], "Elf", "Goblin"),
        (P2, P3, ["2", "3"], "Zombie", "Human"),
    ] {
        assert!(
            matches!(filter_state_for_viewer(runner.state(), team).waiting_for,
                WaitingFor::NamedChoice {
                    player,
                    options: ref offered,
                    source: None,
                    purpose: Some(NamedChoicePurpose::PerPlayerChoiceOrder),
                    ..
                }
                    if player == team && offered == &options),
            "expected team order for {team:?}, got {:?}",
            runner.state().waiting_for,
        );
        choose(&mut runner, team, options[1]);
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::NamedChoice {
                player,
                choice_type: ChoiceType::CreatureType { .. },
                purpose: None,
                ..
            } if player == second
        ));
        choose(&mut runner, second, first_answer);
        // CR 101.4b: the next teammate sees the answer just given.
        let view = filter_state_for_viewer(runner.state(), team);
        assert!(matches!(view.waiting_for,
            WaitingFor::NamedChoice { player, prior_quality_choices, .. }
                if player == team
                    && prior_quality_choices.contains(&(second, first_answer.to_string()))));
        // CR 608.2c: destruction waits for every answer.
        zone(&runner, skeleton, Zone::Battlefield);
        choose(&mut runner, team, next_answer);
    }

    settled(&runner, spell);
    zone(&runner, skeleton, Zone::Graveyard);
    for id in [elf, goblin, zombie, human] {
        zone(&runner, id, Zone::Battlefield);
    }
}

#[test]
fn harsh_mercy_reissues_team_order_when_the_heroes_representative_concedes() {
    let fixture = shared_card_db().unwrap();
    let mut scenario = GameScenario::new_with_format(FormatConfig::archenemy(), 4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::White, ObjectId(0), false, vec![]); 3],
    );
    let spell = scenario.add_real_card(P0, "Harsh Mercy", Zone::Hand, fixture);
    let elf = scenario.add_real_card(P0, "Llanowar Elves", Zone::Battlefield, fixture);
    let goblin = scenario.add_real_card(P2, "Raging Goblin", Zone::Battlefield, fixture);
    let zombie = scenario.add_real_card(P3, "Gravecrawler", Zone::Battlefield, fixture);
    let human = scenario.add_real_card(P2, "Elite Vanguard", Zone::Battlefield, fixture);
    let skeleton = scenario.add_real_card(P3, "Drudge Skeletons", Zone::Battlefield, fixture);
    let mut runner = scenario.build();
    runner.cast(spell).resolve();
    choose(&mut runner, P0, "Elf");

    // CR 805.6: the living representative orders the team's outstanding choices.
    assert!(matches!(&runner.state().waiting_for,
        WaitingFor::NamedChoice { player: P1, options, persist_player: None, .. }
            if options == &["1", "2", "3"]));
    runner.act(GameAction::Concede { player_id: P1 }).unwrap();
    choose(&mut runner, P2, "1");

    // CR 800.4g: the spell's controller elects another opponent to answer for P1.
    assert!(matches!(&runner.state().waiting_for,
        WaitingFor::NamedChoice { player: P0, options, persist_player: Some(P1), .. }
            if options == &["2", "3"]));
    choose(&mut runner, P0, "2");
    choose(&mut runner, P2, "Human");
    choose(&mut runner, P2, "3");
    choose(&mut runner, P3, "Zombie");

    // CR 608.2c: destruction follows the last choice and honors all answers.
    zone(&runner, skeleton, Zone::Battlefield);
    choose(&mut runner, P2, "Goblin");
    settled(&runner, spell);
    zone(&runner, skeleton, Zone::Graveyard);
    for id in [elf, goblin, zombie, human] {
        zone(&runner, id, Zone::Battlefield);
    }
}

// CR 110.2a: each returning card enters under its owner’s control.
#[test]
fn patriarchs_bidding_returns_types_absent_from_the_selecting_seats_graveyard() {
    let fixture = shared_card_db().unwrap();
    let mut scenario = setup(2);
    let spell = scenario.add_real_card(P0, "Patriarch's Bidding", Zone::Hand, fixture);
    let elf = scenario.add_real_card(P0, "Llanowar Elves", Zone::Graveyard, fixture);
    let zombie = scenario.add_real_card(P1, "Gravecrawler", Zone::Graveyard, fixture);
    let bear = scenario.add_real_card(P1, "Grizzly Bears", Zone::Graveyard, fixture);
    let mut runner = scenario.build();
    runner.cast(spell).resolve();
    choose(&mut runner, P0, "Zombie");
    zone(&runner, zombie, Zone::Graveyard);
    choose(&mut runner, P1, "Elf");
    settled(&runner, spell);
    zone(&runner, elf, Zone::Battlefield);
    zone(&runner, zombie, Zone::Battlefield);
    zone(&runner, bear, Zone::Graveyard);
    assert_eq!(runner.state().objects[&elf].controller, P0);
    assert_eq!(runner.state().objects[&zombie].controller, P1);
}

// CR 608.2f: Containment Priest and the other Human enter simultaneously.
#[test]
fn patriarchs_bidding_returns_duplicate_type_choices_in_one_entry_batch() {
    let fixture = shared_card_db().unwrap();
    for (priest_owner, human_owner) in [(P0, P1), (P1, P0)] {
        let mut scenario = setup(2);
        let spell = scenario.add_real_card(P0, "Patriarch's Bidding", Zone::Hand, fixture);
        let priest =
            scenario.add_real_card(priest_owner, "Containment Priest", Zone::Graveyard, fixture);
        let human = scenario.add_real_card(human_owner, "Elite Vanguard", Zone::Graveyard, fixture);
        let mut runner = scenario.build();
        runner.cast(spell).resolve();
        choose(&mut runner, P0, "Human");
        zone(&runner, priest, Zone::Graveyard);
        choose(&mut runner, P1, "Human");
        settled(&runner, spell);
        zone(&runner, priest, Zone::Battlefield);
        zone(&runner, human, Zone::Battlefield);
    }
}
