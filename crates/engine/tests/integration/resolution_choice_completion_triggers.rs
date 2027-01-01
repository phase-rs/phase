//! CR 603.2 + CR 603.6a: a resolution choice's completion checks every event its continuation
//! produces for ordinary triggers, once each.

use engine::database::card_db::CardDatabase;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::{GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);
const OPPONENTS: [PlayerId; 3] = [P1, P2, P3];

fn db() -> &'static CardDatabase {
    crate::support::shared_card_db().expect("integration card fixture must load")
}

/// Four seats, P0 active in its precombat main phase, twelve Swamps in each library.
fn board() -> GameScenario {
    let mut scenario = GameScenario::new_n_player(4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for seat in [P0, P1, P2, P3] {
        for _ in 0..12 {
            scenario.add_real_card(seat, "Swamp", Zone::Library, db());
        }
    }
    scenario
}

fn pool(scenario: &mut GameScenario, mana: &[ManaType]) {
    scenario.with_mana_pool(
        P0,
        mana.iter()
            .map(|&kind| ManaUnit::new(kind, ObjectId(0), false, vec![]))
            .collect(),
    );
}

fn libraries(state: &GameState, players: &[PlayerId]) -> Vec<usize> {
    players
        .iter()
        .map(|&id| {
            state
                .players
                .iter()
                .find(|p| p.id == id)
                .unwrap()
                .library
                .len()
        })
        .collect()
}

fn tokens_named(state: &GameState, name: &str) -> usize {
    state
        .battlefield
        .iter()
        .filter_map(|id| state.objects.get(id))
        .filter(|object| object.is_token && object.name == name)
        .count()
}

fn sorted_trigger_sources(waiting_for: &WaitingFor) -> Vec<String> {
    let WaitingFor::OrderTriggers { player, triggers } = waiting_for else {
        panic!("an ordering prompt; got {}", waiting_for.variant_name());
    };
    assert_eq!(*player, P0, "P0 orders its triggers");
    let mut names: Vec<String> = triggers.iter().map(|t| t.source_name.clone()).collect();
    names.sort();
    names
}

/// Pass priority and order each trigger batch as offered, until a prompt other than those or
/// priority over an empty stack.
fn advance(runner: &mut GameRunner) {
    for _ in 0..200 {
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return,
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
                order: (0..triggers.len()).collect(),
            },
            _ => return,
        };
        runner
            .act(action)
            .expect("a pass or an ordering is accepted");
    }
    panic!("the board did not reach a prompt or settle");
}

fn assert_settled(state: &GameState) {
    assert!(state.stack.is_empty(), "the stack is empty");
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "settled at priority; got {}",
        state.waiting_for.variant_name()
    );
}

fn effect_zone_choice(state: &GameState) -> (PlayerId, Vec<ObjectId>) {
    let WaitingFor::EffectZoneChoice { player, cards, .. } = &state.waiting_for else {
        panic!(
            "an effect zone choice; got {}",
            state.waiting_for.variant_name()
        );
    };
    (*player, cards.clone())
}

/// Abdel Adrian's exile creates a Soldier in its continuation; Altar of the Brood and Guide of
/// Souls observe that entry beside Animate Dead's leaves trigger.
#[test]
fn abdel_adrians_soldier_entry_is_observed_after_the_exile_answer() {
    let mut scenario = board();
    let abdel = scenario.add_real_card(P0, "Abdel Adrian, Gorion's Ward", Zone::Graveyard, db());
    let animate = scenario.add_real_card(P0, "Animate Dead", Zone::Hand, db());
    scenario.add_real_card(P0, "Altar of the Brood", Zone::Battlefield, db());
    scenario.add_real_card(P0, "Guide of Souls", Zone::Battlefield, db());
    for _ in 0..2 {
        scenario.add_real_card(P0, "Swamp", Zone::Battlefield, db());
    }
    pool(&mut scenario, &[ManaType::Black, ManaType::Black]);
    let mut runner = scenario.build();
    runner.cast(animate).target_objects(&[abdel]).commit();
    advance(&mut runner);

    let (chooser, offered) = effect_zone_choice(runner.state());
    assert_eq!(chooser, P0);
    let returned = runner.state().objects[&animate].card_id;
    let pick: Vec<ObjectId> = offered
        .into_iter()
        .filter(|id| runner.state().objects[id].card_id == returned)
        .collect();
    assert_eq!(pick.len(), 1, "Animate Dead is offered");
    runner
        .act(GameAction::SelectCards { cards: pick })
        .expect("the exile is accepted");
    // CR 603.6a + CR 603.3b: the Soldier's entry triggers both observers, batched with the leaves
    // trigger the exile's own zone change produced.
    assert_eq!(
        sorted_trigger_sources(&runner.state().waiting_for),
        ["Altar of the Brood", "Animate Dead", "Guide of Souls"]
    );

    advance(&mut runner);
    let (chooser, _) = effect_zone_choice(runner.state());
    assert_eq!(chooser, P0);
    runner
        .act(GameAction::SelectCards { cards: vec![] })
        .expect("exiling nothing is accepted");
    advance(&mut runner);

    let state = runner.state();
    assert_settled(state);
    assert_eq!(libraries(state, &OPPONENTS), [7, 7, 7]);
    let p0 = &state.players[0];
    assert_eq!((p0.life, p0.energy), (23, 3));
    assert_eq!(tokens_named(state, "Soldier Token"), 1);
}

