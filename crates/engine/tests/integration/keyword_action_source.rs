//! CR 113.7a + CR 400.7: the activation resolves independently, but the
//! permanent that Ghostly Flicker returns is a new object.

use crate::support::shared_card_db;
use engine::game::derived_views::{PaymentSubjectView, TriggerContextDisplay, TriggerContextEvent};
use engine::game::engine::{crew_pending_on_stack, crew_resolved_this_turn_contains};
use engine::game::game_object::ObjectIncarnationRefExt;
use engine::game::keywords::effective_keyword_instances;
use engine::game::object_reads::Reader;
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
use engine::types::identifiers::{ObjectId, ObjectIncarnationRef};
use engine::types::keywords::{Keyword, KeywordKind};
use engine::types::mana::{ManaColor, ManaCost};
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

struct PendingActivation {
    runner: GameRunner,
    source: ObjectId,
    payer: ObjectId,
    entry_id: ObjectId,
    original: u64,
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

    fn activate(self, name: &str, payer_name: &str, response: Response) -> PendingActivation {
        self.activate_in(GameScenario::new(), name, payer_name, response)
    }

    fn activate_in(
        self,
        mut s: GameScenario,
        name: &str,
        payer_name: &str,
        response: Response,
    ) -> PendingActivation {
        let db = shared_card_db().expect("printed integration cards");
        s.at_phase(Phase::PreCombatMain);
        let source = s.add_real_card(P0, name, Zone::Battlefield, db);
        self.activate_source(s, source, payer_name, response)
    }

    fn activate_source(
        self,
        mut s: GameScenario,
        source: ObjectId,
        payer_name: &str,
        response: Response,
    ) -> PendingActivation {
        let db = shared_card_db().expect("printed integration cards");
        let payer = s.add_real_card(P0, payer_name, Zone::Battlefield, db);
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
        assert_eq!(eligible, &[payer]);
        assert!(!r.state().objects[&payer].tapped);
        r.act(self.action(source, Some(payer))).unwrap();
        assert!(r.state().objects[&payer].tapped);
        assert_eq!(r.state().waiting_for, WaitingFor::Priority { player: P0 });
        assert_eq!(r.state().stack.len(), 1);
        let entry = &r.state().stack[0];
        assert_eq!(entry.source_id, source);
        let StackEntryKind::KeywordAction { action } = &entry.kind else {
            panic!("expected keyword activation");
        };
        match (self, action) {
            (
                Self::Crew,
                KeywordAction::Crew {
                    paid_creature_ids, ..
                },
            )
            | (
                Self::Saddle,
                KeywordAction::Saddle {
                    paid_creature_ids, ..
                },
            ) => assert_eq!(paid_creature_ids, &[payer]),
            (
                Self::Station,
                KeywordAction::Station {
                    paid_creature_id, ..
                },
            ) => assert_eq!(*paid_creature_id, payer),
            _ => panic!("unexpected activation: {action:?}"),
        }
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
        PendingActivation {
            runner: r,
            source,
            payer,
            entry_id,
            original,
        }
    }

    fn check(self, response: Response) {
        let name = match self {
            Self::Crew => "Smuggler's Copter",
            Self::Saddle => "Drover Grizzly",
            Self::Station => "Inspirit, Flagship Vessel",
        };
        let PendingActivation {
            runner: mut r,
            source,
            payer: bears,
            entry_id,
            original,
        } = self.activate(name, "Grizzly Bears", response);
        let applied = matches!(response, Response::None | Response::TakeControl);
        let paying = live_ref(&r, bears);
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
                    original,
                    applied,
                );

                if matches!(self, Self::Saddle) {
                    let mut old = wire.clone();
                    let objects = if old.get("state").is_some() {
                        &mut old["state"]["objects"]
                    } else {
                        &mut old["objects"]
                    };
                    let removed = objects[source.0.to_string()]
                        .as_object_mut()
                        .unwrap()
                        .remove("saddled_by");
                    if response == Response::None {
                        assert_eq!(removed, Some(json!([paying])));
                        assert_eq!(restore(old).unwrap_err(), UNRECORDED_SADDLERS);
                    } else {
                        assert_eq!(removed, None);
                    }
                }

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
        self.finish(&mut r, source, bears, entry_id, original, applied);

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
        original: u64,
        applied: bool,
    ) {
        let events = resolve(r, entry_id, [P0, P1]);
        assert!(r.state().stack.is_empty());
        assert!(r.state().objects[&bears].tapped);
        let permanent = &r.state().objects[&source];
        let (kind, expected) = match self {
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
                    Some(GameEvent::VehicleCrewed {
                        vehicle_id: applied.then_some(source),
                        source: Some(ObjectIncarnationRef::of(source, original)),
                        creatures: vec![bears],
                    }),
                )
            }
            // CR 702.171a: only this permanent becomes saddled.
            Self::Saddle => {
                assert_eq!(permanent.is_saddled, applied, "Drover designation");
                assert_eq!(
                    permanent.saddled_by,
                    // CR 702.26d: a phased-out Mount retains the turn's rider history.
                    if applied || permanent.is_phased_out() {
                        vec![live_ref(r, bears)]
                    } else {
                        vec![]
                    }
                );
                (
                    EffectKind::Saddle,
                    Some(GameEvent::Saddled {
                        mount_id: applied.then_some(source),
                        source: Some(ObjectIncarnationRef::of(source, original)),
                        creatures: vec![bears],
                    }),
                )
            }
            // CR 702.184a: Bears has power two throughout the activation.
            Self::Station => {
                let charge = CounterType::Generic("charge".into());
                assert_eq!(
                    permanent
                        .counters(Reader::Outside)
                        .get(&charge)
                        .copied()
                        .unwrap_or(0),
                    if applied { 2 } else { 0 },
                    "Inspirit charge counters"
                );
                (
                    EffectKind::Station,
                    applied.then_some(GameEvent::Stationed {
                        spacecraft_id: source,
                        creature_id: bears,
                        counters_added: 2,
                    }),
                )
            }
        };
        assert!(events.contains(&GameEvent::EffectResolved {
            kind,
            source_id: source,
            subject: None
        }));
        let reports = events.iter().filter(|e| {
            matches!(
                e,
                GameEvent::VehicleCrewed { .. }
                    | GameEvent::Saddled { .. }
                    | GameEvent::Stationed { .. }
            )
        });
        assert!(reports.eq(expected.as_ref()), "{events:?}");
    }
}

