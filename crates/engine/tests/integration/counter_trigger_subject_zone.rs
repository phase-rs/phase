//! Counter triggers whose subject is "a permanent" or "a creature" (CR 109.2)
//! see only counters changed on an object on the battlefield, judged where the
//! object was when the counters changed.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::counter::{parse_counter_type, CounterType};
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

fn triggers_from(runner: &GameRunner, source: ObjectId) -> usize {
    runner
        .state()
        .stack
        .iter()
        .filter(|e| {
            matches!(&e.kind, StackEntryKind::TriggeredAbility { source_id, .. } if *source_id == source)
        })
        .count()
}

fn counters(runner: &GameRunner, id: ObjectId, kind: &CounterType) -> u32 {
    runner.state().objects[&id]
        .counters(Reader::Outside)
        .get(kind)
        .copied()
        .unwrap_or(0)
}

/// CR 109.2 + CR 110.1: a suspended card in exile is not a permanent.
#[test]
fn suspended_card_losing_a_time_counter_does_not_trigger_armorer() {
    let db = shared_card_db().expect("card database must load");
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    let armorer = sc.add_real_card(P0, "Cloudsculpt Armorer", Zone::Battlefield, db);
    let knight = sc.add_real_card(P0, "Riftmarked Knight", Zone::Exile, db);
    sc.add_real_card(P0, "Lightning Bolt", Zone::Library, db);
    sc.add_real_card(P0, "Lightning Bolt", Zone::Library, db);
    sc.with_counter(knight, CounterType::Time, 3);
    let mut runner = sc.build();
    {
        let state = runner.state_mut();
        state.turn_number = 2;
        state.phase = Phase::Untap;
        state.active_player = P0;
        state.priority_player = P0;
        state.waiting_for = WaitingFor::Priority { player: P0 };
    }

    let mut removed_zone = None;
    for _ in 0..16 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                let result = runner.act(GameAction::PassPriority).expect("pass priority");
                removed_zone = result.events.iter().find_map(|e| match e {
                    GameEvent::CounterRemoved {
                        object_id, zone, ..
                    } if *object_id == knight => Some(*zone),
                    _ => None,
                });
            }
            other => panic!("unexpected prompt: {other:?}"),
        }
        if removed_zone.is_some() {
            break;
        }
    }
    assert!(
        removed_zone.is_some(),
        "reach: suspend removed a time counter in exile"
    );
    assert_eq!(removed_zone, Some(Some(Zone::Exile)));
    assert_eq!(runner.state().objects[&knight].zone, Zone::Exile);
    assert_eq!(counters(&runner, knight, &CounterType::Time), 2);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "reach: at priority, so any trigger is already on the stack: {:?}",
        runner.state().waiting_for
    );
    assert_eq!(triggers_from(&runner, armorer), 0);
}

