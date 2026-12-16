//! CR 113.7a + CR 400.7: the activation resolves independently, but the
//! permanent that Ghostly Flicker returns is a new object.

use crate::support::shared_card_db;
use engine::game::engine::{crew_pending_on_stack, crew_resolved_this_turn_contains};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{EffectKind, KeywordAction};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::events::{GameEvent, StackResolutionOutcome};
use engine::types::game_state::{
    PersistedGameState, PersistedRestoreError, StackEntryKind, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaColor;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use serde_json::{json, Value};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Response {
    None,
    Flicker,
    PhaseOut,
    TakeControl,
}

#[derive(Clone, Copy, Debug)]
enum Activation {
    Crew,
    Saddle,
    Station,
}

impl Activation {
    fn action(self, source: ObjectId, payer: Option<ObjectId>) -> GameAction {
        match self {
            Self::Crew => GameAction::CrewVehicle {
                vehicle_id: source,
                creature_ids: payer.into_iter().collect(),
            },
            Self::Saddle => GameAction::SaddleMount {
                mount_id: source,
                creature_ids: payer.into_iter().collect(),
            },
            Self::Station => GameAction::ActivateStation {
                spacecraft_id: source,
                creature_id: payer,
            },
        }
    }

    fn check(self, response: Response) {
        let db = shared_card_db().expect("printed integration cards");
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let name = match self {
            Self::Crew => "Smuggler's Copter",
            Self::Saddle => "Drover Grizzly",
            Self::Station => "Inspirit, Flagship Vessel",
        };
        let source = s.add_real_card(P0, name, Zone::Battlefield, db);
        let bears = s.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
        let island = s.add_basic_land(P0, ManaColor::Blue);
        let second = s.add_basic_land(P0, ManaColor::Blue);
        let mut float = Vec::new();
        let spell = match response {
            Response::None | Response::Flicker => {
                s.add_basic_land(P0, ManaColor::Blue);
                s.add_real_card(P0, "Ghostly Flicker", Zone::Hand, db)
            }
            Response::PhaseOut => {
                // Float mana before the convoke prompt.
                float = vec![
                    island,
                    second,
                    s.add_basic_land(P0, ManaColor::White),
                    s.add_basic_land(P0, ManaColor::White),
                ];
                s.add_real_card(P0, "Clever Concealment", Zone::Hand, db)
            }
            Response::TakeControl => {
                for _ in 0..4 {
                    s.add_basic_land(P1, ManaColor::Blue);
                }
                s.add_real_card(P1, "Ray of Command", Zone::Hand, db)
            }
        };
        let mut r = s.build();
        assert!(r.state().stack.is_empty());
        assert_eq!(r.state().waiting_for, WaitingFor::Priority { player: P0 });
        r.act(self.action(source, None)).unwrap();
        let (id, eligible) = match (self, &r.state().waiting_for) {
            (
                Self::Crew,
                WaitingFor::CrewVehicle {
                    player: P0,
                    vehicle_id,
                    eligible_creatures,
                    ..
                },
            ) => (vehicle_id, eligible_creatures),
            (
                Self::Saddle,
                WaitingFor::SaddleMount {
                    player: P0,
                    mount_id,
                    eligible_creatures,
                    ..
                },
            ) => (mount_id, eligible_creatures),
            (
                Self::Station,
                WaitingFor::StationTarget {
                    player: P0,
                    spacecraft_id,
                    eligible_creatures,
                },
            ) => (spacecraft_id, eligible_creatures),
            (_, prompt) => panic!("unexpected {self:?} prompt: {prompt:?}"),
        };
        assert_eq!(*id, source);
        assert_eq!(eligible, &[bears]);
        assert!(!r.state().objects[&bears].tapped);
        r.act(self.action(source, Some(bears))).unwrap();
        assert!(r.state().objects[&bears].tapped);
        assert_eq!(r.state().waiting_for, WaitingFor::Priority { player: P0 });
        assert_eq!(r.state().stack.len(), 1);
        let entry = &r.state().stack[0];
        assert_eq!(entry.source_id, source);
        let StackEntryKind::KeywordAction { action } = &entry.kind else {
            panic!("expected keyword activation");
        };
        assert!(matches!(
            (self, action),
            (Self::Crew, KeywordAction::Crew { .. })
                | (Self::Saddle, KeywordAction::Saddle { .. })
                | (Self::Station, KeywordAction::Station { .. })
        ));
        let entry_id = entry.id;
        let original = r.state().objects[&source].incarnation;
        if matches!(self, Self::Crew) {
            assert!(crew_pending_on_stack(r.state(), source));
        }
        if response != Response::None {
            let island_before = r.state().objects[&island].incarnation;
            for land in float {
                let (_, _, grouped) = engine::ai_support::legal_actions_full(r.state());
                let tap = grouped[&land]
                    .iter()
                    .find(|action| matches!(action, GameAction::TapLandForMana { .. }))
                    .unwrap();
                r.act(tap.clone()).unwrap();
            }
            let order = if response == Response::TakeControl {
                r.act(GameAction::PassPriority).unwrap();
                assert_eq!(r.state().waiting_for, WaitingFor::Priority { player: P1 });
                [P1, P0]
            } else {
                [P0, P1]
            };
            if response == Response::Flicker {
                r.cast(spell).target_objects(&[source, island]).commit();
            } else {
                r.cast(spell).target_object(source).commit();
            }
            assert_eq!(r.state().stack.len(), 2);
            assert_eq!(r.state().stack[0].id, entry_id);
            assert_eq!(r.state().stack[1].id, spell);
            resolve(&mut r, spell, order);
            assert_eq!(r.state().objects[&spell].zone, Zone::Graveyard);
            assert_eq!(r.state().stack.len(), 1);
            assert_eq!(r.state().stack[0].id, entry_id);
            let permanent = &r.state().objects[&source];
            assert_eq!(permanent.zone, Zone::Battlefield);
            if response == Response::Flicker {
                assert_ne!(permanent.incarnation, original);
                assert_eq!(r.state().objects[&island].zone, Zone::Battlefield);
                assert_ne!(r.state().objects[&island].incarnation, island_before);
                if matches!(self, Self::Crew) {
                    assert!(!crew_pending_on_stack(r.state(), source));
                }
            } else {
                assert_eq!(permanent.incarnation, original);
                assert_eq!(permanent.is_phased_out(), response == Response::PhaseOut);
                if response == Response::TakeControl {
                    assert_eq!(permanent.controller, P1);
                    assert_eq!(permanent.owner, P0);
                }
            }
        }
        let applied = matches!(response, Response::None | Response::TakeControl);
        if matches!(response, Response::None | Response::Flicker) {
            let raw = serde_json::to_value(r.state()).unwrap();
            let captured =
                serde_json::to_value(PersistedGameState::capture(r.state().clone())).unwrap();
            for mut wire in [raw, captured] {
                let current = restore(wire.clone()).expect("known source, including a stale one");
                assert_eq!(current.stack, r.state().stack);
                self.finish(
                    &mut GameRunner::from_state(current),
                    source,
                    bears,
                    entry_id,
                    applied,
                );

                let state = if wire.get("state").is_some() {
                    &mut wire["state"]
                } else {
                    &mut wire
                };
                let data = &mut state["stack"][0]["kind"]["data"]["action"]["data"];
                self.remove_stamp(data, source, original);
                assert_eq!(restore(wire).unwrap_err(), MISSING_SOURCE);
            }
        }
        self.finish(&mut r, source, bears, entry_id, applied);

        if response == Response::None {
            // Completed activations in the journal have no remaining instructions.
            let mut wire = serde_json::to_value(r.state()).unwrap();
            let entries = wire["resolved_rules_journal"]["entries"]
                .as_array_mut()
                .unwrap();
            let mut changed = Vec::new();
            for (index, record) in entries.iter_mut().enumerate() {
                for op in ["StackPush", "StackRemoval"] {
                    if let Some(command) = record["command"].get_mut(op) {
                        let data = &mut command["entry"]["kind"]["data"]["action"]["data"];
                        self.remove_stamp(data, source, original);
                        changed.push((index, op));
                    }
                }
            }
            assert_eq!(changed.len(), 2);
            let round_trip = serde_json::to_value(restore(wire).unwrap()).unwrap();
            for (index, op) in changed {
                let entry =
                    &round_trip["resolved_rules_journal"]["entries"][index]["command"][op]["entry"];
                assert_eq!(
                    entry["kind"]["data"]["action"]["data"]["source"],
                    json!(source)
                );
            }
        }
    }

    fn remove_stamp(self, data: &mut Value, source: ObjectId, original: u64) {
        let field = match self {
            Self::Crew => "vehicle_id",
            Self::Saddle => "mount_id",
            Self::Station => "spacecraft_id",
        };
        assert_eq!(
            data.as_object_mut().unwrap().remove("source"),
            Some(json!({"object_id": source, "incarnation": original}))
        );
        data[field] = json!(source);
    }

    fn finish(
        self,
        r: &mut GameRunner,
        source: ObjectId,
        bears: ObjectId,
        entry_id: ObjectId,
        applied: bool,
    ) {
        let events = resolve(r, entry_id, [P0, P1]);
        assert!(r.state().stack.is_empty());
        assert!(r.state().objects[&bears].tapped);
        let permanent = &r.state().objects[&source];
        let (kind, success) = match self {
            // CR 702.122a: this permanent becomes an artifact creature.
            Self::Crew => {
                let types = &permanent.card_types.core_types;
                assert!(types.contains(&CoreType::Artifact));
                assert_eq!(
                    types.contains(&CoreType::Creature),
                    applied,
                    "Copter animation"
                );
                assert_eq!(crew_resolved_this_turn_contains(r.state(), source), applied);
                (
                    EffectKind::Crew,
                    GameEvent::VehicleCrewed {
                        vehicle_id: source,
                        creatures: vec![bears],
                    },
                )
            }
            // CR 702.171a: only this permanent becomes saddled.
            Self::Saddle => {
                assert_eq!(permanent.is_saddled, applied, "Drover designation");
                assert_eq!(
                    permanent.saddled_by,
                    if applied { vec![bears] } else { vec![] }
                );
                (
                    EffectKind::Saddle,
                    GameEvent::Saddled {
                        mount_id: source,
                        creatures: vec![bears],
                    },
                )
            }
            // CR 702.184a: Bears has power two throughout the activation.
            Self::Station => {
                let charge = CounterType::Generic("charge".into());
                assert_eq!(
                    permanent.counters.get(&charge).copied().unwrap_or(0),
                    if applied { 2 } else { 0 },
                    "Inspirit charge counters"
                );
                (
                    EffectKind::Station,
                    GameEvent::Stationed {
                        spacecraft_id: source,
                        creature_id: bears,
                        counters_added: 2,
                    },
                )
            }
        };
        assert!(events.contains(&GameEvent::EffectResolved {
            kind,
            source_id: source,
            subject: None
        }));
        let successes = events.iter().filter(|e| {
            matches!(
                e,
                GameEvent::VehicleCrewed { .. }
                    | GameEvent::Saddled { .. }
                    | GameEvent::Stationed { .. }
            )
        });
        assert!(successes.eq(applied.then_some(&success)), "{events:?}");
    }
}

// CR 117.4 + CR 117.3b: two passes resolve just the top entry and return priority to P0.
fn resolve(r: &mut GameRunner, entry: ObjectId, [first, second]: [PlayerId; 2]) -> Vec<GameEvent> {
    assert_eq!(
        r.state().waiting_for,
        WaitingFor::Priority { player: first }
    );
    r.act(GameAction::PassPriority).unwrap();
    assert_eq!(
        r.state().waiting_for,
        WaitingFor::Priority { player: second }
    );
    let events = r.act(GameAction::PassPriority).unwrap().events;
    let reports = events
        .iter()
        .filter(|e| matches!(e, GameEvent::StackResolved { .. }));
    assert!(
        reports.eq([&GameEvent::StackResolved {
            object_id: entry,
            outcome: StackResolutionOutcome::Resolved
        }]),
        "{events:?}"
    );
    assert_eq!(r.state().waiting_for, WaitingFor::Priority { player: P0 });
    events
}

// Each unchanged-source control also passes before the fix.
#[test]
fn crew_source() {
    Activation::Crew.check(Response::None);
    Activation::Crew.check(Response::Flicker);
}

#[test]
fn saddle_source() {
    Activation::Saddle.check(Response::None);
    Activation::Saddle.check(Response::Flicker);
}

#[test]
fn station_source() {
    Activation::Station.check(Response::None);
    Activation::Station.check(Response::Flicker);
}

// CR 702.26b + CR 702.26d: the original permanent can be absent
// without changing zones. Changing controllers alone keeps it present.
#[test]
fn source_presence() {
    for activation in [Activation::Crew, Activation::Saddle, Activation::Station] {
        activation.check(Response::PhaseOut);
    }
    Activation::Saddle.check(Response::TakeControl);
}

const MISSING_SOURCE: PersistedRestoreError = PersistedRestoreError::UnsupportedStackObject(
    "pending Crew, Saddle or Station is missing its source incarnation",
);

fn restore(wire: Value) -> Result<engine::types::game_state::GameState, PersistedRestoreError> {
    serde_json::from_value::<PersistedGameState>(wire)
        .expect("decode saved game")
        .into_game_state()
}

// CR 702.184a + CR 400.7: Station places counters on this same permanent.
#[test]
fn checked_restore_binds_station_choice_to_the_original_permanent() {
    let db = shared_card_db().expect("printed integration cards");
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let ship = s.add_real_card(P0, "The Seriema", Zone::Battlefield, db);
    let bears = s.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    s.add_real_card(P0, "Doubling Season", Zone::Battlefield, db);
    s.add_real_card(P0, "Pir, Imaginative Rascal", Zone::Battlefield, db);
    let mut r = s.build();
    r.act(Activation::Station.action(ship, None)).unwrap();
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::StationTarget { player: P0, spacecraft_id, .. } if spacecraft_id == ship
    ));
    r.act(Activation::Station.action(ship, Some(bears)))
        .unwrap();
    for player in [P0, P1] {
        assert_eq!(r.state().waiting_for, WaitingFor::Priority { player });
        r.act(GameAction::PassPriority).unwrap();
    }
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::ReplacementChoice {
            player: P0,
            candidate_count: 2,
            ..
        }
    ));
    let mut foreign = serde_json::to_value(r.state()).unwrap();
    let valid = restore(foreign.clone()).expect("original Station placement");
    assert_eq!(valid.pending_replacement, r.state().pending_replacement);
    let recipient = &mut foreign["pending_replacement"]["proposed"]["AddCounter"]["object_id"];
    assert_eq!(*recipient, json!(ship));
    *recipient = json!(bears);

    r.state_mut().objects.get_mut(&ship).unwrap().incarnation += 1;
    let stale = serde_json::to_value(r.state()).unwrap();
    let mismatch = PersistedRestoreError::UnsupportedStackObject(
        "pending Station counter placement does not match the original permanent",
    );
    assert_eq!(
        [foreign, stale].map(|wire| restore(wire).err()),
        [Some(mismatch.clone()), Some(mismatch)]
    );
}

#[test]
fn checked_restore_rejects_v17_station_choice_without_resolving_source() {
    let archive: serde_json::Value =
        serde_json::from_str(include_str!("../fixtures/terminal_stack_v17.json")).unwrap();
    let state = &archive["station"]["state"];
    assert_eq!(state["waiting_for"]["type"], "ReplacementChoice");
    assert_eq!(
        state["resolution_frames"]["frames"][0]["data"]["completion"]["kind"],
        "Station"
    );
    assert!(state.get("resolving_stack_entry").is_none());
    let saved =
        serde_json::from_value::<PersistedGameState>(state.clone()).expect("decode v17 Station");
    let Err(err) = saved.into_game_state() else {
        panic!("accepted v17 Station choice without a resolving source");
    };
    assert_eq!(err, MISSING_SOURCE);
}
