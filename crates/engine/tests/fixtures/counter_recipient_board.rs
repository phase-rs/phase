// The boards and the per-viewer check behind every layer's counter-stamp test. The engine filter,
// engine-wasm, server-core and phase-server each include this file and pass in what they deliver.

use engine::database::card_db::CardDatabase;
use engine::game::combat::AttackTarget;
use engine::game::scenario::{GameRunner, GameScenario};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::{AlternativeCastDecision, GameAction};
use engine::types::events::GameEvent;
use engine::types::game_state::{GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use serde_json::Value;

const OWNER: PlayerId = PlayerId(0);
const FOE: PlayerId = PlayerId(1);

/// Four seats, and every event of the later turn on which Flamewar may attack, from its first
/// main phase on: intel counters on two cards exiled face down, Battlegrowth on a Bears that
/// Cloudshift blinked, Fate Transfer moving that counter to another Bears, and Unexpected Fangs on
/// a manifested card, with All Will Be One's trigger for both of its counters still on the stack.
pub struct Board {
    pub state: GameState,
    pub events: Vec<GameEvent>,
    blinked: ObjectId,
    /// The Bears that the blinked one's counter was moved to.
    receiver: ObjectId,
    /// The manifested permanent and the name of its card.
    manifested: (ObjectId, String),
    /// The exiled cards and their names.
    intel: Vec<(ObjectId, String)>,
    one: ObjectId,
}

/// Every counter event anywhere in `value`, as (type, object, count, stamp).
fn counter_events(value: &Value) -> Vec<(String, u64, u64, Option<u64>)> {
    match value {
        Value::Array(items) => items.iter().flat_map(counter_events).collect(),
        Value::Object(fields) => {
            let kind = fields.get("type").and_then(Value::as_str);
            if let Some(kind @ ("CounterAdded" | "CounterRemoved")) = kind {
                let data = &fields["data"];
                return vec![(
                    kind.to_string(),
                    data["object_id"].as_u64().expect("an object id"),
                    data["count"].as_u64().expect("a count"),
                    data.get("battlefield_incarnation")
                        .map(|stamp| stamp.as_u64().expect("a present stamp is a number")),
                )];
            }
            fields.values().flat_map(counter_events).collect()
        }
        _ => Vec::new(),
    }
}

fn act(runner: &mut GameRunner, action: GameAction, events: &mut Vec<GameEvent>) {
    let shown = format!("{action:?}");
    let result = runner
        .act(action)
        .unwrap_or_else(|error| panic!("{shown} rejected: {error:?}"));
    events.extend(result.events);
}

/// Passes priority without attacking or blocking, aiming triggers at `FOE`, until `done`.
fn pass_until(
    runner: &mut GameRunner,
    events: &mut Vec<GameEvent>,
    done: impl Fn(&GameState) -> bool,
) {
    // A round of four turns takes the most passes.
    for _ in 0..400 {
        if done(runner.state()) {
            return;
        }
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
                assignments: vec![],
            },
            WaitingFor::TriggerTargetSelection { .. } => GameAction::ChooseTarget {
                target: Some(TargetRef::Player(FOE)),
            },
            other => panic!("the board has no answer to {other:?}"),
        };
        act(runner, action, events);
    }
    panic!("the board did not get there");
}

/// Exactly the next cast's mana, so no payment can take another cast's color.
fn add_mana(runner: &mut GameRunner, colors: &[ManaType]) {
    for color in colors {
        let unit = ManaUnit::new(*color, ObjectId(0), false, vec![]);
        let _ = runner.state_mut().add_mana_to_pool(OWNER, unit);
    }
}

fn at_empty_priority(state: &GameState) -> bool {
    state.stack.is_empty() && matches!(state.waiting_for, WaitingFor::Priority { .. })
}

