//! A departed reader is reachable again only through the rehydrated Cube.
use engine::game::{
    install_card_db, rehydrate_game_from_card_db_with_finalization, CardDbRehydrationFinalization,
};
use engine::types::game_state::{
    PersistedGameState, PersistedRestoreError, PersistedRestoreFinalization,
};

#[path = "../fixtures/player_damage/booster.rs"]
mod booster;

#[test]
fn restored_cube_requires_the_departed_players_hit() {
    let db = booster::database();
    let restore = |json: &str| {
        serde_json::from_str::<PersistedGameState>(json)
            .unwrap()
            .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
            .unwrap()
            .finalize_after_rehydration(|state| {
                assert!(state.booster_shelf.is_empty());
                assert!(state.damage_dealt_this_turn.is_empty());
                assert!(state.players[2].is_eliminated);
                assert_eq!(state.players[1].life, 19);
                assert!(!state
                    .objects
                    .values()
                    .any(|obj| obj.name == "Gollum, Obsessed Stalker"));
                rehydrate_game_from_card_db_with_finalization(
                    state,
                    &db,
                    CardDbRehydrationFinalization::Defer,
                );
                install_card_db(state, db.clone());
                Ok(())
            })
    };

    // Unedited TrustedGameStateEnvelope from f06c7a9c93 running after_cleanup.
    let legacy = include_str!("../fixtures/player_damage/legacy-booster.json");
    assert!(matches!(
        restore(legacy),
        Err(PersistedRestoreError::MissingPlayerDamageHistory)
    ));
    let mut state = booster::after_cleanup(&db);
    state.capture_rng_word_pos();
    let current = serde_json::to_string(&PersistedGameState::capture(state)).unwrap();
    booster::assert_payoff(restore(&current).unwrap());
}
