use crate::support::shared_card_db;
use engine::game::engine::{apply_as_current, resume_restored_stack_automation};
use engine::game::engine_resolve_batch::RestoredStackAutomationOutcome;
use engine::game::game_object::GameObject;
use engine::game::log::resolve_log_entries;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::triggers::trigger_source_context_for_latch;
use engine::game::visibility::{
    filter_events_for_viewer, filter_state_for_unseated_viewer, filter_state_for_viewer,
};
use engine::types::ability::{AbilityCost, Effect, EffectKind, TargetRef};
use engine::types::card_printing::{CardPrinting, SharedPrinting};
use engine::types::display_only::DisplayOnly;
use engine::types::events::GameEvent;
use engine::types::format::FormatConfig;
use engine::types::game_state::{
    CastPaymentMode, FaceState, GameState, PersistedGameState, StackEntryKind, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::log::{
    LogBoundary, LogCategory, LogImportance, LogPresentation, LogSegment, LogTone, LogVisibility,
};
use engine::types::mana::{ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use engine::types::GameAction;

#[test]
fn wrenn_ultimate_emits_one_emblem_created() {
    let db = shared_card_db().expect("integration card fixture must load");
    let name = "Wrenn and Realmbreaker";
    let oracle = db
        .get_face_by_name(name)
        .expect("Wrenn is a printed card in the integration fixture")
        .oracle_text
        .as_deref()
        .expect("Wrenn has Oracle text");

    let mut scenario = legacy(2);
    let wrenn = scenario
        .add_planeswalker_from_oracle(P0, name, "Wrenn", 10, oracle)
        .id();

    let mut runner = scenario.build();
    assert!(runner.state().command_zone.is_empty());
    let ultimate = runner.state().objects[&wrenn]
        .abilities
        .iter()
        .position(|ability| {
            matches!(
                ability.cost.as_ref(),
                Some(AbilityCost::Loyalty { amount: -7 })
            ) && matches!(ability.effect.as_ref(), Effect::CreateEmblem { .. })
        })
        .expect("Wrenn's printed ultimate is an emblem-creating loyalty ability");

    let outcome = runner.activate(wrenn, ultimate).resolve();

    assert!(matches!(
        outcome.final_waiting_for(),
        WaitingFor::Priority { .. }
    ));
    assert!(runner.state().stack.is_empty());
    assert_eq!(
        runner.state().command_zone.len(),
        1,
        "the printed ultimate must reach emblem creation"
    );
    let emblem = &runner.state().objects[&runner.state().command_zone[0]];
    assert!(emblem.is_emblem);
    assert_eq!(emblem.zone, Zone::Command);
    assert_eq!(emblem.owner, P0);
    assert_eq!(emblem.controller, P0);

    let events =
        serde_json::to_value(outcome.events()).expect("transition events serialize to JSON");
    let events = events
        .as_array()
        .expect("transition events are a JSON array");
    assert_eq!(
        events
            .iter()
            .filter(|event| {
                event.get("type").and_then(serde_json::Value::as_str) == Some("EmblemCreated")
            })
            .count(),
        1,
        "one completed Wrenn ultimate must publish one EmblemCreated event: {events:?}"
    );

    let object_id = emblem.id;
    assert_eq!(created(outcome.events()), [(P0, object_id)]);
    let announcement = outcome
        .events()
        .iter()
        .position(|event| matches!(event, GameEvent::EmblemCreated { .. }))
        .unwrap();
    let completion = outcome
        .events()
        .iter()
        .position(|event| {
            matches!(event, GameEvent::EffectResolved {
            kind: EffectKind::CreateEmblem, source_id, ..
        } if *source_id == wrenn)
        })
        .unwrap();
    assert_eq!(announcement + 1, completion);
}

fn legacy(seats: u8) -> GameScenario {
    let mut scenario = GameScenario::new_with_format(FormatConfig::legacy(), seats, 99);
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

/// Plays on by passing priority until `player` has priority in their own
/// precombat main phase with an empty stack.
fn pass_to_main_phase(runner: &mut GameRunner, player: PlayerId) {
    for _ in 0..200 {
        let state = runner.state();
        if state.active_player == player
            && state.phase == Phase::PreCombatMain
            && state.stack.is_empty()
            && matches!(state.waiting_for, WaitingFor::Priority { player: seat } if seat == player)
        {
            return;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("play on to the next turn");
    }
    panic!("{player:?} never reached their main phase");
}

fn loyalty_ability(state: &GameState, source: ObjectId, amount: i32) -> usize {
    state.objects[&source]
        .abilities
        .iter()
        .position(|ability| {
            matches!(ability.cost.as_ref(), Some(AbilityCost::Loyalty { amount: cost }) if *cost == amount)
                && matches!(ability.effect.as_ref(), Effect::CreateEmblem { .. })
        })
        .expect("printed emblem ability")
}

fn activate(state: &GameState, source_id: ObjectId, amount: i32) -> GameAction {
    GameAction::ActivateAbility {
        source_id,
        ability_index: loyalty_ability(state, source_id, amount),
        payment_mode: CastPaymentMode::Auto,
    }
}

fn created(events: &[GameEvent]) -> Vec<(PlayerId, ObjectId)> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::EmblemCreated {
                player_id,
                object_id,
            } => Some((*player_id, *object_id)),
            _ => None,
        })
        .collect()
}

fn pass_window(runner: &mut GameRunner, seats: usize) -> Vec<GameEvent> {
    (0..seats)
        .flat_map(|_| {
            runner
                .act(GameAction::PassPriority)
                .expect("pass priority")
                .events
        })
        .collect()
}

fn stamp_printing(object: &mut GameObject, set: &str, number: &str) {
    let stamp = Some(SharedPrinting::new(CardPrinting::owner(set, number)));
    object.printing = DisplayOnly::new(stamp.clone());
    object.base_printing = DisplayOnly::new(stamp);
}

fn set_mana(scenario: &mut GameScenario, mana: impl IntoIterator<Item = ManaType>) {
    scenario.with_mana_pool(
        P0,
        mana.into_iter()
            .map(|kind| ManaUnit::new(kind, ObjectId(0), false, vec![]))
            .collect(),
    );
}

fn cast(runner: &mut GameRunner, object_id: ObjectId) -> Vec<GameEvent> {
    let card_id = runner.state().objects[&object_id].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast the printed spell")
        .events
}

fn lithoform_copy(
    runner: &mut GameRunner,
    source_id: ObjectId,
    target: ObjectId,
    generic: u32,
) -> Vec<GameEvent> {
    let ability_index = runner.state().objects[&source_id]
        .abilities
        .iter()
        .position(|ability| {
            let Some(AbilityCost::Composite { costs }) = ability.cost.as_ref() else {
                return false;
            };
            matches!(ability.effect.as_ref(), Effect::CopySpell { .. })
                && costs.iter().any(|cost| {
                    matches!(cost, AbilityCost::Mana { cost: ManaCost::Cost { generic: value, .. } }
                if *value == generic)
                })
        })
        .expect("printed Lithoform Engine copy ability");
    let mut events = runner
        .act(GameAction::ActivateAbility {
            source_id,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Lithoform Engine")
        .events;
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        events.extend(
            runner
                .act(GameAction::SelectTargets {
                    targets: vec![TargetRef::Object(target)],
                })
                .expect("choose the spell or ability to copy")
                .events,
        );
    }
    assert_eq!(
        runner
            .state()
            .stack
            .back()
            .and_then(|entry| entry.ability())
            .unwrap()
            .targets,
        [TargetRef::Object(target)]
    );
    events
}

#[test]
fn chandra_fanout_is_ordered_public_and_logged_once_per_recipient() {
    let db = shared_card_db().unwrap();
    for (controller, recipients) in [
        (P0, [P1, PlayerId(2), PlayerId(3)]),
        (PlayerId(2), [PlayerId(3), P0, P1]),
    ] {
        let mut scenario = legacy(4);
        let gideon = scenario.add_real_card(P1, "Gideon, Ally of Zendikar", Zone::Battlefield, db);
        let chandra = scenario.add_real_card(
            controller,
            "Chandra, Awakened Inferno",
            Zone::Battlefield,
            db,
        );
        let private = scenario.add_real_card(P0, "Plains", Zone::Hand, db);
        // Every seat draws from a stocked library while the turns pass.
        for seat in [P0, P1, PlayerId(2), PlayerId(3)] {
            for _ in 0..4 {
                scenario.add_real_card(seat, "Plains", Zone::Library, db);
            }
        }
        let mut runner = scenario.build();
        stamp_printing(
            runner.state_mut().objects.get_mut(&chandra).unwrap(),
            "m20",
            "127",
        );
        pass_to_main_phase(&mut runner, P1);
        let action = activate(runner.state(), gideon, -4);
        runner.act(action).unwrap();
        pass_window(&mut runner, 4);
        assert_eq!(runner.state().command_zone.len(), 1);
        let prior = runner.state().command_zone[0];
        assert_eq!(runner.state().objects[&prior].owner, P1);

        pass_to_main_phase(&mut runner, controller);
        let source = &runner.state().objects[&chandra];
        let printed_ref = source
            .printed_ref
            .clone()
            .expect("Chandra's printed reference");
        let printing = source.printing.clone();
        assert!(printing.get().is_some());
        let action = activate(runner.state(), chandra, 2);
        assert!(created(&runner.act(action).unwrap().events).is_empty());
        let before = runner.state().clone();
        let events = pass_window(&mut runner, 4);
        assert!(runner.state().stack.is_empty());
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        assert_eq!(runner.state().command_zone.len(), 4);
        let expected = recipients.map(|seat| {
            let owned = runner
                .state()
                .command_zone
                .iter()
                .copied()
                .filter(|id| *id != prior && runner.state().objects[id].owner == seat)
                .collect::<Vec<_>>();
            assert_eq!(owned.len(), 1);
            let emblem = &runner.state().objects[&owned[0]];
            assert_eq!(emblem.controller, seat);
            assert!(emblem.is_emblem);
            (seat, emblem.id)
        });
        assert_eq!(created(&events), expected);

        let watcher = PlayerId(255);
        let state = runner.state();
        assert!(state.objects.contains_key(&private));
        assert!(!state.players.iter().any(|player| player.id == watcher));
        for viewer in state
            .players
            .iter()
            .map(|player| player.id)
            .chain([watcher])
        {
            assert_eq!(
                created(&filter_events_for_viewer(&events, state, viewer)),
                expected
            );
        }
        let projected = filter_state_for_viewer(state, watcher);
        assert_eq!(projected.objects[&private].name, "Hidden Card");
        assert_eq!(
            filter_state_for_unseated_viewer(state).objects[&private].name,
            "Hidden Card"
        );
        for &(player_id, object_id) in &expected {
            let shown = projected.objects[&object_id]
                .emblem_source
                .as_ref()
                .unwrap();
            assert_eq!(shown.name, "Chandra, Awakened Inferno");
            assert_eq!(shown.printed_ref.as_ref(), Some(&printed_ref));
            assert_eq!(shown.printing.get(), printing.get());
            let event = GameEvent::EmblemCreated {
                player_id,
                object_id,
            };
            let json = serde_json::to_value(&event).unwrap();
            assert_eq!(
                json,
                serde_json::json!({
                    "type": "EmblemCreated",
                    "data": { "player_id": player_id, "object_id": object_id },
                })
            );
            assert_eq!(
                created(&[serde_json::from_value(json).unwrap()]),
                [(player_id, object_id)]
            );
        }

        let rows = resolve_log_entries(&events, &before, state);
        let recipient_rows = rows
            .iter()
            .filter_map(|row| match row.segments.as_slice() {
                [LogSegment::PlayerName { player_id, .. }, LogSegment::Text(text)]
                    if text == " gets an emblem" =>
                {
                    assert_eq!(row.category, LogCategory::Special);
                    assert_eq!(
                        row.presentation,
                        LogPresentation {
                            importance: LogImportance::Context,
                            tone: LogTone::Positive,
                            boundary: LogBoundary::None,
                            visibility: LogVisibility::Public,
                        }
                    );
                    Some(*player_id)
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(recipient_rows, recipients);
        assert!(events.iter().any(|event| matches!(
            event,
            GameEvent::EffectResolved {
                kind: EffectKind::CreateEmblem,
                ..
            }
        )));
        assert!(!rows.iter().any(|row| row.segments.iter().any(|segment| {
            matches!(segment, LogSegment::Text(text) if text == "'s effect resolves")
        })));

        for player_id in [controller, P1] {
            let events = runner
                .act(GameAction::Concede { player_id })
                .unwrap()
                .events;
            assert!(runner
                .state()
                .players
                .iter()
                .any(|p| p.id == player_id && p.is_eliminated));
            assert!(created(&events).is_empty());
            for &(owner, id) in &expected {
                assert_eq!(
                    runner.state().command_zone.contains(&id),
                    owner != player_id
                );
            }
            assert_eq!(
                runner.state().command_zone.contains(&prior),
                player_id != P1
            );
        }
        assert_eq!(runner.state().command_zone.len(), 2);
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
    }
}

#[test]
fn copied_wrenn_ability_announces_each_resolution_once() {
    let db = shared_card_db().unwrap();
    let wrenn = "Wrenn and Realmbreaker";
    let mut scenario = legacy(2);
    let source = scenario
        .add_planeswalker_from_oracle(
            P0,
            wrenn,
            "Wrenn",
            10,
            db.get_face_by_name(wrenn)
                .unwrap()
                .oracle_text
                .as_deref()
                .unwrap(),
        )
        .id();
    let engine = scenario.add_real_card(P0, "Lithoform Engine", Zone::Battlefield, db);
    set_mana(&mut scenario, [ManaType::Colorless; 2]);
    let mut runner = scenario.build();
    let action = activate(runner.state(), source, -7);
    assert!(created(&runner.act(action).unwrap().events).is_empty());
    let original = runner.state().stack.back().unwrap().id;
    assert!(created(&lithoform_copy(&mut runner, engine, original, 2)).is_empty());
    assert!(created(&pass_window(&mut runner, 2)).is_empty());
    assert!(runner.state().command_zone.is_empty());
    assert_eq!(runner.state().stack.len(), 2);
    assert_eq!(runner.state().stack[0].id, original);
    let copy = runner.state().stack.back().unwrap();
    assert_ne!(copy.id, original);
    assert!(
        matches!(&copy.kind, StackEntryKind::ActivatedAbility { source_id, ability }
        if *source_id == source && matches!(&ability.effect, Effect::CreateEmblem { .. }))
    );

    let first = pass_window(&mut runner, 2);
    assert_eq!(runner.state().command_zone.len(), 1);
    assert_eq!(runner.state().stack.back().unwrap().id, original);
    let first_id = runner.state().command_zone[0];
    assert_eq!(created(&first), [(P0, first_id)]);
    let second = pass_window(&mut runner, 2);
    assert_eq!(runner.state().command_zone.len(), 2);
    let second_id = runner.state().command_zone[1];
    assert_ne!(first_id, second_id);
    assert_eq!(created(&second), [(P0, second_id)]);
    assert_eq!(
        runner.state().objects[&source].loyalty(Reader::Outside),
        Some(3)
    );
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

#[test]
fn departed_gideon_token_supplies_display_identity_to_the_event_object() {
    let db = shared_card_db().unwrap();
    let mut scenario = legacy(2);
    let gideon = scenario.add_real_card(P0, "Gideon, Ally of Zendikar", Zone::Hand, db);
    let engine = scenario.add_real_card(P0, "Lithoform Engine", Zone::Battlefield, db);
    set_mana(
        &mut scenario,
        [
            ManaType::White,
            ManaType::White,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
        ],
    );
    let mut runner = scenario.build();
    stamp_printing(
        runner.state_mut().objects.get_mut(&gideon).unwrap(),
        "bfz",
        "29",
    );
    let original_ref = runner.state().objects[&gideon].printed_ref.clone().unwrap();
    let original_printing = runner.state().objects[&gideon].printing.clone();
    assert!(original_printing.get().is_some());
    assert!(created(&cast(&mut runner, gideon)).is_empty());
    let original = runner.state().stack.back().unwrap().id;
    assert!(created(&lithoform_copy(&mut runner, engine, original, 4)).is_empty());
    assert!(created(&pass_window(&mut runner, 2)).is_empty());
    assert_eq!(runner.state().stack.len(), 2);
    assert_eq!(runner.state().stack[0].id, original);
    assert_ne!(runner.state().stack[1].id, original);

    assert!(created(&pass_window(&mut runner, 2)).is_empty());
    let token = runner
        .state()
        .battlefield
        .iter()
        .copied()
        .find(|id| {
            let object = &runner.state().objects[id];
            object.is_token && object.name == "Gideon, Ally of Zendikar"
        })
        .expect("the permanent spell copy became a token");
    let object = &runner.state().objects[&token];
    assert_eq!(object.loyalty(Reader::Outside), Some(4));
    assert_eq!(object.printed_ref.as_ref(), Some(&original_ref));
    assert_eq!(object.printing.get(), original_printing.get());

    pass_window(&mut runner, 2);
    assert!(
        matches!(&runner.state().waiting_for, WaitingFor::ChooseLegend { candidates, .. }
        if candidates.contains(&token) && candidates.contains(&gideon))
    );
    runner
        .act(GameAction::ChooseLegend { keep: token })
        .unwrap();
    assert!(runner.state().stack.is_empty());
    let action = activate(runner.state(), token, -4);
    let incarnation = runner.state().objects[&token].incarnation;
    assert!(created(&runner.act(action).unwrap().events).is_empty());
    assert!(!runner.state().objects.contains_key(&token));
    assert!(matches!(&runner.state().stack.back().unwrap().kind,
        StackEntryKind::ActivatedAbility { source_id, ability }
            if *source_id == token && ability.source_incarnation == Some(incarnation)));
    let departure = runner
        .state()
        .zone_changes_this_turn
        .iter()
        .find_map(|row| {
            row.trigger_source_context().filter(|context| {
                context.identity.reference.object_id == token
                    && context.identity.reference.incarnation == incarnation
                    && context.identity.expected_zone == Zone::Battlefield
                    && row.from_zone == Some(Zone::Battlefield)
            })
        })
        .expect("the exact Gideon token departure was observed");
    assert_eq!(departure.lki.name, "Gideon, Ally of Zendikar");
    assert_eq!(departure.printed_ref.as_ref(), Some(&original_ref));
    assert_eq!(departure.printing.get(), original_printing.get());
    assert!(!departure.face_down);

    let events = pass_window(&mut runner, 2);
    assert!(runner.state().stack.is_empty());
    assert_eq!(runner.state().command_zone.len(), 1);
    let id = runner.state().command_zone[0];
    assert_eq!(created(&events), [(P0, id)]);
    let watcher = PlayerId(255);
    assert_eq!(
        created(&filter_events_for_viewer(&events, runner.state(), watcher)),
        [(P0, id)]
    );
    let projected = filter_state_for_viewer(runner.state(), watcher);
    let shown = projected.objects[&id]
        .emblem_source
        .as_ref()
        .expect("exact departed source display");
    assert_eq!(shown.name, "Gideon, Ally of Zendikar");
    assert_eq!(shown.printed_ref.as_ref(), Some(&original_ref));
    assert_eq!(shown.printing.get(), original_printing.get());
}

#[test]
fn departed_gideon_prefers_exact_observation_to_live_public_face() {
    check_departed_gideon_display(false);
}

#[test]
fn exact_public_departure_wins_over_bound_trigger_observation() {
    check_departed_gideon_display(true);
}

fn check_departed_gideon_display(with_trigger_observation: bool) {
    let db = shared_card_db().unwrap();
    let mut scenario = legacy(2);
    let source = scenario.add_real_card(P0, "Gideon, Ally of Zendikar", Zone::Battlefield, db);
    let mut runner = scenario.build();
    let printed_ref = runner.state().objects[&source].printed_ref.clone().unwrap();
    let trigger_observation = with_trigger_observation.then(|| {
        stamp_printing(
            runner.state_mut().objects.get_mut(&source).unwrap(),
            "pio",
            "14",
        );
        trigger_source_context_for_latch(runner.state(), &runner.state().objects[&source])
    });
    stamp_printing(
        runner.state_mut().objects.get_mut(&source).unwrap(),
        "bfz",
        "29",
    );
    let previous_printing = runner.state().objects[&source].printing.get().clone();
    let earlier = runner.state().objects[&source].incarnation;

    // The printed ultimate takes Gideon to zero loyalty. Its physical card
    // remains in the graveyard as a different incarnation of the same ID.
    let action = activate(runner.state(), source, -4);
    assert!(created(&runner.act(action).unwrap().events).is_empty());
    let departed = &runner.state().objects[&source];
    assert_eq!(departed.zone, Zone::Graveyard);
    assert_ne!(departed.incarnation, earlier);
    assert!(matches!(&runner.state().stack.back().unwrap().kind,
        StackEntryKind::ActivatedAbility { ability, .. }
            if ability.source_incarnation == Some(earlier)));
    let departure = runner
        .state()
        .zone_changes_this_turn
        .iter()
        .filter(|row| row.from_zone == Some(Zone::Battlefield))
        .filter_map(|row| row.trigger_source_context())
        .find(|context| {
            context.identity.reference.object_id == source
                && context.identity.reference.incarnation == earlier
                && context.identity.expected_zone == Zone::Battlefield
        })
        .expect("exact battlefield departure");
    assert!(!departure.face_down);
    assert_eq!(departure.printing.get(), &previous_printing);
    if let Some(bound) = trigger_observation {
        assert_eq!(bound.identity, departure.identity);
        assert!(!bound.face_down);
        assert_ne!(bound.printing.get(), departure.printing.get());
        // Supply the competing observation only. The printed ultimate and its
        // departure still enter and resolve through normal priority actions.
        runner
            .state_mut()
            .stack
            .back_mut()
            .unwrap()
            .ability_mut()
            .unwrap()
            .set_trigger_source_recursive(bound);
    }

    // Give the later public observation a distinct, real printing so we can
    // tell which observation supplied the display identity.
    stamp_printing(
        runner.state_mut().objects.get_mut(&source).unwrap(),
        "pio",
        "14",
    );
    assert_ne!(
        runner.state().objects[&source].printing.get(),
        &previous_printing
    );
    let id = finish_pending_gideon_ultimate(&mut runner);
    let provenance = runner.state().objects[&id]
        .emblem_source
        .as_ref()
        .expect("exact public battlefield observation");
    assert_eq!(provenance.name, "Gideon, Ally of Zendikar");
    assert_eq!(provenance.printed_ref.as_ref(), Some(&printed_ref));
    assert_eq!(provenance.printing.get(), &previous_printing);
}

fn gideon_with_pending_ultimate_revealed_in_exile() -> (GameRunner, ObjectId, ObjectId) {
    let db = shared_card_db().unwrap();
    let mut scenario = legacy(2);
    scenario.add_real_card(P0, "Oath of Teferi", Zone::Battlefield, db);
    let gideon = scenario.add_real_card(P0, "Gideon, Ally of Zendikar", Zone::Battlefield, db);
    let conversion = scenario.add_real_card(P0, "Cyber Conversion", Zone::Hand, db);
    let swords = scenario.add_real_card(P0, "Swords to Plowshares", Zone::Hand, db);
    let pull = scenario.add_real_card(P0, "Pull from Eternity", Zone::Hand, db);
    set_mana(
        &mut scenario,
        [
            ManaType::Blue,
            ManaType::Blue,
            ManaType::White,
            ManaType::White,
            ManaType::Black,
        ],
    );
    scenario.add_real_card(P0, "Cremate", Zone::Hand, db);
    scenario.add_real_card(P0, "Island", Zone::Library, db);
    let mut runner = scenario.build();
    // Select the original BFZ printing as part of the starting board.
    stamp_printing(
        runner.state_mut().objects.get_mut(&gideon).unwrap(),
        "bfz",
        "29",
    );
    let original = &runner.state().objects[&gideon];
    let original_printed_ref = original
        .printed_ref
        .clone()
        .expect("Gideon's printed reference");
    let original_printing = original.printing.clone();
    let incarnation = original.incarnation;
    assert_eq!(original.loyalty(Reader::Outside), Some(4));
    let plus_one = original
        .abilities
        .iter()
        .position(|ability| {
            matches!(
                ability.cost.as_ref(),
                Some(AbilityCost::Loyalty { amount: 1 })
            )
        })
        .expect("Gideon's printed +1");

    // CR 101.1 + CR 606.3: Oath permits both activations in this main phase.
    runner.activate(gideon, plus_one).resolve();
    assert!(runner.state().stack.is_empty());
    assert_eq!(
        runner.state().objects[&gideon].loyalty(Reader::Outside),
        Some(5)
    );
    let ultimate = activate(runner.state(), gideon, -4);
    assert!(created(&runner.act(ultimate).unwrap().events).is_empty());
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(
        runner.state().objects[&gideon].loyalty(Reader::Outside),
        Some(1)
    );
    assert!(matches!(&runner.state().stack[0].kind,
        StackEntryKind::ActivatedAbility { source_id, ability }
            if *source_id == gideon && ability.source_incarnation == Some(incarnation)));

    // CR 117.1a + CR 117.4: resolve only the instant on top each time.
    runner.cast(conversion).target_object(gideon).commit();
    assert_eq!(runner.state().stack.len(), 2);
    assert!(created(&pass_window(&mut runner, 2)).is_empty());
    assert_eq!(runner.state().stack.len(), 1);
    assert!(runner.state().objects[&gideon].face_down);

    runner.cast(swords).target_object(gideon).commit();
    assert_eq!(runner.state().stack.len(), 2);
    assert!(created(&pass_window(&mut runner, 2)).is_empty());
    assert_eq!(runner.state().stack.len(), 1);
    // CR 400.7 + CR 406.3 + CR 708.9: the new exile object is face up.
    let exiled = &runner.state().objects[&gideon];
    assert_eq!(exiled.zone, Zone::Exile);
    assert_ne!(exiled.incarnation, incarnation);
    assert!(!exiled.face_down);
    assert_eq!(exiled.printed_ref.as_ref(), Some(&original_printed_ref));
    assert_eq!(exiled.printing.get(), original_printing.get());
    let departure = runner
        .state()
        .zone_changes_this_turn
        .iter()
        .find(|row| {
            row.from_zone == Some(Zone::Battlefield)
                && row.trigger_source_context.as_ref().is_some_and(|source| {
                    source.identity.reference.object_id == gideon
                        && source.identity.reference.incarnation == incarnation
                        && source.identity.expected_zone == Zone::Battlefield
                })
        })
        .expect("the exact battlefield departure of Gideon");
    assert_eq!(departure.departed_face_down, Some(FaceState::FaceDown));
    assert_eq!(departure.to_zone, Zone::Exile);

    (runner, gideon, pull)
}

fn finish_pending_gideon_ultimate(runner: &mut GameRunner) -> ObjectId {
    // CR 113.7a: the paid ability survives the removal of its source.
    let events = pass_window(runner, 2);
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(runner.state().command_zone.len(), 1);
    let id = runner.state().command_zone[0];
    assert_eq!(created(&events), [(P0, id)]);
    id
}

#[test]
fn gideon_exiled_after_turning_face_down_uses_public_exile_face() {
    let (mut runner, gideon, _) = gideon_with_pending_ultimate_revealed_in_exile();
    let exiled = &runner.state().objects[&gideon];
    let printed_ref = exiled
        .printed_ref
        .clone()
        .expect("Gideon's printed reference");
    let printing = exiled.printing.clone();
    assert!(printing.get().is_some());
    let id = finish_pending_gideon_ultimate(&mut runner);
    let projected = filter_state_for_unseated_viewer(runner.state());
    let shown = projected.objects[&id]
        .emblem_source
        .as_ref()
        .expect("the watcher sees Gideon's public exile face as the emblem source");
    assert_eq!(shown.name, "Gideon, Ally of Zendikar");
    assert_eq!(shown.printed_ref.as_ref(), Some(&printed_ref));
    assert_eq!(shown.printing.get(), printing.get());
}

#[test]
fn gideon_moved_again_after_reveal_lends_no_display_identity() {
    let (mut runner, gideon, pull) = gideon_with_pending_ultimate_revealed_in_exile();
    let exile_incarnation = runner.state().objects[&gideon].incarnation;
    runner.cast(pull).target_object(gideon).commit();
    assert_eq!(runner.state().stack.len(), 2);
    assert!(created(&pass_window(&mut runner, 2)).is_empty());
    assert_eq!(runner.state().stack.len(), 1);
    let moved = &runner.state().objects[&gideon];
    // CR 400.7: the move to the graveyard creates another object.
    assert_eq!(moved.zone, Zone::Graveyard);
    assert_ne!(moved.incarnation, exile_incarnation);
    assert!(!moved.face_down);
    assert_eq!(moved.name, "Gideon, Ally of Zendikar");

    let id = finish_pending_gideon_ultimate(&mut runner);
    let emblem = &runner.state().objects[&id];
    assert!(emblem.is_emblem);
    assert!(emblem.emblem_source.is_none());
}

#[test]
fn gideon_returned_to_exile_after_reveal_lends_no_display_identity() {
    let (mut runner, gideon, pull) = gideon_with_pending_ultimate_revealed_in_exile();
    let exile_incarnation = runner.state().objects[&gideon].incarnation;
    let cremate = runner
        .state()
        .objects
        .values()
        .find(|object| object.name == "Cremate")
        .expect("Cremate in hand")
        .id;
    runner.cast(pull).target_object(gideon).commit();
    pass_window(&mut runner, 2);
    runner.cast(cremate).target_object(gideon).commit();
    pass_window(&mut runner, 2);
    assert_eq!(runner.state().stack.len(), 1);
    let returned = &runner.state().objects[&gideon];
    // CR 400.7: the same zone and face, but a different object.
    assert_eq!(returned.zone, Zone::Exile);
    assert_ne!(returned.incarnation, exile_incarnation);
    assert!(!returned.face_down);

    let id = finish_pending_gideon_ultimate(&mut runner);
    assert!(runner.state().objects[&id].emblem_source.is_none());
}

#[test]
fn sea_gate_restoration_lifts_hand_limit_without_announcing_an_emblem() {
    check_sea_gate_restoration(None);
}

#[test]
fn fieldless_hand_size_carrier_resolves_without_announcing_an_emblem() {
    let legacy_carrier = serde_json::from_str(
        r#"{"type":"CreateEmblem","statics":[{"mode":"NoMaximumHandSize","affected":null,"modifications":[]}],"triggers":[]}"#,
    )
    .expect("deserialize the hand-size carrier written before kind was introduced");
    check_sea_gate_restoration(Some(legacy_carrier));
}

fn check_sea_gate_restoration(legacy_carrier: Option<Effect>) {
    let db = shared_card_db().unwrap();
    let face = db.get_face_by_name("Sea Gate Restoration").unwrap();
    let oracle = face.oracle_text.as_deref().unwrap();
    let mut scenario = legacy(2);
    scenario.at_phase(Phase::PostCombatMain);
    // Parse the real card's Oracle text so this exercises the current parser.
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, &face.name, false, oracle)
        .with_mana_cost(face.mana_cost.clone())
        .id();
    scenario.with_cards_in_hand(P0, &["Island"; 4]);
    scenario.with_library_top(P0, &["Island"; 5]);
    scenario.with_library_top(P1, &["Island"; 2]);
    set_mana(
        &mut scenario,
        [ManaType::Colorless; 4]
            .into_iter()
            .chain([ManaType::Blue; 3]),
    );
    let mut runner = scenario.build();
    assert!(created(&cast(&mut runner, spell)).is_empty());
    if let Some(legacy_carrier) = legacy_carrier {
        // Model a pending cast restored from a save with a fieldless effect.
        let hand_size = runner
            .state_mut()
            .stack
            .back_mut()
            .and_then(|entry| entry.ability_mut())
            .and_then(|ability| ability.sub_ability.as_deref_mut())
            .expect("the hand-size instruction is on the stack");
        assert!(matches!(&hand_size.effect, Effect::CreateEmblem { .. }));
        hand_size.effect = legacy_carrier;
    }
    let before = runner.state().clone();
    let events = pass_window(&mut runner, 2);

    assert!(created(&events).is_empty());
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(runner.state().command_zone.len(), 1);
    assert_eq!(runner.state().players[0].hand.len(), 9);
    let ordinary_rows = resolve_log_entries(&events, &before, runner.state())
        .into_iter()
        .filter(|row| {
            matches!(row.segments.as_slice(),
                [LogSegment::CardName { object_id, .. }, LogSegment::Text(text)]
                    if *object_id == spell && text == "'s effect resolves")
        })
        .count();
    assert_eq!(
        ordinary_rows, 2,
        "the draw and hand-size effect each resolve"
    );

    // CR 402.2 + CR 514.1: the player keeps all nine cards through cleanup.
    pass_to_main_phase(&mut runner, P1);
    assert_eq!(runner.state().players[0].hand.len(), 9);
}

#[test]
fn tamiyo_seasoned_scholar_announces_her_printed_hand_size_emblem() {
    let db = shared_card_db().unwrap();
    let name = "Tamiyo, Seasoned Scholar";
    let oracle = db
        .get_face_by_name(name)
        .unwrap()
        .oracle_text
        .as_deref()
        .unwrap();
    let mut scenario = legacy(2);
    let tamiyo = scenario
        .add_planeswalker_from_oracle(P0, name, "Tamiyo", 8, oracle)
        .id();
    scenario.with_library_top(P0, &["Island"; 3]);
    let mut runner = scenario.build();
    let ultimate = runner.state().objects[&tamiyo]
        .abilities
        .iter()
        .position(|ability| {
            matches!(
                ability.cost.as_ref(),
                Some(AbilityCost::Loyalty { amount: -7 })
            )
        })
        .expect("Tamiyo's printed ultimate");

    let outcome = runner.activate(tamiyo, ultimate).resolve();
    assert!(matches!(
        outcome.final_waiting_for(),
        WaitingFor::Priority { .. }
    ));
    assert!(runner.state().stack.is_empty());
    assert_eq!(runner.state().players[0].hand.len(), 2);
    assert_eq!(runner.state().command_zone.len(), 1);
    assert_eq!(
        created(outcome.events()),
        [(P0, runner.state().command_zone[0])]
    );
}

#[test]
fn birthday_escape_tempts_and_draws_without_announcing_an_emblem_object() {
    let db = shared_card_db().unwrap();
    let mut scenario = legacy(2);
    let spell = scenario.add_real_card(P0, "Birthday Escape", Zone::Hand, db);
    let drawn = scenario.add_real_card(P0, "Island", Zone::Library, db);
    set_mana(&mut scenario, [ManaType::Blue]);
    let mut runner = scenario.build();
    assert!(created(&cast(&mut runner, spell)).is_empty());
    assert_eq!(runner.state().objects[&drawn].zone, Zone::Library);
    let before = runner.state().clone();
    let events = pass_window(&mut runner, 2);
    assert_eq!(runner.state().objects[&drawn].zone, Zone::Hand);
    assert!(events
        .iter()
        .any(|event| matches!(event, GameEvent::RingTemptsYou { .. })));
    assert_eq!(runner.state().ring_tempt_count.get(&P0), Some(&1));
    assert!(runner.state().command_zone.is_empty());
    assert!(created(&events).is_empty());
    assert!(
        resolve_log_entries(&events, &before, runner.state())
            .iter()
            .any(|row| {
                row.segments.iter().any(|segment| {
            matches!(segment, LogSegment::Text(text) if text == "'s effect resolves")
        })
            }),
        "unrelated effect completions still have their ordinary log line"
    );
}

fn load_legacy_save(bytes: &str) -> GameState {
    let save: PersistedGameState = serde_json::from_str(bytes).expect("decode the base save");
    assert!(matches!(&save, PersistedGameState::Trusted(_)));
    save.into_game_state()
        .expect("restore the trusted base save")
}

#[test]
fn pending_legacy_save_sends_one_event_only_after_passes() {
    let mut state = load_legacy_save(include_str!("fixtures/emblem_created_event/pending.json"));
    assert!(matches!(
        state.waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert!(state.command_zone.is_empty());
    assert_eq!(state.stack.len(), 1);
    let StackEntryKind::ActivatedAbility { source_id, ability } = &state.stack[0].kind else {
        panic!("the base fixture contains the paid activation");
    };
    assert!(matches!(&ability.effect, Effect::CreateEmblem { .. }));
    assert_eq!(state.objects[source_id].name, "Wrenn and Realmbreaker");
    assert_eq!(state.objects[source_id].loyalty(Reader::Outside), Some(3));

    let resumed = resume_restored_stack_automation(&mut state).unwrap();
    assert!(matches!(
        resumed.presentation.outcome,
        RestoredStackAutomationOutcome::Noop
    ));
    assert!(created(&resumed.action_result().events).is_empty());
    let first = apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    assert!(created(&first.events).is_empty());
    let resolution = apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    assert!(state.stack.is_empty());
    assert_eq!(state.command_zone.len(), 1);
    let id = state.command_zone[0];
    assert!(state.objects[&id].is_emblem);
    assert_eq!(state.objects[&id].owner, P0);
    assert_eq!(created(&resolution.events), [(P0, id)]);
}

#[test]
fn settled_legacy_save_preserves_emblem_without_resending() {
    let bytes = include_str!("fixtures/emblem_created_event/settled.json");
    let saved: serde_json::Value = serde_json::from_str(bytes).unwrap();
    let ids: Vec<ObjectId> =
        serde_json::from_value(saved["state"]["command_zone"].clone()).unwrap();
    assert_eq!(ids.len(), 1);
    let id = ids[0];
    let mut state = load_legacy_save(bytes);
    assert!(state.stack.is_empty());
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    assert_eq!(state.command_zone.iter().copied().collect::<Vec<_>>(), ids);
    assert!(state.objects[&id].is_emblem);
    assert_eq!(state.objects[&id].owner, P0);

    let resumed = resume_restored_stack_automation(&mut state).unwrap();
    assert!(matches!(
        resumed.presentation.outcome,
        RestoredStackAutomationOutcome::Noop
    ));
    assert!(created(&resumed.action_result().events).is_empty());
    assert_eq!(state.command_zone.iter().copied().collect::<Vec<_>>(), ids);
    assert_eq!(state.objects[&id].owner, P0);
}
