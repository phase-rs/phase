//! The released v0.149.0 engine (replay format 13) kept an effect in the face a permanent stored
//! when it left the battlefield. The stored-face clean-up format removes it too (CR 400.7): in
//! this recording of the Fable of the Mirror-Breaker line of
//! `second_fable_returns_without_the_lock_of_the_first`, P1's Spider-Woman, Secret Agent taps and
//! locks the first Reflection of Kiki-Jiki, Unsummon returns the card to P0's hand, and P0 casts
//! the same Fable again. Under the released format the lock stays in the stored face and the
//! second Reflection stays tapped in P0's next untap step; under the stored-face clean-up format
//! it untaps.
//!
//! The recording is written by the released v0.149.0 engine with the generator in
//! `tests/fixtures/second_fable_v0_149_v13.provenance`. Never regenerate it with a newer engine.
//! The released engine's save of the same game, taken while the second Reflection is tapped and
//! locked, is described in `tests/fixtures/second_fable_v0_149_save.provenance`.

use std::sync::{Arc, LazyLock};

use engine::database::{CardDatabase, ComboTable};
use engine::game::engine::apply;
use engine::game::printed_cards::{
    rehydrate_game_from_card_db_with_finalization, CardDbRehydrationFinalization,
};
use engine::game::replay::{reconstruct_initial_state, ReplayError, ReplayPlayer};
use engine::types::ability::{ReplacementCondition, ReplacementDefinition};
use engine::types::actions::GameAction;
use engine::types::game_state::{
    GameState, PersistedGameState, PersistedRestoreFinalization, StoredFaceCleanupRules, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::replay::{ReplayLog, STORED_FACE_CLEANUP_FORMAT_VERSION};

const P0: PlayerId = PlayerId(0);
const P1: PlayerId = PlayerId(1);
/// The format the released v0.149.0 engine wrote (`REPLAY_FORMAT_VERSION` then was 13).
const RELEASED_FORMAT: u32 = 13;
const RECORDING: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/second_fable_v0_149_v13.json"
);
const SAVE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/second_fable_v0_149_save.json.gz"
);

static CARDS: LazyLock<Arc<CardDatabase>> = LazyLock::new(|| {
    Arc::new(CardDatabase::from_integration_fixture().expect("integration card database"))
});

/// The recording the v0.149.0 generator wrote.
fn recording() -> Vec<u8> {
    std::fs::read(RECORDING).unwrap_or_else(|error| {
        panic!(
            "cannot read {RECORDING}: {error}. Generate it at v0.149.0 with the generator in tests/fixtures/second_fable_v0_149_v13.provenance"
        )
    })
}

/// The recording read as format `version`.
fn loaded(recording: &[u8], version: u32) -> Result<ReplayPlayer, ReplayError> {
    let mut log: ReplayLog = serde_json::from_slice(recording).expect("decode the recording");
    assert_eq!(
        log.format_version,
        Some(RELEASED_FORMAT),
        "the released writer's format"
    );
    log.format_version = Some(version);
    ReplayPlayer::load(log, Some(&CARDS), &ComboTable::default())
}

fn reflections(state: &GameState) -> Vec<ObjectId> {
    state
        .battlefield
        .iter()
        .copied()
        .filter(|id| {
            let object = &state.objects[id];
            object.controller == P0 && object.name == "Reflection of Kiki-Jiki"
        })
        .collect()
}

fn second_reflection_tapped(state: &GameState) -> bool {
    let reflections = reflections(state);
    assert_eq!(
        reflections.len(),
        1,
        "one Reflection of Kiki-Jiki on the battlefield"
    );
    state.objects[&reflections[0]].tapped
}

fn spider_woman_controls(state: &GameState) -> bool {
    state.battlefield.iter().copied().any(|id| {
        let object = &state.objects[&id];
        object.controller == P1 && object.name == "Spider-Woman, Secret Agent"
    })
}

/// The released engine kept the lock in the stored face of the first Reflection; the second
/// Reflection came back locked and stayed tapped in P0's next untap step. The format that cleans
/// stored faces ends the lock with the first object.
#[test]
fn the_stored_face_lock_of_the_first_reflection_ends_with_its_object() {
    let recording = recording();
    let len = loaded(&recording, RELEASED_FORMAT)
        .expect("the released recording loads")
        .len();
    for version in [RELEASED_FORMAT, STORED_FACE_CLEANUP_FORMAT_VERSION - 1] {
        let mut player = loaded(&recording, version).expect("the older rule loads");
        let end = player.seek(len).expect("the recording replays");
        assert!(
            spider_woman_controls(end),
            "{version}: the lock's source stays on the battlefield"
        );
        assert!(
            second_reflection_tapped(end),
            "{version}: the lock in the stored face keeps the second Reflection tapped"
        );
    }
    let mut player =
        loaded(&recording, STORED_FACE_CLEANUP_FORMAT_VERSION).expect("the current format loads");
    let end = player.seek(len).expect("the recording replays");
    assert!(
        spider_woman_controls(end),
        "the lock's source stays on the battlefield"
    );
    assert!(
        !second_reflection_tapped(end),
        "the second Reflection untaps under the current format"
    );
}

