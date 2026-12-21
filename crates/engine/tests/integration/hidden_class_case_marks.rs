use std::collections::BTreeSet;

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
    CastPaymentMode, GameState, PersistedGameState, PersistedRestoreFinalization, StackEntryKind,
    WaitingFor,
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
        assert_eq!(
            wire_mark_paths(state, events, viewer),
            expected,
            "{step}, {label}, {card_name}"
        );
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

#[test]
fn hidden_class_case_marks_manifested_before_old_level_ability_resolves() {
    for name in [CLASS, BEARS] {
        let mut scenario = main_phase();
        card(&mut scenario, "Opalescence", Zone::Battlefield);
        let subject = card(&mut scenario, name, Zone::Battlefield);
        let unsummon = card(&mut scenario, "Unsummon", Zone::Hand);
        let scroll = card(&mut scenario, "Scroll of Fate", Zone::Battlefield);
        let mut runner = scenario.build();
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
            usize::from(name == CLASS),
            "6b, active board: only the unresolved level ability can remain"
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
        if name == CLASS {
            assert!(
                runner.state().stack.last().is_some_and(|entry| {
                    entry.source_id == subject
                        && matches!(entry.kind, StackEntryKind::ActivatedAbility { .. })
                        && entry.ability().is_some_and(|ability| {
                            matches!(ability.effect, Effect::SetClassLevel { level: 2 })
                        })
                }),
                "6b, active board: only Scroll's ability resolved; the old level ability still waits"
            );
            events.extend(pass_once_around(
                &mut runner,
                "6b, stale level ability resolved",
            ));
        }
        assert_settled(runner.state(), "6b, final window");
        // Reach guard for the pre-existing same-id write; this test is not a rules endorsement.
        assert_live_mark(runner.state(), subject, name, 2, "6b, stale level write");
        assert_marks(
            "6b, stale level write",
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
