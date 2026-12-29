//! CR 110.1 + CR 400.7: `GameEvent::CounterAdded` and `CounterRemoved` name the battlefield
//! occurrence whose counters changed. A card that leaves and returns is a new object under the
//! same id, so each number is compared with the object as it was when the counters changed.
//!
//! `DisplayOnly` values always compare equal, so every stamp is read from the event's JSON.

use engine::database::card_db::CardDatabase;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::visibility::{filter_events_for_viewer, filter_state_for_viewer};
use engine::types::ability::AbilityCost;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

#[path = "../fixtures/counter_recipient_board.rs"]
mod counter_recipient_board;

/// One counter event's count and its stamp, if it has one.
type Counted = (u64, Option<u64>);

fn db() -> &'static CardDatabase {
    shared_card_db().expect("the card fixture")
}

fn main_phase() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

fn add_mana(runner: &mut GameRunner, colors: &[ManaType]) {
    for color in colors {
        let unit = ManaUnit::new(*color, ObjectId(0), false, vec![]);
        let _ = runner.state_mut().add_mana_to_pool(P0, unit);
    }
}

fn incarnation(runner: &GameRunner, id: ObjectId) -> u64 {
    runner.state().objects[&id].incarnation
}

/// Every event of type `kind` on `id`, in order.
fn counted(events: &[GameEvent], kind: &str, id: ObjectId) -> Vec<Counted> {
    events
        .iter()
        .map(|event| serde_json::to_value(event).expect("an event serializes"))
        .filter(|event| event["type"] == kind && event["data"]["object_id"] == id.0)
        .map(|event| {
            let data = &event["data"];
            let stamp = data
                .get("battlefield_incarnation")
                .map(|stamp| stamp.as_u64().expect("a present stamp is a number"));
            (data["count"].as_u64().expect("a count"), stamp)
        })
        .collect()
}

fn added(events: &[GameEvent], id: ObjectId) -> Vec<Counted> {
    counted(events, "CounterAdded", id)
}

fn removed(events: &[GameEvent], id: ObjectId) -> Vec<Counted> {
    counted(events, "CounterRemoved", id)
}

/// The incarnation the last battlefield entry of `id` in `events` recorded.
fn entered(events: &[GameEvent], id: ObjectId) -> Option<u64> {
    events.iter().rev().find_map(|event| match event {
        GameEvent::ZoneChanged {
            object_id,
            to: Zone::Battlefield,
            record,
            ..
        } if *object_id == id => record.entered_incarnation,
        _ => None,
    })
}

/// Casts `spell` with exactly `mana` in the pool; every event through its resolution.
fn cast(
    runner: &mut GameRunner,
    spell: ObjectId,
    targets: &[ObjectId],
    mana: &[ManaType],
) -> Vec<GameEvent> {
    add_mana(runner, mana);
    runner
        .cast(spell)
        .target_objects(targets)
        .resolve()
        .events()
        .to_vec()
}

#[test]
fn elvish_vanguard_etb_trigger_only_counts_on_the_original_permanent() {
    for bounce in [false, true] {
        let mut scenario = main_phase();
        let vanguard = scenario.add_real_card(P0, "Elvish Vanguard", Zone::Battlefield, db());
        let elf = scenario.add_real_card(P0, "Llanowar Elves", Zone::Hand, db());
        let unsummon = scenario.add_real_card(P0, "Unsummon", Zone::Hand, db());
        let mut runner = scenario.build();
        let original = incarnation(&runner, vanguard);
        add_mana(&mut runner, &[ManaType::Green, ManaType::Blue]);
        runner.cast(elf).commit();
        for _ in 0..2 {
            runner.pass_holding_team().unwrap();
        }
        assert_eq!(runner.state().objects[&elf].zone, Zone::Battlefield);
        assert_eq!(runner.state().stack.len(), 1);
        assert!(matches!(
            runner.state().stack[0].kind,
            StackEntryKind::TriggeredAbility { source_id, .. } if source_id == vanguard
        ));

        // CR 113.7a + CR 400.7: the trigger resolves in both cases, but
        // only the original Vanguard can receive its counter.
        if bounce {
            runner.cast(unsummon).target_object(vanguard).resolve();
            assert_eq!(runner.state().objects[&unsummon].zone, Zone::Graveyard);
            assert_ne!(incarnation(&runner, vanguard), original);
        } else {
            runner.resolve_top();
        }
        assert!(runner.state().stack.is_empty());
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        ));
        let object = &runner.state().objects[&vanguard];
        assert_eq!(
            object.zone,
            if bounce {
                Zone::Hand
            } else {
                Zone::Battlefield
            }
        );
        assert_eq!(
            object
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied()
                .unwrap_or(0),
            if bounce { 0 } else { 1 }
        );
    }
}

