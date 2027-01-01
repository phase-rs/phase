use engine::game::derived_views::{derive_views, ClientGameStateRef, PermanentStatusView};
use engine::game::layers::flush_layers;
use engine::game::merge::MergeSide;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::visibility::{filter_state_for_unseated_viewer, filter_state_for_viewer};
use engine::types::ability::{Effect, FaceDownCause};
use engine::types::actions::{AlternativeCastDecision, GameAction};
use engine::types::card_type::CoreType;
use engine::types::game_state::{GameState, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaType::*, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;
use PermanentStatusView::*;

const CLASS: &str = "Barbarian Class";
const CASE: &str = "Case of the Stashed Skeleton";
const BEARS: &str = "Grizzly Bears";

fn scenario() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

fn card(scenario: &mut GameScenario, player: PlayerId, name: &str, zone: Zone) -> ObjectId {
    scenario.add_real_card(player, name, zone, shared_card_db().expect("card fixture"))
}

fn fund(runner: &mut GameRunner, player: PlayerId, mana: &[ManaType]) {
    let pool = &mut runner.state_mut().players[usize::from(player.0)].mana_pool;
    for &kind in mana {
        pool.add(ManaUnit::new(kind, ObjectId(0), false, vec![]));
    }
}

fn assert_rows(state: &GameState, permanent: ObjectId, expected: &[PermanentStatusView]) {
    let controller = state.objects[&permanent].controller;
    let opponent = if controller == P0 { P1 } else { P0 };
    for viewer in [Some(controller), Some(opponent), None] {
        let filtered = match viewer {
            Some(player) => filter_state_for_viewer(state, player),
            None => filter_state_for_unseated_viewer(state),
        };
        assert_eq!(
            derive_views(&filtered, viewer)
                .battlefield_statuses
                .get(&permanent)
                .map(Vec::as_slice),
            (!expected.is_empty()).then_some(expected),
            "{} ({permanent:?}), viewer {viewer:?}",
            state.objects[&permanent].name,
        );
    }
}

fn assert_settled(state: &GameState, payer: PlayerId) {
    assert!(state.stack.is_empty());
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    assert_eq!(state.players[usize::from(payer.0)].mana_pool.total(), 0);
}

fn pass_round(runner: &mut GameRunner) {
    for _ in 0..2 {
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        runner.act(GameAction::PassPriority).unwrap();
    }
}

fn assert_trigger(state: &GameState, source: ObjectId, effect: impl FnOnce(&Effect) -> bool) {
    let entry = state.stack.last().expect("trigger on the stack");
    assert_eq!(entry.source_id, source);
    assert!(matches!(
        entry.kind,
        StackEntryKind::TriggeredAbility { .. }
    ));
    assert!(effect(&entry.ability().expect("trigger ability").effect));
}

fn assert_face_down(state: &GameState, host: ObjectId, cause: FaceDownCause) {
    let object = &state.objects[&host];
    assert_eq!(object.zone, Zone::Battlefield);
    assert!(object.face_down);
    assert_eq!(object.face_down_cause, Some(cause));
}

fn animate(runner: &mut GameRunner, opalescence: ObjectId, host: ObjectId) {
    fund(runner, P0, &[White, White, Colorless, Colorless]);
    let outcome = runner.cast(opalescence).resolve();
    outcome.assert_zone(&[opalescence], Zone::Battlefield);
    assert_settled(outcome.state(), P0);
    assert!(outcome.state().objects[&host]
        .card_types
        .core_types
        .contains(&CoreType::Creature));
}

/// The game as the previous version saved it, restored: without the records of what everyone
/// saw. It also replaced the stored face when a pile was turned down; a pile that is face
/// down gets the same answer without that.
fn older_save(state: &GameState, host: ObjectId) -> GameState {
    let mut save = crate::support::save(&GameRunner::from_state(state.clone()));
    assert!(save["state"]["objects"][host.0.to_string()].is_object());
    remove_records(&mut save);
    crate::support::restore(&save).expect("restore the older save")
}

/// Removes the records from every object, and from the undo list of a cast that waits for payment.
fn remove_records(value: &mut serde_json::Value) {
    const RECORDS: [&str; 3] = [
        "face_down_marks_public",
        "class_level_public",
        "case_solved_public",
    ];
    match value {
        serde_json::Value::Object(fields) => {
            fields.retain(|name, _| !RECORDS.contains(&name.as_str()));
            fields.values_mut().for_each(remove_records);
        }
        serde_json::Value::Array(items) => {
            items.retain(|item| {
                let last = item["Value"]["path"]
                    .as_array()
                    .and_then(|path| path.last());
                !last.is_some_and(|name| RECORDS.iter().any(|record| name == record))
            });
            items.iter_mut().for_each(remove_records);
        }
        _ => {}
    }
}

fn turn_down(runner: &mut GameRunner, cyber: ObjectId, host: ObjectId) {
    fund(runner, P0, &[Blue, Blue]);
    let outcome = runner.cast(cyber).target_object(host).resolve();
    outcome.assert_zone(&[cyber], Zone::Graveyard);
    assert_settled(outcome.state(), P0);
    assert_face_down(outcome.state(), host, FaceDownCause::TurnedFaceDown);
}

fn cloak(runner: &mut GameRunner, coat: ObjectId, host: ObjectId) {
    fund(runner, P0, &[Blue, Colorless, Colorless]);
    let cast = runner.cast(coat).commit();
    assert_eq!(cast.state().objects[&coat].zone, Zone::Stack);
    assert_eq!(cast.state().players[0].mana_pool.total(), 0);
    pass_round(runner);
    assert_eq!(runner.state().objects[&coat].zone, Zone::Battlefield);
    assert_trigger(runner.state(), coat, |effect| {
        matches!(effect, Effect::Cloak { .. })
    });
    assert_eq!(runner.state().objects[&host].zone, Zone::Library);
    pass_round(runner);
    assert_settled(runner.state(), P0);
    // CR 701.58a: Cloak puts the card onto the battlefield face down.
    assert_face_down(runner.state(), host, FaceDownCause::Cloak);
    assert_eq!(runner.state().objects[&coat].attached_to, Some(host.into()));
}

fn opponent_cast_through_ward(
    runner: &mut GameRunner,
    spell: ObjectId,
    host: ObjectId,
    mana: &[ManaType],
) {
    fund(runner, P1, mana);
    fund(runner, P1, &[Colorless, Colorless]);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    runner.act(GameAction::PassPriority).unwrap();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    ));
    let cast = runner.cast(spell).target_object(host).commit();
    assert_eq!(cast.state().objects[&spell].zone, Zone::Stack);
    assert_eq!(cast.state().players[1].mana_pool.total(), 2);
    // CR 702.21a: ward triggers before the opponent's targeted spell resolves.
    let top = cast.state().stack.last().expect("ward trigger");
    assert_eq!(top.source_id, host);
    assert!(matches!(top.kind, StackEntryKind::TriggeredAbility { .. }));
    pass_round(runner);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::UnlessPayment { player: P1, .. }
    ));
    runner.act(GameAction::PayUnlessCost { pay: true }).unwrap();
    assert_eq!(runner.state().players[1].mana_pool.total(), 0);
    assert_eq!(
        runner.state().stack.last().map(|entry| entry.id),
        Some(spell)
    );
    pass_round(runner);
    assert_eq!(runner.state().objects[&spell].zone, Zone::Graveyard);
    assert_settled(runner.state(), P1);
}