/// Control: two Soldiers entering through ordinary resolution are each observed by both cards.
#[test]
fn raise_the_alarm_soldiers_are_observed_through_ordinary_resolution() {
    let mut scenario = board();
    scenario.add_real_card(P0, "Altar of the Brood", Zone::Battlefield, db());
    scenario.add_real_card(P0, "Guide of Souls", Zone::Battlefield, db());
    let alarm = scenario.add_real_card(P0, "Raise the Alarm", Zone::Hand, db());
    pool(&mut scenario, &[ManaType::White, ManaType::White]);
    let mut runner = scenario.build();
    runner.cast(alarm).commit();
    advance(&mut runner);

    let state = runner.state();
    assert_settled(state);
    assert_eq!(tokens_named(state, "Soldier Token"), 2);
    assert_eq!(libraries(state, &OPPONENTS), [10, 10, 10]);
    let p0 = &state.players[0];
    assert_eq!((p0.life, p0.energy), (22, 2));
}

/// Dredge's draw follows its sacrifice; Sheoldred, the Apocalypse observes it.
#[test]
fn dredges_draw_after_the_sacrifice_answer_is_observed() {
    let mut scenario = board();
    scenario.add_real_card(P0, "Sheoldred, the Apocalypse", Zone::Battlefield, db());
    scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
    let swamp = scenario.add_real_card(P0, "Swamp", Zone::Battlefield, db());
    scenario.add_real_card(P0, "Swamp", Zone::Battlefield, db());
    let dredge = scenario.add_real_card(P0, "Dredge", Zone::Hand, db());
    pool(&mut scenario, &[ManaType::Black]);
    let mut runner = scenario.build();
    runner.cast(dredge).commit();
    advance(&mut runner);

    let (chooser, offered) = effect_zone_choice(runner.state());
    assert_eq!(chooser, P0);
    assert!(offered.contains(&swamp), "Dredge offers the Swamp");
    runner
        .act(GameAction::SelectCards { cards: vec![swamp] })
        .expect("the sacrifice is accepted");
    advance(&mut runner);

    let state = runner.state();
    assert_settled(state);
    assert_eq!(state.objects[&swamp].zone, Zone::Graveyard);
    // CR 603.2: the draw triggers "Whenever you draw a card, you gain 2 life."
    assert_eq!(state.players[0].life, 22);
}

fn opponents_with_two_creatures(scenario: &mut GameScenario) {
    for seat in OPPONENTS {
        scenario.add_real_card(seat, "Grizzly Bears", Zone::Battlefield, db());
        scenario.add_real_card(seat, "Hill Giant", Zone::Battlefield, db());
    }
}

/// Answers the current sacrifice prompt, asserting its actor, with the first creature offered.
fn sacrifice_first(runner: &mut GameRunner, actor: PlayerId) {
    let (chooser, offered) = effect_zone_choice(runner.state());
    assert_eq!(chooser, actor, "the sacrifice prompt's actor");
    runner
        .act(GameAction::SelectCards {
            cards: vec![offered[0]],
        })
        .expect("the sacrifice is accepted");
}

/// Syphon Flesh's Zombies enter after every player's sacrifice; Altar of the Brood observes them.
#[test]
fn syphon_flesh_zombies_after_the_last_sacrifice_answer_are_observed() {
    let mut scenario = board();
    scenario.add_real_card(P0, "Altar of the Brood", Zone::Battlefield, db());
    opponents_with_two_creatures(&mut scenario);
    let flesh = scenario.add_real_card(P0, "Syphon Flesh", Zone::Hand, db());
    pool(&mut scenario, &[ManaType::Black; 5]);
    let mut runner = scenario.build();
    runner.cast(flesh).commit();
    advance(&mut runner);

    // CR 101.4: the other players choose in turn order.
    for actor in OPPONENTS {
        sacrifice_first(&mut runner, actor);
    }
    advance(&mut runner);

    let state = runner.state();
    assert_settled(state);
    assert_eq!(tokens_named(state, "Zombie Token"), 3);
    // CR 603.6a + CR 701.17a: three entries, three mills each.
    assert_eq!(libraries(state, &OPPONENTS), [9, 9, 9]);
}

