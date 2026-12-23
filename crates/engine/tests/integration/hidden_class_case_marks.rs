use std::collections::BTreeSet;

use engine::game::derived_views::ClientGameStateRef;
use engine::game::merge::MergeSide;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::visibility::{
    filter_events_for_viewer, filter_state_for_unseated_viewer, filter_state_for_viewer,
};
use engine::game::{rehydrate_game_from_card_db_with_finalization, CardDbRehydrationFinalization};
use engine::types::ability::{Effect, EffectKind, FaceDownCause};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{
    CardIdentityRules, CastPaymentMode, CastingVariant, CopiedCardData, GameState,
    PersistedGameState, PersistedRestoreFinalization, StackEntryKind, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::KeywordKind;
use engine::types::mana::{ManaType, ManaType::*, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use serde_json::Value;

use crate::support::shared_card_db;

const CLASS: &str = "Barbarian Class";
const CASE: &str = "Case of the Stashed Skeleton";
const BEARS: &str = "Grizzly Bears";
const SPECTATOR: PlayerId = PlayerId(u8::MAX);

fn card(scenario: &mut GameScenario, name: &str, zone: Zone) -> ObjectId {
    scenario.add_real_card(
        P0,
        name,
        zone,
        shared_card_db().expect("committed card fixtures"),
    )
}

fn main_phase() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

fn fund(runner: &mut GameRunner, mana: &[ManaType]) {
    for &kind in mana {
        runner.state_mut().players[0].mana_pool.add(ManaUnit::new(
            kind,
            ObjectId(0),
            false,
            vec![],
        ));
    }
}

fn pass_once_around(runner: &mut GameRunner, step: &str) -> Vec<GameEvent> {
    let mut events = Vec::new();
    for player in [P0, P1] {
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::Priority { player: holder } if holder == player
            ),
            "{step}, active board: expected priority for {player:?}, got {:?}",
            runner.state().waiting_for
        );
        events.extend(
            runner
                .act(GameAction::PassPriority)
                .unwrap_or_else(|error| panic!("{step}, active board: pass priority: {error:?}"))
                .events,
        );
    }
    events
}

fn assert_settled(state: &GameState, step: &str) {
    assert!(
        state.stack.is_empty() && matches!(state.waiting_for, WaitingFor::Priority { player: P0 }),
        "{step}, active board: expected settled P0 priority, got {:?}",
        state.waiting_for,
    );
    assert_eq!(
        state.players[0].mana_pool.total(),
        0,
        "{step}, active board: cost paid"
    );
}

fn wire_mark_paths(state: &GameState, events: &[GameEvent], viewer: PlayerId) -> BTreeSet<String> {
    fn visit(value: &Value, path: &str, found: &mut BTreeSet<String>) {
        match value {
            Value::Object(fields) => {
                for (key, child) in fields {
                    let child_path = format!("{path}/{key}");
                    if matches!(
                        key.as_str(),
                        "class_level" | "case_state" | "solve_condition"
                    ) {
                        found.insert(child_path.clone());
                    }
                    visit(child, &child_path, found);
                }
            }
            Value::Array(items) => {
                for (index, child) in items.iter().enumerate() {
                    visit(child, &format!("{path}/{index}"), found);
                }
            }
            Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
        }
    }

    let mut frame = serde_json::to_value(view(state, viewer)).expect("serialize viewer frame");
    // Departed spells retain their public spell snapshot. Its durable link to a
    // card that has since become hidden is tracked separately from these marks.
    frame
        .as_object_mut()
        .unwrap()
        .remove("departed_stack_spells");
    let events = serde_json::to_value(filter_events_for_viewer(events, state, viewer))
        .expect("serialize viewer events");
    let mut found = BTreeSet::new();
    visit(&frame, "/state", &mut found);
    visit(&events, "/events", &mut found);
    found
}

fn wire_frame(state: &GameState, viewer: PlayerId) -> Value {
    serde_json::to_value(ClientGameStateRef::wrap(
        state,
        (viewer != SPECTATOR).then_some(viewer),
    ))
    .expect("serialize whole client frame")
}

/// Where in `value` a text contains `needle`.
fn places_with(value: &Value, needle: &str, path: &str, found: &mut Vec<String>) {
    match value {
        Value::String(text) if text.contains(needle) => found.push(path.to_owned()),
        Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                places_with(item, needle, &format!("{path}/{index}"), found);
            }
        }
        Value::Object(fields) => {
            for (key, item) in fields {
                places_with(item, needle, &format!("{path}/{key}"), found);
            }
        }
        _ => {}
    }
}

fn assert_class_identity(
    step: &str,
    state: &GameState,
    events: &[GameEvent],
    printed: &engine::types::card::PrintedCardRef,
    revealed: bool,
) -> [Value; 2] {
    let needles = [
        CLASS.to_owned(),
        printed.oracle_id.clone(),
        format!("\"face_name\":\"{}\"", printed.face_name),
        "\"Enchantment\"".to_owned(),
        "\"Class\"".to_owned(),
    ];
    let controller = wire_frame(state, P0).to_string();
    for needle in &needles {
        assert!(
            controller.contains(needle),
            "{step}, controller: missing {needle}"
        );
    }

    [P1, SPECTATOR].map(|viewer| {
        let frame = wire_frame(state, viewer);
        let wire = frame.to_string();
        let events = filter_events_for_viewer(events, state, viewer);
        let log = engine::game::log::resolve_log_entries(&events, state, state);
        let history = serde_json::to_string(&(events, log)).unwrap();
        for needle in &needles {
            assert_eq!(
                wire.contains(needle),
                revealed,
                "{step}, {viewer:?}: unexpected visibility of {needle} in frame"
            );
            if !revealed {
                assert!(
                    !history.contains(needle),
                    "{step}, {viewer:?}: history disclosed {needle}"
                );
            }
        }
        frame
    })
}

