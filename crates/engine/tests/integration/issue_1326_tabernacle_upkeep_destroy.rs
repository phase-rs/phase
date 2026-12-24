//! Regression for GitHub issue #1326 — Tabernacle-granted upkeep triggers must
//! destroy creatures when the {1} upkeep cost is not paid.

use engine::game::layers::{flush_layers, mark_layers_full};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::triggers::process_triggers;
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::events::{GameEvent, StackResolutionOutcome};
use engine::types::game_state::{PersistedGameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const TABERNACLE_ORACLE: &str =
    "All creatures have \"At the beginning of your upkeep, destroy this creature unless you pay {1}.\"";

fn patch_tabernacle_as_land(
    state: &mut engine::types::game_state::GameState,
    tabernacle: ObjectId,
) {
    let tab = state.objects.get_mut(&tabernacle).unwrap();
    tab.card_types.core_types = vec![CoreType::Land];
    tab.base_card_types.core_types = vec![CoreType::Land];
    tab.set_power(None);
    tab.set_toughness(None);
    tab.set_copiable_base_power(None);
    tab.set_copiable_base_toughness(None);
}

fn decline_bear_upkeep_and_assert_destroyed(
    runner: &mut engine::game::scenario::GameRunner,
    bear: ObjectId,
) {
    runner.advance_until_stack_empty();
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::UnlessPayment { .. }),
        "Bear upkeep trigger must stop at unless payment, got {:?}",
        runner.state().waiting_for
    );

    runner
        .act(GameAction::PayUnlessCost { pay: false })
        .expect("decline upkeep payment");
    runner.advance_until_stack_empty();

    assert_eq!(
        runner.state().objects[&bear].zone,
        Zone::Graveyard,
        "declining Tabernacle upkeep must destroy the creature"
    );
}

#[test]
fn tabernacle_static_parses_grant_trigger_with_unless_pay() {
    use engine::parser::oracle_static::parse_static_line;
    use engine::types::ability::ContinuousModification;

    let def = parse_static_line(TABERNACLE_ORACLE).expect("Tabernacle static must parse");
    let grant = def
        .modifications
        .iter()
        .find_map(|m| match m {
            ContinuousModification::GrantTrigger { trigger } => Some(trigger),
            _ => None,
        })
        .expect("Tabernacle must parse as GrantTrigger");
    assert!(
        grant.unless_pay.is_some(),
        "granted upkeep trigger must carry unless_pay, got {:?}",
        grant.unless_pay
    );
}

#[test]
fn tabernacle_grant_trigger_survives_consecutive_layer_flush() {
    let mut scenario = GameScenario::new();
    let tabernacle = scenario
        .add_creature_from_oracle(
            P0,
            "The Tabernacle at Pendrell Vale",
            0,
            0,
            TABERNACLE_ORACLE,
        )
        .id();
    let bear = scenario.add_creature(P0, "Bear", 2, 2).id();

    let mut runner = scenario.build();
    patch_tabernacle_as_land(runner.state_mut(), tabernacle);

    mark_layers_full(runner.state_mut());
    flush_layers(runner.state_mut());
    mark_layers_full(runner.state_mut());
    flush_layers(runner.state_mut());

    assert!(
        runner
            .state()
            .objects
            .get(&bear)
            .unwrap()
            .trigger_definitions
            .as_slice()
            .iter()
            .any(|t| t.definition.unless_pay.is_some()),
        "Tabernacle GrantTrigger must survive back-to-back layer flushes"
    );
}

#[test]
fn tabernacle_creature_destroyed_when_upkeep_cost_declined_shape() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::Untap);

    let tabernacle = scenario
        .add_creature_from_oracle(
            P0,
            "The Tabernacle at Pendrell Vale",
            0,
            0,
            TABERNACLE_ORACLE,
        )
        .id();
    let bear = scenario.add_creature(P0, "Bear", 2, 2).id();

    let mut runner = scenario.build();
    patch_tabernacle_as_land(runner.state_mut(), tabernacle);
    mark_layers_full(runner.state_mut());
    flush_layers(runner.state_mut());

    runner.state_mut().phase = Phase::Upkeep;
    runner.state_mut().active_player = P0;
    process_triggers(
        runner.state_mut(),
        &[GameEvent::PhaseChanged {
            phase: Phase::Upkeep,
        }],
    );

    decline_bear_upkeep_and_assert_destroyed(&mut runner, bear);
}