// CR 117.4: two consecutive passes resolve the top entry.
fn resolve_to_prompt(
    r: &mut GameRunner,
    entry: ObjectId,
    [first, second]: [PlayerId; 2],
) -> Vec<GameEvent> {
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
    events
}

// CR 117.3b: the active player receives priority after resolution.
fn resolve(r: &mut GameRunner, entry: ObjectId, order: [PlayerId; 2]) -> Vec<GameEvent> {
    let events = resolve_to_prompt(r, entry, order);
    assert_eq!(r.state().waiting_for, WaitingFor::Priority { player: P0 });
    events
}

// CR 400.7: the returned permanent cannot trigger on the old one's activation.
fn assert_recipient_trigger(
    r: &GameRunner,
    source: ObjectId,
    response: Response,
) -> Option<ObjectId> {
    if response == Response::Flicker {
        assert!(
            r.state().stack.is_empty(),
            "the returned permanent triggered"
        );
        return None;
    }
    assert_eq!(r.state().stack.len(), 1);
    let trigger = &r.state().stack[0];
    assert_eq!(trigger.source_id, source);
    assert_eq!(trigger.controller, P0);
    assert!(matches!(
        &trigger.kind,
        StackEntryKind::TriggeredAbility { source_id, .. } if *source_id == source
    ));
    Some(trigger.id)
}

fn resolve_recipient_trigger(
    r: &mut GameRunner,
    source: ObjectId,
    response: Response,
) -> Vec<GameEvent> {
    let Some(trigger_id) = assert_recipient_trigger(r, source, response) else {
        return Vec::new();
    };
    let events = resolve(r, trigger_id, [P0, P1]);
    assert!(r.state().stack.is_empty());
    events
}

#[test]
fn ghost_ark_becomes_crewed_only_without_flicker() {
    let db = shared_card_db().expect("printed integration cards");
    for response in [Response::None, Response::Flicker] {
        let mut s = GameScenario::new();
        let thopter = s.add_real_card(P0, "Ornithopter", Zone::Graveyard, db);
        let PendingActivation {
            runner: mut r,
            source,
            entry_id,
            ..
        } = Activation::Crew.activate_in(s, "Ghost Ark", "Grizzly Bears", response);

        // CR 702.122e: the Ark triggers when its own crew ability resolves.
        resolve(&mut r, entry_id, [P0, P1]);
        let unearth =
            |r: &GameRunner| effective_keyword_instances(r.state(), thopter, KeywordKind::Unearth);
        assert!(unearth(&r).is_empty());
        resolve_recipient_trigger(&mut r, source, response);
        // CR 702.84a: check the ability on the card in the graveyard.
        assert_eq!(r.state().objects[&thopter].zone, Zone::Graveyard);
        let expected = (response == Response::None).then(|| Keyword::Unearth(ManaCost::generic(3)));
        assert!(unearth(&r).into_iter().eq(expected));
    }
}

#[test]
fn stubborn_burrowfiend_becomes_saddled_only_without_flicker() {
    for response in [Response::None, Response::Flicker] {
        let PendingActivation {
            runner: mut r,
            source,
            entry_id,
            ..
        } = Activation::Saddle.activate("Stubborn Burrowfiend", "Grizzly Bears", response);

        // CR 702.171a + CR 702.171b: only the original Mount becomes saddled.
        resolve(&mut r, entry_id, [P0, P1]);
        let _ = assert_recipient_trigger(&r, source, response);
    }
}

// No printed Mount has this mill trigger alone. The closest card, Stubborn
// Burrowfiend, has a compound trigger listed as missing_effect in
// confirmed-misparses.toml. Isolate its mill instruction on a test Mount.
#[test]
fn saddle_trigger_mills_two_only_without_flicker() {
    let db = shared_card_db().expect("printed integration cards");
    for response in [Response::None, Response::Flicker] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let source = s.add_creature(P0, "Mill Test Mount", 2, 2)
            .with_subtypes(vec!["Mount"])
            .from_oracle_text_with_keywords(
                &["Saddle"],
                "Whenever this creature becomes saddled for the first time each turn, mill two cards.\nSaddle 2",
            )
            .id();
        let library = ["Island", "Forest", "Mountain"]
            .map(|name| s.add_real_card(P0, name, Zone::Library, db));
        let PendingActivation {
            runner: mut r,
            entry_id,
            ..
        } = Activation::Saddle.activate_source(s, source, "Grizzly Bears", response);

        let mut events = resolve(&mut r, entry_id, [P0, P1]);
        assert!(r.state().library_of(P0).iter().eq(&library));
        events.extend(resolve_recipient_trigger(&mut r, source, response));

        // CR 701.17a: the top two cards move to the controller's graveyard.
        let count = if response == Response::None { 2 } else { 0 };
        let (milled, remaining) = library.split_at(count);
        let reports = events.iter().filter_map(|event| {
            let GameEvent::Milled {
                player_id,
                object_id,
                to,
            } = event
            else {
                return None;
            };
            assert_eq!((*player_id, *to), (P0, Zone::Graveyard));
            Some(*object_id)
        });
        assert!(reports.eq(milled.iter().copied()), "{events:?}");
        assert!(r.state().library_of(P0).iter().eq(remaining));
        for id in milled {
            assert_eq!(r.state().objects[id].zone, Zone::Graveyard);
        }
        for id in remaining {
            assert_eq!(r.state().objects[id].zone, Zone::Library);
        }
    }
}

