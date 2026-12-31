//! A recording of Octomancer written by the released v0.154.0 engine (replay format 23), read
//! through the production loader.
//!
//! That engine did not know "Gift an Octopus" and cast Octomancer without offering the gift. Now
//! the cast stops at the offer (CR 702.174a, CR 702.174i). `OCTOPUS_GIFT_FORMAT_VERSION` refuses
//! an older recording at that step, also when the recording ends there.
//!
//! The tests that start from `recorded_from` record their own boards with printed cards. What they
//! say about earlier formats comes from reading the v0.154.0 source.
//!
//! How the file was produced is recorded in `tests/fixtures/octomancer_v0_154_v23.provenance`;
//! never regenerate it.

use std::sync::Arc;

use engine::database::{CardDatabase, ComboTable};
use engine::game::engine::apply;
use engine::game::engine_resolve_batch::resolve_all_ready_prefix;
use engine::game::replay::{ReplayError, ReplayPlayer};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::{GameAction, ResolveAllConsentDecision, ResolveAllScope};
use engine::types::game_state::{
    AutoPassMode, AutoPassRequest, CastPaymentMode, FirstPass, GameState, PriorityPassingMode,
    TurnBoundary, WaitingFor,
};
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
            object.is_token && object.name == "Octopus Token" && object.controller == player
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

/// `board` with `actions` recorded in the last format without the Octopus, and in this one.
fn recorded_from(board: &GameState, actions: &[(PlayerId, GameAction)]) -> [ReplayPlayer; 2] {
    let (released, _) = released();
    [OCTOPUS_GIFT_FORMAT_VERSION - 1, REPLAY_FORMAT_VERSION].map(|version| {
        let mut log = ReplayLog::new(released.header.clone());
        log.format_version = Some(version);
        for (actor, action) in actions {
            log.push_action(*actor, action.clone());
        }
        ReplayPlayer::from_test_checkpoint(log, board.clone())
    })
}

fn cast_of(state: &GameState, spell: ObjectId) -> GameAction {
    GameAction::CastSpell {
        object_id: spell,
        card_id: state.objects[&spell].card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Auto,
    }
}

fn pool(mana: &[ManaType]) -> Vec<ManaUnit> {
    mana.iter()
        .map(|&mana_type| ManaUnit::new(mana_type, ObjectId(0), false, vec![]))
        .collect()
}