/// Mutates another Migratory Greathorn onto the pile. Each Greathorn in it fetches a Forest.
fn mutate_again(
    runner: &mut GameRunner,
    greathorn: ObjectId,
    host: ObjectId,
    side: MergeSide,
    greathorns: usize,
) {
    fund(runner, P0, &[Green, Colorless, Colorless]);
    let cast = runner
        .cast(greathorn)
        .alternative_cast(AlternativeCastDecision::Alternative)
        .target_object(host)
        .commit();
    assert!(cast.state().objects[&greathorn].mutate_form.is_some());
    pass_round(runner);
    runner
        .act(GameAction::ChooseMutateMergeSide { side })
        .unwrap();
    let pile = runner.state().objects[&host].merged_components.clone();
    assert_eq!(pile.len(), greathorns + 1);
    let end = match side {
        MergeSide::Top => pile.first(),
        MergeSide::Bottom => pile.last(),
    };
    assert_eq!(end, Some(&greathorn));
    let mut fetched = 0;
    loop {
        match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { triggers, .. } => {
                let order = (0..triggers.len()).collect();
                runner.act(GameAction::OrderTriggers { order }).unwrap();
            }
            WaitingFor::SearchChoice { cards, .. } => {
                fetched += 1;
                let cards = vec![cards[0]];
                runner.act(GameAction::SelectCards { cards }).unwrap();
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).unwrap();
            }
            other => panic!("mutating again: {other:?}"),
        }
    }
    assert_eq!(fetched, greathorns, "every Greathorn in the pile triggers");
    assert_settled(runner.state(), P0);
}

/// Mutates Migratory Greathorn onto `host`, on top, and lets its trigger fetch `land`.
fn mutate_greathorn_onto(
    runner: &mut GameRunner,
    greathorn: ObjectId,
    host: ObjectId,
    land: ObjectId,
) {
    // CR 702.140a: pay only the mutate cost.
    fund(runner, P0, &[Green, Colorless, Colorless]);
    let cast = runner
        .cast(greathorn)
        .alternative_cast(AlternativeCastDecision::Alternative)
        .target_object(host)
        .commit();
    assert!(cast.state().objects[&greathorn].mutate_form.is_some());
    assert_eq!(cast.state().players[0].mana_pool.total(), 0);
    pass_round(runner);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::MutateMergeChoice { player: P0, merging_id, target_id }
            if merging_id == greathorn && target_id == host
    ));
    runner
        .act(GameAction::ChooseMutateMergeSide {
            side: MergeSide::Top,
        })
        .unwrap();
    let pile = &runner.state().objects[&host];
    // CR 731.2e: the top is face up but the component under it is not.
    assert_eq!(pile.merged_components.as_slice(), &[greathorn, host]);
    assert_eq!(
        (pile.face_down, pile.component_face_down),
        (false, Some(true))
    );
    assert_trigger(runner.state(), host, |effect| {
        matches!(effect, Effect::SearchLibrary { .. })
    });
    pass_round(runner);
    assert!(matches!(
        &runner.state().waiting_for,
        WaitingFor::SearchChoice { player: P0, count: 1, cards, .. } if cards.contains(&land)
    ));
    runner
        .act(GameAction::SelectCards { cards: vec![land] })
        .unwrap();
    assert_settled(runner.state(), P0);
    let found = &runner.state().objects[&land];
    assert_eq!((found.zone, found.tapped), (Zone::Battlefield, true));
}

#[test]
fn plain_creature_has_no_status_row() {
    let mut scenario = scenario();
    let bears = card(&mut scenario, P0, BEARS, Zone::Hand);
    let mut runner = scenario.build();
    fund(&mut runner, P0, &[Green, Colorless]);
    let outcome = runner.cast(bears).resolve();
    outcome.assert_zone(&[bears], Zone::Battlefield);
    assert_settled(outcome.state(), P0);
    assert_rows(outcome.state(), bears, &[]);
    let filtered = filter_state_for_unseated_viewer(outcome.state());
    let wire = serde_json::to_value(derive_views(&filtered, None)).unwrap();
    assert!(wire.get("battlefield_statuses").is_none());
}

#[test]
fn public_class_level_survives_turning_face_down() {
    let mut scenario = scenario();
    let class = card(&mut scenario, P0, CLASS, Zone::Hand);
    let opalescence = card(&mut scenario, P0, "Opalescence", Zone::Hand);
    let cyber = card(&mut scenario, P0, "Cyber Conversion", Zone::Hand);
    let greathorn = card(&mut scenario, P0, "Migratory Greathorn", Zone::Hand);
    let land = card(&mut scenario, P0, "Forest", Zone::Library);
    let mut runner = scenario.build();

    fund(&mut runner, P0, &[Red]);
    let outcome = runner.cast(class).resolve();
    outcome.assert_zone(&[class], Zone::Battlefield);
    assert_settled(outcome.state(), P0);
    assert_rows(outcome.state(), class, &[ClassLevel { level: 1 }]);
    // CR 717.2a: pay the next level's activation cost, in order.
    for (level, mana) in [
        (2, &[Red, Colorless][..]),
        (3, &[Red, Colorless, Colorless][..]),
    ] {
        fund(&mut runner, P0, mana);
        runner.activate(class, usize::from(level - 2)).resolve();
        assert_settled(runner.state(), P0);
        assert_eq!(runner.state().objects[&class].class_level, Some(level));
        assert_rows(runner.state(), class, &[ClassLevel { level }]);
    }
    animate(&mut runner, opalescence, class);
    assert_rows(runner.state(), class, &[ClassLevel { level: 3 }]);
    turn_down(&mut runner, cyber, class);
    assert_rows(runner.state(), class, &[ClassLevel { level: 3 }]);
    mutate_greathorn_onto(&mut runner, greathorn, class, land);
    assert_rows(runner.state(), class, &[ClassLevel { level: 3 }]);
}

#[test]
fn solved_case_stays_solved_when_turned_face_down() {
    let mut scenario = scenario();
    let case = card(&mut scenario, P0, CASE, Zone::Hand);
    let rites = card(&mut scenario, P0, "Village Rites", Zone::Hand);
    let opalescence = card(&mut scenario, P0, "Opalescence", Zone::Hand);
    let cyber = card(&mut scenario, P0, "Cyber Conversion", Zone::Hand);
    let greathorn = card(&mut scenario, P0, "Migratory Greathorn", Zone::Hand);
    for player in [P0, P1] {
        for _ in 0..5 {
            card(&mut scenario, player, "Forest", Zone::Library);
        }
    }
    let mut runner = scenario.build();

    fund(&mut runner, P0, &[Black, Colorless]);
    let cast = runner.cast(case).commit();
    assert_eq!(cast.state().objects[&case].zone, Zone::Stack);
    pass_round(&mut runner);
    assert_trigger(runner.state(), case, |effect| {
        matches!(effect, Effect::Token { .. })
    });
    assert_rows(runner.state(), case, &[Case]);
    pass_round(&mut runner);
    assert_settled(runner.state(), P0);
    let skeleton = *runner
        .state()
        .battlefield
        .iter()
        .find(|&&id| runner.state().objects[&id].name == "Skeleton Token")
        .expect("Case's Skeleton token");
    // The committed fixture has a known missing Suspect rider. The real token
    // and real end-step trigger are still reached; this is not a test of that rider.
    assert_rows(runner.state(), case, &[Case]);
    fund(&mut runner, P0, &[Black]);
    let cast = runner.cast(rites).sacrifice_with(&[skeleton]).commit();
    assert_eq!(cast.state().objects[&rites].zone, Zone::Stack);
    assert!(!cast.state().battlefield.contains(&skeleton));
    let outcome = cast.resolve();
    outcome.assert_zone(&[rites], Zone::Graveyard);
    outcome.assert_hand_drawn(P0, 2);
    assert_settled(outcome.state(), P0);
    assert_rows(outcome.state(), case, &[Case]);
    animate(&mut runner, opalescence, case);
    assert_rows(runner.state(), case, &[Case]);

    runner.advance_to_end_step();
    if matches!(
        runner.state().waiting_for,
        WaitingFor::DeclareAttackers { player: P0, .. }
    ) {
        runner.declare_attackers(&[]).unwrap();
        runner.advance_to_end_step();
    }
    assert_eq!(runner.state().phase, Phase::End);
    assert_eq!(runner.state().active_player, P0);
    // CR 720.3a: the Case does not become solved until its end-step trigger resolves.
    assert_trigger(runner.state(), case, |effect| {
        matches!(effect, Effect::SolveCase)
    });
    assert_rows(runner.state(), case, &[Case]);
    pass_round(&mut runner);
    assert_settled(runner.state(), P0);
    assert_rows(runner.state(), case, &[Solved]);
    turn_down(&mut runner, cyber, case);
    // Bug: permanentStatusKeys gates Solved on !face_down; being solved survives.
    assert_rows(runner.state(), case, &[Solved]);

    // CR 720.3b: and it stays public under a face-up pile, on P0's next main phase.
    for player in [P1, P0] {
        runner.advance_to_phase(Phase::PreCombatMain);
        assert_eq!(
            (runner.state().active_player, runner.state().phase),
            (player, Phase::PreCombatMain)
        );
        if player == P1 {
            runner.advance_to_end_step();
        }
    }
    let land = runner.state().players[0].library[0];
    mutate_greathorn_onto(&mut runner, greathorn, case, land);
    assert_rows(runner.state(), case, &[Solved]);
}