fn check_payer_trigger(
    activation: Activation,
    name: &str,
    flicker: bool,
) -> (GameRunner, ObjectId, ObjectId) {
    let source_name = match activation {
        Activation::Crew => "Getaway Car",
        Activation::Saddle => "Drover Grizzly",
        Activation::Station => unreachable!(),
    };
    let response = if flicker {
        Response::Flicker
    } else {
        Response::None
    };
    let PendingActivation {
        runner: mut r,
        source,
        payer,
        entry_id,
        ..
    } = activation.activate(source_name, name, response);

    // CR 702.122b + CR 702.171c: the creature paid the cost even if the
    // permanent it crewed or saddled has since left the battlefield.
    resolve(&mut r, entry_id, [P0, P1]);
    assert_eq!(r.state().stack.len(), 1, "{name} {activation:?}");
    let trigger = &r.state().stack[0];
    assert_eq!(trigger.source_id, payer);
    assert_eq!(trigger.controller, P0);
    let StackEntryKind::TriggeredAbility {
        trigger_event: Some(event),
        ..
    } = &trigger.kind
    else {
        panic!("expected {name}'s triggered ability");
    };
    let (recipient, creatures) = match (activation, event) {
        (
            Activation::Crew,
            GameEvent::VehicleCrewed {
                vehicle_id,
                creatures,
                ..
            },
        ) => (vehicle_id, creatures),
        (
            Activation::Saddle,
            GameEvent::Saddled {
                mount_id,
                creatures,
                ..
            },
        ) => (mount_id, creatures),
        _ => panic!("unexpected trigger event: {event:?}"),
    };
    assert_eq!(creatures, &[payer]);
    assert_eq!(*recipient, (!flicker).then_some(source));
    let log =
        engine::game::log::resolve_log_entries(std::slice::from_ref(event), r.state(), r.state());
    assert_eq!(log.len(), usize::from(!flicker));
    let views = engine::game::derived_views::derive_views(r.state(), Some(P0));
    let context = &views.stack_entry_details[&trigger.id].trigger_context;
    let subject = if flicker {
        PaymentSubjectView::CostOnly
    } else {
        PaymentSubjectView::Permanent
    };
    let event = match activation {
        Activation::Crew => TriggerContextEvent::VehicleCrewed {
            creatures: 1,
            subject,
        },
        Activation::Saddle => TriggerContextEvent::Saddled {
            creatures: 1,
            subject,
        },
        Activation::Station => unreachable!(),
    };
    assert_eq!(
        context.as_slice(),
        &[TriggerContextDisplay {
            event,
            object_id: None,
            player: None
        }]
    );
    let trigger_id = trigger.id;
    resolve(&mut r, trigger_id, [P0, P1]);
    assert!(r.state().stack.is_empty());

    // CR 400.7 + CR 608.2k: neither the effect of the activation nor
    // the payer's reference to that permanent follows it through exile.
    let permanent = &r.state().objects[&source];
    match activation {
        Activation::Crew => assert_eq!(
            permanent
                .card_types
                .core_types
                .contains(&CoreType::Creature),
            !flicker
        ),
        Activation::Saddle => assert_eq!(permanent.is_saddled, !flicker),
        Activation::Station => unreachable!(),
    }
    (r, source, payer)
}

// These trigger and activation controls also pass before the fix.
// The pre-existing missing keyword grants are outside their scope.
#[test]
fn payer_trigger_controls() {
    check_payer_trigger(Activation::Crew, "Gearshift Ace", false);
    check_payer_trigger(Activation::Crew, "Canyon Vaulter", false);
    check_payer_trigger(Activation::Saddle, "Canyon Vaulter", false);
}

#[test]
fn payer_trigger_gearshift_ace_after_flicker() {
    let (r, car, _) = check_payer_trigger(Activation::Crew, "Gearshift Ace", true);
    assert!(!r.state().objects[&car].has_keyword(&Keyword::FirstStrike));
}

#[test]
fn payer_trigger_canyon_vaulter_after_crew_flicker() {
    let (r, car, vaulter) = check_payer_trigger(Activation::Crew, "Canyon Vaulter", true);
    assert!(!r.state().objects[&car].has_keyword(&Keyword::Flying));
    assert!(!r.state().objects[&vaulter].has_keyword(&Keyword::Flying));
}

#[test]
fn payer_trigger_canyon_vaulter_after_saddle_flicker() {
    let (r, mount, vaulter) = check_payer_trigger(Activation::Saddle, "Canyon Vaulter", true);
    assert!(!r.state().objects[&mount].has_keyword(&Keyword::Flying));
    assert!(!r.state().objects[&vaulter].has_keyword(&Keyword::Flying));
}

// CR 400.7: the returned Canyon Vaulter is a different creature from the one that paid.
#[test]
fn departed_mount_returned_payer() {
    let db = shared_card_db().expect("printed integration cards");
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let mount = s.add_real_card(P0, "Drover Grizzly", Zone::Battlefield, db);
    let rider = s.add_real_card(P0, "Canyon Vaulter", Zone::Battlefield, db);
    let destroy = s.add_real_card(P0, "Murder", Zone::Hand, db);
    let blink = s.add_real_card(P0, "Cloudshift", Zone::Hand, db);
    for _ in 0..3 {
        s.add_basic_land(P0, ManaColor::Black);
    }
    s.add_basic_land(P0, ManaColor::White);
    let mut r = s.build();
    let before = r.state().objects[&rider].incarnation;
    r.act(Activation::Saddle.action(mount, None)).unwrap();
    assert!(matches!(&r.state().waiting_for,
        WaitingFor::SaddleMount { player: P0, mount_id, eligible_creatures, .. }
            if *mount_id == mount && eligible_creatures == &[rider]));
    r.act(Activation::Saddle.action(mount, Some(rider)))
        .unwrap();
    assert!(r.state().objects[&rider].tapped);
    assert_eq!(r.state().stack.len(), 1);
    let entry = r.state().stack[0].id;

    r.cast(destroy).target_object(mount).commit();
    resolve(&mut r, destroy, [P0, P1]);
    assert_eq!(r.state().objects[&mount].zone, Zone::Graveyard);
    r.cast(blink).target_object(rider).commit();
    resolve(&mut r, blink, [P0, P1]);
    assert_eq!(r.state().objects[&rider].zone, Zone::Battlefield);
    assert_ne!(r.state().objects[&rider].incarnation, before);
    assert_eq!(r.state().stack.len(), 1);

    let events = resolve(&mut r, entry, [P0, P1]);
    assert!(
        r.state().stack.is_empty(),
        "the returned creature did not pay"
    );
    assert!(!events
        .iter()
        .any(|event| matches!(event, GameEvent::Saddled { .. })));
}

fn saddle_with_bears(r: &mut GameRunner, mount: ObjectId, bears: ObjectId) {
    r.act(Activation::Saddle.action(mount, None)).unwrap();
    assert!(matches!(&r.state().waiting_for,
        WaitingFor::SaddleMount { player: P0, mount_id, eligible_creatures, .. }
            if *mount_id == mount && eligible_creatures.contains(&bears)));
    r.act(Activation::Saddle.action(mount, Some(bears)))
        .unwrap();
    assert!(r.state().objects[&bears].tapped);
    let first = r.state().stack[0].id;
    resolve(r, first, [P0, P1]);
    assert!(r.state().stack.is_empty());
    assert!(r.state().objects[&mount].is_saddled);
    assert_eq!(r.state().objects[&mount].saddled_by, [live_ref(r, bears)]);
}

