use crate::support::shared_card_db;
use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use engine::types::GameAction;

fn assert_priority_with_empty_stack(runner: &GameRunner) {
    assert!(runner.state().stack.is_empty());
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "expected priority, got {:?}",
        runner.state().waiting_for
    );
}

fn tap_basic_lands(runner: &mut GameRunner, lands: &[ObjectId]) {
    for land in lands {
        let (_, _, actions) = engine::ai_support::legal_actions_full(runner.state());
        let action = actions[land]
            .iter()
            .find(|action| matches!(action, GameAction::TapLandForMana { .. }))
            .expect("basic land can produce mana");
        runner.act(action.clone()).expect("tap basic land for mana");
    }
}

fn attack_with_pako(runner: &mut GameRunner, pako: ObjectId) {
    runner.advance_to_combat();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::DeclareAttackers { .. }
    ));
    runner
        .declare_attackers(&[(pako, AttackTarget::Player(P1))])
        .expect("declare Pako as an attacker");
    assert_eq!(runner.state().stack.len(), 1, "Pako's attack trigger");
    runner.advance_until_stack_empty();
    assert_priority_with_empty_stack(runner);
}

fn assert_counter(runner: &GameRunner, id: ObjectId, counter: &CounterType, count: u32) {
    let object = &runner.state().objects[&id];
    assert_eq!(
        object
            .counters(Reader::Outside)
            .get(counter)
            .copied()
            .unwrap_or_default(),
        count,
        "{} ({id:?}) should have {count} {counter:?} counter(s)",
        object.name
    );
}

fn assert_pako_exile(runner: &GameRunner, pako: ObjectId, bolt: ObjectId, bears: ObjectId) {
    assert_eq!(runner.state().exile.len(), 2);
    assert!(runner.state().exile.contains(&bolt));
    assert!(runner.state().exile.contains(&bears));
    assert_counter(runner, pako, &CounterType::Plus1Plus1, 1);
    let fetch = CounterType::Generic("fetch".into());
    for card in [bolt, bears] {
        assert_eq!(runner.state().objects[&card].zone, Zone::Exile);
        assert_counter(runner, card, &fetch, 1);
    }
}

#[test]
fn pako_puts_a_fetch_counter_on_both_players_exiled_cards() {
    let db = shared_card_db().expect("integration fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let pako = scenario.add_real_card(P0, "Pako, Arcane Retriever", Zone::Battlefield, db);
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Library, db);
    let bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Library, db);
    let mut runner = scenario.build();
    assert_eq!(
        runner.state().objects[&bolt].card_types.core_types,
        [CoreType::Instant]
    );
    assert_eq!(
        runner.state().objects[&bears].card_types.core_types,
        [CoreType::Creature]
    );

    attack_with_pako(&mut runner, pako);
    assert_pako_exile(&runner, pako, bolt, bears);
}

#[test]
fn pako_puts_fetch_counters_on_cards_even_when_the_last_library_is_empty() {
    let db = shared_card_db().expect("integration fixture");
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let pako = scenario.add_real_card(P0, "Pako, Arcane Retriever", Zone::Battlefield, db);
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Library, db);
    let bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Library, db);
    let mut runner = scenario.build();
    assert!(runner.state().library_of(PlayerId(2)).is_empty());

    attack_with_pako(&mut runner, pako);
    assert_pako_exile(&runner, pako, bolt, bears);
}

#[test]
fn pako_does_not_reuse_the_first_exile_when_all_libraries_are_empty() {
    let db = shared_card_db().expect("integration fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let pako = scenario.add_real_card(P0, "Pako, Arcane Retriever", Zone::Battlefield, db);
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Library, db);
    let bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Library, db);
    let assault = scenario.add_real_card(P0, "Relentless Assault", Zone::Hand, db);
    let mountains: [_; 4] =
        std::array::from_fn(|_| scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db));
    let mut runner = scenario.build();
    let turn = runner.state().turn_number;

    attack_with_pako(&mut runner, pako);
    assert_pako_exile(&runner, pako, bolt, bears);
    for _ in 0..24 {
        if runner.state().phase == Phase::PostCombatMain {
            break;
        }
        match runner.state().waiting_for {
            WaitingFor::DeclareBlockers { .. } => {
                runner.declare_blockers(&[]).expect("leave Pako unblocked");
            }
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("finish combat");
            }
            ref other => panic!("unexpected combat prompt: {other:?}"),
        }
    }
    assert_eq!(runner.state().phase, Phase::PostCombatMain);
    tap_basic_lands(&mut runner, &mountains);
    runner.cast(assault).resolve();
    assert_priority_with_empty_stack(&runner);
    assert_eq!(runner.state().objects[&assault].zone, Zone::Graveyard);
    assert!(runner.state().library_of(P0).is_empty());
    assert!(runner.state().library_of(P1).is_empty());

    attack_with_pako(&mut runner, pako);
    assert_eq!(runner.state().turn_number, turn);
    assert_pako_exile(&runner, pako, bolt, bears);
    assert_counter(&runner, pako, &CounterType::Generic("fetch".into()), 0);
}

#[test]
fn imbraham_still_puts_a_study_counter_on_its_exiled_card() {
    let db = shared_card_db().expect("integration fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let imbraham = scenario.add_real_card(P0, "Imbraham, Dean of Theory", Zone::Battlefield, db);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Library, db);
    let studied_card = scenario.add_real_card(P0, "Lightning Bolt", Zone::Exile, db);
    scenario.with_counter(studied_card, CounterType::Generic("study".into()), 1);
    let islands: [_; 3] =
        std::array::from_fn(|_| scenario.add_real_card(P0, "Island", Zone::Battlefield, db));
    let mut runner = scenario.build();

    tap_basic_lands(&mut runner, &islands);
    runner
        .activate(imbraham, 0)
        .x(1)
        .decline_optional()
        .resolve();
    assert_priority_with_empty_stack(&runner);
    assert_eq!(runner.state().objects[&bears].zone, Zone::Exile);
    assert_counter(&runner, bears, &CounterType::Generic("study".into()), 1);
}

#[test]
fn evelyn_still_puts_collection_counters_on_each_card_and_lets_its_controller_play_one() {
    let db = shared_card_db().expect("integration fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let evelyn = scenario.add_real_card(P0, "Evelyn, the Covetous", Zone::Hand, db);
    let forest = scenario.add_real_card(P0, "Forest", Zone::Library, db);
    let island = scenario.add_real_card(P1, "Island", Zone::Library, db);
    let swamps: [_; 5] =
        std::array::from_fn(|_| scenario.add_real_card(P0, "Swamp", Zone::Battlefield, db));
    let mut runner = scenario.build();

    tap_basic_lands(&mut runner, &swamps);
    runner.cast(evelyn).resolve();
    assert_priority_with_empty_stack(&runner);
    let collection = CounterType::Generic("collection".into());
    for card in [forest, island] {
        assert_eq!(runner.state().objects[&card].zone, Zone::Exile);
        assert_counter(&runner, card, &collection, 1);
    }

    let card_id = runner.state().objects[&island].card_id;
    runner
        .act(GameAction::PlayLand {
            object_id: island,
            card_id,
        })
        .expect("Evelyn lets its controller play a collection-counter card it exiled");
    let played_land = &runner.state().objects[&island];
    assert_eq!(played_land.zone, Zone::Battlefield);
    assert_eq!(played_land.controller, P0);
    assert!(runner.state().exile_play_permissions_used.contains(&evelyn));
    assert_eq!(runner.state().objects[&forest].zone, Zone::Exile);
}