/// No pill, and no level or Case state in what an opponent or a spectator receives.
fn assert_no_marks_in_older_save(state: &GameState, host: ObjectId) {
    let older = older_save(state, host);
    assert_rows(&older, host, &[CantBeBlocked { source_name: None }]);
    for frame in [
        filter_state_for_viewer(&older, P1),
        filter_state_for_unseated_viewer(&older),
    ] {
        assert_eq!(frame.objects[&host].class_level, None);
        assert!(frame.objects[&host].case_state.is_none());
    }
}

#[test]
fn hidden_class_and_case_stay_unmarked_through_mutate_and_turn_down() {
    for name in [CLASS, CASE] {
        let mut scenario = scenario();
        let host = card(&mut scenario, P0, name, Zone::Library);
        let land = card(&mut scenario, P0, "Forest", Zone::Library);
        let coat = card(&mut scenario, P0, "Cryptic Coat", Zone::Hand);
        let greathorn = card(&mut scenario, P0, "Migratory Greathorn", Zone::Hand);
        let cyber = card(&mut scenario, P0, "Cyber Conversion", Zone::Hand);
        let open = card(&mut scenario, P1, "Break Open", Zone::Hand);
        let mut runner = scenario.build();
        assert_eq!(runner.state().players[0].library.front(), Some(&host));
        cloak(&mut runner, coat, host);
        // CR 708.3: it entered face down, so its record says so and never guesses.
        assert_eq!(
            runner.state().objects[&host].face_down_marks_public,
            Some(false)
        );
        let controller_view = filter_state_for_viewer(runner.state(), P0);
        let object = &controller_view.objects[&host];
        assert_eq!(object.class_level, (name == CLASS).then_some(1));
        assert_eq!(
            object.case_state.as_ref().map(|case| case.is_solved),
            (name == CASE).then_some(false)
        );
        assert_rows(runner.state(), host, &[CantBeBlocked { source_name: None }]);

        mutate_greathorn_onto(&mut runner, greathorn, host, land);
        assert_eq!(runner.state().objects[&coat].attached_to, Some(host.into()));
        assert_rows(runner.state(), host, &[CantBeBlocked { source_name: None }]);
        assert_no_marks_in_older_save(runner.state(), host);
        turn_down(&mut runner, cyber, host);
        assert_no_marks_in_older_save(runner.state(), host);
        assert_eq!(
            runner.state().objects[&host].face_down_marks_public,
            Some(false)
        );
        // Bug on the old raw-data path: the face-up pile exposed hidden marks;
        // permanentStatusKeys could badge that component because the pile was face up.
        assert_eq!(runner.state().objects[&coat].attached_to, Some(host.into()));
        assert_rows(runner.state(), host, &[CantBeBlocked { source_name: None }]);

        // Exercise the current pile turn-up path, not component turning under CR 731.2f.
        // The pile may also have been turned down before an older save.
        let older = GameRunner::from_state(older_save(runner.state(), host));
        for mut game in [runner, older] {
            fund(&mut game, P1, &[Red, Colorless]);
            game.act(GameAction::PassPriority).unwrap();
            game.cast(open).target_object(host).commit();
            pass_round(&mut game);
            assert_eq!(game.state().objects[&open].zone, Zone::Graveyard);
            assert!(!game.state().objects[&host].face_down);
            assert_rows(game.state(), host, &[CantBeBlocked { source_name: None }]);
        }
    }
}