fn live_ref(r: &GameRunner, id: ObjectId) -> ObjectIncarnationRef {
    ObjectIncarnationRef::from_object(&r.state().objects[&id])
}

// CR 702.26d + CR 702.171b: phasing preserves the already-saddled Mount.
// CR 400.7: the returned Canyon Vaulter is a different creature from the one that paid.
#[test]
fn already_saddled_phased_mount_retains_payment_history() {
    let db = shared_card_db().expect("printed integration cards");
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let mount = s.add_real_card(P0, "Drover Grizzly", Zone::Battlefield, db);
    let bears = s.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let rider = s.add_real_card(P0, "Canyon Vaulter", Zone::Battlefield, db);
    let phase = s.add_real_card(P0, "Reality Ripple", Zone::Hand, db);
    let blink = s.add_real_card(P0, "Cloudshift", Zone::Hand, db);
    s.add_basic_land(P0, ManaColor::Blue);
    s.add_basic_land(P0, ManaColor::Blue);
    s.add_basic_land(P0, ManaColor::White);
    let mut r = s.build();
    let mount_before = r.state().objects[&mount].incarnation;
    let rider_before = r.state().objects[&rider].incarnation;

    saddle_with_bears(&mut r, mount, bears);
    r.act(Activation::Saddle.action(mount, None)).unwrap();
    assert!(matches!(&r.state().waiting_for,
        WaitingFor::SaddleMount { player: P0, mount_id, eligible_creatures, .. }
            if *mount_id == mount && eligible_creatures == &[rider]));
    r.act(Activation::Saddle.action(mount, Some(rider)))
        .unwrap();
    assert!(r.state().objects[&rider].tapped);
    let second = r.state().stack[0].id;
    r.cast(phase).target_object(mount).commit();
    resolve(&mut r, phase, [P0, P1]);
    r.cast(blink).target_object(rider).commit();
    resolve(&mut r, blink, [P0, P1]);
    assert_eq!(r.state().objects[&rider].zone, Zone::Battlefield);
    assert_ne!(r.state().objects[&rider].incarnation, rider_before);
    assert_eq!(r.state().stack.len(), 1);
    assert!(r.state().objects[&mount].is_phased_out());
    assert_eq!(r.state().objects[&mount].incarnation, mount_before);

    resolve(&mut r, second, [P0, P1]);
    assert!(
        r.state().stack.is_empty(),
        "the returned creature did not pay"
    );
    assert!(r.state().objects[&mount].is_saddled);
    assert_eq!(
        r.state().objects[&mount].saddled_by,
        [
            live_ref(&r, bears),
            ObjectIncarnationRef::of(rider, rider_before)
        ]
    );
}

#[test]
fn payer_trigger_tiana_only_modifies_the_original_vehicle() {
    for flicker in [false, true] {
        let (r, car, tiana) =
            check_payer_trigger(Activation::Crew, "Tiana, Angelic Mechanic", flicker);
        assert_eq!(
            r.state().objects[&car].perpetual_mods.len(),
            usize::from(!flicker)
        );
        assert!(r.state().objects[&tiana].perpetual_mods.is_empty());
    }
}

fn pending_payer(activation: Activation, response: Response) -> PendingActivation {
    let (source, payer) = match activation {
        Activation::Crew => ("Getaway Car", "Tiana, Angelic Mechanic"),
        Activation::Saddle => ("Drover Grizzly", "Canyon Vaulter"),
        Activation::Station => unreachable!(),
    };
    let mut pending = activation.activate(source, payer, response);
    resolve(&mut pending.runner, pending.entry_id, [P0, P1]);
    let stack = &pending.runner.state().stack;
    assert_eq!(stack.len(), 1);
    assert_eq!(stack[0].source_id, pending.payer);
    assert!(matches!(
        stack[0].kind,
        StackEntryKind::TriggeredAbility { .. }
    ));
    pending.entry_id = stack[0].id;
    pending
}

fn check_payer_restore(activation: Activation) {
    for response in [Response::Flicker, Response::None] {
        let PendingActivation {
            runner,
            source,
            payer,
            entry_id,
            ..
        } = pending_payer(activation, response);
        let raw = serde_json::to_value(runner.state()).unwrap();
        let captured =
            serde_json::to_value(PersistedGameState::capture(runner.state().clone())).unwrap();
        for mut wire in [raw, captured] {
            let mut restored = GameRunner::from_state(restore(wire.clone()).unwrap());
            resolve(&mut restored, entry_id, [P0, P1]);
            assert!(restored.state().stack.is_empty());
            if matches!(activation, Activation::Crew) {
                assert_eq!(
                    restored.state().objects[&source].perpetual_mods.len(),
                    usize::from(response == Response::None)
                );
                assert!(restored.state().objects[&payer].perpetual_mods.is_empty());
            }

            // CR 400.7: the old number alone cannot distinguish the returned permanent.
            let state = if wire.get("state").is_some() {
                &mut wire["state"]
            } else {
                &mut wire
            };
            let event = &mut state["stack"][0]["kind"]["data"]["trigger_event"];
            let (kind, field) = match activation {
                Activation::Crew => ("VehicleCrewed", "vehicle_id"),
                Activation::Saddle => ("Saddled", "mount_id"),
                Activation::Station => unreachable!(),
            };
            assert_eq!(event["type"], kind);
            assert_eq!(event["data"]["creatures"], json!([payer]));
            event["data"] = json!({ (field): source, "creatures": [payer] });
            // The same old event in the journal alone cannot resume an effect.
            let mut history = serde_json::to_value(restored.state()).unwrap();
            let mut changed = 0;
            for record in history["resolved_rules_journal"]["entries"]
                .as_array_mut()
                .unwrap()
            {
                for op in ["StackPush", "StackRemoval"] {
                    if let Some(data) = record["command"].get_mut(op) {
                        let entry = &mut data["entry"];
                        if entry["id"] == json!(entry_id) {
                            entry["kind"]["data"]["trigger_event"] = event.clone();
                            changed += 1;
                        }
                    }
                }
            }
            assert_eq!(changed, 2);
            restore(history).expect("completed payer trigger in the journal");
            assert_eq!(
                restore(wire).err(),
                Some(PersistedRestoreError::UnsupportedStackObject(
                    "RESTORE_INCOMPATIBLE_PAYER_EVENT: active Crew or Saddle event is missing its recipient evidence",
                ))
            );
        }
    }
}