fn view(state: &GameState, viewer: PlayerId) -> GameState {
    if viewer == SPECTATOR {
        filter_state_for_unseated_viewer(state)
    } else {
        filter_state_for_viewer(state, viewer)
    }
}

fn assert_marks(
    step: &str,
    state: &GameState,
    events: &[GameEvent],
    card: ObjectId,
    card_name: &str,
    observers_see_live_mark: bool,
    controller_sees_live_mark: bool,
) {
    for (viewer, label) in [
        (P1, "opponent"),
        (SPECTATOR, "spectator"),
        (P0, "controller"),
    ] {
        let sees_mark = if viewer == P0 {
            controller_sees_live_mark
        } else {
            observers_see_live_mark
        };
        let mut expected = BTreeSet::new();
        if sees_mark {
            let base = format!("/state/objects/{}", card.0);
            match card_name {
                CLASS => {
                    expected.insert(format!("{base}/class_level"));
                }
                CASE => {
                    expected.insert(format!("{base}/case_state"));
                    expected.insert(format!("{base}/case_state/solve_condition"));
                }
                BEARS => {}
                other => panic!("{step}, {label}: unexpected subject {other}"),
            }
        }
        let mut found = wire_mark_paths(state, events, viewer);
        if viewer == P0 {
            // The controller also keeps what the card was when it was last face up. The other
            // viewers must not get that, since it is under the hidden card's id.
            found.retain(|path| !path.starts_with("/state/lki_copiable_values"));
        }
        assert_eq!(found, expected, "{step}, {label}, {card_name}");
        if sees_mark && card_name == CLASS {
            assert_eq!(
                view(state, viewer).objects[&card].class_level,
                state.objects[&card].class_level,
                "{step}, {label}: visible level must not change"
            );
        }
    }
}

fn assert_live_mark(state: &GameState, id: ObjectId, name: &str, level: u8, step: &str) {
    let object = &state.objects[&id];
    assert_eq!(
        object.class_level,
        (name == CLASS).then_some(level),
        "{step}, active board: {name} level"
    );
    assert_eq!(
        object.case_state.as_ref().map(|case| case.is_solved),
        (name == CASE).then_some(false),
        "{step}, active board: {name} solve state"
    );
}

fn brainstorm_to_top(
    runner: &mut GameRunner,
    brainstorm: ObjectId,
    cards: [ObjectId; 2],
) -> Vec<GameEvent> {
    fund(runner, &[Blue]);
    let outcome = runner.cast(brainstorm).resolve();
    assert!(
        matches!(
            outcome.final_waiting_for(),
            WaitingFor::EffectZoneChoice {
                player: P0,
                zone: Zone::Hand,
                effect_kind: EffectKind::PutAtLibraryPosition,
                cards: offered,
                count: 2,
                up_to: false,
                ..
            } if cards.iter().all(|id| offered.contains(id))
        ),
        "1, controller: Brainstorm must offer both hand cards"
    );
    let mut events = outcome.events().to_vec();
    events.extend(
        runner
            .act(GameAction::SelectCards {
                cards: cards.to_vec(),
            })
            .expect("1, controller: put both cards back with Brainstorm")
            .events,
    );
    assert_settled(runner.state(), "1, after Brainstorm");
    assert_eq!(
        runner.state().players[0]
            .library
            .iter()
            .take(2)
            .copied()
            .collect::<Vec<_>>(),
        cards,
        "1, active board: Brainstorm put the cards back in the chosen order"
    );
    events
}

fn cloak(runner: &mut GameRunner, coat: ObjectId, subject: ObjectId) -> Vec<GameEvent> {
    fund(runner, &[Blue, Colorless, Colorless]);
    let mut events = runner.cast(coat).commit().events().to_vec();
    events.extend(pass_once_around(runner, "2, Cryptic Coat entered"));
    assert!(
        runner.state().stack.last().is_some_and(|entry| {
            entry.source_id == coat
                && matches!(entry.kind, StackEntryKind::TriggeredAbility { .. })
                && entry
                    .ability()
                    .is_some_and(|ability| matches!(ability.effect, Effect::Cloak { .. }))
        }),
        "2, active board: Cryptic Coat's cloak trigger is on the stack"
    );
    events.extend(pass_once_around(runner, "2, cloak trigger resolved"));
    assert_settled(runner.state(), "2, after Cryptic Coat");
    let object = &runner.state().objects[&subject];
    // CR 701.58a: the cloak trigger puts the top card onto the battlefield face down.
    assert_eq!(
        (object.zone, object.face_down, object.face_down_cause),
        (Zone::Battlefield, true, Some(FaceDownCause::Cloak)),
        "2, active board: cloak resolved"
    );
    events
}

fn mutate_on_top(
    runner: &mut GameRunner,
    greathorn: ObjectId,
    subject: ObjectId,
    land: ObjectId,
    step: &str,
) -> Vec<GameEvent> {
    fund(runner, &[Green, Colorless, Colorless]);
    // CR 702.140a: only the mutate cost is affordable.
    let cast = runner.cast(greathorn).target_object(subject).commit();
    assert!(
        cast.state().objects[&greathorn].mutate_form.is_some(),
        "{step}, controller: cast for mutate"
    );
    let mut events = cast.events().to_vec();
    events.extend(pass_once_around(runner, step));
    // CR 702.140c: choose to put Greathorn on top of the selected permanent.
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::MutateMergeChoice { player: P0, merging_id, target_id }
        if merging_id == greathorn && target_id == subject),
        "{step}, controller: mutate side prompt for chosen target"
    );
    events.extend(
        runner
            .act(GameAction::ChooseMutateMergeSide {
                side: MergeSide::Top,
            })
            .unwrap_or_else(|error| panic!("{step}, controller: merge on top: {error:?}"))
            .events,
    );
    let pile = &runner.state().objects[&subject];
    assert_eq!(
        pile.merged_components.as_slice(),
        &[greathorn, subject],
        "{step}, active board: component order"
    );
    assert!(
        !pile.face_down && pile.component_face_down == Some(true),
        "{step}, active board: face-up pile with face-down host"
    );
    assert_eq!(
        pile.name, "Migratory Greathorn",
        "{step}, active board: public top card"
    );
    assert_eq!(
        runner.state().stack.last().map(|entry| entry.source_id),
        Some(subject),
        "{step}, active board: mutate trigger waiting"
    );
    events.extend(pass_once_around(runner, step));
    assert!(
        matches!(
            &runner.state().waiting_for,
            WaitingFor::SearchChoice { player: P0, count: 1, cards, .. }
                if cards.contains(&land)
        ),
        "{step}, controller: Greathorn's trigger offers the basic land"
    );
    events.extend(
        runner
            .act(GameAction::SelectCards { cards: vec![land] })
            .unwrap_or_else(|error| panic!("{step}, controller: choose the basic land: {error:?}"))
            .events,
    );
    assert_settled(runner.state(), step);
    let land = &runner.state().objects[&land];
    assert_eq!(
        (land.zone, land.tapped),
        (Zone::Battlefield, true),
        "{step}, active board: mutate trigger delivered the land tapped"
    );
    for (viewer, label) in [
        (P1, "opponent"),
        (SPECTATOR, "spectator"),
        (P0, "controller"),
    ] {
        assert_eq!(
            view(runner.state(), viewer).objects[&subject].name,
            "Migratory Greathorn",
            "{step}, {label}: pile top remains public"
        );
    }
    events
}