#[test]
fn marks_gained_by_a_public_copy_outlast_its_visible_face() {
    // The cloaked card is of the copied kind, or one whose name nothing else on the board has.
    for (name, cloaked) in [(CLASS, CLASS), (CASE, CASE), (CLASS, BEARS), (CLASS, CASE)] {
        let mut scenario = scenario();
        let host = card(&mut scenario, P0, cloaked, Zone::Library);
        let land = card(&mut scenario, P0, "Forest", Zone::Library);
        let model = card(&mut scenario, P1, name, Zone::Battlefield);
        let coat = card(&mut scenario, P0, "Cryptic Coat", Zone::Hand);
        let greathorn = card(&mut scenario, P0, "Migratory Greathorn", Zone::Hand);
        let opalescence = card(&mut scenario, P0, "Opalescence", Zone::Hand);
        let weave = card(&mut scenario, P0, "Mirrorweave", Zone::Hand);
        let cyber = card(&mut scenario, P0, "Cyber Conversion", Zone::Hand);
        let open = card(&mut scenario, P1, "Break Open", Zone::Hand);
        let murder = card(&mut scenario, P0, "Murder", Zone::Hand);
        let swords = card(&mut scenario, P0, "Swords to Plowshares", Zone::Hand);
        let counterpart = card(&mut scenario, P0, "Cackling Counterpart", Zone::Hand);
        let mut runner = scenario.build();
        cloak(&mut runner, coat, host);
        mutate_greathorn_onto(&mut runner, greathorn, host, land);
        animate(&mut runner, opalescence, model);
        fund(&mut runner, P0, &[White, White, Colorless, Colorless]);
        let copy = runner.cast(weave).target_object(model).resolve();
        copy.assert_zone(&[weave], Zone::Graveyard);
        assert_settled(copy.state(), P0);
        assert_eq!(copy.state().objects[&host].name, name);
        assert_rows(copy.state(), host, &[CantBeBlocked { source_name: None }]);

        let earned = if name == CLASS {
            fund(&mut runner, P0, &[Red, Colorless]);
            runner.activate(host, 0).resolve();
            assert_settled(runner.state(), P0);
            assert_eq!(runner.state().objects[&host].class_level, Some(2));
            ClassLevel { level: 2 }
        } else {
            // CR 707.2b: removing the model does not remove the copied end-step ability.
            fund(&mut runner, P0, &[Black, Black, Colorless]);
            let kill = runner.cast(murder).target_object(model).resolve();
            kill.assert_zone(&[model], Zone::Graveyard);
            runner.advance_to_end_step();
            if matches!(
                runner.state().waiting_for,
                WaitingFor::DeclareAttackers { player: P0, .. }
            ) {
                runner.declare_attackers(&[]).unwrap();
                runner.advance_to_end_step();
            }
            assert_eq!(
                (runner.state().active_player, runner.state().phase),
                (P0, Phase::End)
            );
            assert_trigger(runner.state(), host, |effect| {
                matches!(effect, Effect::SolveCase)
            });
            pass_round(&mut runner);
            assert_settled(runner.state(), P0);
            assert!(
                runner.state().objects[&host]
                    .case_state
                    .as_ref()
                    .unwrap()
                    .is_solved
            );
            Solved
        };
        let rows = if name == CLASS {
            [CantBeBlocked { source_name: None }, earned]
        } else {
            [earned, CantBeBlocked { source_name: None }]
        };
        for turned_down in [false, true] {
            if turned_down {
                turn_down(&mut runner, cyber, host);
            }
            assert_rows(runner.state(), host, &rows);
            let older = older_save(runner.state(), host);
            assert_rows(&older, host, &rows);
            if (name, cloaked) == (CLASS, CASE) {
                // The public level says nothing about the unsolved Case under it.
                for state in [runner.state(), &older] {
                    let has_case = |frame: GameState| frame.objects[&host].case_state.is_some();
                    assert!(has_case(filter_state_for_viewer(state, P0)));
                    assert!(!has_case(filter_state_for_viewer(state, P1)));
                    assert!(!has_case(filter_state_for_unseated_viewer(state)));
                }
            }
            if cloaked == BEARS {
                for viewer in [Some(P0), Some(P1), None] {
                    let frame = ClientGameStateRef::wrap(runner.state(), viewer);
                    assert_eq!(
                        serde_json::to_string(&frame).unwrap().contains(BEARS),
                        viewer == Some(P0),
                        "the cloaked card, turned down: {turned_down}, viewer {viewer:?}"
                    );
                }
            }
            if name == CASE {
                for (viewer, frame) in [
                    (Some(P0), filter_state_for_viewer(runner.state(), P0)),
                    (Some(P1), filter_state_for_viewer(runner.state(), P1)),
                    (None, filter_state_for_unseated_viewer(runner.state())),
                ] {
                    let case = frame.objects[&host].case_state.as_ref().unwrap();
                    assert!(case.is_solved);
                    let wire = serde_json::to_value(case).unwrap();
                    assert_eq!(wire.get("solve_condition").is_some(), viewer == Some(P0));
                }
            }
        }
        if name == CASE {
            fund(&mut runner, P0, &[White]);
            let exit = runner.cast(swords).target_object(host).resolve();
            assert_settled(exit.state(), P0);
            exit.assert_zone(&[host, greathorn], Zone::Exile);
            let case = &exit.state().objects[&host];
            assert!(!case.case_solved_public);
            continue;
        }

        fund(&mut runner, P1, &[Red, Colorless]);
        runner.act(GameAction::PassPriority).unwrap();
        runner.cast(open).target_object(host).commit();
        pass_round(&mut runner);
        assert_settled(runner.state(), P1);
        assert_eq!(runner.state().objects[&open].zone, Zone::Graveyard);
        assert!(!runner.state().objects[&host].face_down);
        assert_rows(runner.state(), host, &rows);

        // CR 717.2b: a new copy token does not acquire the designation.
        fund(&mut runner, P0, &[Blue, Blue, Colorless]);
        let copy = runner.cast(counterpart).target_object(host).resolve();
        assert_settled(copy.state(), P0);
        let token = copy
            .state()
            .battlefield
            .iter()
            .copied()
            .find(|id| copy.state().objects[id].is_token)
            .expect("Counterpart created its copy");
        assert_eq!(copy.state().objects[&token].name, CLASS);
        assert_ne!(copy.state().objects[&token].class_level, Some(2));
        assert!(!copy.state().objects[&token].class_level_public);

        fund(&mut runner, P0, &[White]);
        let exit = runner.cast(swords).target_object(host).resolve();
        assert_settled(exit.state(), P0);
        exit.assert_zone(&[host, greathorn], Zone::Exile);
        assert!(!exit.state().objects[&host].class_level_public);
        assert_eq!(exit.state().objects[&host].face_down_marks_public, None);
    }
}

/// Runs to P0's end step, where a Case that can be solved puts its trigger on the stack.
fn to_end_step(runner: &mut GameRunner) {
    runner.advance_to_end_step();
    if matches!(
        runner.state().waiting_for,
        WaitingFor::DeclareAttackers { player: P0, .. }
    ) {
        runner.declare_attackers(&[]).unwrap();
        runner.advance_to_end_step();
    }
    assert_eq!(
        (runner.state().active_player, runner.state().phase),
        (P0, Phase::End)
    );
}

/// CR 717.2b + CR 720.3b: everyone sees the ability of the face-up permanent on the stack, so
/// what it does is public, though the permanent is face down when it resolves.
#[test]
fn a_mark_gained_after_turning_down_in_response_is_public() {
    for name in [CLASS, CASE] {
        let mut scenario = scenario();
        let host = card(&mut scenario, P0, name, Zone::Battlefield);
        let opalescence = card(&mut scenario, P0, "Opalescence", Zone::Hand);
        let cyber = card(&mut scenario, P0, "Cyber Conversion", Zone::Hand);
        let mut runner = scenario.build();
        animate(&mut runner, opalescence, host);
        let (before, after) = if name == CLASS {
            fund(&mut runner, P0, &[Red, Colorless]);
            runner
                .act(GameAction::ActivateAbility {
                    source_id: host,
                    ability_index: 0,
                    payment_mode: engine::types::game_state::CastPaymentMode::Auto,
                })
                .unwrap();
            (vec![ClassLevel { level: 1 }], vec![ClassLevel { level: 2 }])
        } else {
            to_end_step(&mut runner);
            assert_trigger(runner.state(), host, |effect| {
                matches!(effect, Effect::SolveCase)
            });
            (vec![], vec![Solved])
        };
        fund(&mut runner, P0, &[Blue, Blue]);
        runner.cast(cyber).target_object(host).commit();
        pass_round(&mut runner);
        assert_face_down(runner.state(), host, FaceDownCause::TurnedFaceDown);
        assert_eq!(runner.state().stack.len(), 1, "{name}: its ability waits");
        assert_rows(runner.state(), host, &before);
        pass_round(&mut runner);
        assert_settled(runner.state(), P0);
        assert_rows(runner.state(), host, &after);
        let opponent = filter_state_for_viewer(runner.state(), P1);
        let object = &opponent.objects[&host];
        assert_eq!(object.class_level, (name == CLASS).then_some(2));
        // A public "solved" does not carry the hidden card's condition.
        assert_eq!(
            object
                .case_state
                .as_ref()
                .map(|case| (case.is_solved, case.solve_condition.is_none())),
            (name == CASE).then_some((true, true))
        );
    }
}