#[test]
fn battlegrowth_names_the_bears() {
    let mut scenario = main_phase();
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
    let growth = scenario.add_real_card(P0, "Battlegrowth", Zone::Hand, db());
    let mut runner = scenario.build();

    let before = incarnation(&runner, bears);
    let events = cast(&mut runner, growth, &[bears], &[ManaType::Green]);
    assert_eq!(added(&events, bears), [(1, Some(before))]);
}

/// The last removal is a cost that leaves a 0/0, so Walking Ballista is already a new object when
/// the action returns. The event keeps the number the counter was removed from.
#[test]
fn walking_ballista_removals_name_the_ballista_that_paid() {
    let mut scenario = main_phase();
    let ballista = scenario.add_real_card(P0, "Walking Ballista", Zone::Battlefield, db());
    scenario.with_counter(ballista, CounterType::Plus1Plus1, 2);
    let mut runner = scenario.build();
    let shoot = runner.state().objects[&ballista]
        .abilities
        .iter()
        .position(|ability| matches!(ability.cost, Some(AbilityCost::RemoveCounter { .. })))
        .expect("the ability that removes a counter");

    for last in [false, true] {
        assert_eq!(runner.state().objects[&ballista].zone, Zone::Battlefield);
        let before = incarnation(&runner, ballista);
        let outcome = runner.activate(ballista, shoot).target_player(P1).resolve();
        assert_eq!(removed(outcome.events(), ballista), [(1, Some(before))]);
        assert_eq!(
            incarnation(&runner, ballista) != before,
            last,
            "only the last removal kills it"
        );
    }
}

#[test]
fn hardened_scales_total_is_on_one_named_event() {
    let mut scenario = main_phase();
    scenario.add_real_card(P0, "Hardened Scales", Zone::Battlefield, db());
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
    let growth = scenario.add_real_card(P0, "Battlegrowth", Zone::Hand, db());
    let mut runner = scenario.build();

    let before = incarnation(&runner, bears);
    let events = cast(&mut runner, growth, &[bears], &[ManaType::Green]);
    assert_eq!(added(&events, bears), [(2, Some(before))]);
}

/// CR 614.1c: entry counters are named after the permanent that enters with them.
#[test]
fn walking_ballista_entry_counters_name_the_ballista_that_entered() {
    for x in [2, 0] {
        let mut scenario = main_phase();
        let ballista = scenario.add_real_card(P0, "Walking Ballista", Zone::Hand, db());
        let mut runner = scenario.build();
        add_mana(&mut runner, &vec![ManaType::Colorless; 2 * x as usize]);
        let events = runner.cast(ballista).x(x).resolve().events().to_vec();
        let entry = entered(&events, ballista);
        assert!(entry.is_some(), "X = {x}: the Ballista entered");
        if x == 0 {
            assert!(added(&events, ballista).is_empty());
        } else {
            assert_eq!(runner.state().objects[&ballista].zone, Zone::Battlefield);
            assert_eq!(entry, Some(incarnation(&runner, ballista)));
            assert_eq!(added(&events, ballista), [(2, entry)]);
        }
    }
}