/// With `depletion == 1` Peat Bog is also sacrificed in the same action.
fn peat_bog_activation(depletion: u32, expected_zone: Zone) {
    let db = shared_card_db().expect("card database must load");
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    let armorer = sc.add_real_card(P0, "Cloudsculpt Armorer", Zone::Battlefield, db);
    let bog = sc.add_real_card(P0, "Peat Bog", Zone::Battlefield, db);
    let mut runner = sc.build();
    let kind = parse_counter_type("depletion");
    {
        let obj = runner.state_mut().objects.get_mut(&bog).unwrap();
        obj.tapped = false;
        obj.counters_mut(Reader::Outside)
            .insert(kind.clone(), depletion);
    }
    assert_eq!(triggers_from(&runner, armorer), 0);

    let result = runner
        .act(GameAction::ActivateAbility {
            source_id: bog,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Peat Bog's mana ability");
    let removed_zones: Vec<_> = result
        .events
        .iter()
        .filter_map(|e| match e {
            GameEvent::CounterRemoved {
                object_id, zone, ..
            } if *object_id == bog => Some(*zone),
            _ => None,
        })
        .collect();
    assert_eq!(removed_zones, vec![Some(Zone::Battlefield)]);

    assert_eq!(
        counters(&runner, bog, &kind),
        if expected_zone == Zone::Battlefield {
            depletion - 1
        } else {
            0
        }
    );
    assert_eq!(runner.state().objects[&bog].zone, expected_zone);
    assert_eq!(triggers_from(&runner, armorer), 1);
}

/// CR 109.2: a counter removed from a permanent you control.
#[test]
fn peat_bog_losing_a_counter_triggers_armorer_once() {
    peat_bog_activation(2, Zone::Battlefield);
}

/// CR 603.10: the Bog was a permanent immediately after the removal.
#[test]
fn peat_bog_sacrificed_after_its_last_counter_still_triggers_armorer() {
    peat_bog_activation(1, Zone::Graveyard);
}

/// CR 400.7 + CR 109.2: the exiled card is a new object, not a permanent.
#[test]
fn creature_exiled_with_a_blood_counter_instead_of_dying_does_not_trigger_all_will_be_one() {
    let db = shared_card_db().expect("card database must load");
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    sc.add_real_card(P0, "Rayami, First of the Fallen", Zone::Battlefield, db);
    let awbo = sc.add_real_card(P0, "All Will Be One", Zone::Battlefield, db);
    let bears = sc.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let mut runner = sc.build();
    runner
        .state_mut()
        .objects
        .get_mut(&bears)
        .unwrap()
        .set_damage_marked(2);

    let blood = CounterType::Generic("blood".into());
    let result = runner.act(GameAction::PassPriority).expect("pass priority");
    let added_zone = result.events.iter().find_map(|e| match e {
        GameEvent::CounterAdded {
            object_id,
            counter_type,
            actor,
            zone,
            ..
        } if *object_id == bears && *counter_type == blood && *actor == P0 => Some(*zone),
        _ => None,
    });
    assert!(
        added_zone.is_some(),
        "reach: Rayami exiled the Bears with a blood counter: {:?}",
        result.events
    );
    assert_eq!(added_zone, Some(Some(Zone::Exile)));
    assert_eq!(runner.state().objects[&bears].zone, Zone::Exile);
    assert_eq!(counters(&runner, bears, &blood), 1);
    assert!(runner.state().lki_cache.contains_key(&bears));
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "reach: at priority, so any trigger is already on the stack: {:?}",
        runner.state().waiting_for
    );
    assert_eq!(triggers_from(&runner, awbo), 0);
}

/// CR 109.2 + CR 110.1: time counters put on a card as it is suspended are not
/// put on a permanent.
#[test]
fn suspending_a_card_does_not_trigger_all_will_be_one() {
    let db = shared_card_db().expect("card database must load");
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    let awbo = sc.add_real_card(P0, "All Will Be One", Zone::Battlefield, db);
    let bloom = sc.add_real_card(P0, "Lotus Bloom", Zone::Hand, db);
    let mut runner = sc.build();

    let suspend_index = runner.state().objects[&bloom]
        .abilities
        .iter()
        .position(|ability| ability.activation_zone == Some(Zone::Hand))
        .expect("Lotus Bloom's printed Suspend hand ability");
    let result = runner
        .act(GameAction::ActivateAbility {
            source_id: bloom,
            ability_index: suspend_index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("suspend Lotus Bloom from hand");
    let added_zone = result.events.iter().find_map(|e| match e {
        GameEvent::CounterAdded {
            object_id,
            counter_type: CounterType::Time,
            actor,
            zone,
            ..
        } if *object_id == bloom && *actor == P0 => Some(*zone),
        _ => None,
    });
    assert!(
        added_zone.is_some(),
        "reach: suspend put time counters on Lotus Bloom: {:?}",
        result.events
    );
    assert_eq!(added_zone, Some(Some(Zone::Exile)));
    assert_eq!(runner.state().objects[&bloom].zone, Zone::Exile);
    assert_eq!(counters(&runner, bloom, &CounterType::Time), 3);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "reach: at priority, so any trigger is already on the stack: {:?}",
        runner.state().waiting_for
    );
    assert_eq!(triggers_from(&runner, awbo), 0);
}

/// Casts Spike Feeder ("This creature enters with two +1/+1 counters on it.")
/// beside `observer` and returns how many of the observer's triggers are on
/// the stack once Spike Feeder is on the battlefield.
fn spike_feeder_enters_beside(observer: &str) -> usize {
    let db = shared_card_db().expect("card database must load");
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    let watcher = sc.add_real_card(P0, observer, Zone::Battlefield, db);
    let feeder = sc.add_real_card(P0, "Spike Feeder", Zone::Hand, db);
    sc.with_mana_pool(
        P0,
        (0..3)
            .map(|_| ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![]))
            .collect(),
    );
    let mut runner = sc.build();

    runner.cast(feeder).commit();
    let mut events = Vec::new();
    for _ in 0..8 {
        if runner.state().objects[&feeder].zone == Zone::Battlefield {
            break;
        }
        events.extend(
            runner
                .act(GameAction::PassPriority)
                .expect("pass so Spike Feeder resolves")
                .events,
        );
    }
    assert_eq!(runner.state().objects[&feeder].zone, Zone::Battlefield);
    let added_zones: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            GameEvent::CounterAdded {
                object_id,
                counter_type: CounterType::Plus1Plus1,
                zone,
                ..
            } if *object_id == feeder => Some(*zone),
            _ => None,
        })
        .collect();
    assert_eq!(added_zones, vec![Some(Zone::Battlefield)]);
    assert_eq!(counters(&runner, feeder, &CounterType::Plus1Plus1), 2);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "reach: at priority, so any trigger is already on the stack: {:?}",
        runner.state().waiting_for
    );
    triggers_from(&runner, watcher)
}

/// CR 122.6: counters a creature enters with are put on a permanent.
#[test]
fn creature_entering_with_counters_triggers_enduring_scalelord() {
    assert_eq!(spike_feeder_enters_beside("Enduring Scalelord"), 1);
}

/// CR 122.6 + CR 122.6a: its controller puts those counters on a permanent.
#[test]
fn creature_entering_with_counters_triggers_all_will_be_one() {
    assert_eq!(spike_feeder_enters_beside("All Will Be One"), 1);
}
