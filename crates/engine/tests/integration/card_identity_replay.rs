//! Recordings written by the released v0.148.0 engine (replay format 12), replayed to their end.
//!
//! In v0.148.0 a Class level ability marked whatever had its source's id by then, also a card that
//! had left and come back face down through Scroll of Fate. A card face down in a merged permanent
//! came back to its owner's hand without its name. Format 15 changes both (CR 400.7, CR 708.9), so an
//! older recording has to keep the rules it was made with (`CardIdentityRules`). An ordinary Class
//! and an ordinary Case are the control.
//!
//! How the recordings were made, with the generator and its output, is in
//! `tests/fixtures/card_identity_v0_148_v12.provenance`. Never regenerate them with a newer engine.

use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock};

use engine::database::{CardDatabase, ComboTable};
use engine::game::printed_cards::{
    rehydrate_game_from_card_db_with_finalization, CardDbRehydrationFinalization,
};
use engine::game::replay::{reconstruct_initial_state, ReplayError, ReplayPlayer};
use engine::types::game_state::{
    CardIdentityRules, GameState, PersistedGameState, PersistedRestoreFinalization,
};
use engine::types::identifiers::ObjectId;
use engine::types::player::PlayerId;
use engine::types::replay::ReplayLog;

const P0: PlayerId = PlayerId(0);

const RETURNED_CLASS: &[u8] = include_bytes!("../fixtures/returned_class_v0_148_v12.json");
const BURIED_CARD: &[u8] = include_bytes!("../fixtures/buried_card_v0_148_v12.json");
const BURIED_CARD_TURNED_DOWN: &[u8] =
    include_bytes!("../fixtures/buried_card_turned_down_v0_148_v12.json");
const ORDINARY: &[u8] = include_bytes!("../fixtures/ordinary_class_and_case_v0_148_v12.json");

/// What the released engine printed for each recording's last state.
const RETURNED_CLASS_END: &str = r#"turn=13 phase=PreCombatMain hand=["Boomerang", "Barbarian Class level 1", "Boomerang", "Boomerang"] battlefield=["Island", "Island", "Island", "Scroll of Fate", "Island", "Mountain", "Mountain", "face down level 2"] graveyard=["Boomerang"] library=47 stack=0"#;
const BURIED_CARD_END: &str = r#"turn=15 phase=PreCombatMain hand=["Migratory Greathorn", "Cryptic Coat", "Cryptic Coat", "Boomerang", "Boomerang", "Migratory Greathorn", ""] battlefield=["Island", "Island", "Forest", "Cryptic Coat", "Island"] graveyard=["Boomerang", "Boomerang", "Boomerang"] library=45 stack=0"#;
const BURIED_CARD_TURNED_DOWN_END: &str = r#"turn=13 phase=PreCombatMain hand=["Boomerang", "Boomerang", "Boomerang", "Boomerang", "Migratory Greathorn", ""] battlefield=["Island", "Forest", "Island", "Cryptic Coat", "Island", "Island"] graveyard=["Cyber Conversion", "Boomerang"] library=46 stack=0"#;
const ORDINARY_END: &str = r#"turn=13 phase=End hand=[] battlefield=["Mountain", "Ornithopter", "Ornithopter", "Mountain", "Barbarian Class level 2", "Mountain", "Ornithopter", "Mountain", "Ornithopter", "Mountain", "Mountain", "Mountain", "Case of the Crimson Pulse solved", "Ornithopter", "Ornithopter"] graveyard=[] library=45 stack=0"#;

static CARDS: LazyLock<Arc<CardDatabase>> = LazyLock::new(|| {
    Arc::new(CardDatabase::from_integration_fixture().expect("integration card database"))
});