/// `CaseState::solve_condition` became optional. A save from before always has it.
#[test]
fn a_case_from_an_older_save_is_still_solved() {
    let mut scenario = scenario();
    let [unsolved, solved] = [(); 2].map(|()| card(&mut scenario, P0, CASE, Zone::Battlefield));
    let runner = scenario.build();
    let mut save = crate::support::save(&runner);
    // The previous writer's exact shape.
    let condition = serde_json::json!({
        "type": "ObjectCount",
        "filter": {
            "type": "Typed",
            "type_filters": ["Creature", { "Subtype": "Skeleton" }],
            "controller": "You",
            "properties": [{ "type": "Suspected" }]
        },
        "comparator": "EQ",
        "threshold": 0
    });
    for (id, is_solved) in [(unsolved, false), (solved, true)] {
        let case = &mut save["state"]["objects"][id.0.to_string()]["case_state"];
        assert_eq!(case["solve_condition"], condition);
        *case = serde_json::json!({ "is_solved": is_solved, "solve_condition": condition });
    }
    let restored = crate::support::restore(&save).expect("restore the older save");
    let mut runner = GameRunner::from_state(restored);
    let marks = |state: &GameState| {
        [unsolved, solved].map(|id| {
            let case = state.objects[&id].case_state.as_ref().unwrap();
            assert!(case.solve_condition.is_some());
            case.is_solved
        })
    };
    assert_eq!(marks(runner.state()), [false, true]);
    to_end_step(&mut runner);
    assert_trigger(runner.state(), unsolved, |effect| {
        matches!(effect, Effect::SolveCase)
    });
    assert_eq!(
        runner.state().stack.len(),
        1,
        "only the unsolved Case triggers"
    );
    pass_round(&mut runner);
    assert_settled(runner.state(), P0);
    assert_eq!(marks(runner.state()), [true, true]);
}

#[test]
fn public_level_one_stays_visible_under_a_mutated_pile() {
    let mut scenario = scenario();
    let class = card(&mut scenario, P0, CLASS, Zone::Hand);
    let opalescence = card(&mut scenario, P0, "Opalescence", Zone::Hand);
    let greathorn = card(&mut scenario, P0, "Migratory Greathorn", Zone::Hand);
    let another = card(&mut scenario, P0, "Migratory Greathorn", Zone::Hand);
    let land = card(&mut scenario, P0, "Forest", Zone::Library);
    for _ in 0..2 {
        card(&mut scenario, P0, "Forest", Zone::Library);
    }
    let [first, second] =
        ["first", "second"].map(|_| card(&mut scenario, P0, "Cyber Conversion", Zone::Hand));
    let mut runner = scenario.build();

    fund(&mut runner, P0, &[Red]);
    let outcome = runner.cast(class).resolve();
    outcome.assert_zone(&[class], Zone::Battlefield);
    animate(&mut runner, opalescence, class);
    turn_down(&mut runner, first, class);
    assert_rows(runner.state(), class, &[ClassLevel { level: 1 }]);
    // CR 717.2b: the level a player saw outlasts the visible Class.
    mutate_greathorn_onto(&mut runner, greathorn, class, land);
    assert_rows(runner.state(), class, &[ClassLevel { level: 1 }]);

    let older = older_save(runner.state(), class);
    assert_rows(&older, class, &[ClassLevel { level: 1 }]);
    // It also outlasts a second creature on top in the restored game.
    let mut restored = GameRunner::from_state(older);
    mutate_again(&mut restored, another, class, MergeSide::Top, 2);
    assert_rows(restored.state(), class, &[ClassLevel { level: 1 }]);
    assert_eq!(others_see(restored.state(), class), [(Some(1), None); 2]);
    // And turning the pile face down.
    turn_down(&mut restored, second, class);
    assert_rows(restored.state(), class, &[ClassLevel { level: 1 }]);

    turn_down(&mut runner, second, class);
    assert_rows(runner.state(), class, &[ClassLevel { level: 1 }]);
    // The previous version then saved the same as for a Class that nobody ever saw.
    assert_rows(&older_save(runner.state(), class), class, &[]);

    // A Class that entered face down stays private through the same steps.
    let mut scenario = self::scenario();
    let class = card(&mut scenario, P0, CLASS, Zone::Library);
    let lands = [(); 3].map(|()| card(&mut scenario, P0, "Forest", Zone::Library));
    let coat = card(&mut scenario, P0, "Cryptic Coat", Zone::Hand);
    let [greathorn, another] =
        [(); 2].map(|()| card(&mut scenario, P0, "Migratory Greathorn", Zone::Hand));
    let cyber = card(&mut scenario, P0, "Cyber Conversion", Zone::Hand);
    let mut runner = scenario.build();
    cloak(&mut runner, coat, class);
    mutate_greathorn_onto(&mut runner, greathorn, class, lands[0]);
    let mut restored = GameRunner::from_state(older_save(runner.state(), class));
    assert_eq!(others_see(restored.state(), class), [(None, None); 2]);
    mutate_again(&mut restored, another, class, MergeSide::Top, 2);
    assert_eq!(others_see(restored.state(), class), [(None, None); 2]);
    turn_down(&mut restored, cyber, class);
    assert_eq!(others_see(restored.state(), class), [(None, None); 2]);
    assert_eq!(restored.state().objects[&class].class_level, Some(1));
}

/// The level and "solved" that the opponent and a spectator receive.
fn others_see(state: &GameState, host: ObjectId) -> [(Option<u8>, Option<bool>); 2] {
    [
        filter_state_for_viewer(state, P1),
        filter_state_for_unseated_viewer(state),
    ]
    .map(|frame| {
        let object = &frame.objects[&host];
        let solved = object.case_state.as_ref().map(|case| case.is_solved);
        (object.class_level, solved)
    })
}

/// CR 734.1: a game saved while a spell waits for its mana holds the permanent that was
/// sacrificed for that mana only in the undo list. Cancelling brings it back as the older version
/// saved it, so what everyone saw is settled there too.
#[test]
fn cancelling_a_cast_from_an_older_save_keeps_the_public_level() {
    for seen in [true, false] {
        let mut scenario = scenario();
        let zone = if seen {
            Zone::Battlefield
        } else {
            Zone::Library
        };
        let class = card(&mut scenario, P0, CLASS, zone);
        let lands = [(); 3].map(|()| card(&mut scenario, P0, "Forest", Zone::Library));
        for _ in 0..2 {
            card(&mut scenario, P0, "Mountain", Zone::Battlefield);
        }
        let altar = card(&mut scenario, P0, "Ashnod's Altar", Zone::Battlefield);
        let opening = card(
            &mut scenario,
            P0,
            if seen { "Opalescence" } else { "Cryptic Coat" },
            Zone::Hand,
        );
        let cyber = card(&mut scenario, P0, "Cyber Conversion", Zone::Hand);
        let thrill = card(&mut scenario, P0, "Thrill of Possibility", Zone::Hand);
        let caetus = card(
            &mut scenario,
            P0,
            "Caetus, Sea Tyrant of Segovia",
            Zone::Battlefield,
        );
        let [greathorn, another] =
            [(); 2].map(|()| card(&mut scenario, P0, "Migratory Greathorn", Zone::Hand));
        let mut runner = scenario.build();
        if seen {
            animate(&mut runner, opening, class);
            turn_down(&mut runner, cyber, class);
        } else {
            cloak(&mut runner, opening, class);
        }
        mutate_greathorn_onto(&mut runner, greathorn, class, lands[0]);
        let card_id = runner.state().objects[&thrill].card_id;
        for action in [
            GameAction::CastSpell {
                object_id: thrill,
                card_id,
                targets: vec![],
                payment_mode: engine::types::game_state::CastPaymentMode::Manual,
            },
            // CR 702.51a + CR 734.1: the convoke tap starts the whole-cast
            // undo list while the discard still waits for mana payment.
            GameAction::TapForConvoke {
                object_id: caetus,
                mana_type: Colorless,
            },
            GameAction::ActivateAbility {
                source_id: altar,
                ability_index: 0,
                payment_mode: engine::types::game_state::CastPaymentMode::Auto,
            },
            GameAction::SelectCards { cards: vec![class] },
        ] {
            let label = format!("{action:?}");
            if let Err(error) = runner.act(action) {
                panic!("{label}: {error}, at {:?}", runner.state().waiting_for);
            }
        }
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::ManaPayment { .. }
        ));
        assert!(runner.state().objects[&caetus].tapped);
        assert_eq!(runner.state().objects[&class].zone, Zone::Graveyard);

        let mut restored = GameRunner::from_state(older_save(runner.state(), class));
        restored.act(GameAction::CancelCast).unwrap();
        assert!(!restored.state().objects[&caetus].tapped);
        let pile = &restored.state().objects[&class];
        assert_eq!(pile.zone, Zone::Battlefield);
        assert_eq!(pile.merged_components.as_slice(), &[greathorn, class]);
        let expected = (seen.then_some(1), None);
        for mutated_again in [false, true] {
            if mutated_again {
                mutate_again(&mut restored, another, class, MergeSide::Top, 2);
            }
            // The level itself is there either way; who sees it differs.
            assert_eq!(restored.state().objects[&class].class_level, Some(1));
            assert_eq!(others_see(restored.state(), class), [expected; 2]);
        }
    }
}