fn cyber_conversion(
    runner: &mut GameRunner,
    cyber: ObjectId,
    subject: ObjectId,
    step: &str,
) -> Vec<GameEvent> {
    fund(runner, &[Blue, Blue]);
    let outcome = runner.cast(cyber).target_object(subject).resolve();
    assert_settled(outcome.state(), step);
    let object = &outcome.state().objects[&subject];
    assert_eq!(
        (object.zone, object.face_down, object.face_down_cause),
        (Zone::Battlefield, true, Some(FaceDownCause::TurnedFaceDown)),
        "{step}, active board: Cyber Conversion turned the target face down"
    );
    assert!(
        outcome.events().iter().any(
            |event| matches!(event, GameEvent::TurnedFaceDown { object_id } if *object_id == subject)
        ),
        "{step}, active board: Cyber Conversion emitted the turn-face-down event"
    );
    outcome.events().to_vec()
}

#[test]
fn hidden_class_case_marks_in_hand_library_and_cloaked_mutate_pile() {
    for name in [CLASS, CASE, BEARS] {
        let mut scenario = main_phase();
        let subject = card(&mut scenario, name, Zone::Hand);
        let brainstorm = card(&mut scenario, "Brainstorm", Zone::Hand);
        let coat = card(&mut scenario, "Cryptic Coat", Zone::Hand);
        let greathorn = card(&mut scenario, "Migratory Greathorn", Zone::Hand);
        let cyber = card(&mut scenario, "Cyber Conversion", Zone::Hand);
        for _ in 0..2 {
            card(&mut scenario, BEARS, Zone::Library);
        }
        let forest = card(&mut scenario, "Forest", Zone::Library);
        let mut runner = scenario.build();

        assert_eq!(
            runner.state().objects[&subject].zone,
            Zone::Hand,
            "1, active board: {name} in hand"
        );
        assert_live_mark(runner.state(), subject, name, 1, "1, hand");
        assert_marks("1, hand", runner.state(), &[], subject, name, false, true);

        let events = brainstorm_to_top(&mut runner, brainstorm, [subject, forest]);
        assert_live_mark(runner.state(), subject, name, 1, "1, library");
        assert_marks(
            "1, library",
            runner.state(),
            &events,
            subject,
            name,
            false,
            runner.state().viewer_knows_card_identity(P0, subject),
        );

        let events = cloak(&mut runner, coat, subject);
        assert_live_mark(runner.state(), subject, name, 1, "2, cloaked");
        assert_marks(
            "2, cloaked",
            runner.state(),
            &events,
            subject,
            name,
            false,
            true,
        );

        let events = mutate_on_top(&mut runner, greathorn, subject, forest, "3, merged");
        assert_live_mark(runner.state(), subject, name, 1, "3, merged");
        assert_marks(
            "3, merged",
            runner.state(),
            &events,
            subject,
            name,
            false,
            true,
        );

        let events = cyber_conversion(&mut runner, cyber, subject, "3, pile turned down");
        assert_eq!(
            runner.state().objects[&subject].component_face_down,
            Some(true),
            "3, active board: component marker survives Cyber Conversion"
        );
        assert_live_mark(runner.state(), subject, name, 1, "3, pile turned down");
        assert_marks(
            "3, pile turned down",
            runner.state(),
            &events,
            subject,
            name,
            false,
            true,
        );
    }
}