#[test]
fn tabernacle_creature_destroyed_after_upkeep_sba_and_phase_triggers_shape() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::Upkeep);

    let tabernacle = scenario
        .add_creature_from_oracle(
            P0,
            "The Tabernacle at Pendrell Vale",
            0,
            0,
            TABERNACLE_ORACLE,
        )
        .id();
    let bear = scenario.add_creature(P0, "Bear", 2, 2).id();

    let mut runner = scenario.build();
    patch_tabernacle_as_land(runner.state_mut(), tabernacle);
    mark_layers_full(runner.state_mut());
    flush_layers(runner.state_mut());

    let mut sba_events = Vec::new();
    engine::game::sba::check_state_based_actions(runner.state_mut(), &mut sba_events);
    assert!(
        sba_events.is_empty(),
        "Tabernacle land must not die to zero-toughness SBAs, got {sba_events:?}"
    );

    process_triggers(
        runner.state_mut(),
        &[GameEvent::PhaseChanged {
            phase: Phase::Upkeep,
        }],
    );

    decline_bear_upkeep_and_assert_destroyed(&mut runner, bear);
}

#[test]
fn tabernacle_creature_destroyed_via_upkeep_auto_advance() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::Upkeep);

    let tabernacle = scenario
        .add_creature_from_oracle(
            P0,
            "The Tabernacle at Pendrell Vale",
            0,
            0,
            TABERNACLE_ORACLE,
        )
        .id();
    let bear = scenario.add_creature(P0, "Bear", 2, 2).id();

    let mut runner = scenario.build();
    patch_tabernacle_as_land(runner.state_mut(), tabernacle);
    mark_layers_full(runner.state_mut());

    let mut events = Vec::new();
    let waiting = engine::game::turns::auto_advance(runner.state_mut(), &mut events);
    runner.state_mut().waiting_for = waiting;

    decline_bear_upkeep_and_assert_destroyed(&mut runner, bear);
}

fn terminal_outcomes(events: &[GameEvent], entry: ObjectId) -> Vec<StackResolutionOutcome> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::StackResolved { object_id, outcome } if *object_id == entry => {
                Some(*outcome)
            }
            _ => None,
        })
        .collect()
}

fn restored(runner: &GameRunner) -> GameRunner {
    let saved = serde_json::to_vec(&PersistedGameState::capture(runner.state().clone())).unwrap();
    let mut state = serde_json::from_slice::<PersistedGameState>(&saved)
        .unwrap()
        .into_game_state()
        .unwrap();
    state.state_revision = runner.state().state_revision;
    GameRunner::from_state(state)
}

fn bear_upkeep_offer(
    replace_destruction: bool,
) -> (GameRunner, ObjectId, ObjectId, Vec<GameEvent>) {
    let cards = crate::support::shared_card_db().unwrap();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::Untap);
    scenario.add_real_card(
        P0,
        "The Tabernacle at Pendrell Vale",
        Zone::Battlefield,
        cards,
    );
    let bear = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, cards);
    let forest = scenario.add_real_card(P0, "Forest", Zone::Battlefield, cards);
    if replace_destruction {
        for _ in 0..2 {
            scenario.add_real_card(P1, "Rest in Peace", Zone::Battlefield, cards);
        }
    }
    let mut runner = scenario.build();
    let mut events = runner.advance_to_phase_collecting_events(Phase::Upkeep);
    let entry = runner
        .state()
        .stack
        .back()
        .expect("the Bear's upkeep trigger is on the stack");
    assert_eq!(entry.source_id, bear);
    assert_eq!(entry.controller, P0);
    assert!(entry.ability().unwrap().targets.is_empty());
    let id = entry.id;
    assert_ne!(id, bear);
    let (_, _, actions) = engine::ai_support::legal_actions_full(runner.state());
    let mana = actions[&forest]
        .iter()
        .find(|a| matches!(a, GameAction::TapLandForMana { .. }))
        .unwrap()
        .clone();
    events.extend(runner.act(mana).unwrap().events);
    for _ in 0..2 {
        events.extend(runner.act(GameAction::PassPriority).unwrap().events);
    }
    assert!(matches!(&runner.state().waiting_for,
        WaitingFor::UnlessPayment { player: P0, pending_effect, .. }
            if pending_effect.source_id == bear && matches!(pending_effect.effect, engine::types::ability::Effect::Destroy { .. })));
    assert_eq!(runner.state().objects[&bear].zone, Zone::Battlefield);
    (runner, bear, id, events)
}