/// What can happen to a pile in a game that was loaded from an older save.
#[derive(Clone, Copy, Debug)]
enum Then {
    TwoMoreOnTop,
    OneUnderneath,
    /// The pile only. As on main, turning it up leaves the card under it face down.
    PileTurnedDownUpDown,
    BecomesACopy,
    SavedAgain,
    LeavesAndReturns,
}

/// CR 717.2b + CR 720.3b: what everyone saw of a Class or a Case before it was hidden stays
/// public in a game loaded from an older save, whatever happens to the pile. What nobody saw
/// stays private through the same steps, and nothing goes with the card once it leaves.
#[test]
fn what_an_older_save_proves_outlasts_every_change_of_the_pile() {
    for (name, seen) in [(CLASS, true), (CASE, true), (CLASS, false), (CASE, false)] {
        let mut scenario = scenario();
        let host_zone = if seen {
            Zone::Battlefield
        } else {
            Zone::Library
        };
        let host = card(&mut scenario, P0, name, host_zone);
        for player in [P0, P1] {
            for _ in 0..12 {
                card(&mut scenario, player, "Forest", Zone::Library);
            }
        }
        let bears = card(&mut scenario, P1, BEARS, Zone::Battlefield);
        let scroll = card(&mut scenario, P0, "Scroll of Fate", Zone::Battlefield);
        let mut hand = |player, name| card(&mut scenario, player, name, Zone::Hand);
        // Hides the card, or shows it as a creature first. No more: seven cards are the limit.
        let opening = hand(P0, if seen { "Opalescence" } else { "Cryptic Coat" });
        let weave = hand(P0, "Mirrorweave");
        let unsummon = hand(P0, "Unsummon");
        let open = hand(P1, "Break Open");
        let greathorns = [(); 3].map(|()| hand(P0, "Migratory Greathorn"));
        let cybers = [(); 3].map(|()| hand(P0, "Cyber Conversion"));
        let mut runner = scenario.build();
        if seen {
            animate(&mut runner, opening, host);
            if name == CASE {
                to_end_step(&mut runner);
                pass_round(&mut runner);
                assert_settled(runner.state(), P0);
            }
            turn_down(&mut runner, cybers[0], host);
            if name == CASE {
                runner.advance_to_phase(Phase::PreCombatMain);
                runner.advance_to_end_step();
                if matches!(
                    runner.state().waiting_for,
                    WaitingFor::DeclareAttackers { .. }
                ) {
                    runner.declare_attackers(&[]).unwrap();
                    runner.advance_to_end_step();
                }
                runner.advance_to_phase(Phase::PreCombatMain);
            }
        } else {
            cloak(&mut runner, opening, host);
        }
        assert_eq!(
            (runner.state().active_player, runner.state().phase),
            (P0, Phase::PreCombatMain)
        );
        let land = runner.state().players[0].library[0];
        let expected = match (seen, name) {
            (false, _) => (None, None),
            (true, CLASS) => (Some(1), None),
            (true, _) => (None, Some(true)),
        };

        // Saved before the first mutation, or after it.
        for saved_alone in [true, false] {
            let pile = if saved_alone {
                let mut game = GameRunner::from_state(older_save(runner.state(), host));
                assert_eq!(others_see(game.state(), host), [expected; 2]);
                mutate_greathorn_onto(&mut game, greathorns[0], host, land);
                game.state().clone()
            } else {
                let mut game = GameRunner::from_state(runner.state().clone());
                mutate_greathorn_onto(&mut game, greathorns[0], host, land);
                older_save(game.state(), host)
            };
            for then in [
                Then::TwoMoreOnTop,
                Then::OneUnderneath,
                Then::PileTurnedDownUpDown,
                Then::BecomesACopy,
                Then::SavedAgain,
                Then::LeavesAndReturns,
            ] {
                let mut game = GameRunner::from_state(pile.clone());
                let check = |game: &GameRunner, expected| {
                    assert_eq!(
                        others_see(game.state(), host),
                        [expected; 2],
                        "{name}, seen: {seen}, saved alone: {saved_alone}, {then:?}"
                    );
                };
                check(&game, expected);
                match then {
                    Then::TwoMoreOnTop => {
                        mutate_again(&mut game, greathorns[1], host, MergeSide::Top, 2);
                        check(&game, expected);
                        mutate_again(&mut game, greathorns[2], host, MergeSide::Top, 3);
                    }
                    Then::OneUnderneath => {
                        mutate_again(&mut game, greathorns[1], host, MergeSide::Bottom, 2);
                    }
                    Then::PileTurnedDownUpDown => {
                        turn_down(&mut game, cybers[1], host);
                        check(&game, expected);
                        fund(&mut game, P1, &[Red, Colorless]);
                        game.act(GameAction::PassPriority).unwrap();
                        game.cast(open).target_object(host).commit();
                        pass_round(&mut game);
                        let pile = &game.state().objects[&host];
                        assert_eq!(
                            (pile.face_down, pile.component_face_down),
                            (false, Some(true))
                        );
                        check(&game, expected);
                        turn_down(&mut game, cybers[2], host);
                    }
                    Then::BecomesACopy => {
                        fund(&mut game, P0, &[White, White, Colorless, Colorless]);
                        game.cast(weave).target_object(bears).resolve();
                        assert_settled(game.state(), P0);
                        assert_eq!(game.state().objects[&host].name, BEARS);
                    }
                    Then::SavedAgain => {
                        let save = crate::support::save(&game);
                        let again = crate::support::restore(&save).expect("restore the save");
                        game = GameRunner::from_state(again);
                        check(&game, expected);
                        mutate_again(&mut game, greathorns[1], host, MergeSide::Top, 2);
                    }
                    Then::LeavesAndReturns => {
                        fund(&mut game, P0, &[Blue]);
                        game.cast(unsummon).target_object(host).resolve();
                        assert_eq!(game.state().objects[&host].zone, Zone::Hand);
                        check(&game, (None, None));
                        game.act(GameAction::ActivateAbility {
                            source_id: scroll,
                            ability_index: 0,
                            payment_mode: engine::types::game_state::CastPaymentMode::Auto,
                        })
                        .unwrap();
                        pass_round(&mut game);
                        game.act(GameAction::SelectCards { cards: vec![host] })
                            .unwrap();
                        assert_face_down(game.state(), host, FaceDownCause::Manifest);
                        check(&game, (None, None));
                        continue;
                    }
                }
                check(&game, expected);
            }
        }
    }
}