/// The same line that the generator printed for the game it recorded.
fn facts(state: &GameState) -> String {
    let names = |ids: Vec<ObjectId>| {
        ids.iter()
            .map(|id| {
                let object = &state.objects[id];
                let down = if object.face_down { "face down" } else { "" };
                let level = object
                    .class_level
                    .map_or(String::new(), |level| format!(" level {level}"));
                let solved = object
                    .case_state
                    .as_ref()
                    .is_some_and(|case| case.is_solved);
                let solved = if solved { " solved" } else { "" };
                format!("{}{down}{level}{solved}", object.name)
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
    ReplayPlayer::load(log, Some(&CARDS), &ComboTable::default())
}

/// The facts before the last action of a recording and after it.
fn last_two(recording: &[u8], version: u32) -> [String; 2] {
    let mut player = loaded(recording, version).expect("the recording loads");
    let end = player.len();
    [end - 1, end].map(|at| facts(player.seek(at).expect("the recording replays")))
}

/// Each recording ends with the action that the two rules answer differently. Up to there they
/// agree, so an ordinary Class and an ordinary pile play as before.
#[test]
fn released_recordings_end_as_they_were_played() {
    for (name, recording, end, today) in [
        (
            "returned Class",
            RETURNED_CLASS,
            RETURNED_CLASS_END,
            RETURNED_CLASS_END.replace("face down level 2", "face down level 1"),
        ),
        ("buried card", BURIED_CARD, BURIED_CARD_END, String::new()),
        (
            "buried card, turned down",
            BURIED_CARD_TURNED_DOWN,
            BURIED_CARD_TURNED_DOWN_END,
            String::new(),
        ),
    ] {
        let [before, after] = last_two(recording, 12);
        assert_eq!(after, end, "{name}");
        // Format 14 came before these rules, so a recording of it ends the same way.
        assert_eq!(last_two(recording, 14)[1], end, "{name}: format 14");
        let [before_today, after_today] = last_two(recording, 15);
        assert_eq!(
            before_today, before,
            "{name}: the same up to the last action"
        );
        assert_ne!(after_today, end, "{name}: reach, today's rules differ");
        if today.is_empty() {
            // The card came back without a name; today it has its own.
            assert!(
                end.contains(r#""""#) && !after_today.contains(r#""""#),
                "{name}"
            );
        } else {
            assert_eq!(after_today, today, "{name}");
        }
    }
}

#[test]
fn a_released_recording_of_an_ordinary_class_and_case_is_the_same_under_both_rules() {
    for version in [12, 14, 15] {
        assert_eq!(last_two(ORDINARY, version)[1], ORDINARY_END, "{version}");
    }
}

/// Seeking plays on from a checkpoint. The state has to be the same as when the recording is played
/// straight through, forwards and backwards.
#[test]
fn seeking_in_an_older_recording_gives_the_state_of_playing_it_through() {
    for recording in [RETURNED_CLASS, BURIED_CARD, BURIED_CARD_TURNED_DOWN] {
        let mut through = loaded(recording, 12).unwrap();
        let end = through.len();
        let stops = [0, 1, 19, 20, 21, end / 2, end - 1, end];
        let played: BTreeMap<u32, _> = (0..=end)
            .filter_map(|at| {
                let now = through.seek(at).expect("the recording replays");
                stops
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

/// The earlier rules belong to the replay alone. A game started from the same header uses today's,
/// and so does a save made of a replayed state.
#[test]
fn the_earlier_rules_stay_inside_the_replay() {
    let mut player = loaded(RETURNED_CLASS, 12).unwrap();
    let end = player.len();
    let replayed = player.seek(end).unwrap().clone();
    assert_eq!(replayed.card_identity_rules, CardIdentityRules::Lost);

    let live = reconstruct_initial_state(player.header(), Some(&CARDS), &ComboTable::default())
        .expect("the header starts a game");
    assert_eq!(live.card_identity_rules, CardIdentityRules::Kept);

    let written = serde_json::to_string(&PersistedGameState::capture(replayed.clone())).unwrap();
    let written = serde_json::from_str(&written).expect("the save decodes");
    for save in [written, PersistedGameState::capture(replayed)] {
        let restored = save
            .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
            .expect("the save prepares")
            .finalize_after_rehydration(|state| {
                rehydrate_game_from_card_db_with_finalization(
                    state,
                    &CARDS,
                    CardDbRehydrationFinalization::Defer,
                );
                Ok(())
            })
            .expect("the save loads");
        assert_eq!(restored.card_identity_rules, CardIdentityRules::Kept);
    }
}