fn assert_report_after_departure(
    events: &[GameEvent],
    bear: ObjectId,
    destination: Zone,
    entry: ObjectId,
) {
    let departure = events
        .iter()
        .position(|event| {
            matches!(event,
        GameEvent::ZoneChanged { object_id, from: Some(Zone::Battlefield), to, .. }
            if *object_id == bear && *to == destination)
        })
        .expect("destruction delivers the Bear");
    assert!(terminal_outcomes(&events[..departure], entry).is_empty());
    assert_eq!(
        terminal_outcomes(&events[departure + 1..], entry),
        [StackResolutionOutcome::Resolved]
    );
}

// CR 118.12a + CR 608.2c: deciding whether to pay and performing the unpaid consequence
// belong to the same upkeep instruction.
fn tabernacle_terminal_report(pay: bool) {
    let (mut runner, bear, entry, offer) = bear_upkeep_offer(false);
    let mut replay = restored(&runner);
    let answer = GameAction::PayUnlessCost { pay };
    let result = runner.act(answer.clone()).unwrap();
    let restored_result = replay.act(answer).unwrap();
    assert_eq!(result.events, restored_result.events);
    assert_eq!(runner.state(), replay.state());
    assert_eq!(
        runner.state().objects[&bear].zone,
        if pay {
            Zone::Battlefield
        } else {
            Zone::Graveyard
        }
    );
    assert!(
        terminal_outcomes(&offer, entry).is_empty(),
        "trigger completion at the payment offer"
    );
    if pay {
        assert_eq!(
            terminal_outcomes(&result.events, entry),
            [StackResolutionOutcome::Resolved]
        );
    } else {
        assert_report_after_departure(&result.events, bear, Zone::Graveyard, entry);
    }
}

#[test]
fn tabernacle_reports_only_after_upkeep_payment() {
    tabernacle_terminal_report(true);
}

#[test]
fn tabernacle_reports_only_after_upkeep_decline() {
    tabernacle_terminal_report(false);
}

#[test]
fn tabernacle_payment_keeps_its_completion_private_and_bound_to_its_source() {
    let (mut runner, bear, entry, _) = bear_upkeep_offer(false);
    let archive =
        serde_json::to_value(PersistedGameState::capture(runner.state().clone())).unwrap();
    let payment = "/state/waiting_for/data/pending_effect/terminal_report";
    let obligation = archive
        .pointer(payment)
        .expect("the genuine pending payment owns this trigger's terminal report");
    assert_eq!(obligation["object_id"], serde_json::json!(entry));
    assert_eq!(obligation["source_id"], serde_json::json!(bear));
    for viewer in [Some(P0), Some(P1), None] {
        let view = engine::game::derived_views::ClientGameStateRef::wrap(runner.state(), viewer);
        assert!(!serde_json::to_string(&view)
            .unwrap()
            .contains("\"terminal_report\""));
    }
    let restore = |value| {
        serde_json::from_value::<PersistedGameState>(value)
            .ok()
            .and_then(|saved| saved.into_game_state().ok())
    };
    assert!(restore(archive.clone()).is_some());
    let forest = runner
        .state()
        .objects
        .values()
        .find(|card| card.name == "Forest" && card.zone == Zone::Battlefield)
        .unwrap()
        .id;
    assert_ne!(forest, bear);
    for (field, replacement) in [("source_id", entry), ("object_id", forest)] {
        let mut corrupt = archive.clone();
        corrupt.pointer_mut(payment).unwrap()[field] = serde_json::json!(replacement);
        assert!(
            restore(corrupt).is_none(),
            "accepted a different payment {field}"
        );
    }
    assert!(runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .is_err());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::UnlessPayment { player: P0, .. }
    ));
    let answer = runner
        .act(GameAction::PayUnlessCost { pay: false })
        .unwrap();
    assert_report_after_departure(&answer.events, bear, Zone::Graveyard, entry);
}

