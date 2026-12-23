//! Recordings and a save written by the released v0.148.0 engine (replay format 12,
//! resolution-state wire version 26), read through the production loaders.
//!
//! That engine flipped the coins of "Flip X coins" one at a time: it asked for each
//! keep choice and followed each branch before the next flip, and dropped the flips still
//! owed when a branch paused. It also made the tokens of a flip-until-you-lose run one at a
//! time. `SIMULTANEOUS_FLIP_FORMAT_VERSION` refuses an older recording at the step where that
//! can matter and replays every other one. How the files were produced is recorded in
//! `tests/fixtures/coin_flips_v0_148_v12.provenance`; never regenerate them.

use std::sync::Arc;

use engine::database::{CardDatabase, ComboTable};
use engine::game::replay::{ReplayError, ReplayPlayer};
use engine::game::scenario::{GameRunner, P0};
use engine::types::ability::CoinFlipResult::{Lost, Won};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{GameState, PersistedGameState, WaitingFor};
use engine::types::replay::{ReplayLog, SIMULTANEOUS_FLIP_FORMAT_VERSION};

const WITH_THUMB: &str =
    include_str!("../fixtures/coin_flips_v0_148_v12_flock_with_krarks_thumb.json");
const PLAIN: &str = include_str!("../fixtures/coin_flips_v0_148_v12_flock.json");
const PAUSED_ON_LAST: &str =
    include_str!("../fixtures/coin_flips_v0_148_v12_flock_paused_on_last_flip.json");
const PAUSED_ON_FIRST: &str =
    include_str!("../fixtures/coin_flips_v0_148_v12_flock_paused_on_first_flip.json");
const COPIES_SCOUNDREL: &str =
    include_str!("../fixtures/coin_flips_v0_148_v12_flock_copies_tavern_scoundrel.json");
const BOTH_LOST: &str =
    include_str!("../fixtures/coin_flips_v0_148_v12_flock_loses_both_flips.json");
const MIRROR_MARCH: &str =
    include_str!("../fixtures/coin_flips_v0_148_v12_mirror_march_wins_twice.json");
const FIRST_KEEP_PROMPT_SAVE: &[u8] =
    include_bytes!("../fixtures/legacy_saves/v0_148_0/flock_first_keep_prompt.json.gz");

fn load(recording: &str) -> ReplayPlayer {
    let log: ReplayLog = serde_json::from_str(recording).expect("decode the released recording");
    assert_eq!(log.format_version, Some(12), "the released writer's format");
    let db = Arc::new(
        CardDatabase::from_integration_fixture().expect("load the integration card database"),
    );
    ReplayPlayer::load(log, Some(&db), &ComboTable::default())
        .expect("the production loader accepts the released recording")
}

fn sheep(state: &GameState) -> usize {
    state
        .battlefield
        .iter()
        .filter(|id| state.objects[id].name == "Rabid Sheep")
        .count()
}

/// The step that resolved the flipping spell or trigger ("GEN prompts" and "GEN flips" in the
/// provenance) is refused:
/// - with Krark's Thumb it opened a prompt that now covers both flips;
/// - with Moonlit Meditation's prompt in the first branch, the second flip was never made;
/// - Flock's first Sheep entered as P0's own Tavern Scoundrel ("Whenever you win a coin flip,
///   create two Treasure tokens.") and triggered on the second flip. Both flips now happen
///   before any Sheep enters, so nothing would trigger;
/// - Mirror March's copies entered one at a time;
/// - the last two games would replay unchanged. They are refused because a run of several
///   flips followed a branch.
#[test]
fn a_recording_is_refused_where_the_released_engine_flipped_one_coin_at_a_time() {
    for (label, recording, step) in [
        ("two keep choices", WITH_THUMB, 107),
        ("a pause in the first branch", PAUSED_ON_FIRST, 144),
        ("a token that sees the second flip", COPIES_SCOUNDREL, 175),
        ("two copies made one at a time", MIRROR_MARCH, 290),
        ("two won flips", PLAIN, 102),
        ("a pause in the last branch", PAUSED_ON_LAST, 269),
    ] {
        let mut player = load(recording);
        let before = player
            .seek(step)
            .unwrap_or_else(|error| panic!("{label}: the prefix replays: {error:?}"));
        assert_eq!(
            before.stack.len(),
            1,
            "{label}: the flips are still to come"
        );
        let error = player
            .seek(step + 1)
            .expect_err("the step that flips is refused");
        assert!(
            matches!(
                &error,
                ReplayError::Desync { index, message }
                    if *index == step && message.contains(&format!("version {SIMULTANEOUS_FLIP_FORMAT_VERSION}"))
            ),
            "{label}: {error:?}"
        );
    }
}

/// Two lost flips of Flock have no branch to follow, so the released engine reached the same
/// game.
#[test]
fn a_recording_of_several_flips_without_a_branch_replays_to_the_end() {
    let mut player = load(BOTH_LOST);
    assert_eq!(player.len(), 103);
    let before = player.seek(102).expect("the prefix replays");
    assert_eq!(before.stack.len(), 1, "Flock is still to resolve");
    let end = player.seek(103).expect("the recording replays");
    assert_eq!(sheep(end), 0);
    assert!(end.stack.is_empty() && end.resolution_stack.is_empty());
    assert!(matches!(end.waiting_for, WaitingFor::Priority { player } if player == P0));
}

/// A game saved at the first of two one-pair prompts goes on: the pair on screen is
/// answered first, then the flip still owed is offered on its own.
#[test]
fn a_save_at_the_released_one_pair_prompt_loads_and_finishes() {
    let saved: PersistedGameState =
        serde_json::from_reader(flate2::read::GzDecoder::new(FIRST_KEEP_PROMPT_SAVE))
            .expect("decode the released save");
    let mut state = saved.into_game_state().expect("the released save restores");
    state.rehydrate_rng();
    let mut runner = GameRunner::from_state(state);
    let mut flips = Vec::new();
    for (coins, kept) in [([Won, Lost], 0), ([Lost, Lost], 0)] {
        let WaitingFor::CoinFlipKeepChoice { player, sets, .. } = &runner.state().waiting_for
        else {
            panic!("expected a keep prompt: {:?}", runner.state().waiting_for);
        };
        assert_eq!(*player, P0);
        assert_eq!(*sets, [coins.to_vec()]);
        let result = runner
            .act(GameAction::SelectCoinFlips {
                keep_indices: vec![kept],
            })
            .expect("one coin of the pair is a legal answer");
        flips.extend(result.events.iter().filter_map(|event| match event {
            GameEvent::CoinFlipped { won, .. } => Some(*won),
            _ => None,
        }));
    }
    assert_eq!(flips, [true, false]);
    assert_eq!(sheep(runner.state()), 1);
    assert!(runner.state().stack.is_empty() && runner.state().resolution_stack.is_empty());
}
