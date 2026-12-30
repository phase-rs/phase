//! Recordings of Pain's Reward, Illicit Auction and Mages' Contest written by the released
//! v0.153.0 engine (replay format 22), read through the production loader.
//!
//! That engine cast all three without a target, and they did nothing. Now the last two have a
//! target (CR 601.2c), and all three run their auction (CR 608.2d).
//! `LIFE_AUCTION_FORMAT_VERSION` refuses an older recording at the first step where that matters.
//!
//! Tests built on `recorded_from` record their own boards with printed cards.
//!
//! How the files were produced is recorded in `tests/fixtures/life_auction_v0_153_v22.provenance`;
//! never regenerate them.

use std::path::Path;
use std::sync::{Arc, OnceLock};

use engine::database::{CardDatabase, ComboTable};
use engine::game::derived_views::derive_views;
use engine::game::engine::apply;
use engine::game::replay::{reconstruct_initial_state, ReplayError, ReplayPlayer};
use engine::game::scenario::{GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::{AutoPassRequest, CastPaymentMode, GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::replay::{
    ReplayLog, LIFE_AUCTION_FORMAT_VERSION, REPLAY_FORMAT_VERSION, STACK_EXIT_EXILE_FORMAT_VERSION,
    TARGET_LIFE_CHECK_FORMAT_VERSION,
};
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const REWARD: &str = include_str!("../fixtures/life_auction_v0_153_v22_pains_reward.json");
const CONSENT: &str =
    include_str!("../fixtures/life_auction_v0_153_v22_pains_reward_resolve_all.json");
const AUCTION: &str = include_str!("../fixtures/life_auction_v0_153_v22_illicit_auction.json");
const NO_CREATURE: &str =
    include_str!("../fixtures/life_auction_v0_153_v22_illicit_auction_no_creature.json");
const CONTEST: &str = include_str!("../fixtures/life_auction_v0_153_v22_mages_contest.json");

fn db() -> &'static Arc<CardDatabase> {
    static DB: OnceLock<Arc<CardDatabase>> = OnceLock::new();
    DB.get_or_init(|| {
        Arc::new(
            CardDatabase::from_mtgjson(
                &Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("tests/fixtures/life_auctions_atomic.json"),
            )
            .expect("the printed auction cards"),
        )
    })
}

fn released(recording: &str) -> ReplayLog {
    let log: ReplayLog = serde_json::from_str(recording).unwrap();
    assert_eq!(log.format_version, Some(22));
    log
}

fn play(log: ReplayLog) -> ReplayPlayer {
    ReplayPlayer::load(log, Some(db()), &ComboTable::default()).expect("load the recording")
}

fn refused(player: &mut ReplayPlayer, step: u32, version: u32, reason: &str) {
    player.seek(step).expect("the prefix replays");
    for frame in [step + 1, player.len()] {
        let error = player.seek(frame).expect_err("the changed step is refused");
        assert!(
            matches!(&error, ReplayError::Desync { index, message }
            if *index == step && message.contains(&format!("version {version}")) && message.contains(reason)),
            "{error:?}"
        );
    }
}

fn current_after_refusal(mut log: ReplayLog, step: u32, reason: &str) -> ReplayPlayer {
    for version in [22, STACK_EXIT_EXILE_FORMAT_VERSION] {
        log.format_version = Some(version);
        refused(
            &mut play(log.clone()),
            step,
            LIFE_AUCTION_FORMAT_VERSION,
            reason,
        );
    }
    log.format_version = Some(REPLAY_FORMAT_VERSION);
    play(log)
}

fn reward_resolution(log: ReplayLog) {
    let step = log.actions.last().unwrap().seq;
    let mut current = current_after_refusal(log, step, "life auction");
    // CR 608.2d: the opening bid is chosen during resolution.
    assert!(matches!(
        current.seek(step + 1).unwrap().waiting_for,
        WaitingFor::AuctionBid {
            player: P0,
            high: None,
            ..
        }
    ));
}

#[test]
fn pains_reward_is_refused_on_the_last_pass() {
    let log = released(REWARD);
    let last = log.actions.last().unwrap();
    assert_eq!(last.actor, P1);
    assert_eq!(last.action, GameAction::PassPriority);
    reward_resolution(log);
}

#[test]
fn pains_reward_is_refused_on_resolve_all_consent() {
    let log = released(CONSENT);
    assert!(log.resolve_all_boundaries.is_empty());
    assert!(matches!(
        log.actions.last().unwrap().action,
        GameAction::RespondResolveAllConsent { .. }
    ));
    reward_resolution(log);
}

fn last_cast(log: &ReplayLog) -> u32 {
    log.actions
        .iter()
        .rfind(|a| matches!(a.action, GameAction::CastSpell { .. }))
        .unwrap()
        .seq
}

fn changed_cast(recording: &str) -> (ReplayPlayer, u32) {
    let log = released(recording);
    let cast = last_cast(&log);
    (current_after_refusal(log, cast, "needed no target"), cast)
}

// CR 601.2c: even the only legal target is chosen at cast time.
fn targeted_bears(recording: &str, zone: Zone) {
    let (mut current, cast) = changed_cast(recording);
    let state = current.seek(cast + 1).expect("the current cast succeeds");
    let ability = state.stack.back().unwrap().ability().unwrap();
    let [TargetRef::Object(target)] = ability.targets.as_slice() else {
        panic!("expected a single target: {:?}", ability.targets);
    };
    assert_eq!(state.objects[target].name, "Grizzly Bears");
    assert_eq!(state.objects[target].zone, zone);
}

#[test]
fn illicit_auction_is_refused_at_the_cast_with_one_creature() {
    targeted_bears(AUCTION, Zone::Battlefield);
}

#[test]
fn illicit_auction_is_refused_at_the_cast_without_a_creature() {
    let (mut current, cast) = changed_cast(NO_CREATURE);
    assert_no_legal_target(&mut current, cast);
}

fn assert_no_legal_target(current: &mut ReplayPlayer, cast: u32) {
    let error = current.seek(cast + 1).expect_err("no legal target");
    assert!(
        matches!(&error, ReplayError::Desync { index, message }
        if *index == cast && message.to_lowercase().contains("no legal target")),
        "{error:?}"
    );
}

#[test]
fn an_unrelated_cast_error_keeps_its_message() {
    let mut log = released(NO_CREATURE);
    let step = last_cast(&log);
    let cast = &mut log.actions[step as usize];
    cast.actor = P1;
    let action = cast.action.clone();
    let mut older = play(log);
    let mut board = older.seek(step).unwrap().clone();
    let expected = apply(&mut board, P1, action).expect_err("P1 cannot cast P0's card");
    let error = older
        .seek(step + 1)
        .expect_err("both runs reject the actor");
    assert!(
        matches!(&error, ReplayError::Desync { index, message }
        if *index == step && *message == expected.to_string()),
        "{error:?}"
    );
}

#[test]
fn mages_contest_is_refused_at_the_cast_in_response() {
    targeted_bears(CONTEST, Zone::Stack);
}

#[test]
fn current_bids_round_trip_through_json() {
    let released = released(REWARD);
    let mut log = ReplayLog::new(released.header);
    assert!(log
        .format_version
        .is_some_and(|version| version >= LIFE_AUCTION_FORMAT_VERSION));
    let mut live =
        reconstruct_initial_state(&log.header, Some(db()), &ComboTable::default()).unwrap();
    let mut submit = |state: &mut GameState, actor, action: GameAction| {
        let result = apply(state, actor, action.clone()).unwrap();
        log.push_action_with_events(actor, action, &result.events);
    };
    for action in released.actions {
        submit(&mut live, action.actor, action.action);
    }
    let hand = live.players[1].hand.len();
    let life = live.players[1].life;
    for (actor, amount) in [(P0, Some(2)), (P1, Some(5)), (P0, None)] {
        assert!(
            matches!(live.waiting_for, WaitingFor::AuctionBid { player, .. } if player == actor)
        );
        submit(&mut live, actor, GameAction::SubmitBid { amount });
    }
    // CR 608.2c: the high bidder loses the bid and draws four cards.
    assert_eq!(live.players[1].life, life - 5);
    assert_eq!(live.players[1].hand.len(), hand + 4);
    assert!(live.stack.is_empty());
    assert!(matches!(
        live.waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    let json = serde_json::to_vec(&log).unwrap();
    let mut player = play(serde_json::from_slice(&json).unwrap());
    let replayed = player.seek(player.len()).unwrap();
    assert_eq!(
        serde_json::to_value(replayed).unwrap(),
        serde_json::to_value(&live).unwrap()
    );
}

fn recorded_from(
    board: &GameState,
    actions: &[(PlayerId, GameAction)],
    version: u32,
) -> ReplayPlayer {
    let mut log = ReplayLog::new(released(REWARD).header);
    log.format_version = Some(version);
    for (actor, action) in actions {
        log.push_action(*actor, action.clone());
    }
    ReplayPlayer::from_test_checkpoint(log, board.clone())
}

fn cast(board: &GameState, object_id: ObjectId) -> GameAction {
    GameAction::CastSpell {
        object_id,
        card_id: board.objects[&object_id].card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Auto,
    }
}

#[test]
fn contest_on_ones_own_spell_is_refused_even_without_a_bid_prompt() {
    let cards = shared_card_db().unwrap();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for land in ["Plains", "Plains", "Mountain", "Mountain", "Mountain"] {
        scenario.add_real_card(P0, land, Zone::Battlefield, cards);
    }
    let spell = scenario.add_real_card(P0, "Revitalize", Zone::Hand, cards);
    let contest = scenario.add_real_card(P0, "Mages' Contest", Zone::Hand, db());
    let mut runner = scenario.build();
    runner.cast(spell).commit();
    let board = runner.state();
    let actions = [
        (P0, cast(board, contest)),
        (P0, GameAction::PassPriority),
        (P1, GameAction::PassPriority),
    ];
    let mut current = recorded_from(board, &actions, REPLAY_FORMAT_VERSION);
    let after = current.seek(3).unwrap();
    // CR 608.2c + CR 701.6a: the sole bidder wins and counters their own spell.
    assert!(after.stack.is_empty());
    assert!(matches!(
        after.waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert_eq!(after.players[0].life, 19);
    assert_eq!(after.objects[&spell].zone, Zone::Graveyard);
    let mut older = recorded_from(board, &actions, STACK_EXIT_EXILE_FORMAT_VERSION);
    refused(
        &mut older,
        0,
        LIFE_AUCTION_FORMAT_VERSION,
        "needed no target",
    );
}

#[test]
fn auto_pass_refuses_only_a_changed_response_window() {
    let cards = shared_card_db().unwrap();
    for zone in [Zone::Hand, Zone::Library] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        for _ in 0..3 {
            scenario.add_real_card(P1, "Mountain", Zone::Battlefield, cards);
        }
        scenario.add_real_card(P1, "Mages' Contest", zone, db());
        scenario.add_real_card(P1, "Hidetsugu's Second Rite", Zone::Library, cards);
        let source = scenario.add_real_card(P0, "Prodigal Pyromancer", Zone::Battlefield, cards);
        let mut runner = scenario.build();
        runner
            .act(GameAction::ActivateAbility {
                source_id: source,
                ability_index: 0,
                payment_mode: CastPaymentMode::Auto,
            })
            .unwrap();
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Player(P1)),
            })
            .unwrap();
        let board = runner.state();
        assert_eq!(board.stack.len(), 1);
        let actions = [(
            P0,
            GameAction::SetAutoPass {
                mode: AutoPassRequest::UntilStackEmpty,
            },
        )];
        let mut current = recorded_from(board, &actions, REPLAY_FORMAT_VERSION);
        let after = current.seek(1).unwrap();
        assert!(after.stack.is_empty());
        // CR 117.4: with no spell to answer, both players pass and the ability resolves.
        assert_eq!(after.players[1].life, 19);
        for version in [
            TARGET_LIFE_CHECK_FORMAT_VERSION - 1,
            STACK_EXIT_EXILE_FORMAT_VERSION,
        ] {
            let mut older = recorded_from(board, &actions, version);
            if zone == Zone::Hand {
                refused(
                    &mut older,
                    0,
                    LIFE_AUCTION_FORMAT_VERSION,
                    "needed no target",
                );
            } else {
                assert_eq!(older.seek(1).unwrap().players[1].life, 19);
            }
        }
    }
}

#[test]
fn mixed_games_report_the_version_of_the_spell_cast() {
    let cards = shared_card_db().unwrap();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for _ in 0..4 {
        scenario.add_real_card(P0, "Mountain", Zone::Battlefield, cards);
    }
    let contest = scenario.add_real_card(P0, "Mages' Contest", Zone::Hand, db());
    let rite = scenario.add_real_card(P0, "Hidetsugu's Second Rite", Zone::Hand, cards);
    let runner = scenario.build();
    let board = runner.state();
    let actions = [(P0, cast(board, rite))];
    let mut old = recorded_from(board, &actions, TARGET_LIFE_CHECK_FORMAT_VERSION - 1);
    refused(
        &mut old,
        0,
        TARGET_LIFE_CHECK_FORMAT_VERSION,
        "needed no target",
    );
    let mut newer = recorded_from(board, &actions, TARGET_LIFE_CHECK_FORMAT_VERSION);
    assert!(matches!(
        newer.seek(1).unwrap().waiting_for,
        WaitingFor::TargetSelection { player: P0, .. }
    ));

    let actions = [(P0, cast(board, contest))];
    assert!(board.stack.is_empty());
    let mut current = recorded_from(board, &actions, REPLAY_FORMAT_VERSION);
    assert_no_legal_target(&mut current, 0);
    for version in [
        TARGET_LIFE_CHECK_FORMAT_VERSION - 1,
        TARGET_LIFE_CHECK_FORMAT_VERSION,
    ] {
        let mut older = recorded_from(board, &actions, version);
        refused(
            &mut older,
            0,
            LIFE_AUCTION_FORMAT_VERSION,
            "needed no target",
        );
    }
}

#[test]
fn manual_payment_reports_second_rites_version_with_contest_in_the_library() {
    let cards = shared_card_db().unwrap();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for _ in 0..4 {
        scenario.add_real_card(P0, "Mountain", Zone::Battlefield, cards);
    }
    scenario.add_real_card(P1, "Aegis of the Gods", Zone::Battlefield, cards);
    scenario.add_real_card(P0, "Mages' Contest", Zone::Library, db());
    let rite = scenario.add_real_card(P0, "Hidetsugu's Second Rite", Zone::Hand, cards);
    let runner = scenario.build();
    let board = runner.state();
    let actions = [(
        P0,
        GameAction::CastSpell {
            object_id: rite,
            card_id: board.objects[&rite].card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Manual,
        },
    )];
    // CR 601.2c + CR 601.2h: the only legal target is visible before payment.
    let mut current = recorded_from(board, &actions, REPLAY_FORMAT_VERSION);
    let after = current.seek(1).unwrap();
    assert!(matches!(
        after.waiting_for,
        WaitingFor::ManaPayment { player: P0, .. }
    ));
    let stack = derive_views(after, Some(P0)).stack_entry_details;
    let shown: Vec<_> = stack
        .values()
        .flat_map(|entry| &entry.targets)
        .map(|shown| &shown.target)
        .collect();
    assert_eq!(shown, [&TargetRef::Player(P0)]);
    let mut older = recorded_from(board, &actions, TARGET_LIFE_CHECK_FORMAT_VERSION - 1);
    refused(
        &mut older,
        0,
        TARGET_LIFE_CHECK_FORMAT_VERSION,
        "needed no target",
    );
}

#[test]
fn auto_pass_after_bouncing_a_manifested_contest_refuses_only_a_changed_stop() {
    let cards = shared_card_db().unwrap();
    for mountains in [2, 3] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        for _ in 0..mountains {
            scenario.add_real_card(P0, "Mountain", Zone::Battlefield, cards);
        }
        for _ in 0..2 {
            scenario.add_real_card(P0, "Island", Zone::Battlefield, cards);
        }
        let [first, second] = [(); 2]
            .map(|()| scenario.add_real_card(P0, "Scroll of Fate", Zone::Battlefield, cards));
        let contest = scenario.add_real_card(P0, "Mages' Contest", Zone::Hand, db());
        let bounce = scenario.add_real_card(P0, "Boomerang", Zone::Hand, cards);
        let land = scenario.add_real_card(P0, "Island", Zone::Hand, cards);
        let mut runner = scenario.build();
        runner.activate(first, 0).resolve();
        assert!(
            matches!(&runner.state().waiting_for, WaitingFor::ChooseFromZoneChoice { player: P0, cards, .. } if cards.contains(&contest))
        );
        runner
            .act(GameAction::SelectCards {
                cards: vec![contest],
            })
            .unwrap();
        runner
            .act(GameAction::ActivateAbility {
                source_id: second,
                ability_index: 0,
                payment_mode: CastPaymentMode::Auto,
            })
            .unwrap();
        runner.cast(bounce).target_object(contest).commit();
        let board = runner.state();
        assert_eq!(board.stack.len(), 2);
        assert!(board.objects[&contest].face_down);
        let actions = [
            (P0, GameAction::PassPriority),
            (
                P1,
                GameAction::SetAutoPass {
                    mode: AutoPassRequest::UntilStackEmpty,
                },
            ),
            (P0, GameAction::PassPriority),
        ];
        // CR 117.3b: after Boomerang resolves P0 gets priority, but the remaining
        // Scroll ability is not a spell Contest can target.
        let mut current = recorded_from(board, &actions[..2], REPLAY_FORMAT_VERSION);
        let after = current.seek(2).unwrap();
        assert_eq!(after.objects[&contest].zone, Zone::Hand);
        assert!(
            matches!(&after.waiting_for, WaitingFor::ChooseFromZoneChoice { player: P0, cards, .. } if cards.contains(&contest) && cards.contains(&land))
        );
        if mountains == 3 {
            let mut older = recorded_from(board, &actions, STACK_EXIT_EXILE_FORMAT_VERSION);
            refused(
                &mut older,
                1,
                LIFE_AUCTION_FORMAT_VERSION,
                "needed no target",
            );
        } else {
            let mut older = recorded_from(board, &actions[..2], STACK_EXIT_EXILE_FORMAT_VERSION);
            assert_eq!(older.seek(2).unwrap().waiting_for, after.waiting_for);
        }
    }
}