/// The Mimeoplasm enters as a copy after its exile answer; Altar of the Brood observes it.
#[test]
fn the_mimeoplasm_entry_after_its_replacement_exile_is_observed() {
    let mut scenario = board();
    scenario.add_real_card(P0, "Altar of the Brood", Zone::Battlefield, db());
    scenario.add_real_card(P0, "Grizzly Bears", Zone::Graveyard, db());
    scenario.add_real_card(P0, "Hill Giant", Zone::Graveyard, db());
    scenario.add_real_card(P1, "Craw Wurm", Zone::Graveyard, db());
    let mimeoplasm = scenario.add_real_card(P0, "The Mimeoplasm", Zone::Hand, db());
    pool(
        &mut scenario,
        &[
            ManaType::Black,
            ManaType::Green,
            ManaType::Blue,
            ManaType::Black,
            ManaType::Black,
        ],
    );
    let mut runner = scenario.build();
    runner.cast(mimeoplasm).commit();
    advance(&mut runner);

    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice { player, .. } if player == P0
        ),
        "the \"as enters\" replacement is offered; got {}",
        runner.state().waiting_for.variant_name()
    );
    runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .expect("the replacement is accepted");
    let WaitingFor::EffectZoneChoice {
        player,
        cards,
        count,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "the exile choice; got {}",
            runner.state().waiting_for.variant_name()
        );
    };
    assert_eq!((*player, *count), (P0, 2));
    let exiled: Vec<ObjectId> = cards.iter().copied().take(2).collect();
    runner
        .act(GameAction::SelectCards { cards: exiled })
        .expect("the exile is accepted");
    advance(&mut runner);

    let state = runner.state();
    assert_settled(state);
    let entered = &state.objects[&mimeoplasm];
    assert_eq!(entered.zone, Zone::Battlefield);
    // CR 614.1c: it entered as a copy of an exiled card.
    assert_ne!(entered.name, "The Mimeoplasm");
    assert_eq!(libraries(state, &OPPONENTS), [11, 11, 11]);
}

/// Mox Diamond enters after its replacement's discard; Altar of the Brood observes it.
#[test]
fn mox_diamond_entry_after_its_replacement_discard_is_observed() {
    let mut scenario = board();
    scenario.add_real_card(P0, "Altar of the Brood", Zone::Battlefield, db());
    let mox = scenario.add_real_card(P0, "Mox Diamond", Zone::Hand, db());
    scenario.add_real_card(P0, "Swamp", Zone::Hand, db());
    scenario.add_real_card(P0, "Forest", Zone::Hand, db());
    let mut runner = scenario.build();
    runner.cast(mox).commit();
    advance(&mut runner);

    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice { player, .. } if player == P0
        ),
        "the \"instead\" replacement is offered; got {}",
        runner.state().waiting_for.variant_name()
    );
    runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .expect("the replacement is accepted");
    let WaitingFor::DiscardChoice { cards, .. } = &runner.state().waiting_for else {
        panic!(
            "the discard choice; got {}",
            runner.state().waiting_for.variant_name()
        );
    };
    let land = cards[0];
    runner
        .act(GameAction::SelectCards { cards: vec![land] })
        .expect("the discard is accepted");
    advance(&mut runner);

    let state = runner.state();
    assert_settled(state);
    assert_eq!(state.objects[&mox].zone, Zone::Battlefield);
    assert_eq!(state.objects[&land].zone, Zone::Graveyard);
    // CR 614.1a: the discard replaced the entry's alternative, so Mox Diamond entered.
    assert_eq!(libraries(state, &OPPONENTS), [11, 11, 11]);
}