#[test]
fn checked_restore_rejects_legacy_crew_trigger() {
    check_payer_restore(Activation::Crew);
}

#[test]
fn checked_restore_rejects_legacy_saddle_trigger() {
    check_payer_restore(Activation::Saddle);
}

fn resolve_ability(r: &mut GameRunner, source: ObjectId) {
    let entry = r.state().stack.back().expect("ability on stack");
    assert_eq!(entry.source_id, source);
    let id = entry.id;
    resolve(r, id, [P0, P1]);
}

fn imprison(r: &mut GameRunner, prison: ObjectId, target: ObjectId, count: usize) {
    use engine::types::ability::TargetRef;
    r.cast(prison).commit();
    resolve_to_prompt(r, prison, [P0, P1]);
    // CR 603.3d: choose the target while placing Oubliette's trigger on the stack.
    let WaitingFor::TriggerTargetSelection {
        player: P0,
        source_id: Some(id),
        target_slots,
        ..
    } = &r.state().waiting_for
    else {
        panic!(
            "expected Oubliette trigger, got {:?}",
            r.state().waiting_for
        );
    };
    assert_eq!(*id, prison);
    assert_eq!(target_slots.len(), 1);
    assert_eq!(target_slots[0].legal_targets.len(), count);
    r.act(GameAction::ChooseTarget {
        target: Some(TargetRef::Object(target)),
    })
    .unwrap();
    resolve_ability(r, prison);
    assert!(r.state().objects[&target].is_phased_out());
}

fn release(r: &mut GameRunner, prison: ObjectId, disenchant: ObjectId) {
    r.cast(disenchant).target_object(prison).commit();
    resolve(r, disenchant, [P0, P1]);
    assert_eq!(r.state().objects[&prison].zone, Zone::Graveyard);
    resolve_ability(r, prison);
}

// CR 702.26b + CR 702.26d: the absent permanent misses the activation's
// effect, but it can phase back in before the payer's ability resolves.
fn check_payer_phase_in(activation: Activation) {
    use engine::types::ability::{PerpetualModification, QuantityExpr};
    let (name, actor) = match activation {
        Activation::Crew => ("Getaway Car", "Tiana, Angelic Mechanic"),
        Activation::Saddle => ("Drover Grizzly", "Canyon Vaulter"),
        Activation::Station => unreachable!(),
    };
    let db = shared_card_db().expect("printed integration cards");
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let source = s.add_real_card(P0, name, Zone::Battlefield, db);
    let payer = s.add_real_card(P0, actor, Zone::Battlefield, db);
    let bears = s.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    s.add_real_card(P0, "Vedalken Orrery", Zone::Battlefield, db);
    let prison = s.add_real_card(P0, "Oubliette", Zone::Hand, db);
    let disenchant = s.add_real_card(P0, "Disenchant", Zone::Hand, db);
    for color in [ManaColor::Black, ManaColor::White] {
        for _ in 0..4 {
            s.add_basic_land(P0, color);
        }
    }
    let mut r = s.build();
    let original = r.state().objects[&source].incarnation;
    if matches!(activation, Activation::Crew) {
        // CR 702.122a: animate the Vehicle so Oubliette can target it.
        r.act(activation.action(source, None)).unwrap();
        assert!(
            matches!(&r.state().waiting_for, WaitingFor::CrewVehicle {player:P0, vehicle_id, ..} if *vehicle_id == source)
        );
        r.act(activation.action(source, Some(bears))).unwrap();
        resolve_ability(&mut r, source);
        assert!(r.state().stack.is_empty());
        assert!(r.state().objects[&source]
            .card_types
            .core_types
            .contains(&CoreType::Creature));
    }
    r.act(activation.action(source, None)).unwrap();
    assert!(matches!((activation, &r.state().waiting_for),
        (Activation::Crew, WaitingFor::CrewVehicle {player:P0, vehicle_id:id, ..})
        | (Activation::Saddle, WaitingFor::SaddleMount {player:P0, mount_id:id, ..}) if *id == source));
    r.act(activation.action(source, Some(payer))).unwrap();
    assert!(r.state().objects[&payer].tapped);
    assert_eq!(r.state().stack.len(), 1);
    let activation_id = r.state().stack[0].id;
    imprison(&mut r, prison, source, 3);
    let events = resolve(&mut r, activation_id, [P0, P1]);
    assert!(!events.iter().any(|e| matches!(
        e,
        GameEvent::VehicleCrewed {
            vehicle_id: Some(_),
            ..
        } | GameEvent::Saddled {
            mount_id: Some(_),
            ..
        }
    )));
    assert_eq!(r.state().stack.len(), 1);
    assert_eq!(r.state().stack[0].source_id, payer);
    let entry_id = r.state().stack[0].id;
    let wire = serde_json::to_value(r.state()).unwrap();
    let mut absent = GameRunner::from_state(restore(wire).unwrap());
    assert!(absent.state().objects[&source].is_phased_out());
    assert!(!absent.state().objects[&source].is_saddled);
    resolve(&mut absent, entry_id, [P0, P1]);
    assert!(absent.state().objects[&source].perpetual_mods.is_empty());
    release(&mut r, prison, disenchant);
    assert!(r.state().objects[&source].is_phased_in());
    assert_eq!(r.state().objects[&source].incarnation, original);
    if matches!(activation, Activation::Saddle) {
        // The pre-existing missing flying grant is independent of the referent.
        let StackEntryKind::TriggeredAbility {
            trigger_event: Some(event),
            ..
        } = &r.state().stack[0].kind
        else {
            unreachable!()
        };
        let mut context = r.state().clone();
        context.current_trigger_event = Some(event.clone());
        assert_eq!(
            engine::game::targeting::resolve_event_context_target(
                &context,
                &engine::types::ability::TargetFilter::ParentTarget,
                payer
            ),
            Some(engine::types::ability::TargetRef::Object(source))
        );
    }
    resolve(&mut r, entry_id, [P0, P1]);
    assert!(r.state().stack.is_empty());
    if matches!(activation, Activation::Crew) {
        assert_eq!(
            r.state().objects[&source].perpetual_mods,
            [PerpetualModification::ModifyPowerToughness {
                power: QuantityExpr::Fixed { value: 1 },
                toughness: QuantityExpr::Fixed { value: 0 },
                keywords: Vec::new(),
            }]
        );
        assert!(r.state().objects[&payer].perpetual_mods.is_empty());
    }
}