pub fn board(db: &CardDatabase) -> Board {
    let mut scenario = GameScenario::new_n_player(4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let one = scenario.add_real_card(OWNER, "All Will Be One", Zone::Battlefield, db);
    let bears = scenario.add_real_card(OWNER, "Grizzly Bears", Zone::Battlefield, db);
    let receiver = scenario.add_real_card(OWNER, "Grizzly Bears", Zone::Battlefield, db);
    let flamewar = scenario.add_real_card(OWNER, "Flamewar, Brash Veteran", Zone::Hand, db);
    let cloudshift = scenario.add_real_card(OWNER, "Cloudshift", Zone::Hand, db);
    let summons = scenario.add_real_card(OWNER, "Soul Summons", Zone::Hand, db);
    let growth = scenario.add_real_card(OWNER, "Battlegrowth", Zone::Hand, db);
    let transfer = scenario.add_real_card(OWNER, "Fate Transfer", Zone::Hand, db);
    let fangs = scenario.add_real_card(OWNER, "Unexpected Fangs", Zone::Hand, db);
    // One card for each seat's draw while the turn comes round. The first card added is on top.
    let draws = [0, 1, 2, 3]
        .map(|seat| scenario.add_real_card(PlayerId(seat), "Forest", Zone::Library, db));
    // Names found nowhere else on the board.
    let library: Vec<(ObjectId, String)> = [
        "Serra Angel",
        "Hill Giant",
        "Air Elemental",
        "Colossal Dreadmaw",
    ]
    .map(|name| {
        let id = scenario.add_real_card(OWNER, name, Zone::Library, db);
        (id, name.to_string())
    })
    .into();
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    let mut events = Vec::new();

    add_mana(&mut runner, &[ManaType::Black, ManaType::Red]);
    runner
        .cast(flamewar)
        .alternative_cast(AlternativeCastDecision::Alternative)
        .resolve();
    // CR 302.6: Flamewar has no haste, so it attacks on its controller's next turn.
    let cast_on = runner.state().turn_number;
    pass_until(&mut runner, &mut events, |state| {
        state.turn_number > cast_on
            && state.active_player == OWNER
            && state.phase == Phase::PreCombatMain
            && at_empty_priority(state)
    });
    let in_hand = |id: &ObjectId| runner.state().objects[id].zone == Zone::Hand;
    assert!(draws.iter().all(in_hand), "every seat drew its Forest");
    events.clear();
    events.extend(runner.advance_to_phase_collecting_events(Phase::DeclareAttackers));
    let attack = runner
        .declare_attackers(&[(flamewar, AttackTarget::Player(FOE))])
        .expect("Flamewar attacks");
    events.extend(attack.events);
    pass_until(&mut runner, &mut events, |state| {
        state.phase == Phase::PostCombatMain && at_empty_priority(state)
    });

    add_mana(&mut runner, &[ManaType::White]);
    let cast = runner.cast(cloudshift).target_object(bears).resolve();
    events.extend_from_slice(cast.events());
    add_mana(&mut runner, &[ManaType::Green]);
    let cast = runner.cast(growth).target_object(bears).commit();
    events.extend_from_slice(cast.events());
    pass_until(&mut runner, &mut events, at_empty_priority);
    add_mana(&mut runner, &[ManaType::Blue, ManaType::Blue]);
    let cast = runner
        .cast(transfer)
        .target_objects(&[bears, receiver])
        .commit();
    events.extend_from_slice(cast.events());
    pass_until(&mut runner, &mut events, at_empty_priority);
    add_mana(&mut runner, &[ManaType::White, ManaType::White]);
    let cast = runner.cast(summons).resolve();
    events.extend_from_slice(cast.events());
    let on_top = library
        .iter()
        .find(|(id, _)| runner.state().objects[id].zone == Zone::Battlefield);
    let manifested = on_top.cloned().expect("Soul Summons manifested a card");
    add_mana(&mut runner, &[ManaType::Black, ManaType::Black]);
    let cast = runner.cast(fangs).target_object(manifested.0).commit();
    events.extend_from_slice(cast.events());
    pass_until(&mut runner, &mut events, |state| {
        matches!(state.waiting_for, WaitingFor::Priority { .. })
            && state.stack.iter().any(|entry| entry.source_id == one)
    });

    let state = runner.state().clone();
    assert!(state.objects[&manifested.0].face_down);
    let intel: Vec<_> = library
        .iter()
        .filter(|(id, _)| state.objects[id].zone == Zone::Exile)
        .cloned()
        .collect();
    assert_eq!(intel.len(), 2, "Flamewar dealt 2 combat damage");
    assert!(intel.iter().all(|(id, _)| state.objects[id].face_down));
    Board {
        state,
        events,
        blinked: bears,
        receiver,
        manifested,
        intel,
        one,
    }
}

impl Board {
    /// The same board while `controller` controls the turn of the manifesting player.
    pub fn controlled_by(&self, controller: PlayerId) -> GameState {
        let mut state = self.state.clone();
        state.turn_decision_controller = Some(controller);
        state
    }

    /// CR 400.7 + CR 708.5: what one viewer is sent. The events name each permanent's incarnation
    /// as that viewer's own state shows it, a card outside the battlefield has no number, and only
    /// a viewer who may look (`may_look`) learns the manifested card's name.
    pub fn assert_view(&self, viewer: PlayerId, may_look: bool, events: &Value, state: &Value) {
        let on = |id: ObjectId| -> Vec<(String, u64, u64, Option<u64>)> {
            // Only the delivered events themselves, not copies inside another event.
            events
                .as_array()
                .expect("an event list")
                .iter()
                .filter(|event| {
                    matches!(
                        event["type"].as_str(),
                        Some("CounterAdded" | "CounterRemoved")
                    )
                })
                .flat_map(counter_events)
                .filter(|(_, object, ..)| *object == id.0)
                .collect()
        };
        let object = |id: ObjectId| &state["objects"][id.0.to_string()];
        let one = |kind: &str, id: ObjectId, stamp| (kind.to_string(), id.0, 1, stamp);

        for (id, kinds) in [
            (self.blinked, &["CounterAdded", "CounterRemoved"][..]),
            (self.receiver, &["CounterAdded"][..]),
            (self.manifested.0, &["CounterAdded", "CounterAdded"][..]),
        ] {
            assert!(object(id).is_object(), "{viewer:?} has {id:?}");
            let shown = object(id).get("incarnation").map_or(0, |incarnation| {
                incarnation.as_u64().expect("an incarnation is a number")
            });
            let live = self.state.objects[&id].incarnation;
            assert_eq!(shown, live, "{viewer:?} sees the live number of {id:?}");
            let changes: Vec<_> = kinds.iter().map(|kind| one(kind, id, Some(live))).collect();
            assert_eq!(on(id), changes, "{viewer:?} on {id:?}");
        }

        // CR 708.5: face-down cards in exile may not be looked at, by their owner either.
        for (id, name) in &self.intel {
            let intel = [one("CounterAdded", *id, None)];
            assert_eq!(on(*id), intel, "{viewer:?} on {id:?}");
            assert!(object(*id).is_object(), "{viewer:?} has {id:?}");
            assert!(
                !object(*id).to_string().contains(name.as_str()),
                "{viewer:?} learns {name}"
            );
        }

        let (manifested, name) = &self.manifested;
        let entries: Vec<&Value> = state["stack"]
            .as_array()
            .expect("a stack")
            .iter()
            .filter(|entry| entry["source_id"] == self.one.0)
            .collect();
        let [entry] = entries[..] else {
            panic!(
                "{viewer:?} sees one All Will Be One trigger, got {}",
                entries.len()
            );
        };
        let placed = on(*manifested);
        let retained = counter_events(entry);
        assert!(
            !retained.is_empty(),
            "{viewer:?}: the trigger holds its event"
        );
        for held in retained {
            assert!(placed.contains(&held), "{viewer:?}: the held copy {held:?}");
        }
        // The trigger covers both counters, so the state holds its whole batch by stack entry.
        let batch = &state["stack_trigger_event_batches"][entry["id"].to_string()];
        assert_eq!(counter_events(batch), placed, "{viewer:?}: the held batch");
        if may_look {
            assert_eq!(object(*manifested)["name"], name.as_str(), "{viewer:?}");
        } else {
            let about = events
                .as_array()
                .expect("an event list")
                .iter()
                .filter(|event| event["data"]["object_id"] == manifested.0);
            for shown in about.chain([object(*manifested), entry, batch]) {
                assert!(
                    !shown.to_string().contains(name.as_str()),
                    "{viewer:?} learns {name}: {shown}"
                );
            }
        }
    }
}