/// The copied Triskelion was blinked first, so its number is not the token's.
#[test]
fn a_copy_tokens_entry_counters_name_the_token() {
    let mut scenario = main_phase();
    let triskelion = scenario.add_real_card(P0, "Triskelion", Zone::Battlefield, db());
    let cloudshift = scenario.add_real_card(P0, "Cloudshift", Zone::Hand, db());
    let quasiduplicate = scenario.add_real_card(P0, "Quasiduplicate", Zone::Hand, db());
    let mut runner = scenario.build();
    cast(&mut runner, cloudshift, &[triskelion], &[ManaType::White]);
    let events = cast(
        &mut runner,
        quasiduplicate,
        &[triskelion],
        &[ManaType::Blue; 3],
    );

    let [token] = runner.state().last_created_token_ids[..] else {
        panic!("one token");
    };
    assert_ne!(token, triskelion);
    let number = incarnation(&runner, token);
    assert_ne!(
        number,
        incarnation(&runner, triskelion),
        "reach: a number taken from the original would show"
    );
    assert_eq!(added(&events, token), [(3, Some(number))]);
}

/// Fractal Summoning with X = 2, after Hallowed Moonlight if `redirected`: the runner, the
/// spell's events and the token with the zone it was put into.
fn fractal(redirected: bool) -> (GameRunner, Vec<GameEvent>, (ObjectId, Zone)) {
    let mut scenario = main_phase();
    let moonlight = scenario.add_real_card(P0, "Hallowed Moonlight", Zone::Hand, db());
    let summoning = scenario.add_real_card(P0, "Fractal Summoning", Zone::Hand, db());
    for _ in 0..3 {
        scenario.add_real_card(P0, "Forest", Zone::Library, db());
    }
    let mut runner = scenario.build();
    if redirected {
        cast(&mut runner, moonlight, &[], &[ManaType::White; 2]);
    }
    add_mana(&mut runner, &[ManaType::Green; 4]);
    let events = runner.cast(summoning).x(2).resolve().events().to_vec();
    let created = &runner.state().created_tokens_this_turn;
    assert_eq!(created.len(), 1, "one token");
    let token = (created[0].object_id, created[0].to_zone);
    (runner, events, token)
}

#[test]
fn counters_put_by_the_next_sentence_name_the_token() {
    let (runner, events, (token, zone)) = fractal(false);
    assert_eq!(zone, Zone::Battlefield);
    let number = incarnation(&runner, token);
    assert_eq!(added(&events, token), [(2, Some(number))]);
}

/// Hallowed Moonlight exiles the token instead, so it was never a permanent (CR 110.1).
#[test]
fn counters_on_a_token_exiled_instead_name_no_permanent() {
    let (_, events, (token, zone)) = fractal(true);
    assert_eq!(zone, Zone::Exile);
    let all = events
        .iter()
        .filter(|event| matches!(event, GameEvent::CounterAdded { .. }))
        .count();
    assert_eq!(all, 1);
    assert_eq!(added(&events, token), [(2, None)]);
}