#[test]
fn payer_trigger_tiana_after_vehicle_phases_back_in() {
    check_payer_phase_in(Activation::Crew);
}

#[test]
fn payer_trigger_canyon_vaulter_after_mount_phases_back_in() {
    check_payer_phase_in(Activation::Saddle);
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

fn check_phased_beaver(cleanup: bool) {
    use engine::game::combat::AttackTarget;
    use engine::types::ability::TargetRef;

    let db = shared_card_db().expect("printed integration cards");
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let beaver = s.add_real_card(P0, "Giant Beaver", Zone::Battlefield, db);
    let rider = s.add_real_card(P0, "Hill Giant", Zone::Battlefield, db);
    let bears = s.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let matrix = s.add_real_card(P0, "Guidelight Matrix", Zone::Battlefield, db);
    s.add_real_card(P0, "Vedalken Orrery", Zone::Battlefield, db);
    let prison = s.add_real_card(P0, "Oubliette", Zone::Hand, db);
    let disenchant = s.add_real_card(P0, "Disenchant", Zone::Hand, db);
    let reversal = s.add_real_card(P0, "Dramatic Reversal", Zone::Hand, db);
    for color in [ManaColor::Black, ManaColor::White, ManaColor::Blue] {
        for _ in 0..4 {
            s.add_basic_land(P0, color);
        }
    }
    let mut r = s.build();
    let original = r.state().objects[&beaver].incarnation;
    r.act(Activation::Saddle.action(beaver, None)).unwrap();
    assert!(matches!(&r.state().waiting_for,
        WaitingFor::SaddleMount { player: P0, mount_id, eligible_creatures, .. }
            if *mount_id == beaver && eligible_creatures == &[rider, bears]));
    r.act(Activation::Saddle.action(beaver, Some(rider)))
        .unwrap();
    assert!(r.state().objects[&rider].tapped);
    assert!(!r.state().objects[&bears].tapped);
    assert_eq!(r.state().stack.len(), 1);
    let saddle = r.state().stack[0].id;
    imprison(&mut r, prison, beaver, 3);
    resolve(&mut r, saddle, [P0, P1]);
    assert!(r.state().stack.is_empty());

    // CR 702.26b + CR 702.26d: the same permanent is absent when Saddle resolves.
    let mount = &r.state().objects[&beaver];
    assert!(mount.is_phased_out());
    assert_eq!(mount.incarnation, original);
    assert!(!mount.is_saddled);
    if cleanup {
        // CR 514.2: even an absent permanent loses its rider history at cleanup.
        assert_eq!(mount.saddled_by, [live_ref(&r, rider)]);
        r.advance_to_combat();
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::DeclareAttackers { player: P0, .. }
        ));
        r.declare_attackers(&[]).unwrap();
        r.advance_to_upkeep();
        assert_eq!(r.state().phase, Phase::Upkeep);
        assert_eq!(r.state().active_player, P1);
        assert!(r.state().objects[&beaver].is_phased_out());
        assert!(r.state().objects[&beaver].saddled_by.is_empty());
        return;
    }

    release(&mut r, prison, disenchant);
    let mount = &r.state().objects[&beaver];
    assert!(mount.is_phased_in() && mount.tapped);
    assert_eq!(mount.incarnation, original);
    assert!(!mount.is_saddled);
    r.cast(reversal).commit();
    resolve(&mut r, reversal, [P0, P1]);
    assert!(!r.state().objects[&beaver].tapped);

    // CR 702.171b + CR 702.171c: the Matrix adds the designation without another rider.
    r.act(GameAction::ActivateAbility {
        source_id: matrix,
        ability_index: 0,
        payment_mode: Default::default(),
    })
    .unwrap();
    assert_eq!(r.state().waiting_for, WaitingFor::Priority { player: P0 });
    assert_eq!(r.state().stack.len(), 1);
    assert!(
        matches!(&r.state().stack[0].kind, StackEntryKind::ActivatedAbility {source_id, ability}
        if *source_id == matrix && ability.targets == [TargetRef::Object(beaver)])
    );
    resolve_ability(&mut r, matrix);
    assert!(r.state().objects[&beaver].is_saddled);

    // CR 508.3a + CR 702.26d: on attack the original rider is the only legal target.
    r.advance_to_combat();
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::DeclareAttackers { player: P0, .. }
    ));
    r.declare_attackers(&[(beaver, AttackTarget::Player(P1))])
        .unwrap();
    assert_eq!(r.state().waiting_for, WaitingFor::Priority { player: P0 });
    assert_eq!(
        r.state().stack.len(),
        1,
        "Giant Beaver must have a legal rider"
    );
    assert!(
        matches!(&r.state().stack[0].kind, StackEntryKind::TriggeredAbility {source_id, ability, ..}
        if *source_id == beaver && ability.targets == [TargetRef::Object(rider)])
    );
    resolve_ability(&mut r, beaver);
    assert!(r.state().stack.is_empty());
    assert_eq!(
        r.state().objects[&rider]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1),
        Some(&1)
    );
    assert!(!r.state().objects[&bears]
        .counters(Reader::Outside)
        .contains_key(&CounterType::Plus1Plus1));
}

#[test]
fn phased_beaver_keeps_rider_for_attack() {
    check_phased_beaver(false);
}

#[test]
fn phased_beaver_forgets_rider_at_cleanup() {
    check_phased_beaver(true);
}