#[test]
fn buried_class_identity_stays_private_until_reveal() {
    let mut class_frames = None;
    for name in [CLASS, BEARS] {
        let mut scenario = main_phase();
        let host = card(&mut scenario, name, Zone::Library);
        let forest = card(&mut scenario, "Forest", Zone::Library);
        let coat = card(&mut scenario, "Cryptic Coat", Zone::Hand);
        let greathorn = card(&mut scenario, "Migratory Greathorn", Zone::Hand);
        let cyber = card(&mut scenario, "Cyber Conversion", Zone::Hand);
        let weave = card(&mut scenario, "Mirrorweave", Zone::Hand);
        let model = card(&mut scenario, BEARS, Zone::Battlefield);
        let swords = card(&mut scenario, "Swords to Plowshares", Zone::Hand);
        let veil = card(&mut scenario, "Snakeskin Veil", Zone::Hand);
        let mut runner = scenario.build();
        let printed = runner.state().objects[&host].printed_ref.clone().unwrap();

        let cloak_events = cloak(&mut runner, coat, host);
        if name == CLASS {
            // The model also has no Enchantment or Class type words.
            assert_class_identity("A1 cloak", runner.state(), &cloak_events, &printed, false);
            let mut end = GameRunner::from_state(runner.state().clone());
            end.act(GameAction::Concede { player_id: P1 }).unwrap();
            assert!(matches!(
                end.state().waiting_for,
                WaitingFor::GameOver { .. }
            ));
            assert_class_identity("A8 cloak", end.state(), &[], &printed, true);
        }
        let mut events = cloak_events;
        events.extend(mutate_on_top(&mut runner, greathorn, host, forest, "A2"));
        fund(&mut runner, &[Green]);
        let counter = runner.cast(veil).target_object(host).resolve();
        assert_settled(counter.state(), "A2 counter");
        events.extend_from_slice(counter.events());
        let merged = runner.state();
        let frames = if name == CLASS {
            assert_class_identity("A2", merged, &events, &printed, false)
        } else {
            [P1, SPECTATOR].map(|viewer| wire_frame(merged, viewer))
        };
        for viewer in [P1, SPECTATOR] {
            let projected = view(merged, viewer);
            let pile = &projected.objects[&host];
            assert_eq!(pile.name, "Migratory Greathorn");
            assert_eq!(pile.printed_ref, merged.objects[&greathorn].printed_ref);
            assert_eq!(
                pile.counters(Reader::Outside).get(&CounterType::Plus1Plus1),
                Some(&1)
            );
            assert_eq!(
                pile.display_identity(),
                merged.objects[&host].display_identity()
            );
            assert_eq!(
                pile.power(Reader::Outside),
                merged.objects[&host].power(Reader::Outside)
            );
            assert_eq!(
                pile.toughness(Reader::Outside),
                merged.objects[&host].toughness(Reader::Outside)
            );
        }
        if name == BEARS {
            assert_eq!(
                frames,
                class_frames.take().expect("Class scenario ran first")
            );
            continue;
        }
        class_frames = Some(frames);

        let mut copy = GameRunner::from_state(merged.clone());
        fund(&mut copy, &[White, White, Colorless, Colorless]);
        let outcome = copy.cast(weave).target_object(model).resolve();
        assert_settled(outcome.state(), "A5");
        assert_eq!(outcome.state().objects[&host].name, BEARS);
        assert_class_identity("A5", outcome.state(), outcome.events(), &printed, false);

        let mut exit = GameRunner::from_state(merged.clone());
        fund(&mut exit, &[White]);
        let outcome = exit.cast(swords).target_object(host).resolve();
        assert_settled(outcome.state(), "A9");
        outcome.assert_zone(&[host, greathorn], Zone::Exile);
        for viewer in [P0, P1, SPECTATOR] {
            let frame = view(outcome.state(), viewer);
            for (id, name) in [(host, CLASS), (greathorn, "Migratory Greathorn")] {
                let component = &frame.objects[&id];
                assert_eq!(component.name, name);
                assert_eq!(component.owner, P0);
                assert!(!component.face_down);
            }
        }
        assert_class_identity("A9", outcome.state(), outcome.events(), &printed, true);

        for turn_down in [false, true] {
            if turn_down {
                let events = cyber_conversion(&mut runner, cyber, host, "A3");
                assert_class_identity("A3", runner.state(), &events, &printed, false);
                let opponent = view(runner.state(), P1);
                let body = &opponent.objects[&host];
                assert!(body.face_down);
                assert!(body.printed_ref.is_none());
            }
            let mut end = GameRunner::from_state(runner.state().clone());
            end.act(GameAction::Concede { player_id: P1 }).unwrap();
            assert!(matches!(
                end.state().waiting_for,
                WaitingFor::GameOver { .. }
            ));
            assert_class_identity("A8 pile", end.state(), &[], &printed, true);
        }
    }
}

/// CR 708.5: you may look at a face-down permanent you control. The player who takes over
/// a pile, or a single face-down card, gains that look and its former controller loses it.
#[test]
fn only_the_current_controller_may_look_at_the_buried_card() {
    for mutated in [false, true] {
        let mut scenario = main_phase();
        let host = card(&mut scenario, CLASS, Zone::Library);
        let forest = card(&mut scenario, "Forest", Zone::Library);
        let coat = card(&mut scenario, "Cryptic Coat", Zone::Hand);
        let greathorn = card(&mut scenario, "Migratory Greathorn", Zone::Hand);
        let unsummon = card(&mut scenario, "Boomerang", Zone::Hand);
        let treason = scenario.add_real_card(
            P1,
            "Act of Treason",
            Zone::Hand,
            shared_card_db().expect("committed card fixtures"),
        );
        for player in [P0, P1] {
            for _ in 0..3 {
                scenario.add_real_card(player, "Forest", Zone::Library, shared_card_db().unwrap());
            }
        }
        let mut runner = scenario.build();
        cloak(&mut runner, coat, host);
        if mutated {
            mutate_on_top(&mut runner, greathorn, host, forest, "A10");
        }
        // Without the Equipment the card has no ward against the opponent's spell.
        fund(&mut runner, &[Blue, Blue]);
        let outcome = runner.cast(unsummon).target_object(coat).resolve();
        outcome.assert_zone(&[coat], Zone::Hand);
        runner.advance_to_end_step();
        runner.advance_to_phase(Phase::PreCombatMain);
        assert_eq!(
            runner.state().active_player,
            P1,
            "A10: opponent's main phase"
        );

        let sees = |state: &GameState, viewer| {
            view(state, viewer).objects[&host]
                .back_face
                .as_ref()
                .is_some_and(|face| face.name == CLASS)
        };
        let lookers = |state: &GameState| [P0, P1, SPECTATOR].map(|viewer| sees(state, viewer));
        assert_eq!(lookers(runner.state()), [true, false, false], "before");
        for &kind in &[Red, Colorless, Colorless, Colorless, Colorless] {
            runner.state_mut().players[1].mana_pool.add(ManaUnit::new(
                kind,
                ObjectId(0),
                false,
                vec![],
            ));
        }
        runner.cast(treason).target_object(host).commit();
        for _ in 0..8 {
            match runner.state().waiting_for {
                WaitingFor::UnlessPayment { .. } => {
                    runner.act(GameAction::PayUnlessCost { pay: true }).unwrap();
                }
                _ if runner.state().stack.is_empty() => break,
                _ => {
                    runner.act(GameAction::PassPriority).unwrap();
                }
            }
        }
        assert_eq!(runner.state().objects[&host].controller, P1, "taken over");
        assert_eq!(runner.state().objects[&host].owner, P0);
        assert_eq!(lookers(runner.state()), [false, true, false], "after");
        for viewer in [P0, SPECTATOR] {
            assert!(
                !wire_frame(runner.state(), viewer)
                    .to_string()
                    .contains(CLASS),
                "A10, {viewer:?}, mutated {mutated}: the buried card is named"
            );
        }
    }
}