/// CR 702.62a: time counters go on and come off a card in exile, which is no permanent.
#[test]
fn suspended_time_counters_name_no_permanent() {
    let mut scenario = main_phase();
    let search = scenario.add_real_card(P0, "Search for Tomorrow", Zone::Hand, db());
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
    let growth = scenario.add_real_card(P0, "Battlegrowth", Zone::Hand, db());
    for player in [P0, P1] {
        for _ in 0..5 {
            scenario.add_real_card(player, "Forest", Zone::Library, db());
        }
    }
    let mut runner = scenario.build();

    let before = incarnation(&runner, bears);
    let events = cast(&mut runner, growth, &[bears], &[ManaType::Green]);
    assert_eq!(added(&events, bears), [(1, Some(before))]);

    add_mana(&mut runner, &[ManaType::Green]);
    let suspend = engine::ai_support::legal_actions(runner.state())
        .into_iter()
        .find_map(|action| match action {
            GameAction::ActivateAbility {
                source_id,
                ability_index,
                ..
            } if source_id == search => Some(ability_index),
            _ => None,
        })
        .expect("suspend is offered from hand");
    let events = runner
        .act(GameAction::ActivateAbility {
            source_id: search,
            ability_index: suspend,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("suspend the card")
        .events;
    assert_eq!(runner.state().objects[&search].zone, Zone::Exile);
    assert_eq!(added(&events, search), [(2, None)]);

    // On to P0's next upkeep, until the suspend trigger has resolved.
    let suspended_on = runner.state().turn_number;
    let mut events = Vec::new();
    for _ in 0..200 {
        let state = runner.state();
        if state.turn_number > suspended_on
            && state.active_player == P0
            && state.phase == Phase::Upkeep
            && state.stack.is_empty()
        {
            break;
        }
        let action = match &state.waiting_for {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            other => panic!("the test has no answer to {other:?}"),
        };
        events.extend(runner.act(action).expect("the turn goes on").events);
    }
    let state = runner.state();
    assert_eq!((state.active_player, state.phase), (P0, Phase::Upkeep));
    assert_eq!(runner.state().objects[&search].zone, Zone::Exile);
    assert_eq!(removed(&events, search), [(1, None)]);
}

/// CR 400.7: one card, two permanents. CR 122.2: the blink removes no counter, the first
/// permanent's counter just ceases to exist.
#[test]
fn a_blinked_card_is_named_as_two_permanents() {
    let mut scenario = main_phase();
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
    let growths = [(); 2].map(|()| scenario.add_real_card(P0, "Battlegrowth", Zone::Hand, db()));
    let cloudshift = scenario.add_real_card(P0, "Cloudshift", Zone::Hand, db());
    let mut runner = scenario.build();

    let first = incarnation(&runner, bears);
    let events = cast(&mut runner, growths[0], &[bears], &[ManaType::Green]);
    assert_eq!(added(&events, bears), [(1, Some(first))]);

    let blink = cast(&mut runner, cloudshift, &[bears], &[ManaType::White]);
    let second = incarnation(&runner, bears);
    assert_eq!(entered(&blink, bears), Some(second), "reach: it came back");
    assert_ne!(first, second);
    assert!(removed(&blink, bears).is_empty());

    let events = cast(&mut runner, growths[1], &[bears], &[ManaType::Green]);
    assert_eq!(added(&events, bears), [(1, Some(second))]);
    assert_eq!(incarnation(&runner, bears), second);
}

/// CR 122.5: moving a counter removes it from one object and puts it on the other.
#[test]
fn a_moved_counter_names_each_end() {
    let mut scenario = main_phase();
    let source = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
    let destination = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
    scenario.with_counter(source, CounterType::Plus1Plus1, 1);
    let cloudshift = scenario.add_real_card(P0, "Cloudshift", Zone::Hand, db());
    let transfer = scenario.add_real_card(P0, "Fate Transfer", Zone::Hand, db());
    let mut runner = scenario.build();
    cast(&mut runner, cloudshift, &[destination], &[ManaType::White]);

    let (from, to) = (
        incarnation(&runner, source),
        incarnation(&runner, destination),
    );
    assert_ne!(from, to, "reach: swapped numbers would show");
    let events = cast(
        &mut runner,
        transfer,
        &[source, destination],
        &[ManaType::Blue; 2],
    );
    assert_eq!(removed(&events, source), [(1, Some(from))]);
    assert_eq!(added(&events, destination), [(1, Some(to))]);
    assert!(added(&events, source).is_empty());
    assert!(removed(&events, destination).is_empty());
}

/// CR 708.5 + CR 724.4: every seat, a player controlling the manifesting player's turn, and a
/// viewer without a seat get the same numbers, and only those who may look get the card's name.
#[test]
fn every_viewer_gets_the_same_numbers_and_no_hidden_name() {
    let board = counter_recipient_board::board(db());
    let turn_controller = PlayerId(2);
    for (state, controller) in [
        (board.state.clone(), None),
        (board.controlled_by(turn_controller), Some(turn_controller)),
    ] {
        for viewer in [0, 1, 2, 3, 255].map(PlayerId) {
            let events = filter_events_for_viewer(&board.events, &state, viewer);
            let filtered = filter_state_for_viewer(&state, viewer);
            board.assert_view(
                viewer,
                viewer == P0 || Some(viewer) == controller,
                &serde_json::to_value(events).expect("events serialize"),
                &serde_json::to_value(filtered).expect("the state serializes"),
            );
        }
    }
}