// CR 702.171c + CR 400.7: Giant Beaver's legal targets are the payers at their paying
// incarnation, including the payer of a countered activation and not a blinked payer.
#[test]
fn beaver_targets_payers_of_a_countered_activation_but_not_a_blinked_payer() {
    use engine::game::combat::AttackTarget;
    use engine::types::ability::TargetRef;

    let db = shared_card_db().expect("printed integration cards");
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let beaver = s.add_real_card(P0, "Giant Beaver", Zone::Battlefield, db);
    let bears = s.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let elves = s.add_real_card(P0, "Llanowar Elves", Zone::Battlefield, db);
    let giant = s.add_real_card(P0, "Hill Giant", Zone::Battlefield, db);
    let stifle = s.add_real_card(P0, "Stifle", Zone::Hand, db);
    let ephemerate = s.add_real_card(P0, "Ephemerate", Zone::Hand, db);
    s.add_basic_land(P0, ManaColor::Blue);
    s.add_basic_land(P0, ManaColor::White);
    let mut r = s.build();
    for creature_ids in [vec![], vec![bears, elves]] {
        r.act(GameAction::SaddleMount {
            mount_id: beaver,
            creature_ids,
        })
        .unwrap();
    }
    let first = r.state().stack[0].id;
    resolve(&mut r, first, [P0, P1]);
    assert!(r.state().objects[&beaver].is_saddled);

    r.act(Activation::Saddle.action(beaver, None)).unwrap();
    r.act(Activation::Saddle.action(beaver, Some(giant)))
        .unwrap();
    let second = r.state().stack[0].id;
    let mut events = r
        .cast(stifle)
        .target_object(second)
        .commit()
        .events()
        .to_vec();
    for _ in 0..2 {
        events.extend(r.act(GameAction::PassPriority).unwrap().events);
    }
    assert!(r.state().stack.is_empty());
    assert!(r.state().objects[&giant].tapped);
    assert!(events.iter().any(|e| matches!(e,
        GameEvent::StackResolved { object_id, outcome: StackResolutionOutcome::Countered }
            if *object_id == second)));

    let bears_before = r.state().objects[&bears].incarnation;
    r.cast(ephemerate).target_object(bears).commit();
    resolve(&mut r, ephemerate, [P0, P1]);
    assert_eq!(r.state().objects[&bears].zone, Zone::Battlefield);
    assert_ne!(r.state().objects[&bears].incarnation, bears_before);

    r.advance_to_combat();
    r.declare_attackers(&[(beaver, AttackTarget::Player(P1))])
        .unwrap();
    let WaitingFor::TriggerTargetSelection {
        player,
        target_slots,
        selection,
        ..
    } = &r.state().waiting_for
    else {
        panic!("expected Giant Beaver's target prompt");
    };
    assert_eq!(*player, P0);
    assert_eq!(
        target_slots[selection.current_slot].legal_targets,
        [TargetRef::Object(elves), TargetRef::Object(giant)]
    );
    r.act(GameAction::ChooseTarget {
        target: Some(TargetRef::Object(giant)),
    })
    .unwrap();
    resolve_ability(&mut r, beaver);
    let plus_ones = |id: ObjectId| {
        r.state().objects[&id]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1)
            .copied()
    };
    assert_eq!(plus_ones(giant), Some(1));
    assert_eq!(plus_ones(bears), None);
    assert_eq!(plus_ones(elves), None);
}

// CR 702.171c + CR 400.7: a payer that left after paying stays recorded at its paying incarnation.
#[test]
fn saddle_saved_after_its_payer_blinked_restores_with_the_payer_recorded() {
    let db = shared_card_db().expect("printed integration cards");
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let beaver = s.add_real_card(P0, "Giant Beaver", Zone::Battlefield, db);
    let giant = s.add_real_card(P0, "Hill Giant", Zone::Battlefield, db);
    let ephemerate = s.add_real_card(P0, "Ephemerate", Zone::Hand, db);
    s.add_basic_land(P0, ManaColor::White);
    let mut r = s.build();
    r.act(Activation::Saddle.action(beaver, None)).unwrap();
    r.act(Activation::Saddle.action(beaver, Some(giant)))
        .unwrap();
    let entry = r.state().stack[0].id;
    let giant_before = r.state().objects[&giant].incarnation;
    r.cast(ephemerate).target_object(giant).commit();
    resolve(&mut r, ephemerate, [P0, P1]);
    assert_eq!(r.state().stack.len(), 1);
    assert_eq!(r.state().stack[0].id, entry);
    assert_eq!(r.state().objects[&giant].zone, Zone::Battlefield);
    assert_ne!(r.state().objects[&giant].incarnation, giant_before);

    let raw = serde_json::to_value(r.state()).unwrap();
    let captured = serde_json::to_value(PersistedGameState::capture(r.state().clone())).unwrap();
    for wire in [raw, captured] {
        let mut restored = GameRunner::from_state(restore(wire).expect("current save"));
        resolve(&mut restored, entry, [P0, P1]);
        let mount = &restored.state().objects[&beaver];
        assert!(mount.is_saddled);
        assert_eq!(
            mount.saddled_by,
            [ObjectIncarnationRef::of(giant, giant_before)]
        );
    }
}