#[test]
fn public_level_one_after_break_open_stays_visible_when_turned_back_down() {
    let mut scenario = scenario();
    let class = card(&mut scenario, P0, CLASS, Zone::Library);
    let coat = card(&mut scenario, P0, "Cryptic Coat", Zone::Hand);
    let opalescence = card(&mut scenario, P0, "Opalescence", Zone::Hand);
    let cyber = card(&mut scenario, P0, "Cyber Conversion", Zone::Hand);
    let open = card(&mut scenario, P1, "Break Open", Zone::Hand);
    let mut runner = scenario.build();

    cloak(&mut runner, coat, class);
    assert_rows(
        runner.state(),
        class,
        &[CantBeBlocked { source_name: None }],
    );
    opponent_cast_through_ward(&mut runner, open, class, &[Red, Colorless]);
    // CR 708.8: Break Open restores the face-up characteristics without a new entry.
    assert!(!runner.state().objects[&class].face_down);
    assert_eq!(runner.state().objects[&class].name, CLASS);
    assert_eq!(
        runner.state().objects[&class].face_down_marks_public,
        None,
        "a face-up card has no record"
    );
    assert_eq!(runner.state().objects[&coat].attached_to, None);
    assert_rows(runner.state(), class, &[ClassLevel { level: 1 }]);
    animate(&mut runner, opalescence, class);
    assert_eq!(runner.state().objects[&coat].attached_to, None);
    assert_rows(runner.state(), class, &[ClassLevel { level: 1 }]);
    turn_down(&mut runner, cyber, class);
    assert_eq!(
        runner.state().objects[&class].face_down_marks_public,
        Some(true)
    );
    assert_eq!(runner.state().objects[&coat].attached_to, None);
    assert_rows(runner.state(), class, &[ClassLevel { level: 1 }]);
}

#[test]
fn turning_a_cloaked_class_face_down_does_not_publish_its_level() {
    let mut scenario = scenario();
    let class = card(&mut scenario, P0, CLASS, Zone::Library);
    let coat = card(&mut scenario, P0, "Cryptic Coat", Zone::Hand);
    let cyber = card(&mut scenario, P1, "Cyber Conversion", Zone::Hand);
    let mut runner = scenario.build();
    cloak(&mut runner, coat, class);
    assert_rows(
        runner.state(),
        class,
        &[CantBeBlocked { source_name: None }],
    );
    opponent_cast_through_ward(&mut runner, cyber, class, &[Blue, Blue]);
    // CR 708.2b: turning an already face-down permanent face down does nothing.
    assert_face_down(runner.state(), class, FaceDownCause::Cloak);
    assert_eq!(runner.state().objects[&class].class_level, Some(1));
    assert_eq!(
        runner.state().objects[&coat].attached_to,
        Some(class.into())
    );
    assert_rows(
        runner.state(),
        class,
        &[CantBeBlocked { source_name: None }],
    );
}

#[test]
fn paired_creature_does_not_publish_its_face_down_partners_name() {
    let mut scenario = scenario();
    let bears = card(&mut scenario, P0, BEARS, Zone::Battlefield);
    let wing = card(&mut scenario, P0, "Wingcrafter", Zone::Hand);
    let cyber = card(&mut scenario, P0, "Cyber Conversion", Zone::Hand);
    let mut runner = scenario.build();
    assert_rows(runner.state(), bears, &[]);
    fund(&mut runner, P0, &[Blue]);
    let outcome = runner.cast(wing).commit().accept_optional().resolve();
    outcome.assert_zone(&[wing], Zone::Battlefield);
    assert_eq!(outcome.state().players[0].mana_pool.total(), 0);
    // CR 702.95a: the soulbond ability chooses a partner on resolution, not a target.
    assert!(matches!(outcome.final_waiting_for(),
        WaitingFor::PairChoice { player: P0, source_id, choices }
            if *source_id == wing && choices.as_slice() == [bears]
    ));
    runner
        .act(GameAction::ChoosePair {
            partner: Some(bears),
        })
        .unwrap();
    assert_settled(runner.state(), P0);
    assert_rows(
        runner.state(),
        wing,
        &[Paired {
            partner_name: Some(BEARS.to_owned()),
        }],
    );
    assert_rows(
        runner.state(),
        bears,
        &[Paired {
            partner_name: Some("Wingcrafter".to_owned()),
        }],
    );

    turn_down(&mut runner, cyber, wing);
    // CR 702.95e: both remain creatures on the battlefield under the same controller.
    assert_eq!(runner.state().objects[&bears].paired_with, Some(wing));
    assert_rows(runner.state(), bears, &[Paired { partner_name: None }]);
    assert_rows(
        runner.state(),
        wing,
        &[Paired {
            partner_name: Some(BEARS.to_owned()),
        }],
    );
}

#[test]
fn the_sound_of_drums_publishes_the_aura_controller_as_goader() {
    let mut scenario = scenario();
    let bears = card(&mut scenario, P1, BEARS, Zone::Battlefield);
    let bystander = card(&mut scenario, P1, BEARS, Zone::Battlefield);
    let drums = card(&mut scenario, P0, "The Sound of Drums", Zone::Hand);
    let mut runner = scenario.build();
    assert_rows(runner.state(), bears, &[]);
    fund(&mut runner, P0, &[Red, Colorless, Colorless]);
    let outcome = runner.cast(drums).target_object(bears).resolve();
    outcome.assert_zone(&[drums], Zone::Battlefield);
    assert_settled(outcome.state(), P0);
    assert_eq!(
        outcome.state().objects[&drums].attached_to,
        Some(bears.into())
    );
    // Bug: permanentStatusKeys sees only goaded_by, not the Aura's goad static.
    assert!(outcome.state().objects[&bears].goaded_by.is_empty());
    // CR 701.15b: the goading player is the Aura's controller, not the creature's.
    assert_rows(outcome.state(), bears, &[Goaded { players: vec![P0] }]);
    assert_rows(outcome.state(), bystander, &[]);
}

#[test]
fn incriminating_impetus_publishes_goad_before_suspected() {
    let mut scenario = scenario();
    let bears = card(&mut scenario, P1, BEARS, Zone::Battlefield);
    let impetus = card(&mut scenario, P0, "Incriminating Impetus", Zone::Hand);
    let mut runner = scenario.build();
    assert_rows(runner.state(), bears, &[]);
    fund(&mut runner, P0, &[Red, Colorless, Colorless]);
    let cast = runner.cast(impetus).target_object(bears).commit();
    assert_eq!(cast.state().objects[&impetus].zone, Zone::Stack);
    pass_round(&mut runner);
    assert_eq!(
        runner.state().objects[&impetus].attached_to,
        Some(bears.into())
    );
    assert_eq!(runner.state().players[0].mana_pool.total(), 0);
    assert_trigger(runner.state(), impetus, |effect| {
        matches!(effect, Effect::Suspect { .. })
    });
    // Bug: the old client would show no Goaded pill even though Aura goad already applies.
    assert_rows(runner.state(), bears, &[Goaded { players: vec![P0] }]);
    pass_round(&mut runner);
    assert_settled(runner.state(), P0);
    assert_rows(
        runner.state(),
        bears,
        &[Goaded { players: vec![P0] }, Suspected],
    );
}

#[test]
fn suspected_creature_has_a_status_row() {
    let mut scenario = scenario();
    let bears = card(&mut scenario, P0, BEARS, Zone::Battlefield);
    let meddler = card(&mut scenario, P0, "Clandestine Meddler", Zone::Hand);
    let mut runner = scenario.build();
    assert_rows(runner.state(), bears, &[]);
    fund(&mut runner, P0, &[Black, Colorless, Colorless]);
    let outcome = runner.cast(meddler).target_object(bears).resolve();
    outcome.assert_zone(&[meddler], Zone::Battlefield);
    assert_settled(outcome.state(), P0);
    // CR 701.60b: the designation belongs to the creature that was suspected.
    assert_rows(outcome.state(), bears, &[Suspected]);
    assert_rows(outcome.state(), meddler, &[]);
}