#[test]
fn real_face_down_cast_hides_the_printed_spell_and_permanent() {
    let mut scenario = main_phase();
    let hydra = card(&mut scenario, "Hooded Hydra", Zone::Hand);
    let mut runner = scenario.build();
    let printed = runner.state().objects[&hydra].printed_ref.clone().unwrap();
    fund(&mut runner, &[Colorless, Colorless, Colorless]);
    let cast = runner
        .cast(hydra)
        .casting_variant(CastingVariant::FaceDown)
        .commit();
    let mut events = cast.events().to_vec();
    assert_eq!(cast.state().objects[&hydra].zone, Zone::Stack);
    for zone in [Zone::Stack, Zone::Battlefield] {
        let state = runner.state();
        let object = &state.objects[&hydra];
        assert_eq!(object.zone, zone);
        assert!(object.face_down);
        assert_eq!(object.face_down_cause, Some(FaceDownCause::Morph));
        assert_eq!(
            (
                object.power(Reader::Outside),
                object.toughness(Reader::Outside)
            ),
            (Some(2), Some(2))
        );
        let controller_frame = wire_frame(state, P0).to_string();
        for viewer in [P1, SPECTATOR] {
            let frame = wire_frame(state, viewer).to_string();
            let wire_events =
                serde_json::to_string(&filter_events_for_viewer(&events, state, viewer)).unwrap();
            for needle in [&printed.face_name, &printed.oracle_id] {
                assert!(controller_frame.contains(needle));
                assert!(!frame.contains(needle) && !wire_events.contains(needle));
            }
        }
        if zone == Zone::Stack {
            events = pass_once_around(&mut runner, "A1 morph resolves");
            assert_settled(runner.state(), "A1 morph resolves");
        }
    }
}

#[test]
fn hidden_class_case_marks_in_danny_pinks_waiting_draw_trigger() {
    for name in [CLASS, BEARS] {
        let mut scenario = main_phase();
        card(&mut scenario, "Danny Pink", Zone::Battlefield);
        let subject = card(&mut scenario, name, Zone::Library);
        let draw = card(&mut scenario, "Forest", Zone::Library);
        let coat = card(&mut scenario, "Cryptic Coat", Zone::Hand);
        let fangs = card(&mut scenario, "Unexpected Fangs", Zone::Hand);
        let mut runner = scenario.build();
        cloak(&mut runner, coat, subject);

        fund(&mut runner, &[Black, Colorless]);
        let cast = runner.cast(fangs).target_object(subject).commit();
        let mut events = cast.events().to_vec();
        events.extend(pass_once_around(&mut runner, "4, Fangs resolved"));
        let state = runner.state();
        let counters = state.objects[&subject].counters(Reader::Outside);
        for counter in [
            CounterType::Plus1Plus1,
            CounterType::Keyword(KeywordKind::Lifelink),
        ] {
            assert_eq!(
                counters.get(&counter),
                Some(&1),
                "4, active board: Unexpected Fangs placed {counter:?}"
            );
        }
        assert_eq!(
            state.stack.len(),
            1,
            "4, active board: exactly one draw trigger waits after the two counters"
        );
        assert_eq!(
            state.objects[&draw].zone,
            Zone::Library,
            "4, active board: the waiting trigger hasn't drawn yet"
        );
        let entry = state
            .stack
            .last()
            .expect("4, active board: Danny Pink's draw trigger is waiting");
        assert!(
            matches!(entry.kind, StackEntryKind::TriggeredAbility { .. }),
            "4, active board: the stack entry is a triggered ability"
        );
        assert_eq!(
            entry.source_id, subject,
            "4, active board: the cloaked creature owns the trigger"
        );
        let ability = entry
            .ability()
            .expect("4, active board: trigger carries its ability");
        assert!(
            matches!(ability.effect, Effect::Draw { .. }),
            "4, active board: waiting ability is the granted draw"
        );
        let context = ability
            .trigger_source
            .as_ref()
            .expect("4, active board: trigger latched its source");
        assert_eq!(
            context.class_level,
            (name == CLASS).then_some(1),
            "4, active board: source snapshot contains the Class mark"
        );
        assert_marks(
            "4, pending draw",
            state,
            &events,
            subject,
            name,
            false,
            true,
        );

        pass_once_around(&mut runner, "4, draw resolved");
        assert_settled(runner.state(), "4, draw resolved");
        assert_eq!(
            runner.state().objects[&draw].zone,
            Zone::Hand,
            "4, active board: granted trigger drew the card"
        );
    }
}

fn level_up(runner: &mut GameRunner, class: ObjectId, level: u8) {
    fund(
        runner,
        if level == 2 {
            &[Red, Colorless]
        } else {
            &[Red, Colorless, Colorless]
        },
    );
    let outcome = runner.activate(class, usize::from(level - 2)).resolve();
    assert_settled(outcome.state(), "Class level ability resolved");
    assert_eq!(
        outcome.state().objects[&class].class_level,
        Some(level),
        "active board: Class is now level {level}"
    );
}

