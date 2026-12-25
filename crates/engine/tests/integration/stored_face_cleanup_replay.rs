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
//!
//! Another released save carries an exile clause that ended
//! (`night_encore_cloudshift_v0_149_save`), and a second released recording has a lock that ends
//! with control of its source (`lapsed_lock_v0_149_v13`). Each has its `.provenance` file.

use std::sync::{Arc, LazyLock};

use engine::database::{CardDatabase, ComboTable};
use engine::game::engine::apply;
use engine::game::printed_cards::{
    install_card_db, rehydrate_game_from_card_db_with_finalization, CardDbRehydrationFinalization,
};
use engine::game::replay::{reconstruct_initial_state, ReplayError, ReplayPlayer};
use engine::game::scenario::GameRunner;
use engine::types::ability::{ReplacementCondition, ReplacementDefinition, RestrictionExpiry};
use engine::types::actions::GameAction;
use engine::types::game_state::{
    GameState, PersistedGameState, PersistedRestoreFinalization, StoredFaceCleanupRules, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::replay::{ReplayLog, STORED_FACE_CLEANUP_FORMAT_VERSION};
use engine::types::zones::Zone;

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
const NIGHT_SAVE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/night_encore_cloudshift_v0_149_save.json.gz"
);
const LAPSE_RECORDING: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/lapsed_lock_v0_149_v13.json"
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

/// The JSON of a gzipped released save.
fn unpacked(path: &str) -> Vec<u8> {
    let packed = std::fs::read(path).unwrap_or_else(|error| panic!("cannot read {path}: {error}"));
    let mut save = Vec::new();
    std::io::Read::read_to_end(&mut flate2::read::GzDecoder::new(&packed[..]), &mut save)
        .expect("decompress the save");
    save
}

