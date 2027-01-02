//! Recordings written by the released v0.148.0 engine (replay format 12), replayed to their end.
//!
//! In v0.148.0 a copied ability used the spellbook and "To solve" condition of the permanent that
//! had it. Sculpting Steel as Key to the Archive drafted nothing, and Copy Enchantment as Case of
//! the Crimson Pulse was never solved. Format 14 changes both, so an older recording has to keep
//! the lookup it was made with. A printed Key and a printed Case are the controls.
//!
//! In v0.148.0 the "Solved" triggered ability of a Case also triggered while the Case was not
//! solved. Format 22 changes that (CR 702.169c), so the recordings with a Case keep the older
//! reading too (`SolvedTriggerRules`).
//!
//! How the recordings were made, with the generator and its output, is in
//! `tests/fixtures/copied_card_data_v0_148_v12.provenance`. Never regenerate them with a newer
//! engine.

use std::collections::BTreeMap;
use std::sync::Arc;

use engine::database::{CardDatabase, ComboTable};
use engine::game::printed_cards::{
    rehydrate_game_from_card_db_with_finalization, CardDbRehydrationFinalization,
};
use engine::game::replay::{reconstruct_initial_state, ReplayError, ReplayPlayer};
use engine::types::game_state::{
    CopiedCardData, GameState, PersistedGameState, PersistedRestoreFinalization, SolvedTriggerRules,
};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::replay::{ReplayLog, SOLVED_TRIGGER_FORMAT_VERSION};
use engine::types::token_spec::TokenNameRules;

const P0: PlayerId = PlayerId(0);

const COPIED_KEY: &[u8] = include_bytes!("../fixtures/copied_key_v0_148_v12.json");
const COPIED_CASE: &[u8] = include_bytes!("../fixtures/copied_case_v0_148_v12.json");
const COPIED_KEY_SECOND_GAME: &[u8] =
    include_bytes!("../fixtures/copied_key_second_game_v0_148_v12.json");
const PRINTED_KEY: &[u8] = include_bytes!("../fixtures/printed_key_v0_148_v12.json");
const PRINTED_CASE: &[u8] = include_bytes!("../fixtures/printed_case_v0_148_v12.json");

/// The same line that the generator printed for the game it recorded.
fn facts(state: &GameState) -> String {
    let names = |ids: Vec<ObjectId>| {
        ids.iter()
            .map(|id| {
                let object = &state.objects[id];
                let solved = object
                    .case_state
                    .as_ref()
                    .is_some_and(|case| case.is_solved);
                format!("{}{}", object.name, if solved { " (solved)" } else { "" })
            })
            .collect::<Vec<_>>()
    };
    let battlefield = state
        .battlefield
        .iter()
        .copied()
        .filter(|id| state.objects[id].controller == P0)
        .collect();
    format!(
        "turn={} phase={:?} hand={:?} battlefield={:?} graveyard={:?} library={} stack={}",
        state.turn_number,
        state.phase,
        names(state.players[0].hand.iter().copied().collect()),
        names(battlefield),
        names(state.players[0].graveyard.iter().copied().collect()),
        state.players[0].library.len(),
        state.stack.len(),
    )
}

/// A recording read as format `version`.
fn loaded(recording: &[u8], version: u32) -> Result<ReplayPlayer, ReplayError> {
    let mut log: ReplayLog = serde_json::from_slice(recording).expect("decode the recording");
    assert_eq!(log.format_version, Some(12), "the released writer's format");
    log.format_version = Some(version);
    let db = Arc::new(CardDatabase::from_integration_fixture().expect("integration card database"));
    ReplayPlayer::load(log, Some(&db), &ComboTable::default())
}

/// The final facts of a recording, or the error that stopped it.
fn replayed(recording: &[u8], version: u32) -> Result<String, String> {
    let mut player = loaded(recording, version).map_err(|error| error.to_string())?;
    let end = player.len();
    player
        .seek(end)
        .map(facts)
        .map_err(|error| error.to_string())
}