/// The earlier rule belongs to the recording alone. A game started from the same header uses
/// today's rule, and so does a save made of a replayed state.
#[test]
fn the_earlier_stored_face_rule_stays_inside_the_replay() {
    let recording = recording();
    let mut player = loaded(&recording, RELEASED_FORMAT).expect("the released recording loads");
    let len = player.len();
    let replayed = player.seek(len).expect("the recording replays").clone();
    assert_eq!(
        replayed.stored_face_cleanup_rules,
        StoredFaceCleanupRules::StaysInStoredFace
    );

    let live = reconstruct_initial_state(player.header(), Some(&CARDS), &ComboTable::default())
        .expect("the header starts a game");
    assert_eq!(
        live.stored_face_cleanup_rules,
        StoredFaceCleanupRules::EndsWithObject
    );

    let written = serde_json::to_string(&PersistedGameState::capture(replayed.clone()))
        .expect("the save serializes");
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
        assert_eq!(
            restored.stored_face_cleanup_rules,
            StoredFaceCleanupRules::EndsWithObject
        );
    }
}

fn is_source_control_lock(definition: &ReplacementDefinition) -> bool {
    matches!(
        definition.condition,
        Some(ReplacementCondition::ControllerControlsSource { .. })
    )
}

/// A save the released engine wrote carries the first Reflection's lock, with no recorded
/// incarnation, on the tapped second Reflection. Loading it drops the lock, so the second
/// Reflection untaps in P0's next untap step while the lock's source stays on the battlefield.
#[test]
fn a_released_save_loads_without_the_lock_of_the_first_reflection() {
    let packed = std::fs::read(SAVE).unwrap_or_else(|error| panic!("cannot read {SAVE}: {error}"));
    let mut save = Vec::new();
    std::io::Read::read_to_end(&mut flate2::read::GzDecoder::new(&packed[..]), &mut save)
        .expect("decompress the save");

    // Read the raw JSON, so that no default of the current types hides what was written.
    let written: serde_json::Value = serde_json::from_slice(&save).expect("decode the save");
    let objects = written["state"]["objects"]
        .as_object()
        .expect("the save's objects");
    let reflection = objects
        .values()
        .find(|object| {
            object["name"] == "Reflection of Kiki-Jiki" && object["zone"] == "Battlefield"
        })
        .expect("the second Reflection is on the battlefield");
    assert_eq!(reflection["tapped"], true, "saved tapped");
    let locks: Vec<&serde_json::Value> = reflection["base_replacement_definitions"]
        .as_array()
        .expect("the saved base replacements")
        .iter()
        .filter(|definition| definition["condition"]["type"] == "ControllerControlsSource")
        .collect();
    assert!(!locks.is_empty(), "the released save carries the lock");
    assert!(
        locks
            .iter()
            .all(|lock| lock["target_recipient_incarnation"].is_null()),
        "the released writer recorded no incarnation"
    );

    let save: PersistedGameState =
        serde_json::from_slice(&save).expect("the released save decodes");
    let mut state = save
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
        .expect("the released save prepares")
        .finalize_after_rehydration(|state| {
            rehydrate_game_from_card_db_with_finalization(
                state,
                &CARDS,
                CardDbRehydrationFinalization::Defer,
            );
            Ok(())
        })
        .expect("the released save loads");

    assert!(
        second_reflection_tapped(&state),
        "still tapped after loading"
    );
    assert!(spider_woman_controls(&state), "the lock's source is there");
    let id = reflections(&state)[0];
    let object = &state.objects[&id];
    assert!(
        !object
            .replacement_definitions
            .iter_all()
            .chain(object.base_replacement_definitions.iter())
            .chain(
                object
                    .back_face
                    .iter()
                    .flat_map(|face| face.replacement_definitions.iter_all())
            )
            .any(is_source_control_lock),
        "loading drops the lock"
    );

    let saved_turn = state.turn_number;
    for _ in 0..200 {
        if state.turn_number > saved_turn
            && state.active_player == P0
            && matches!(state.waiting_for, WaitingFor::Priority { player } if player == P0)
        {
            break;
        }
        let (actor, action) = match state.waiting_for.clone() {
            WaitingFor::Priority { player } => (player, GameAction::PassPriority),
            WaitingFor::DeclareAttackers { player, .. } => (
                player,
                GameAction::DeclareAttackers {
                    attacks: vec![],
                    bands: vec![],
                },
            ),
            WaitingFor::DeclareBlockers { player, .. } => (
                player,
                GameAction::DeclareBlockers {
                    assignments: vec![],
                },
            ),
            WaitingFor::DiscardToHandSize {
                player,
                count,
                cards,
            } => (
                player,
                GameAction::SelectCards {
                    cards: cards[..count].to_vec(),
                },
            ),
            other => panic!("unexpected prompt {other:?}"),
        };
        apply(&mut state, actor, action).expect("the loaded game plays on");
    }

    // P0's first priority window of its next turn is in the upkeep, right after the untap step.
    assert!(state.turn_number > saved_turn, "reached P0's next turn");
    assert_eq!(state.active_player, P0);
    assert_eq!(state.phase, Phase::Upkeep);
    assert_eq!(reflections(&state), vec![id], "the same permanent");
    assert!(spider_woman_controls(&state), "the lock's source is there");
    assert!(
        !second_reflection_tapped(&state),
        "the second Reflection untaps in P0's next untap step"
    );
}