/// Released engines already offered the other gifts, so an older recording holds the answer.
#[test]
fn an_older_recording_of_another_gift_still_replays() {
    let db = shared_card_db().expect("the integration card database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let sword = scenario.add_real_card(P0, "Starforged Sword", Zone::Hand, db);
    scenario.with_mana_pool(P0, pool(&[ManaType::Colorless; 4]));
    let board = scenario.build().state().clone();
    let actions = [
        (P0, cast_of(&board, sword)),
        (P0, GameAction::DecideOptionalCost { index: 1 }),
    ];
    for mut recording in recorded_from(&board, &actions) {
        let offer = recording.seek(1).expect("the offer of a Fish replays");
        assert_eq!(offered(offer), Some(GiftKind::Token(GiftToken::TappedFish)));
        let cast = recording.seek(2).expect("the declined offer replays");
        assert_eq!(cast.stack.len(), 1);
    }
}

/// P0 holds Scrapshooter after a Mystic Reflection has resolved for each of `donors`: "The next
/// time one or more creatures or planeswalkers enter this turn, they enter as copies of the
/// chosen creature."
fn reflected_board(donors: &[&str]) -> (GameRunner, ObjectId) {
    let db = shared_card_db().expect("the integration card database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1] {
        scenario.with_library_top(player, &["Card A", "Card B"]);
    }
    let shooter = scenario.add_real_card(P0, "Scrapshooter", Zone::Hand, db);
    let reflections: Vec<_> = donors
        .iter()
        .map(|donor| {
            (
                scenario.add_real_card(P0, "Mystic Reflection", Zone::Hand, db),
                scenario.add_real_card(P0, donor, Zone::Battlefield, db),
            )
        })
        .collect();
    scenario.with_mana_pool(
        P0,
        pool(&[[ManaType::Blue; 12], [ManaType::Green; 12]].concat()),
    );
    let mut runner = scenario.build();
    for (reflection, donor) in reflections {
        runner.cast(reflection).target_object(donor).resolve();
    }
    assert!(runner.state().stack.is_empty());
    (runner, shooter)
}

fn assert_copy_refused<T>(result: Result<T, ReplayError>, at: u32) {
    match result {
        Err(ReplayError::Desync { index, message }) => {
            assert_eq!(index, at);
            assert!(message.contains("entered as a copy"), "{message}");
        }
        Err(error) => panic!("expected the copy refusal, got {error:?}"),
        Ok(_) => panic!("expected the copy refusal, but it replayed"),
    }
}

/// Replays `actions`, whose last step has the copy enter. The older recording is refused there.
fn assert_older_copy_refused(
    board: &GameState,
    actions: &[(PlayerId, GameAction)],
    shooter: ObjectId,
) -> GameState {
    let last = actions.len() as u32;
    let [mut older, mut current] = recorded_from(board, actions);
    let entered = current.seek(last).expect("a current recording replays");
    assert_eq!(entered.objects[&shooter].zone, Zone::Battlefield);
    assert!(entered.stack.is_empty(), "no gift trigger");
    older.seek(last - 1).expect("the prefix replays");
    assert_copy_refused(older.seek(last), last - 1);
    entered.clone()
}

/// A declined gift leaves nothing to drop, so that recording replays.
#[test]
fn a_promised_spell_that_entered_as_a_copy_is_refused() {
    for donor in ["Scrapshooter", "Octomancer", "Grizzly Bears"] {
        let (runner, shooter) = reflected_board(&[donor]);
        let board = runner.state();
        let actions = |index| {
            [
                (P0, cast_of(board, shooter)),
                (P0, GameAction::DecideOptionalCost { index }),
                (P0, GameAction::PassPriority),
                (P1, GameAction::PassPriority),
            ]
        };
        let entered = assert_older_copy_refused(board, &actions(0), shooter);
        assert_eq!(entered.objects[&shooter].name, donor);

        for mut declined in recorded_from(board, &actions(1)) {
            let entered = declined.seek(4).expect("a declined gift replays");
            assert_eq!(entered.objects[&shooter].name, donor);
        }
    }
}

/// CR 616.1f: the entry waits for the order of two copies, so the spell has left the stack before
/// the step in which it enters.
#[test]
fn a_copied_gift_is_refused_after_the_entry_paused() {
    let (runner, shooter) = reflected_board(&["Scrapshooter", "Scrapshooter"]);
    let actions = [
        (P0, cast_of(runner.state(), shooter)),
        (P0, GameAction::DecideOptionalCost { index: 0 }),
        (P0, GameAction::PassPriority),
        (P1, GameAction::PassPriority),
        (P0, GameAction::ChooseReplacement { index: 0 }),
    ];
    assert_older_copy_refused(runner.state(), &actions, shooter);
}

/// Both players pass automatically, so the promise and the entry are one step.
#[test]
fn a_copied_gift_is_refused_when_the_promise_also_resolves() {
    let (runner, shooter) = reflected_board(&["Scrapshooter"]);
    let board = runner.state();
    let pick = |player| {
        GameAction::pick_priority_passing_mode(board, player, PriorityPassingMode::AutoPass)
    };
    let actions = [
        (P0, pick(P0)),
        (P1, pick(P1)),
        (P0, cast_of(board, shooter)),
        (P0, GameAction::DecideOptionalCost { index: 0 }),
    ];
    assert_older_copy_refused(board, &actions, shooter);
}

/// The step also passes the turn, which empties the journal.
#[test]
fn a_copied_gift_is_refused_when_the_step_starts_a_turn() {
    let (runner, shooter) = reflected_board(&["Scrapshooter"]);
    let board = runner.state();
    let pick = GameAction::pick_priority_passing_mode(board, P1, PriorityPassingMode::AutoPass);
    let pass_the_turn = GameAction::SetAutoPass {
        mode: AutoPassRequest::UntilTurnBoundary {
            until: TurnBoundary::EndOfCurrentTurn,
            first_pass: FirstPass::Unconditional,
        },
    };
    let actions = [
        (P1, pick),
        (P0, cast_of(board, shooter)),
        (P0, GameAction::DecideOptionalCost { index: 0 }),
        (P0, pass_the_turn),
    ];
    let entered = assert_older_copy_refused(board, &actions, shooter);
    assert_ne!(entered.turn_number, board.turn_number, "the turn passed");
}

/// Kitnap returns to hand with its promise countered by Remand, then is cast without the gift. No
/// copy is involved, so the older recording replays.
#[test]
fn a_gift_declined_on_the_second_cast_still_replays() {
    let db = shared_card_db().expect("the integration card database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1] {
        scenario.with_library_top(player, &["Card A", "Card B"]);
    }
    let kitnap = scenario.add_real_card(P0, "Kitnap", Zone::Hand, db);
    let remand = scenario.add_real_card(P1, "Remand", Zone::Hand, db);
    scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    scenario.with_mana_pool(P0, pool(&[ManaType::Blue; 8]));
    scenario.with_mana_pool(P1, pool(&[ManaType::Blue; 2]));
    let board = scenario.build().state().clone();
    let actions = [
        (P0, cast_of(&board, kitnap)),
        (P0, GameAction::DecideOptionalCost { index: 0 }),
        (P0, GameAction::PassPriority),
        (P1, cast_of(&board, remand)),
        (P1, GameAction::PassPriority),
        (P0, GameAction::PassPriority),
        (P0, cast_of(&board, kitnap)),
        (P0, GameAction::DecideOptionalCost { index: 1 }),
        (P0, GameAction::PassPriority),
        (P1, GameAction::PassPriority),
    ];
    for mut recording in recorded_from(&board, &actions) {
        let promised = recording.seek(2).expect("the promise replays");
        assert_eq!(promised.objects[&kitnap].gift_recipient, Some(P1));
        let countered = recording.seek(6).expect("Remand replays");
        assert_eq!(countered.objects[&kitnap].zone, Zone::Hand);
        // Reach guard: the second cast still holds the first one's recipient.
        let declined = recording.seek(8).expect("the second cast replays");
        assert_eq!(declined.stack.len(), 1);
        assert_eq!(declined.objects[&kitnap].gift_recipient, Some(P1));
        let entered = recording.seek(10).expect("the entry replays");
        assert_eq!(entered.objects[&kitnap].zone, Zone::Battlefield);
        assert_eq!(entered.objects[&kitnap].gift_recipient, None);
    }
}

/// The stack of `runner` resolved by one recorded Resolve All boundary, in the last format without
/// the Octopus and in this one.
fn resolved_all(mut runner: GameRunner) -> [Result<GameState, ReplayError>; 2] {
    for player in [P0, P1] {
        runner.state_mut().auto_pass.insert(
            player,
            AutoPassMode::UntilTurnBoundary {
                until: TurnBoundary::EndOfCurrentTurn,
            },
        );
    }
    runner
        .act(GameAction::BeginResolveAll {
            max_resolutions: 0,
            scope: ResolveAllScope::Shared,
        })
        .expect("begin Resolve All");
    let WaitingFor::ResolveAllConsent { epoch, .. } = runner.state().waiting_for else {
        panic!("expected consent, got {:?}", runner.state().waiting_for);
    };
    // Construct the Ready latch that recorded boundaries start from.
    runner
        .state_mut()
        .resolve_all_consent_run
        .as_mut()
        .expect("a consent run")
        .auto_pass_baseline = None;
    runner.state_mut().auto_pass.remove(&P0);
    let board = runner.state().clone();
    let grant = GameAction::RespondResolveAllConsent {
        epoch,
        decision: ResolveAllConsentDecision::Grant,
    };
    let mut live = board.clone();
    apply(&mut live, P1, grant.clone()).expect("grant Resolve All");
    assert!(matches!(
        live.waiting_for,
        WaitingFor::ResolveAllReady { .. }
    ));
    resolve_all_ready_prefix(&mut live, P0).expect("a Resolve All boundary");

    let (released, _) = released();
    [OCTOPUS_GIFT_FORMAT_VERSION - 1, REPLAY_FORMAT_VERSION].map(|version| {
        let mut log = ReplayLog::new(released.header.clone());
        log.format_version = Some(version);
        log.push_action(P1, grant.clone());
        log.push_resolve_all_boundary(P0);
        ReplayPlayer::from_test_checkpoint(log, board.clone())
            .seek(1)
            .cloned()
    })
}

/// The copy enters inside a batch.
#[test]
fn a_resolve_all_batch_with_a_copied_gift_is_refused() {
    let (mut runner, shooter) = reflected_board(&["Scrapshooter"]);
    let cast = cast_of(runner.state(), shooter);
    runner.act(cast).expect("cast Scrapshooter");
    runner
        .act(GameAction::DecideOptionalCost { index: 0 })
        .expect("promise the gift");
    assert_eq!(runner.state().stack.len(), 1);

    let [older, current] = resolved_all(runner);
    let current = current.expect("a current batch replays");
    assert_eq!(current.objects[&shooter].zone, Zone::Battlefield);
    assert!(current.stack.is_empty(), "no gift trigger");
    assert_copy_refused(older, 0);
}