#[test]
fn authentic_v18_tabernacle_offer_does_not_report_again_on_either_answer() {
    use engine::types::resolution::ResolutionStateWire;

    // Captured from the unmodified v18 writer at 3e91ad64b2 after its public upkeep offer.
    let archive: serde_json::Value =
        serde_json::from_str(include_str!("../fixtures/tabernacle_unless_v18.json")).unwrap();
    let case = &archive["tabernacle"];
    let wire = &case["state"];
    assert_eq!(case["original_wire_version"], 18);
    assert_eq!(wire["resolution_state_version"], 18);
    let entry: engine::types::game_state::StackEntry =
        serde_json::from_value(case["entry"].clone()).unwrap();
    let prefix = serde_json::from_value::<Vec<GameEvent>>(case["prefix"].clone()).unwrap();
    assert_eq!(
        terminal_outcomes(&prefix, entry.id),
        [StackResolutionOutcome::Resolved]
    );
    let saved = serde_json::from_value::<ResolutionStateWire>(wire.clone())
        .unwrap()
        .into_game_state();
    assert!(matches!(&saved.waiting_for,
        WaitingFor::UnlessPayment { player: P0, pending_effect, .. } if pending_effect.source_id == entry.source_id));
    // CR 400.7: the v18 tap tally's bare-id key cannot prove an incarnation, so
    // it loads under `LEGACY_INCARNATION`.
    assert_eq!(
        saved.object_tap_count_this_turn,
        std::collections::HashMap::from([(
            engine::types::identifiers::ObjectIncarnationRef::of(
                engine::types::identifiers::ObjectId(3),
                engine::types::identifiers::LEGACY_INCARNATION,
            ),
            1,
        )])
    );
    for pay in [false, true] {
        let mut runner = GameRunner::from_state(saved.clone());
        let result = runner.act(GameAction::PayUnlessCost { pay }).unwrap();
        assert_eq!(
            runner.state().objects[&entry.source_id].zone,
            if pay {
                Zone::Battlefield
            } else {
                Zone::Graveyard
            }
        );
        assert!(terminal_outcomes(&result.events, entry.id).is_empty());
    }
    let mut fabricated = wire.clone();
    assert!(fabricated["waiting_for"]["data"]["pending_effect"]
        .get("terminal_report")
        .is_none());
    fabricated["waiting_for"]["data"]["pending_effect"]["terminal_report"] =
        serde_json::json!({"object_id":entry.id,"source_id":entry.source_id,"chapter":null});
    assert!(
        serde_json::from_value::<ResolutionStateWire>(fabricated).is_err(),
        "the old writer cannot owe a second report for this already-reported offer"
    );
}

#[test]
fn tabernacle_reports_after_unpaid_destruction_finishes_replacement() {
    for index in 0..2 {
        let (mut runner, bear, entry, offer) = bear_upkeep_offer(true);
        let decline = runner
            .act(GameAction::PayUnlessCost { pay: false })
            .unwrap();
        assert!(matches!(
            decline.waiting_for,
            WaitingFor::ReplacementChoice {
                player: P0,
                candidate_count: 2,
                ..
            }
        ));
        assert_eq!(runner.state().objects[&bear].zone, Zone::Battlefield);
        let mut replay = restored(&runner);
        let choice = GameAction::ChooseReplacement { index };
        let result = runner.act(choice.clone()).unwrap();
        let replayed = replay.act(choice).unwrap();
        assert_eq!(result.events, replayed.events);
        assert_eq!(runner.state(), replay.state());
        assert_eq!(runner.state().objects[&bear].zone, Zone::Exile);
        assert!(terminal_outcomes(&decline.events, entry).is_empty());
        assert_report_after_departure(&result.events, bear, Zone::Exile, entry);
        assert!(terminal_outcomes(&offer, entry).is_empty());
    }
}

#[test]
fn tabernacle_replacement_rejects_duplicate_and_orphan_completion_frames() {
    use engine::types::resolution::ResolutionStateWire;

    let (mut runner, _, entry, _) = bear_upkeep_offer(true);
    runner
        .act(GameAction::PayUnlessCost { pay: false })
        .unwrap();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ReplacementChoice {
            candidate_count: 2,
            ..
        }
    ));
    let wire = |runner: &GameRunner| {
        serde_json::to_value(PersistedGameState::capture(runner.state().clone())).unwrap()["state"]
            .clone()
    };
    let mut duplicate = wire(&runner);
    assert!(serde_json::from_value::<ResolutionStateWire>(duplicate.clone()).is_ok());
    let frames = duplicate["resolution_frames"]["frames"]
        .as_array_mut()
        .unwrap();
    let completion = frames
        .iter()
        .find(|frame| frame["type"] == "UnlessCompletion")
        .unwrap()
        .clone();
    assert_eq!(completion["data"]["object_id"], serde_json::json!(entry));
    frames.insert(0, completion.clone());
    assert!(serde_json::from_value::<ResolutionStateWire>(duplicate).is_err());

    runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .unwrap();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    let mut orphan = wire(&runner);
    assert!(serde_json::from_value::<ResolutionStateWire>(orphan.clone()).is_ok());
    orphan["resolution_frames"]["frames"]
        .as_array_mut()
        .unwrap()
        .push(completion);
    assert!(serde_json::from_value::<ResolutionStateWire>(orphan).is_err());
}