fn animate_class(runner: &mut GameRunner, opalescence: ObjectId, subject: ObjectId, step: &str) {
    fund(runner, &[White, White, Colorless, Colorless]);
    let outcome = runner.cast(opalescence).resolve();
    assert_settled(outcome.state(), step);
    assert_eq!(
        outcome.state().objects[&opalescence].zone,
        Zone::Battlefield,
        "{step}, active board: Opalescence resolved"
    );
    assert!(
        outcome.state().objects[&subject]
            .card_types
            .core_types
            .contains(&CoreType::Creature),
        "{step}, active board: target is a creature under Opalescence"
    );
}

#[test]
fn hidden_class_case_marks_preserve_public_level_through_cyber_conversion_and_mutate() {
    // Level 1 is as public as level 3: the Class was face up when it was turned down.
    for (name, level) in [(CLASS, 1), (CLASS, 3), (BEARS, 0)] {
        let mut scenario = main_phase();
        let subject = card(&mut scenario, name, Zone::Battlefield);
        let opalescence = card(&mut scenario, "Opalescence", Zone::Hand);
        let cyber = card(&mut scenario, "Cyber Conversion", Zone::Hand);
        let greathorn = card(&mut scenario, "Migratory Greathorn", Zone::Hand);
        let land = card(&mut scenario, "Forest", Zone::Library);
        let mut runner = scenario.build();
        for next in 2..=level {
            level_up(&mut runner, subject, next);
        }
        animate_class(&mut runner, opalescence, subject, "5, after Opalescence");
        let events = cyber_conversion(&mut runner, cyber, subject, "5, turned down in public");
        assert_live_mark(
            runner.state(),
            subject,
            name,
            level,
            "5, turned down in public",
        );
        assert_marks(
            "5, turned down in public",
            runner.state(),
            &events,
            subject,
            name,
            true,
            true,
        );

        let events = mutate_on_top(
            &mut runner,
            greathorn,
            subject,
            land,
            "6, public level under the top",
        );
        assert_live_mark(
            runner.state(),
            subject,
            name,
            level,
            "6, public level under the top",
        );
        assert_marks(
            "6, public level under the top",
            runner.state(),
            &events,
            subject,
            name,
            true,
            true,
        );
    }
}

