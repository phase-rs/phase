//! Issue #11473: Loop shortcut not offered for two Scute Swarms when their landfall triggers are
//! ordered differently from the prompt's listing.

use engine::database::card_db::CardDatabase;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::events::GameEvent;
use engine::types::game_state::{LoopDetectionMode, PendingTriggerSummary};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::{
    accept_shortcut, named_on_battlefield, offered_shortcut_count, run_loop_repetition,
    shared_card_db, LoopPromptAnswers,
};

struct TwoScuteBoard {
    runner: GameRunner,
    gardener: ObjectId,
    chancery: ObjectId,
}

fn two_scute_board(db: &CardDatabase) -> TwoScuteBoard {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Scute Swarm", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Scute Swarm", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Retreat to Coralhelm", Zone::Battlefield, db);
    let gardener = scenario.add_real_card(P0, "Budoka Gardener", Zone::Battlefield, db);
    for _ in 0..6 {
        scenario.add_real_card(P0, "Forest", Zone::Battlefield, db);
    }
    let chancery = scenario.add_real_card(P0, "Azorius Chancery", Zone::Hand, db);
    for _ in 0..300 {
        scenario.add_real_card(P1, "Forest", Zone::Library, db);
    }
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    TwoScuteBoard {
        runner,
        gardener,
        chancery,
    }
}