const MISSING_SOURCE: PersistedRestoreError = PersistedRestoreError::UnsupportedStackObject(
    "RESTORE_INCOMPATIBLE_KEYWORD_SOURCE: pending Crew, Saddle or Station is missing its source incarnation",
);
const UNRECORDED_SADDLERS: PersistedRestoreError = PersistedRestoreError::UnsupportedStackObject(
    "RESTORE_INCOMPATIBLE_SADDLE_PAYERS: a Saddle ability on the stack was saved by an older version that did not record which creatures paid for it",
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum CopiedSaddle {
    Unchanged,
    PhaseOut,
    Flicker,
    FlickerAfterReport,
    FlickerAfterSilentCopy,
}

// CR 707.10 + CR 702.171c: copying Saddle doesn't tap Canyon Vaulter again.
fn check_copied_saddle(case: CopiedSaddle) {
    use engine::types::ability::TargetRef;
    use CopiedSaddle::*;

    let db = shared_card_db().expect("printed integration cards");
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let mount = s.add_real_card(P0, "Drover Grizzly", Zone::Battlefield, db);
    let rider = s.add_real_card(P0, "Canyon Vaulter", Zone::Battlefield, db);
    let engine = s.add_real_card(P0, "Lithoform Engine", Zone::Battlefield, db);
    let spell = match case {
        Unchanged => None,
        PhaseOut => Some(s.add_real_card(P0, "Reality Ripple", Zone::Hand, db)),
        Flicker | FlickerAfterReport | FlickerAfterSilentCopy => {
            Some(s.add_real_card(P0, "Ghostly Flicker", Zone::Hand, db))
        }
    };
    let bears = (case == FlickerAfterSilentCopy)
        .then(|| s.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db));
    let island = s.add_basic_land(P0, ManaColor::Blue);
    for _ in 0..4 {
        s.add_basic_land(P0, ManaColor::Blue);
    }
    let mut r = s.build();
    let before = r.state().objects[&mount].incarnation;
    if let Some(bears) = bears {
        saddle_with_bears(&mut r, mount, bears);
    }
    assert!(!r.state().objects[&rider].tapped);
    r.act(Activation::Saddle.action(mount, None)).unwrap();
    assert!(matches!(&r.state().waiting_for,
        WaitingFor::SaddleMount { player: P0, mount_id, eligible_creatures, .. }
            if *mount_id == mount && eligible_creatures == &[rider]));
    r.act(Activation::Saddle.action(mount, Some(rider)))
        .unwrap();
    assert!(r.state().objects[&rider].tapped);
    assert_eq!(r.state().stack.len(), 1);
    let original = r.state().stack[0].id;
    assert!(
        matches!(&r.state().stack[0].kind, StackEntryKind::KeywordAction {
        action: KeywordAction::Saddle { paid_creature_ids, .. }
    } if paid_creature_ids == &[rider])
    );

    r.act(GameAction::ActivateAbility {
        source_id: engine,
        ability_index: 0,
        payment_mode: Default::default(),
    })
    .unwrap();
    if let WaitingFor::TargetSelection {
        player: P0,
        target_slots,
        ..
    } = &r.state().waiting_for
    {
        assert_eq!(target_slots.len(), 1);
        assert_eq!(target_slots[0].legal_targets, [TargetRef::Object(original)]);
        r.act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(original)),
        })
        .unwrap();
    }
    assert_eq!(r.state().stack.len(), 2);
    let ability = &r.state().stack[1];
    assert_eq!(ability.source_id, engine);
    assert_eq!(
        ability.ability().unwrap().targets,
        [TargetRef::Object(original)]
    );
    let id = ability.id;
    resolve(&mut r, id, [P0, P1]);
    assert_eq!(r.state().stack.len(), 2);
    let copy = r.state().stack[1].id;
    assert_ne!(copy, original);
    assert_eq!(r.state().stack[1].kind, r.state().stack[0].kind);

    // CR 117.3b: the active player gets priority again after the copy resolves.
    let (respond_to, reporter, mount_id) = match case {
        Unchanged => (copy, copy, Some(mount)),
        PhaseOut | Flicker => (copy, copy, None),
        FlickerAfterReport => (original, copy, Some(mount)),
        FlickerAfterSilentCopy => (original, original, None),
    };
    let flicker = matches!(case, Flicker | FlickerAfterReport | FlickerAfterSilentCopy);
    let report = GameEvent::Saddled {
        mount_id,
        source: Some(ObjectIncarnationRef::of(mount, before)),
        creatures: vec![rider],
    };
    for (entry, remaining) in [(copy, 1), (original, 0)] {
        if let Some(spell) = spell.filter(|_| entry == respond_to) {
            let land_before = r.state().objects[&island].incarnation;
            if flicker {
                r.cast(spell).target_objects(&[mount, island]).commit();
            } else {
                r.cast(spell).target_object(mount).commit();
            }
            resolve(&mut r, spell, [P0, P1]);
            assert_eq!(r.state().objects[&spell].zone, Zone::Graveyard);
            assert_eq!(
                r.state().objects[&island].incarnation != land_before,
                flicker
            );
            let permanent = &r.state().objects[&mount];
            assert_eq!(permanent.zone, Zone::Battlefield);
            assert_eq!(permanent.incarnation != before, flicker);
            assert_eq!(permanent.is_phased_out(), case == PhaseOut);
            assert!(!permanent.is_saddled);
        }
        let events = resolve(&mut r, entry, [P0, P1]);
        let reports = events
            .iter()
            .filter(|e| matches!(e, GameEvent::Saddled { .. }));
        assert!(
            reports.eq((entry == reporter).then_some(&report)),
            "{events:?}"
        );
        if entry == copy {
            let saved =
                serde_json::to_value(PersistedGameState::capture(r.state().clone())).unwrap();
            let restored = restore(saved).expect("pending original Saddle after copy resolution");
            assert_eq!(restored.stack, r.state().stack);
            assert_eq!(restored.stack[0].id, original);
            let pending = (reporter == original).then_some(rider);
            assert!(
                matches!(&restored.stack[0].kind, StackEntryKind::KeywordAction {
                action: KeywordAction::Saddle { source, paid_creature_ids }
            } if *source == ObjectIncarnationRef::of(mount, before)
                && paid_creature_ids.as_slice() == pending.as_slice())
            );
            if let Some(bears) = bears {
                assert!(restored.objects[&mount].is_saddled);
                assert_eq!(
                    restored.objects[&mount].saddled_by,
                    [live_ref(&r, bears), live_ref(&r, rider)]
                );
            }
            r = GameRunner::from_state(restored);
        }
        if entry == reporter {
            assert_eq!(r.state().stack.len(), remaining + 1);
            let trigger = r.state().stack.back().unwrap();
            assert_eq!(trigger.source_id, rider);
            assert_eq!(trigger.controller, P0);
            let StackEntryKind::TriggeredAbility {
                trigger_event: Some(event),
                ..
            } = &trigger.kind
            else {
                panic!("expected Canyon Vaulter's triggered ability");
            };
            assert_eq!(event, &report);
            let id = trigger.id;
            resolve(&mut r, id, [P0, P1]);
        }
        assert_eq!(r.state().stack.len(), remaining);
    }
    let permanent = &r.state().objects[&mount];
    assert_eq!(permanent.zone, Zone::Battlefield);
    assert_eq!(permanent.incarnation != before, flicker);
    assert_eq!(permanent.is_phased_out(), case == PhaseOut);
    assert_eq!(permanent.is_saddled, case == Unchanged);
    if flicker {
        assert!(permanent.saddled_by.is_empty());
        assert!(!permanent.has_keyword(&Keyword::Flying));
        assert!(!r.state().objects[&rider].has_keyword(&Keyword::Flying));
    } else {
        assert_eq!(permanent.saddled_by, [live_ref(&r, rider)]);
    }
}

#[test]
fn copied_saddle_unchanged() {
    check_copied_saddle(CopiedSaddle::Unchanged);
}

#[test]
fn copied_saddle_after_flicker() {
    check_copied_saddle(CopiedSaddle::Flicker);
}

#[test]
fn copied_saddle_after_phase_out() {
    check_copied_saddle(CopiedSaddle::PhaseOut);
}

#[test]
fn copied_saddle_flicker_after_payment_report() {
    check_copied_saddle(CopiedSaddle::FlickerAfterReport);
}

#[test]
fn copied_saddle_flicker_after_silent_copy() {
    check_copied_saddle(CopiedSaddle::FlickerAfterSilentCopy);
}