/// What the released engine printed for each recording's last state.
const COPIED_KEY_END: &str = r#"turn=13 phase=PreCombatMain hand=["Island", "Doom Blade", "Island"] battlefield=["Island", "Island", "Island", "Island", "Key to the Archive", "Island", "Island", "Island", "Key to the Archive"] graveyard=["Island", "Island"] library=47 stack=0"#;
const COPIED_KEY_SECOND_GAME_END: &str = r#"turn=10 phase=PreCombatMain hand=["Island", "Key to the Archive", "Island", "Claim the Firstborn"] battlefield=["Island", "Island", "Island", "Island", "Key to the Archive", "Island", "Key to the Archive"] graveyard=["Sculpting Steel", "Key to the Archive"] library=48 stack=0"#;
const COPIED_CASE_END: &str = r#"turn=15 phase=PreCombatMain hand=["Copy Enchantment", "Copy Enchantment", "Ornithopter"] battlefield=["Island", "Ornithopter", "Ornithopter", "Ornithopter", "Ornithopter", "Ornithopter", "Ornithopter", "Mountain", "Mountain", "Case of the Crimson Pulse (solved)", "Ornithopter", "Ornithopter", "Island", "Case of the Crimson Pulse", "Ornithopter", "Ornithopter", "Mountain", "Ornithopter", "Ornithopter"] graveyard=["Island", "Island", "Island", "Case of the Crimson Pulse", "Case of the Crimson Pulse", "Case of the Crimson Pulse", "Mountain", "Ornithopter", "Mountain", "Ornithopter"] library=28 stack=0"#;
const PRINTED_KEY_END: &str = r#"turn=7 phase=PreCombatMain hand=["Island", "Island", "Island", "Island", "Doom Blade"] battlefield=["Island", "Island", "Island", "Island", "Key to the Archive"] graveyard=["Island"] library=50 stack=0"#;
const PRINTED_CASE_END: &str = r#"turn=23 phase=PreCombatMain hand=["Mountain", "Ornithopter", "Case of the Crimson Pulse"] battlefield=["Mountain", "Ornithopter", "Ornithopter", "Ornithopter", "Ornithopter", "Ornithopter", "Ornithopter", "Ornithopter", "Mountain", "Ornithopter", "Ornithopter", "Mountain", "Case of the Crimson Pulse (solved)", "Mountain", "Ornithopter", "Ornithopter", "Ornithopter", "Ornithopter", "Mountain", "Ornithopter", "Ornithopter"] graveyard=["Mountain", "Mountain", "Mountain", "Case of the Crimson Pulse", "Case of the Crimson Pulse", "Case of the Crimson Pulse"] library=30 stack=0"#;

/// A copied Key drafts nothing and discards; a copied Case is not solved. The second game of a
/// match keeps the older lookup too.
#[test]
fn released_recordings_of_copies_end_as_they_were_played() {
    for (name, recording, end) in [
        ("copied Key", COPIED_KEY, COPIED_KEY_END),
        (
            "copied Key, second game",
            COPIED_KEY_SECOND_GAME,
            COPIED_KEY_SECOND_GAME_END,
        ),
        ("copied Case", COPIED_CASE, COPIED_CASE_END),
    ] {
        // Format 13 came before this lookup.
        for version in [12, 13] {
            assert_eq!(
                replayed(recording, version).as_deref(),
                Ok(end),
                "{name}, {version}"
            );
        }
        // Reach: under today's rules the same actions give another game, or don't fit at all.
        assert_ne!(
            replayed(recording, 14).as_deref(),
            Ok(end),
            "{name} as format 14"
        );
    }
}

/// The controls: a printed card has its own data, so both lookups agree.
#[test]
fn released_recordings_of_printed_cards_end_as_they_were_played() {
    for (name, recording, end) in [
        ("printed Key", PRINTED_KEY, PRINTED_KEY_END),
        ("printed Case", PRINTED_CASE, PRINTED_CASE_END),
    ] {
        for version in [12, 13, 14] {
            assert_eq!(
                replayed(recording, version).as_deref(),
                Ok(end),
                "{name}, {version}"
            );
        }
    }
}

/// The number of recorded actions of the printed Case after which the "Solved" upkeep trigger of
/// the Case, which is not solved yet, is on the stack.
const UNSOLVED_UPKEEP: u32 = 244;

/// Whether the "Solved" upkeep trigger of an unsolved Case of the Crimson Pulse waits on the stack.
fn unsolved_upkeep_trigger_waits(state: &GameState) -> bool {
    state.phase == Phase::Upkeep
        && state.stack.iter().any(|entry| {
            let source = &state.objects[&entry.source_id];
            source.name == "Case of the Crimson Pulse"
                && source
                    .case_state
                    .as_ref()
                    .is_some_and(|case| !case.is_solved)
        })
}