/// A player concedes at its own Syphon Flesh prompt: the loss is observed once, by the departure,
/// and the Zombies created for the two sacrifices made are observed by the completion.
#[test]
fn syphon_flesh_completion_after_a_concession_observes_its_zombies_and_not_the_loss_again() {
    let mut scenario = board();
    scenario.add_real_card(P0, "Altar of the Brood", Zone::Battlefield, db());
    let tyrant = scenario.add_real_card(P0, "Blood Tyrant", Zone::Battlefield, db());
    opponents_with_two_creatures(&mut scenario);
    let flesh = scenario.add_real_card(P0, "Syphon Flesh", Zone::Hand, db());
    pool(&mut scenario, &[ManaType::Black; 5]);
    let mut runner = scenario.build();
    runner.cast(flesh).commit();
    advance(&mut runner);

    sacrifice_first(&mut runner, P1);
    sacrifice_first(&mut runner, P2);
    let (chooser, _) = effect_zone_choice(runner.state());
    assert_eq!(chooser, P3, "P3 is prompted before it concedes");
    // CR 104.3a + CR 800.4a: P3 leaves the game with its creatures and sacrifices nothing.
    runner
        .act(GameAction::Concede { player_id: P3 })
        .expect("a concession is always accepted");
    // CR 603.2c: two Altar triggers for the two Zombies and one Blood Tyrant trigger for the loss.
    assert_eq!(
        sorted_trigger_sources(&runner.state().waiting_for),
        ["Altar of the Brood", "Altar of the Brood", "Blood Tyrant"]
    );
    advance(&mut runner);

    let state = runner.state();
    assert_settled(state);
    assert_eq!(
        state.objects[&tyrant]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1),
        Some(&5)
    );
    assert_eq!(tokens_named(state, "Zombie Token"), 2);
    assert_eq!(libraries(state, &[P1, P2]), [10, 10]);
}

/// Open the Vaults returns Mox Diamond and Arcbound Worker together; Mox Diamond's discard and the
/// Worker's counter, settled inside the replacement's continuation, are each observed once.
#[test]
fn open_the_vaults_staged_entry_observes_the_discard_and_the_counter_once() {
    let mut scenario = board();
    let ascendancy = scenario.add_real_card(P0, "Simic Ascendancy", Zone::Battlefield, db());
    let haven = scenario.add_real_card(P0, "Drake Haven", Zone::Battlefield, db());
    let mox = scenario.add_real_card(P0, "Mox Diamond", Zone::Graveyard, db());
    let worker = scenario.add_real_card(P0, "Arcbound Worker", Zone::Graveyard, db());
    let swamp = scenario.add_real_card(P0, "Swamp", Zone::Hand, db());
    let forest = scenario.add_real_card(P0, "Forest", Zone::Hand, db());
    let vaults = scenario.add_real_card(P0, "Open the Vaults", Zone::Hand, db());
    pool(&mut scenario, &[ManaType::White; 6]);
    let mut runner = scenario.build();
    runner.cast(vaults).commit();
    advance(&mut runner);

    // CR 614.1a: Mox Diamond's "instead" is offered to its controller.
    let WaitingFor::ReplacementChoice {
        player, candidates, ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "the \"instead\" replacement; got {}",
            runner.state().waiting_for.variant_name()
        );
    };
    assert_eq!(*player, P0);
    let offered: Vec<&str> = candidates.iter().map(|c| c.description.as_str()).collect();
    assert_eq!(offered, ["Discard a card", "Decline"]);
    runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .expect("the replacement is accepted");

    let WaitingFor::DiscardChoice { player, cards, .. } = &runner.state().waiting_for else {
        panic!(
            "the discard choice; got {}",
            runner.state().waiting_for.variant_name()
        );
    };
    assert_eq!(*player, P0);
    assert!(
        cards.contains(&swamp) && cards.contains(&forest),
        "both lands are offered"
    );
    runner
        .act(GameAction::SelectCards { cards: vec![swamp] })
        .expect("the discard is accepted");
    // CR 603.2 + CR 603.2c: one discard triggers Drake Haven once; one entry with a Modular counter
    // (CR 702.43a + CR 122.6) triggers Simic Ascendancy once.
    assert_eq!(
        sorted_trigger_sources(&runner.state().waiting_for),
        ["Drake Haven", "Simic Ascendancy"]
    );

    advance(&mut runner);
    let WaitingFor::OptionalEffectChoice {
        player, source_id, ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "Drake Haven's payment; got {}",
            runner.state().waiting_for.variant_name()
        );
    };
    assert_eq!((*player, *source_id), (P0, haven));
    runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .expect("declining the payment is accepted");
    advance(&mut runner);

    let state = runner.state();
    assert_settled(state);
    assert_eq!(state.objects[&mox].zone, Zone::Battlefield);
    assert_eq!(state.objects[&swamp].zone, Zone::Graveyard);
    assert_eq!(
        state.objects[&worker]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1),
        Some(&1)
    );
    assert_eq!(
        state.objects[&ascendancy]
            .counters(Reader::Outside)
            .get(&CounterType::Generic("growth".to_string())),
        Some(&1)
    );
    assert!(!state.objects.values().any(|object| object
        .card_types
        .subtypes
        .iter()
        .any(|s| s == "Drake")));
}
