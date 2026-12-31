//! A recording of Octomancer written by the released v0.154.0 engine (replay format 23), read
//! through the production loader.
//!
//! That engine did not know "Gift an Octopus" and cast Octomancer without offering the gift. Now
//! the cast stops at the offer (CR 702.174a, CR 702.174i). `OCTOPUS_GIFT_FORMAT_VERSION` refuses
//! an older recording at that step, also when the recording ends there.
//!
//! How the file was produced is recorded in `tests/fixtures/octomancer_v0_154_v23.provenance`;
//! never regenerate it.

use std::sync::Arc;

use engine::database::{CardDatabase, ComboTable};
use engine::game::engine::apply;
use engine::game::replay::{ReplayError, ReplayPlayer};
use engine::game::scenario::{GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, GameState, WaitingFor};
use engine::types::keywords::{GiftKind, GiftToken};
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::replay::{ReplayLog, OCTOPUS_GIFT_FORMAT_VERSION, REPLAY_FORMAT_VERSION};
use engine::types::zones::Zone;
use engine::types::ObjectId;

use crate::support::shared_card_db;

const CAST: &str = include_str!("../fixtures/octomancer_v0_154_v23_cast.json");

/// The released recording and the step that casts Octomancer, its only cast.
fn released() -> (ReplayLog, u32) {
    let log: ReplayLog = serde_json::from_str(CAST).expect("decode the released recording");
    assert_eq!(log.format_version, Some(23), "the released writer's format");
    let cast = log
        .actions
        .iter()
        .position(|recorded| matches!(recorded.action, GameAction::CastSpell { .. }))
        .expect("the recording casts Octomancer");
    assert_eq!(cast + 3, log.actions.len(), "both players then pass");
    (log, cast as u32)
}

fn play(log: ReplayLog) -> ReplayPlayer {
    let db = Arc::new(
        CardDatabase::from_integration_fixture().expect("load the integration card database"),
    );
    ReplayPlayer::load(log, Some(&db), &ComboTable::default())
        .expect("the production loader accepts the recording")
}

/// The kind of gift the cast is stopped at.
fn offered(state: &GameState) -> Option<GiftKind> {
    match &state.waiting_for {
        WaitingFor::OptionalCostChoice { gift_kind, .. } => gift_kind.clone(),
        _ => None,
    }
}

fn octopuses_of(state: &GameState, player: PlayerId) -> usize {
    state
        .battlefield
        .iter()
        .filter(|id| {
            let object = &state.objects[id];
            object.is_token && object.name == "Octopus" && object.controller == player
        })
        .count()
}

#[test]
fn a_released_cast_without_the_offer_is_refused_at_the_cast() {
    let (log, cast) = released();
    let mut ends_at_cast = log.clone();
    ends_at_cast.actions.truncate(cast as usize + 1);
    for log in [log, ends_at_cast] {
        let last = log.actions.len() as u32;
        let mut player = play(log);
        let before = player.seek(cast).expect("the prefix replays");
        assert!(matches!(before.waiting_for, WaitingFor::Priority { .. }));
        let error = player.seek(cast + 1).expect_err("refused at the cast");
        assert!(
            matches!(
                &error,
                ReplayError::Desync { index, message }
                    if *index == cast
                        && message.contains(&format!("version {OCTOPUS_GIFT_FORMAT_VERSION}"))
                        && message.contains("Gift an Octopus")
            ),
            "{error:?}"
        );
        assert!(player.seek(last).is_err(), "the last frame is refused too");
    }
}

/// The same game recorded by this engine: the answer to the offer is an action, and it replays.
#[test]
fn a_current_recording_replays_the_gift_choice() {
    for (index, octopuses) in [(0, 1), (1, 0)] {
        let (mut log, cast) = released();
        log.format_version = Some(REPLAY_FORMAT_VERSION);
        log.actions.truncate(cast as usize + 1);
        let mut live = play(log.clone())
            .seek(cast + 1)
            .expect("the cast replays")
            .clone();
        assert_eq!(offered(&live), Some(GiftKind::Token(GiftToken::Octopus)));

        let mut act = |live: &mut GameState, actor, action: GameAction| {
            apply(live, actor, action.clone()).expect("a legal action");
            log.push_action(actor, action);
        };
        act(&mut live, P0, GameAction::DecideOptionalCost { index });
        // The spell resolves, and then the entry trigger of a promised gift.
        for _ in 0..=octopuses {
            assert_eq!(live.stack.len(), 1);
            for player in [P0, P1] {
                act(&mut live, player, GameAction::PassPriority);
            }
        }
        assert!(live.stack.is_empty());
        assert_eq!(octopuses_of(&live, P1), octopuses);

        let mut player = play(log);
        let offer = player.seek(cast + 1).expect("the offer replays");
        assert_eq!(offered(offer), Some(GiftKind::Token(GiftToken::Octopus)));
        let end = player.seek(player.len()).expect("the choice replays");
        assert_eq!(octopuses_of(end, P1), octopuses);
        assert_eq!(end.battlefield, live.battlefield);
        assert_eq!(end.waiting_for, live.waiting_for);
        assert!(end.stack.is_empty());
    }
}

/// Released engines already offered the other gifts, so an older recording holds the answer.
#[test]
fn an_older_recording_of_another_gift_still_replays() {
    let db = shared_card_db().expect("the integration card database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let sword = scenario.add_real_card(P0, "Starforged Sword", Zone::Hand, db);
    let mana = vec![ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]); 4];
    scenario.with_mana_pool(P0, mana);
    let board = scenario.build().state().clone();

    let (released, _) = released();
    let mut log = ReplayLog::new(released.header);
    log.format_version = Some(OCTOPUS_GIFT_FORMAT_VERSION - 1);
    log.push_action(
        P0,
        GameAction::CastSpell {
            object_id: sword,
            card_id: board.objects[&sword].card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        },
    );
    log.push_action(P0, GameAction::DecideOptionalCost { index: 1 });
    let mut player = ReplayPlayer::from_test_checkpoint(log, board);
    let offer = player.seek(1).expect("the offer of a Fish replays");
    assert_eq!(offered(offer), Some(GiftKind::Token(GiftToken::TappedFish)));
    let cast = player.seek(2).expect("the declined offer replays");
    assert_eq!(cast.stack.len(), 1);
}