/// Case of the Crimson Pulse: "Solved — At the beginning of your upkeep, discard your hand, then
/// draw two cards." In the recording it triggers in the upkeep of an unsolved Case, and the
/// recorded passes resolve it. The last format before `SOLVED_TRIGGER_FORMAT_VERSION` keeps that
/// and replays to the recorded end. Under today's rule (CR 702.169c) there is no such trigger, so
/// the same actions don't fit.
#[test]
fn an_older_recording_keeps_the_solved_trigger_of_an_unsolved_case() {
    for (version, triggers) in [
        (SOLVED_TRIGGER_FORMAT_VERSION - 1, true),
        (SOLVED_TRIGGER_FORMAT_VERSION, false),
    ] {
        let mut player = loaded(PRINTED_CASE, version).expect("the recording loads");
        let state = player.seek(UNSOLVED_UPKEEP).expect("the replay gets there");
        assert_eq!(state.phase, Phase::Upkeep, "{version}");
        assert_eq!(unsolved_upkeep_trigger_waits(state), triggers, "{version}");
        let end = player.len();
        let end = player.seek(end).map(facts).ok();
        assert_eq!(
            end.as_deref(),
            triggers.then_some(PRINTED_CASE_END),
            "{version}"
        );
    }
}

/// Seeking plays on from a checkpoint. The state has to be the same as when the recording is
/// played straight through, forwards and backwards, also behind the restart of a match.
#[test]
fn seeking_in_an_older_recording_gives_the_state_of_playing_it_through() {
    for recording in [COPIED_KEY, COPIED_KEY_SECOND_GAME, COPIED_CASE] {
        let mut through = loaded(recording, 12).unwrap();
        let end = through.len();
        let played: BTreeMap<u32, _> = (0..=end)
            .filter_map(|at| {
                let now = through.seek(at).expect("the recording replays");
                [0, 1, 19, 20, 21, end / 2, end - 1, end]
                    .contains(&at)
                    .then(|| (at, serde_json::to_string(now).unwrap()))
            })
            .collect();
        let mut jumping = loaded(recording, 12).unwrap();
        for at in [end, 0, end / 2, 20, end - 1, 21, 19, 1, end] {
            let now = serde_json::to_string(jumping.seek(at).expect("the seek replays")).unwrap();
            assert!(now == played[&at], "seek({at})");
        }
    }
}

/// The older rules belong to the replay alone. A game started from the same header uses the
/// current ones, and so does a save made of a replayed state.
#[test]
fn the_older_rules_stay_inside_the_replay() {
    let mut player = loaded(COPIED_KEY, 12).unwrap();
    let end = player.len();
    let replayed = player.seek(end).unwrap().clone();
    assert_eq!(replayed.copied_card_data, CopiedCardData::HeldByPermanent);
    assert_eq!(
        replayed.solved_trigger_rules,
        SolvedTriggerRules::AlsoWhileUnsolved
    );
    assert_eq!(replayed.token_name_rules, TokenNameRules::SubtypesOnly);

    let db = Arc::new(CardDatabase::from_integration_fixture().unwrap());
    let live = reconstruct_initial_state(player.header(), Some(&db), &ComboTable::default())
        .expect("the header starts a game");
    assert_eq!(live.copied_card_data, CopiedCardData::BroughtByAbility);
    assert_eq!(
        live.solved_trigger_rules,
        SolvedTriggerRules::OnlyWhileSolved
    );
    assert_eq!(live.token_name_rules, TokenNameRules::SubtypesAndToken);

    let restore = |save: PersistedGameState| {
        save.prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
            .expect("the save prepares")
            .finalize_after_rehydration(|state| {
                rehydrate_game_from_card_db_with_finalization(
                    state,
                    &db,
                    CardDbRehydrationFinalization::Defer,
                );
                Ok(())
            })
            .expect("the save loads")
    };
    let saved = serde_json::to_string(&PersistedGameState::capture(replayed.clone())).unwrap();
    let written = restore(serde_json::from_str(&saved).expect("the save decodes"));
    assert_eq!(written.copied_card_data, CopiedCardData::BroughtByAbility);
    // Also a save that was never written out.
    for restored in [written, restore(PersistedGameState::capture(replayed))] {
        assert_eq!(
            restored.solved_trigger_rules,
            SolvedTriggerRules::OnlyWhileSolved
        );
        assert_eq!(restored.token_name_rules, TokenNameRules::SubtypesAndToken);
    }
}