#[test]
fn only_the_chosen_creature_gets_the_ring_bearer_status() {
    let mut scenario = scenario();
    let bears = card(&mut scenario, P0, BEARS, Zone::Battlefield);
    let other = card(&mut scenario, P0, BEARS, Zone::Battlefield);
    let victim = card(&mut scenario, P1, BEARS, Zone::Battlefield);
    let claim = card(&mut scenario, P0, "Claim the Precious", Zone::Hand);
    let mut runner = scenario.build();
    fund(&mut runner, P0, &[Black, Black, Colorless]);
    let outcome = runner.cast(claim).target_object(victim).resolve();
    outcome.assert_zone(&[victim], Zone::Graveyard);
    assert_eq!(outcome.state().players[0].mana_pool.total(), 0);
    assert_rows(outcome.state(), bears, &[]);
    // CR 701.54a: choose a creature you control to become your Ring-bearer.
    assert!(matches!(outcome.final_waiting_for(),
        WaitingFor::ChooseRingBearer { player: P0, candidates }
            if candidates.contains(&bears) && candidates.contains(&other)
    ));
    runner
        .act(GameAction::ChooseRingBearer { target: bears })
        .unwrap();
    assert_settled(runner.state(), P0);
    assert_rows(runner.state(), bears, &[RingBearer]);
    assert_rows(runner.state(), other, &[]);
}

#[test]
fn phased_out_creature_keeps_its_stored_goad_status() {
    let mut scenario = scenario();
    let bears = card(&mut scenario, P1, BEARS, Zone::Battlefield);
    let decorum = card(&mut scenario, P0, "Disrupt Decorum", Zone::Hand);
    let ripple = card(&mut scenario, P0, "Reality Ripple", Zone::Hand);
    let mut runner = scenario.build();
    fund(&mut runner, P0, &[Red, Red, Colorless, Colorless]);
    let outcome = runner.cast(decorum).resolve();
    outcome.assert_zone(&[decorum], Zone::Graveyard);
    assert_settled(outcome.state(), P0);
    assert!(outcome.state().objects[&bears].goaded_by.contains(&P0));
    assert_rows(outcome.state(), bears, &[Goaded { players: vec![P0] }]);

    fund(&mut runner, P0, &[Blue, Colorless]);
    let outcome = runner.cast(ripple).target_object(bears).resolve();
    outcome.assert_zone(&[ripple], Zone::Graveyard);
    assert_settled(outcome.state(), P0);
    // CR 702.26b: the permanent's status changes to phased out.
    assert!(outcome.state().objects[&bears].is_phased_out());
    assert_rows(
        outcome.state(),
        bears,
        &[Goaded { players: vec![P0] }, PhasedOut],
    );
}

#[test]
fn temporary_unblockability_names_its_source_only_while_public() {
    let mut scenario = scenario();
    let bears = card(&mut scenario, P0, BEARS, Zone::Battlefield);
    let tunneler = card(&mut scenario, P0, "Goblin Tunneler", Zone::Battlefield);
    let cyber = card(&mut scenario, P0, "Cyber Conversion", Zone::Hand);
    let mut runner = scenario.build();
    assert_rows(runner.state(), bears, &[]);
    runner.activate(tunneler, 0).target_object(bears).resolve();
    assert_settled(runner.state(), P0);
    assert!(runner.state().objects[&tunneler].tapped);
    assert_rows(
        runner.state(),
        bears,
        &[CantBeBlocked {
            source_name: Some("Goblin Tunneler".to_owned()),
        }],
    );
    turn_down(&mut runner, cyber, tunneler);
    // CR 611.2a: turning the source down does not end its until-end-of-turn effect.
    assert_rows(
        runner.state(),
        bears,
        &[CantBeBlocked { source_name: None }],
    );
}

#[test]
fn printed_unblockability_is_not_a_named_temporary_grant() {
    let mut scenario = scenario();
    let stalker = card(&mut scenario, P0, "Invisible Stalker", Zone::Battlefield);
    let mut runner = scenario.build();
    flush_layers(runner.state_mut());
    // CR 509.1b: this permanent's own blocking restriction needs no source label.
    assert_rows(
        runner.state(),
        stalker,
        &[CantBeBlocked { source_name: None }],
    );
}

/// Shared with the client via `fixtures/adapter-contract`. Set
/// `PHASE_UPDATE_KEYWORD_STATUS_FIXTURE=1` to rewrite the engine's projection.
#[test]
fn opponent_keyword_and_status_views_match_adapter_fixture() {
    let mut scenario = scenario();
    card(&mut scenario, P0, "Mulldrifter", Zone::Battlefield);
    let bears = card(&mut scenario, P1, BEARS, Zone::Battlefield);
    let class = card(&mut scenario, P0, CLASS, Zone::Hand);
    let hidden = card(&mut scenario, P0, "Black Knight", Zone::Library);
    let coat = card(&mut scenario, P0, "Cryptic Coat", Zone::Hand);
    let decorum = card(&mut scenario, P0, "Disrupt Decorum", Zone::Hand);
    let mut runner = scenario.build();

    fund(&mut runner, P0, &[Red]);
    let outcome = runner.cast(class).resolve();
    outcome.assert_zone(&[class], Zone::Battlefield);
    assert_settled(outcome.state(), P0);
    for (level, mana) in [
        (2, &[Red, Colorless][..]),
        (3, &[Red, Colorless, Colorless][..]),
    ] {
        fund(&mut runner, P0, mana);
        runner.activate(class, usize::from(level - 2)).resolve();
        assert_settled(runner.state(), P0);
        assert_eq!(runner.state().objects[&class].class_level, Some(level));
    }
    cloak(&mut runner, coat, hidden);
    fund(&mut runner, P0, &[Red, Red, Colorless, Colorless]);
    let outcome = runner.cast(decorum).resolve();
    outcome.assert_zone(&[decorum], Zone::Graveyard);
    assert_settled(outcome.state(), P0);
    assert!(outcome.state().objects[&bears].goaded_by.contains(&P0));

    let filtered = filter_state_for_viewer(outcome.state(), P1);
    let mut wire = serde_json::to_value(derive_views(&filtered, Some(P1))).unwrap();
    let fields = wire.as_object_mut().unwrap();
    fields.retain(|field, _| {
        matches!(
            field.as_str(),
            "keyword_lists" | "keyword_markers" | "preview_only_keywords" | "battlefield_statuses"
        )
    });

    const PATH: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../fixtures/adapter-contract/keyword_status_views.json"
    );
    const UPDATE_VAR: &str = "PHASE_UPDATE_KEYWORD_STATUS_FIXTURE";
    if std::env::var_os(UPDATE_VAR).as_deref() == Some(std::ffi::OsStr::new("1")) {
        let mut text = serde_json::to_string_pretty(&wire).unwrap();
        text.push('\n');
        std::fs::write(PATH, text).expect("write keyword/status adapter fixture");
    } else {
        let text = std::fs::read_to_string(PATH).expect("read keyword/status adapter fixture");
        let expected: serde_json::Value =
            serde_json::from_str(&text).expect("parse adapter fixture");
        pretty_assertions::assert_eq!(wire, expected, "regenerate with {UPDATE_VAR}=1");
    }
}
