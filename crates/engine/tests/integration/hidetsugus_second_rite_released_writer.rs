//! Recordings of Hidetsugu's Second Rite written by the released v0.149.0 engine (replay
//! format 13), read through the production loader.
//!
//! That engine cast "If target player has exactly 10 life, Hidetsugu's Second Rite deals 10
//! damage to that player." without a target, and the spell dealt 10 damage to its caster at
//! any life total. Now it targets a player (CR 601.2c). `TARGET_LIFE_CHECK_FORMAT_VERSION`
//! refuses an older recording where that matters and replays the rest. How the files were
//! produced is recorded in `tests/fixtures/second_rite_v0_149_v13.provenance`; never
//! regenerate them.

use std::sync::Arc;

use engine::ai_support::legal_actions_full;
use engine::database::{CardDatabase, ComboTable};
use engine::game::engine::apply;
use engine::game::replay::{ReplayError, ReplayPlayer};
use engine::game::scenario::{P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::{GameAction, MulliganChoice};
use engine::types::game_state::{GameState, PriorityPassingMode, WaitingFor};
use engine::types::player::PlayerId;
use engine::types::replay::{ReplayLog, REPLAY_FORMAT_VERSION, TARGET_LIFE_CHECK_FORMAT_VERSION};

const CAST: &str = include_str!("../fixtures/second_rite_v0_149_v13_cast.json");
const HEXPROOF_OPPONENT: &str =
    include_str!("../fixtures/second_rite_v0_149_v13_hexproof_opponent.json");

const SECOND_RITE: &str = "Hidetsugu's Second Rite";

/// The released recording and the step that casts Second Rite, its last cast.
fn released(recording: &str) -> (ReplayLog, u32) {
    let log: ReplayLog = serde_json::from_str(recording).expect("decode the released recording");
    assert_eq!(log.format_version, Some(13), "the released writer's format");
    let cast = log
        .actions
        .iter()
        .rposition(|recorded| matches!(recorded.action, GameAction::CastSpell { .. }))
        .expect("the recording casts Second Rite");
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

fn assert_refused(player: &mut ReplayPlayer, step: u32) {
    let error = player
        .seek(step + 1)
        .expect_err("the recording is refused at this step");
    assert!(
        matches!(
            &error,
            ReplayError::Desync { index, message }
                if *index == step
                    && message.contains(&format!("version {TARGET_LIFE_CHECK_FORMAT_VERSION}"))
        ),
        "{error:?}"
    );
}

fn asks_for_a_target(state: &GameState) -> bool {
    matches!(state.waiting_for, WaitingFor::TargetSelection { player, .. } if player == P0)
}

/// The cast opens a prompt the released engine never had. Passing priority there is the first
/// action that belongs to the old, targetless spell.
#[test]
fn a_cast_without_a_target_is_refused_after_the_target_prompt() {
    let (log, cast) = released(CAST);
    let mut player = play(log);
    let prompt = player.seek(cast + 1).expect("the cast itself replays");
    assert!(asks_for_a_target(prompt), "{:?}", prompt.waiting_for);
    assert_refused(&mut player, cast + 1);
}

/// Aegis of the Gods ("You have hexproof.") leaves P0 as the only legal target. The engine
/// chooses it without a prompt, and both recorded passes would be legal.
#[test]
fn a_cast_with_one_legal_target_is_refused_at_the_cast() {
    let (log, cast) = released(HEXPROOF_OPPONENT);
    let mut player = play(log.clone());
    player.seek(cast).expect("the prefix replays");
    assert_refused(&mut player, cast);

    let mut current = log;
    current.format_version = Some(REPLAY_FORMAT_VERSION);
    let mut player = play(current);
    let state = player.seek(cast + 1).expect("the current format replays");
    let entry = state.stack.back().expect("Second Rite is on the stack");
    assert_eq!(
        entry.ability().expect("a spell ability").targets,
        [TargetRef::Player(P0)]
    );
    let end = player.seek(cast + 3).expect("both players pass");
    assert!(end.stack.is_empty());
}

/// The open prompt alone refuses nothing: a preference change, a cast cancelled there and a
/// concession that ends the game reach the same game as before.
#[test]
fn actions_that_do_not_need_the_target_replay_at_the_prompt() {
    let (mut log, cast) = released(CAST);
    log.actions.truncate(cast as usize + 1);
    log.push_action(P1, GameAction::SetPhaseStops { stops: vec![] });

    let mut cancelled = log.clone();
    cancelled.push_action(P0, GameAction::CancelCast);
    let mut player = play(cancelled);
    let prompt = player.seek(cast + 2).expect("a preference change replays");
    assert!(asks_for_a_target(prompt));
    let after = player.seek(cast + 3).expect("the cancelled cast replays");
    assert!(after.stack.is_empty());
    assert!(matches!(after.waiting_for, WaitingFor::Priority { player } if player == P0));

    log.push_action(P1, GameAction::Concede { player_id: P1 });
    let mut player = play(log);
    let end = player.seek(cast + 3).expect("the concession replays");
    assert!(matches!(
        end.waiting_for,
        WaitingFor::GameOver { winner: Some(P0) }
    ));
}

/// Both players pass automatically, so the cast, with its only legal target, also resolves
/// within one action. Nothing is left on the stack to refuse.
#[test]
fn a_cast_that_also_resolves_by_auto_pass_is_refused_at_the_cast() {
    let with_auto_pass = |format_version| {
        let (mut log, cast) = released(HEXPROOF_OPPONENT);
        let board = play(log.clone())
            .seek(cast)
            .expect("the prefix replays")
            .clone();
        let mut rest = log.actions.split_off(cast as usize);
        for player in [P0, P1] {
            log.push_action(
                player,
                GameAction::pick_priority_passing_mode(
                    &board,
                    player,
                    PriorityPassingMode::AutoPass,
                ),
            );
        }
        let spell = rest.remove(0);
        log.push_action(spell.actor, spell.action);
        log.format_version = Some(format_version);
        (play(log), cast + 2)
    };

    let (mut current, cast) = with_auto_pass(REPLAY_FORMAT_VERSION);
    let after = current.seek(cast + 1).expect("the current format replays");
    assert!(after.stack.is_empty(), "the spell also resolved");
    assert_eq!(after.players[0].life, 20);

    let (mut older, cast) = with_auto_pass(17);
    older.seek(cast).expect("the prefix replays");
    assert_refused(&mut older, cast);
}

/// With three players the game goes on after P0 concedes. The old engine had finished the
/// cast, and its triggers would still resolve.
#[test]
fn a_concession_by_the_caster_that_does_not_end_the_game_is_refused() {
    let (mut log, _) = released(CAST);
    log.header.player_count = 3;
    log.header.seed = 1;
    let decks = log.header.deck_data.as_mut().expect("recorded decks");
    decks.ai_decks = vec![decks.opponent.clone()];
    log.actions.clear();
    let mut state = play(log.clone()).seek(0).expect("the start").clone();
    for _ in 0..3000 {
        if matches!(state.waiting_for, WaitingFor::TargetSelection { .. }) {
            break;
        }
        let (actor, action) = next_step(&state);
        apply(&mut state, actor, action.clone()).expect("a legal action");
        log.push_action(actor, action);
    }
    assert!(asks_for_a_target(&state), "{:?}", state.waiting_for);
    log.format_version = Some(17);
    let prompt = log.actions.len() as u32;
    let conceded_by = |player_id| {
        let mut log = log.clone();
        log.push_action(player_id, GameAction::Concede { player_id });
        play(log)
    };
    let after = conceded_by(P1)
        .seek(prompt + 1)
        .expect("a concession that leaves the prompt open replays")
        .clone();
    assert!(asks_for_a_target(&after));
    assert_refused(&mut conceded_by(P0), prompt);
}

/// Keep, play lands, cast Second Rite with four of them, otherwise pass or do nothing.
fn next_step(state: &GameState) -> (PlayerId, GameAction) {
    let actor = state.waiting_for.acting_player();
    match &state.waiting_for {
        WaitingFor::MulliganDecision { pending, .. } => (
            pending[0].player,
            GameAction::MulliganDecision {
                choice: MulliganChoice::Keep,
            },
        ),
        WaitingFor::Priority { player } => {
            let actions = legal_actions_full(state).0;
            let wanted = |action: &&GameAction| {
                matches!(
                    action,
                    GameAction::PlayLand { .. } | GameAction::CastSpell { .. }
                )
            };
            let action = actions.iter().find(wanted).cloned();
            (*player, action.unwrap_or(GameAction::PassPriority))
        }
        WaitingFor::DiscardToHandSize {
            player,
            count,
            cards,
        } => {
            let lands = cards
                .iter()
                .filter(|id| state.objects[id].name != SECOND_RITE);
            (
                *player,
                GameAction::SelectCards {
                    cards: lands.take(*count).copied().collect(),
                },
            )
        }
        WaitingFor::DeclareAttackers { .. } => (
            actor.expect("an attacker"),
            GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
        ),
        other => panic!("unexpected prompt {other:?}"),
    }
}

/// A recording made now holds the target and replays to the end.
#[test]
fn a_current_recording_with_the_target_replays() {
    let (mut log, cast) = released(CAST);
    log.format_version = Some(REPLAY_FORMAT_VERSION);
    let passes = log.actions.split_off(cast as usize + 1);
    log.push_action(
        P0,
        GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P1)),
        },
    );
    for pass in passes {
        log.push_action(pass.actor, pass.action);
    }
    let mut player = play(log);
    let end = player.seek(cast + 4).expect("the recording replays");
    assert!(end.stack.is_empty());
    assert_eq!(end.players[1].life, 20, "P1 was not at 10 life");
}