/// The restore path of a local save: decode, prepare, rehydrate, finalize.
fn load_released_save(save: &[u8]) -> GameState {
    serde_json::from_slice::<PersistedGameState>(save)
        .expect("the released save decodes")
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
        .expect("the released save prepares")
        .finalize_after_rehydration(|state| {
            rehydrate_game_from_card_db_with_finalization(
                state,
                &CARDS,
                CardDbRehydrationFinalization::Defer,
            );
            install_card_db(state, Arc::clone(&CARDS));
            Ok(())
        })
        .expect("the released save loads")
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
    let save = unpacked(SAVE);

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

    let mut state = load_released_save(&save);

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

/// Loads a released save in which `creature`, on the battlefield under P0, carries an exile
/// clause that ended, and lets P0 cast the Murder in hand ("Destroy target creature.") on it.
fn murder_after_loading(path: &str, creature: &str) {
    let save = unpacked(path);

    // Read the raw JSON, so that no default of the current types hides what was written.
    let written: serde_json::Value = serde_json::from_slice(&save).expect("decode the save");
    let saved = written["state"]["objects"]
        .as_object()
        .expect("the save's objects")
        .values()
        .find(|object| object["name"] == creature && object["zone"] == "Battlefield")
        .unwrap_or_else(|| panic!("{creature} is on the battlefield"));
    let clauses: Vec<&serde_json::Value> = saved["base_replacement_definitions"]
        .as_array()
        .expect("the saved base replacements")
        .iter()
        .filter(|definition| definition["expiry"]["type"] == "UntilHostLeavesPlay")
        .collect();
    assert!(!clauses.is_empty(), "the released save carries the clause");
    assert!(
        clauses
            .iter()
            .all(|clause| clause["target_recipient_incarnation"].is_null()),
        "the released writer recorded no incarnation"
    );

    let state = load_released_save(&save);
    let id = state
        .battlefield
        .iter()
        .copied()
        .find(|id| state.objects[id].name == creature)
        .expect("the creature is on the battlefield");
    let is_exile_clause = |definition: &ReplacementDefinition| {
        matches!(
            definition.expiry,
            Some(RestrictionExpiry::UntilHostLeavesPlay)
        )
    };
    let object = &state.objects[&id];
    assert!(
        !object
            .replacement_definitions
            .iter_all()
            .chain(object.base_replacement_definitions.iter())
            .any(is_exile_clause),
        "loading drops the clause"
    );
    let murder = state.players[0]
        .hand
        .iter()
        .copied()
        .find(|id| state.objects[id].name == "Murder")
        .expect("P0 holds Murder");

    let mut game = GameRunner::from_state(state);
    for color in [ManaType::Black, ManaType::Black, ManaType::Colorless] {
        game.state_mut()
            .add_mana_to_pool(P0, ManaUnit::new(color, ObjectId(0), false, vec![]))
            .expect("the mana is added");
    }
    game.cast(murder).target_objects(&[id]).resolve();
    game.advance_until_stack_empty();
    assert_eq!(game.state().objects[&murder].zone, Zone::Graveyard);
    assert_eq!(
        game.state().objects[&id].zone,
        Zone::Graveyard,
        "Murder sends {creature} to the graveyard"
    );
}

/// CR 400.7. At night P0 returns Kessig Naturalist ("Daybound"; it enters as Lord of the
/// Ulvenwald, "Nightbound") from P1's graveyard with Gruesome Encore ("Put target creature card
/// from an opponent's graveyard onto the battlefield under your control. It gains haste. Exile it
/// at the beginning of the next end step. If that creature would leave the battlefield, exile it
/// instead of putting it anywhere else."), then casts Cloudshift ("Exile target creature you
/// control, then return that card to the battlefield under your control."). The released engine
/// brought the clause back with the stored face; the returned permanent is a new object.
#[test]
fn a_released_save_loads_without_the_exile_clause_of_the_departed_permanent() {
    murder_after_loading(NIGHT_SAVE, "Lord of the Ulvenwald");
}

/// CR 611.2b + CR 712.18. P1's Spider-Woman, Secret Agent ("Flash. When Spider-Woman enters, tap
/// target creature an opponent controls. That creature can't become untapped for as long as you
/// control Spider-Woman.") locks P0's Delver of Secrets ("At the beginning of your upkeep, look
/// at the top card of your library. You may reveal that card. If an instant or sorcery card is
/// revealed this way, transform this creature."; back face Insectile Aberration, "Flying").
/// Moonmist ("Transform all Humans. Prevent all combat damage that would be dealt this turn by
/// creatures other than Werewolves and Wolves.") transforms it, P0 takes Spider-Woman with Act of
/// Treason ("Gain control of target creature until end of turn. Untap that creature. It gains
/// haste until end of turn."), and in P1's turn a second Moonmist turns Delver back. The released
/// engine left the ended lock in the stored front face, so Delver stayed tapped.
#[test]
fn the_lock_ends_with_control_of_its_source_only_under_the_current_format() {
    let recording = std::fs::read(LAPSE_RECORDING)
        .unwrap_or_else(|error| panic!("cannot read {LAPSE_RECORDING}: {error}"));
    for version in [
        RELEASED_FORMAT,
        STORED_FACE_CLEANUP_FORMAT_VERSION - 1,
        STORED_FACE_CLEANUP_FORMAT_VERSION,
    ] {
        let mut player = loaded(&recording, version).expect("the recording loads");
        let len = player.len();
        let end = player.seek(len).expect("the recording replays");
        assert!(
            spider_woman_controls(end),
            "{version}: control of the lock's source is back with P1"
        );
        let delver = end
            .battlefield
            .iter()
            .copied()
            .find(|id| end.objects[id].name == "Delver of Secrets")
            .expect("Delver is front face up");
        assert_eq!(
            end.objects[&delver].tapped,
            version < STORED_FACE_CLEANUP_FORMAT_VERSION,
            "{version}: only the older formats keep Delver tapped"
        );
    }
}