/// CR 400.7: the returned card is a new object, so the old ability gives it nothing. A recording
/// from before that rule plays as it was made: the ability marks whatever has the id by then.
#[test]
fn an_old_level_or_solve_ability_does_nothing_to_the_returned_card() {
    for (name, rules) in [
        (CLASS, CardIdentityRules::Kept),
        (CASE, CardIdentityRules::Kept),
        (BEARS, CardIdentityRules::Kept),
        (CLASS, CardIdentityRules::Lost),
        (CASE, CardIdentityRules::Lost),
    ] {
        let mut scenario = main_phase();
        card(&mut scenario, "Opalescence", Zone::Battlefield);
        let subject = card(&mut scenario, name, Zone::Battlefield);
        let unsummon = card(&mut scenario, "Unsummon", Zone::Hand);
        let scroll = card(&mut scenario, "Scroll of Fate", Zone::Battlefield);
        let mut runner = scenario.build();
        // The board has been there since an earlier turn.
        runner.state_mut().zone_changes_this_turn.clear();
        runner.state_mut().card_identity_rules = rules;
        if rules == CardIdentityRules::Lost {
            // Format 14 already stopped the solve ability, so this recording is older than that.
            runner.state_mut().copied_card_data = CopiedCardData::HeldByPermanent;
        }
        if name == CLASS {
            fund(&mut runner, &[Red, Colorless]);
            runner
                .act(GameAction::ActivateAbility {
                    source_id: subject,
                    ability_index: 0,
                    payment_mode: CastPaymentMode::Auto,
                })
                .expect("6b, controller: announce the level ability");
            assert_eq!(
                runner.state().players[0].mana_pool.total(),
                0,
                "6b, active board: level cost was paid"
            );
            assert_eq!(
                runner.state().objects[&subject].class_level,
                Some(1),
                "6b, active board: level ability hasn't resolved"
            );
        } else if name == CASE {
            runner.advance_to_end_step();
            if matches!(
                runner.state().waiting_for,
                WaitingFor::DeclareAttackers { .. }
            ) {
                runner.declare_attackers(&[]).unwrap();
                runner.advance_to_end_step();
            }
            assert_eq!(runner.state().phase, Phase::End);
            assert_eq!(
                runner.state().stack.last().map(|entry| entry.source_id),
                Some(subject),
                "6b, active board: the solve trigger waits"
            );
        }
        fund(&mut runner, &[Blue]);
        let cast = runner.cast(unsummon).target_object(subject).commit();
        assert!(
            matches!(
                cast.state().stack.last(),
                Some(entry) if entry.id == unsummon && matches!(entry.kind, StackEntryKind::Spell { .. })
            ),
            "6b, controller: Unsummon committed"
        );
        pass_once_around(&mut runner, "6b, Unsummon resolved");
        assert_eq!(
            runner.state().objects[&subject].zone,
            Zone::Hand,
            "6b, active board: Unsummon returned the target"
        );
        assert_eq!(
            runner.state().stack.len(),
            usize::from(name != BEARS),
            "6b, active board: only the unresolved ability can remain"
        );

        runner
            .act(GameAction::ActivateAbility {
                source_id: scroll,
                ability_index: 0,
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("6b, controller: activate Scroll of Fate");
        assert!(
            runner.state().objects[&scroll].tapped,
            "6b, active board: Scroll's cost was paid"
        );
        pass_once_around(&mut runner, "6b, Scroll resolved");
        assert!(
            matches!(
                &runner.state().waiting_for,
                WaitingFor::ChooseFromZoneChoice {
                    player: P0, source_id, count: 1, up_to: false, cards, ..
                } if *source_id == scroll && cards.contains(&subject)
            ),
            "6b, controller: Scroll offers the returned card"
        );
        let mut events = runner
            .act(GameAction::SelectCards {
                cards: vec![subject],
            })
            .expect("6b, controller: choose the returned card to manifest")
            .events;
        let object = &runner.state().objects[&subject];
        assert_eq!(
            (object.zone, object.face_down, object.face_down_cause),
            (Zone::Battlefield, true, Some(FaceDownCause::Manifest)),
            "6b, active board: returned card manifested"
        );
        assert_live_mark(
            runner.state(),
            subject,
            name,
            1,
            "6b, before old ability resolves",
        );
        for viewer in [P1, SPECTATOR, P0] {
            let mut named = Vec::new();
            places_with(&wire_frame(runner.state(), viewer), name, "", &mut named);
            // The solve trigger went on the stack while everyone saw its Case, and still says so.
            let (waiting, elsewhere): (Vec<_>, Vec<_>) =
                named.iter().partition(|place| place.contains("/stack"));
            if viewer != P0 {
                assert_eq!(waiting.is_empty(), name != CASE, "{viewer:?}: {waiting:?}");
            }
            assert_eq!(
                !elsewhere.is_empty(),
                viewer == P0,
                "A1 manifestation: {viewer:?}: {elsewhere:?}"
            );
        }
        if name != BEARS {
            assert!(
                runner.state().stack.last().is_some_and(|entry| {
                    entry.source_id == subject
                        && entry.ability().is_some_and(|ability| {
                            matches!(
                                ability.effect,
                                Effect::SetClassLevel { level: 2 } | Effect::SolveCase
                            )
                        })
                }),
                "6b, active board: only Scroll's ability resolved; the old ability still waits"
            );
            events.extend(pass_once_around(&mut runner, "6b, old ability resolved"));
        }
        assert_settled(runner.state(), "6b, final window");
        if rules == CardIdentityRules::Lost {
            let object = &runner.state().objects[&subject];
            assert_eq!(object.class_level, (name == CLASS).then_some(2));
            assert_eq!(
                object.case_state.as_ref().map(|case| case.is_solved),
                (name == CASE).then_some(true)
            );
            continue;
        }
        assert_live_mark(runner.state(), subject, name, 1, "6b, new object");
        assert!(
            !events.iter().any(|event| matches!(
                event,
                GameEvent::ClassLevelGained { .. } | GameEvent::CaseSolved { .. }
            )),
            "6b, {name}: nothing was gained"
        );
        assert_marks(
            "6b, new object",
            runner.state(),
            &events,
            subject,
            name,
            false,
            true,
        );
    }
}

/// CR 708.9 + CR 730.2f: a face-down component keeps its own face when its permanent is turned
/// over, and is that card again in its owner's hand. In a recording from before that rule it is
/// left with the blank face of the merged permanent, as it was played.
#[test]
fn a_buried_card_keeps_its_face_except_in_an_older_recording() {
    for (rules, turned_down, turned_up) in [
        (CardIdentityRules::Kept, false, false),
        (CardIdentityRules::Kept, true, false),
        (CardIdentityRules::Kept, true, true),
        (CardIdentityRules::Lost, false, false),
        (CardIdentityRules::Lost, true, false),
        (CardIdentityRules::Lost, true, true),
    ] {
        let mut scenario = main_phase();
        let host = card(&mut scenario, CLASS, Zone::Library);
        let forest = card(&mut scenario, "Forest", Zone::Library);
        let coat = card(&mut scenario, "Cryptic Coat", Zone::Hand);
        let greathorn = card(&mut scenario, "Migratory Greathorn", Zone::Hand);
        let cyber = card(&mut scenario, "Cyber Conversion", Zone::Hand);
        let expose = card(&mut scenario, "Expose the Culprit", Zone::Hand);
        let boomerang = card(&mut scenario, "Boomerang", Zone::Hand);
        let mut runner = scenario.build();
        runner.state_mut().card_identity_rules = rules;
        cloak(&mut runner, coat, host);
        mutate_on_top(&mut runner, greathorn, host, forest, "buried");
        let kept = rules == CardIdentityRules::Kept;
        if turned_down {
            cyber_conversion(&mut runner, cyber, host, "buried, turned down");
            let stored = runner.state().objects[&host].back_face.as_ref().unwrap();
            assert_eq!(stored.name == CLASS, kept, "{rules:?}: the stored face");
        }
        if turned_up {
            fund(&mut runner, &[Red, Colorless]);
            let outcome = runner
                .cast(expose)
                .modes(&[0])
                .target_object(host)
                .resolve();
            assert_settled(outcome.state(), "buried, turned up");
            let pile = &outcome.state().objects[&host];
            assert!(!pile.face_down);
            assert_eq!(pile.back_face.is_some(), kept, "{rules:?}: used up");
        }
        fund(&mut runner, &[Blue, Blue]);
        let outcome = runner.cast(boomerang).target_object(host).resolve();
        assert_settled(outcome.state(), "buried, returned");
        outcome.assert_zone(&[host, greathorn], Zone::Hand);
        let state = outcome.state();
        assert_eq!(state.objects[&greathorn].name, "Migratory Greathorn");
        assert_eq!(
            state.objects[&host].name == CLASS,
            kept,
            "{rules:?}, turned down: {turned_down}, up: {turned_up}, is {:?}",
            state.objects[&host].name
        );
    }
}

#[test]
fn hidden_class_case_marks_on_return_to_hand_record_and_event() {
    for name in [CLASS, BEARS] {
        let mut scenario = main_phase();
        let subject = card(&mut scenario, name, Zone::Battlefield);
        let opalescence = card(&mut scenario, "Opalescence", Zone::Hand);
        let unsummon = card(&mut scenario, "Unsummon", Zone::Hand);
        let mut runner = scenario.build();
        if name == CLASS {
            level_up(&mut runner, subject, 2);
            level_up(&mut runner, subject, 3);
        }
        animate_class(&mut runner, opalescence, subject, "8, after Opalescence");
        fund(&mut runner, &[Blue]);
        let outcome = runner.cast(unsummon).target_object(subject).resolve();
        let state = outcome.state();
        assert_settled(state, "8, Unsummon resolved");
        assert_eq!(
            state.objects[&subject].zone,
            Zone::Hand,
            "8, active board: target is back in hand"
        );
        // Battlefield entry resets the stored level; returning to hand does not.
        assert_live_mark(state, subject, name, 3, "8, after bounce");
        let departure = |event: &GameEvent| {
            matches!(event, GameEvent::ZoneChanged {
            object_id, from: Some(Zone::Battlefield), to: Zone::Hand, ..
        } if *object_id == subject)
        };
        let GameEvent::ZoneChanged { record, .. } = outcome
            .events()
            .iter()
            .find(|event| departure(event))
            .expect("8, active board: battlefield-to-hand event emitted")
        else {
            unreachable!()
        };
        let context = record
            .trigger_source_context
            .as_ref()
            .expect("8, active board: departure has a source context");
        assert_eq!(
            context.class_level,
            (name == CLASS).then_some(3),
            "8, active board: event captured the level before leaving"
        );
        assert!(
            state
                .zone_changes_this_turn
                .iter()
                .any(|row| row.object_id == subject
                    && row.to_zone == Zone::Hand
                    && row
                        .trigger_source_context
                        .as_ref()
                        .is_some_and(|ctx| ctx.class_level == context.class_level)),
            "8, active board: the journal also captured the departure context"
        );
        for (viewer, label) in [
            (P1, "opponent"),
            (SPECTATOR, "spectator"),
            (P0, "controller"),
        ] {
            assert!(
                filter_events_for_viewer(outcome.events(), state, viewer)
                    .iter()
                    .any(departure),
                "8, {label}: public bounce event remains visible"
            );
        }
        assert_marks(
            "8, after bounce",
            state,
            outcome.events(),
            subject,
            name,
            false,
            true,
        );
    }
}

#[test]
fn hidden_class_case_marks_are_optional_in_viewer_frames_and_persisted_contexts() {
    let mut scenario = main_phase();
    let class = card(&mut scenario, CLASS, Zone::Hand);
    let case = card(&mut scenario, CASE, Zone::Hand);
    let brainstorm = card(&mut scenario, "Brainstorm", Zone::Hand);
    for _ in 0..3 {
        card(&mut scenario, BEARS, Zone::Library);
    }
    let mut runner = scenario.build();
    let events = brainstorm_to_top(&mut runner, brainstorm, [class, case]);
    let state = runner.state();
    assert_eq!(
        wire_mark_paths(state, &events, P1),
        BTreeSet::new(),
        "9, opponent: frame has no marks"
    );
    let encoded = serde_json::to_string(&view(state, P1)).expect("9, opponent: serialize frame");
    let decoded: GameState =
        serde_json::from_str(&encoded).expect("9, opponent: filtered GameState round trip");
    for id in [class, case] {
        assert_eq!(
            decoded.objects[&id].zone,
            Zone::Library,
            "9, opponent: hidden card still in library"
        );
        assert_eq!(
            (
                decoded.objects[&id].class_level,
                &decoded.objects[&id].case_state
            ),
            (None, &None),
            "9, opponent: round-trip did not invent a mark"
        );
    }

    fn remove_saved_context_marks(value: &mut Value, removed: &mut [usize; 2]) {
        match value {
            Value::Object(fields) => {
                // A TriggerSourceContext always has its identity binding and LKI.
                if fields.contains_key("identity") && fields.contains_key("lki") {
                    removed[0] += usize::from(fields.remove("class_level").is_some());
                    removed[1] += usize::from(fields.remove("case_state").is_some());
                }
                for child in fields.values_mut() {
                    remove_saved_context_marks(child, removed);
                }
            }
            Value::Array(items) => {
                for child in items {
                    remove_saved_context_marks(child, removed);
                }
            }
            Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
        }
    }
    for (id, name) in [(class, CLASS), (case, CASE)] {
        let context = state
            .zone_changes_this_turn
            .iter()
            .find(|row| {
                row.object_id == id
                    && row.from_zone == Some(Zone::Hand)
                    && row.to_zone == Zone::Library
            })
            .and_then(|row| row.trigger_source_context.as_ref())
            .expect("9, save: Brainstorm recorded a hand-to-library source context");
        assert_eq!(
            (
                context.class_level,
                context.case_state.as_ref().map(|case| case.is_solved)
            ),
            (
                (name == CLASS).then_some(1),
                (name == CASE).then_some(false)
            ),
            "9, save: source context has the mark to be removed for {name}"
        );
    }

    let mut save = serde_json::to_value(PersistedGameState::capture(state.clone()))
        .expect("9, save: serialize authoritative game");
    let mut removed = [0; 2];
    remove_saved_context_marks(&mut save, &mut removed);
    assert!(
        removed.into_iter().all(|count| count > 0),
        "9, save: removed both snapshot fields, got {removed:?}"
    );
    let restored = serde_json::from_value::<PersistedGameState>(save)
        .expect("9, save: deserialize with both context fields absent")
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
        .expect("9, save: prepare restore")
        .finalize_after_rehydration(|state| {
            let db = shared_card_db().expect("committed card fixtures");
            rehydrate_game_from_card_db_with_finalization(
                state,
                db,
                CardDbRehydrationFinalization::Defer,
            );
            Ok(())
        })
        .expect("9, save: finalize after rehydration");
    assert_settled(&restored, "9, restored save");
    for (id, name) in [(class, CLASS), (case, CASE)] {
        assert_live_mark(&restored, id, name, 1, "9, restored live object");
        let saved_context = restored
            .zone_changes_this_turn
            .iter()
            .find(|row| {
                row.object_id == id
                    && row.from_zone == Some(Zone::Hand)
                    && row.to_zone == Zone::Library
            })
            .and_then(|row| row.trigger_source_context.as_ref())
            .expect("9, save: restored library move has a source context");
        assert_eq!(
            (saved_context.class_level, &saved_context.case_state),
            (None, &None),
            "9, save: absent snapshot marks default to None for {name}"
        );
    }
}