/// CR 405.5 + CR 603.3b + CR 733.2a + CR 733.2c: every repetition accepted by the shortcut has an
/// observed `ShortcutRepetition` boundary (taking 2 repetitions avoids middle-repetition elision)
/// and resolves the two original Scute Swarms in the reverse of their submitted stack order.
fn assert_original_scute_resolution_order_preserved(
    events: &[GameEvent],
    gardener: ObjectId,
    expected_resolution_order: &[ObjectId; 2],
) {
    let marker_positions: Vec<(usize, u32)> = events
        .iter()
        .enumerate()
        .filter_map(|(index, event)| match event {
            GameEvent::ShortcutRepetition {
                controller,
                repetition,
                ..
            } => {
                assert_eq!(
                    *controller, P0,
                    "unexpected shortcut controller for repetition {repetition}"
                );
                Some((index, *repetition))
            }
            _ => None,
        })
        .collect();
    let repetition_numbers: Vec<u32> = marker_positions.iter().map(|(_, rep)| *rep).collect();
    assert_eq!(
        repetition_numbers,
        vec![1, 2],
        "every accepted repetition must have an observed ShortcutRepetition boundary"
    );

    for (i, &(start, repetition_num)) in marker_positions.iter().enumerate() {
        let end = marker_positions
            .get(i + 1)
            .map_or(events.len(), |&(next_start, _)| next_start);
        let slice = &events[start + 1..end];
        assert!(
            slice.iter().any(|event| matches!(
                event,
                GameEvent::EffectResolved { source_id, .. } if *source_id == gardener
            )),
            "repetition {repetition_num} did not observe Budoka Gardener resolving"
        );
        let scute_ids: Vec<ObjectId> = slice
            .iter()
            .filter_map(|event| match event {
                GameEvent::EffectResolved { source_id, .. }
                    if *source_id == expected_resolution_order[0]
                        || *source_id == expected_resolution_order[1] =>
                {
                    Some(*source_id)
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            scute_ids,
            expected_resolution_order.to_vec(),
            "original Scute Swarms resolved out of submitted order in repetition {repetition_num}: {slice:?}"
        );
    }
}

/// Control case (CR 603.3b + CR 733.2a + CR 733.2c): keeping the trigger-ordering prompt's listing
/// offers the loop shortcut and preserves the original two Scute Swarms' resolution order in every
/// accepted repetition.
#[test]
fn two_scute_swarms_prompt_order_offers_shortcut() {
    let db =
        shared_card_db().expect("card database must be available for the Scute Swarm regression");
    let mut board = two_scute_board(db);
    let mut submitted = None::<[ObjectId; 2]>;
    let mut answers = LoopPromptAnswers {
        untap: Some(board.gardener),
        bounce: Some(board.chancery),
        order: |triggers: &[PendingTriggerSummary]| {
            let scute_ids: Vec<ObjectId> = triggers
                .iter()
                .filter(|t| t.source_name == "Scute Swarm")
                .map(|t| t.source_id)
                .collect();
            assert_eq!(
                scute_ids.len(),
                2,
                "expected 2 Scute Swarms in triggers: {triggers:?}"
            );
            assert_ne!(
                scute_ids[0], scute_ids[1],
                "the two Scute Swarms must be distinct permanents"
            );
            assert!(
                submitted.replace([scute_ids[0], scute_ids[1]]).is_none(),
                "expected a single trigger-ordering prompt in one repetition"
            );
            (0..triggers.len()).collect()
        },
    };
    let offered = run_loop_repetition(&mut board.runner, board.gardener, 0, &mut answers);
    assert!(offered, "loop shortcut should be offered for prompt order");
    let submitted_scutes = submitted.expect("should have captured Scute trigger order");
    let expected_resolution_order = [submitted_scutes[1], submitted_scutes[0]];
    let (before_scutes, n) = (
        named_on_battlefield(board.runner.state(), "Scute Swarm"),
        offered_shortcut_count(board.runner.state()),
    );
    assert!(
        n >= 2,
        "the offer must allow two observable repetitions, got {n}"
    );
    let events = accept_shortcut(&mut board.runner, 2);
    let after_scutes = named_on_battlefield(board.runner.state(), "Scute Swarm");
    assert_eq!(after_scutes, before_scutes * 2usize.pow(2));
    assert_original_scute_resolution_order_preserved(
        &events,
        board.gardener,
        &expected_resolution_order,
    );
}

/// Issue #11473 regression (CR 603.3b + CR 733.2a + CR 733.2c): swapping only the two Scute Swarm
/// triggers relative to the prompt's listing still offers the loop shortcut and preserves the
/// swapped resolution order of the original two Scutes in every accepted repetition.
#[test]
fn two_scute_swarms_swapped_scutes_offers_shortcut() {
    let db =
        shared_card_db().expect("card database must be available for the Scute Swarm regression");
    let mut board = two_scute_board(db);
    let mut submitted = None::<[ObjectId; 2]>;
    let mut answers = LoopPromptAnswers {
        untap: Some(board.gardener),
        bounce: Some(board.chancery),
        order: |triggers: &[PendingTriggerSummary]| {
            let scute_indices: Vec<usize> = triggers
                .iter()
                .enumerate()
                .filter(|(_, t)| t.source_name == "Scute Swarm")
                .map(|(i, _)| i)
                .collect();
            assert_eq!(
                scute_indices.len(),
                2,
                "expected 2 Scute Swarms in triggers: {triggers:?}"
            );
            let prompt_scutes = [
                triggers[scute_indices[0]].source_id,
                triggers[scute_indices[1]].source_id,
            ];
            assert_ne!(
                prompt_scutes[0], prompt_scutes[1],
                "the two Scute Swarms must be distinct permanents"
            );
            let mut order: Vec<usize> = (0..triggers.len()).collect();
            order.swap(scute_indices[0], scute_indices[1]);
            let scute_ids: Vec<ObjectId> = order
                .iter()
                .filter_map(|&i| {
                    let t = &triggers[i];
                    (t.source_name == "Scute Swarm").then_some(t.source_id)
                })
                .collect();
            assert_eq!(scute_ids, [prompt_scutes[1], prompt_scutes[0]]);
            assert!(
                submitted.replace([scute_ids[0], scute_ids[1]]).is_none(),
                "expected a single trigger-ordering prompt in one repetition"
            );
            order
        },
    };
    let offered = run_loop_repetition(&mut board.runner, board.gardener, 0, &mut answers);
    assert!(
        offered,
        "loop shortcut should be offered for swapped Scute Swarms"
    );
    let submitted_scutes = submitted.expect("should have captured Scute trigger order");
    let expected_resolution_order = [submitted_scutes[1], submitted_scutes[0]];
    let (before_scutes, n) = (
        named_on_battlefield(board.runner.state(), "Scute Swarm"),
        offered_shortcut_count(board.runner.state()),
    );
    assert!(
        n >= 2,
        "the offer must allow two observable repetitions, got {n}"
    );
    let events = accept_shortcut(&mut board.runner, 2);
    let after_scutes = named_on_battlefield(board.runner.state(), "Scute Swarm");
    assert_eq!(after_scutes, before_scutes * 2usize.pow(2));
    assert_original_scute_resolution_order_preserved(
        &events,
        board.gardener,
        &expected_resolution_order,
    );
}
