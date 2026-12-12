//! Between-games sideboard submissions whose client-supplied copy counts do not fit in `u32`
//! are refused and leave the match untouched.
//!
//! CR 100.4: a player may modify their deck with their sideboard between games of a match.
//! Phase validates a submission as a partition of the registered match pool, so it is accepted
//! only when that partition equals the pool exactly.
//! CR 100.2a / CR 100.2b + CR 100.5 set the main deck's minimum size, CR 100.4a caps a
//! constructed sideboard at fifteen cards, and CR 100.4b leaves a limited sideboard uncapped.
//! Each of those checks sums submitted counts, so each sum must be checked instead of wrapping.

use std::collections::BTreeMap;

use engine::game::apply;
use engine::game::deck_loading::{load_deck_into_state, DeckEntry, DeckPayload, PlayerDeckPayload};
use engine::game::engine::{start_game_with_starting_player, EngineError};
use engine::types::actions::GameAction;
use engine::types::format::FormatConfig;
use engine::types::game_state::{GameState, WaitingFor};
use engine::types::match_config::{DeckCardCount, MatchPhase, MatchType};
use engine::types::player::PlayerId;

use crate::support::shared_card_db;

const P0: PlayerId = PlayerId(0);
const P1: PlayerId = PlayerId(1);

/// The constructed pool both seats register: 60 main, 4 sideboard.
const MODERN_MAIN: &[(&str, u32)] = &[("Mountain", 56), ("Lightning Bolt", 4)];
/// The limited pool both seats register: 40 main, 4 sideboard.
const LIMITED_MAIN: &[(&str, u32)] = &[("Mountain", 36), ("Lightning Bolt", 4)];
const REGISTERED_SIDE: &[(&str, u32)] = &[("Shock", 4)];

/// A legal sideboard swap of the registered pool: Shock in, Lightning Bolt out.
const MODERN_SWAP_MAIN: &[(&str, u32)] = &[("Mountain", 56), ("Shock", 4)];
const LIMITED_SWAP_MAIN: &[(&str, u32)] = &[("Mountain", 36), ("Shock", 4)];
const SWAP_SIDE: &[(&str, u32)] = &[("Lightning Bolt", 4)];

fn counts(rows: &[(&str, u32)]) -> Vec<DeckCardCount> {
    rows.iter()
        .map(|&(name, count)| DeckCardCount {
            name: name.to_string(),
            count,
        })
        .collect()
}

fn submit(main: &[(&str, u32)], sideboard: &[(&str, u32)]) -> GameAction {
    GameAction::SubmitSideboard {
        main: counts(main),
        sideboard: counts(sideboard),
    }
}

/// Copies per card name across `rows`.
fn per_name<'a>(rows: impl IntoIterator<Item = (&'a str, u32)>) -> BTreeMap<&'a str, u32> {
    let mut map = BTreeMap::new();
    for (name, count) in rows {
        *map.entry(name).or_insert(0) += count;
    }
    map
}

/// Starts a best-of-three in `format` with both seats registering `main` / `side`, then ends
/// game 1 the way a real match ends it: P0 concedes through `apply` (CR 104.3a), so the
/// production game-over transition opens P0's between-games sideboard prompt.
fn between_games(format: FormatConfig, main: &[(&str, u32)], side: &[(&str, u32)]) -> GameState {
    let db = shared_card_db().expect("integration card fixture is required");
    let entries = |rows: &[(&str, u32)]| -> Vec<DeckEntry> {
        rows.iter()
            .map(|&(name, count)| {
                let face = db
                    .get_face_by_name(name)
                    .unwrap_or_else(|| panic!("{name} must be in the integration card fixture"));
                DeckEntry::from_resolved_face(db, face, count)
            })
            .collect()
    };
    let deck = || PlayerDeckPayload {
        main_deck: entries(main),
        sideboard: entries(side),
        ..Default::default()
    };

    let mut state = GameState::new(format, 2, 42);
    state.match_config.match_type = MatchType::Bo3;
    load_deck_into_state(
        &mut state,
        &DeckPayload {
            player: deck(),
            opponent: deck(),
            ..Default::default()
        },
    );
    let start = start_game_with_starting_player(&mut state, P0);
    state.waiting_for = start.waiting_for;
    assert_eq!(state.match_config.match_type, MatchType::Bo3);

    apply(&mut state, P0, GameAction::Concede { player_id: P0 }).expect("conceding ends game 1");
    assert_eq!(state.match_phase, MatchPhase::BetweenGames);
    assert!(
        matches!(
            state.waiting_for,
            WaitingFor::BetweenGamesSideboard { player: P0, .. }
        ),
        "game 1 must end into P0's sideboard prompt, got {:?}",
        state.waiting_for
    );
    state
}

/// Submits `main` / `side` for P0, asserts the exact refusal, and asserts the submission left
/// every deck pool (both seats), the submitted set, the prompt and the match phase untouched.
fn assert_rejected_unchanged(
    state: &mut GameState,
    main: &[(&str, u32)],
    side: &[(&str, u32)],
    expected: &str,
) {
    let deck_pools = state.deck_pools.clone();
    let sideboard_submitted = state.sideboard_submitted.clone();
    let waiting_for = state.waiting_for.clone();
    let match_phase = state.match_phase;

    let Err(err) = apply(state, P0, submit(main, side)) else {
        panic!("an overflowing submission must be refused");
    };
    assert!(
        matches!(&err, EngineError::InvalidAction(message) if message == expected),
        "{err:?}"
    );

    assert_eq!(state.deck_pools, deck_pools);
    assert_eq!(state.sideboard_submitted, sideboard_submitted);
    assert_eq!(state.waiting_for, waiting_for);
    assert_eq!(state.match_phase, match_phase);
}

/// Submits `main` / `side` for P0, asserts the submission is accepted and moves the prompt to
/// P1, and asserts P0's current partition holds the submitted copies per name.
fn assert_accepted(state: &mut GameState, main: &[(&str, u32)], side: &[(&str, u32)]) {
    apply(state, P0, submit(main, side)).expect("a legal partition of the pool is accepted");
    assert_eq!(state.sideboard_submitted, [P0]);
    assert!(
        matches!(
            state.waiting_for,
            WaitingFor::BetweenGamesSideboard { player: P1, .. }
        ),
        "the prompt must move to P1, got {:?}",
        state.waiting_for
    );

    let pool = state
        .deck_pools
        .iter()
        .find(|pool| pool.player == P0)
        .expect("P0 has a deck pool");
    assert_eq!(
        per_name(
            pool.current_main
                .iter()
                .map(|entry| (entry.card.name.as_str(), entry.count))
        ),
        per_name(main.iter().copied())
    );
    assert_eq!(
        per_name(
            pool.current_sideboard
                .iter()
                .map(|entry| (entry.card.name.as_str(), entry.count))
        ),
        per_name(side.iter().copied())
    );
}

#[test]
fn repeated_main_rows_that_overflow_the_main_total_are_rejected() {
    let mut state = between_games(FormatConfig::modern(), MODERN_MAIN, REGISTERED_SIDE);

    assert_rejected_unchanged(
        &mut state,
        &[
            ("Mountain", u32::MAX),
            ("Mountain", 57),
            ("Lightning Bolt", 4),
        ],
        REGISTERED_SIDE,
        "Main deck card count overflows",
    );
    assert_accepted(&mut state, MODERN_SWAP_MAIN, SWAP_SIDE);

    // The next game is built from the accepted pool: P1 keeps its registered deck, P0 (the
    // loser, CR 103.1) chooses to play, and game 2's library is P0's sideboarded 60 cards.
    apply(&mut state, P1, submit(MODERN_MAIN, REGISTERED_SIDE))
        .expect("P1 resubmits its registered deck");
    assert!(
        matches!(
            state.waiting_for,
            WaitingFor::BetweenGamesChoosePlayDraw { player: P0, .. }
        ),
        "P0 chooses play or draw for game 2, got {:?}",
        state.waiting_for
    );
    apply(
        &mut state,
        P0,
        GameAction::ChoosePlayDraw { play_first: true },
    )
    .expect("P0 chooses to play game 2");

    assert_eq!(state.game_number, 2);
    // CR 103.2a: the starting deck size latches the sideboarded main deck.
    assert_eq!(state.players[0].starting_deck_size, 60);
    let p0 = &state.players[0];
    let names: Vec<&str> = p0
        .library
        .iter()
        .chain(p0.hand.iter())
        .map(|id| state.objects[id].name.as_str())
        .collect();
    assert_eq!(names.len(), 60);
    assert_eq!(names.iter().filter(|&&name| name == "Shock").count(), 4);
    assert_eq!(
        names
            .iter()
            .filter(|&&name| name == "Lightning Bolt")
            .count(),
        0
    );
}

#[test]
fn repeated_sideboard_rows_that_overflow_the_sideboard_total_are_rejected() {
    let mut state = between_games(FormatConfig::modern(), MODERN_MAIN, REGISTERED_SIDE);

    // The main deck is a legal 60, so only the sideboard total can refuse this.
    assert_rejected_unchanged(
        &mut state,
        MODERN_MAIN,
        &[("Shock", u32::MAX), ("Shock", 5)],
        "Sideboard card count overflows",
    );
    assert_accepted(&mut state, MODERN_SWAP_MAIN, SWAP_SIDE);
}

#[test]
fn cross_partition_counts_that_overflow_one_name_are_rejected() {
    let mut state = between_games(FormatConfig::limited(), LIMITED_MAIN, REGISTERED_SIDE);

    // No name repeats within a list and both totals fit (CR 100.4b: no limited sideboard cap),
    // so only Mountain's main + sideboard copies can overflow.
    assert_rejected_unchanged(
        &mut state,
        &[("Mountain", u32::MAX - 4), ("Lightning Bolt", 4)],
        &[("Mountain", 41), ("Shock", 4)],
        "Submitted card counts overflow",
    );
    assert_accepted(&mut state, LIMITED_SWAP_MAIN, SWAP_SIDE);
}

#[test]
fn repeated_name_rows_without_overflow_are_merged_and_accepted() {
    let mut state = between_games(FormatConfig::modern(), MODERN_MAIN, REGISTERED_SIDE);

    assert_accepted(
        &mut state,
        &[("Mountain", 28), ("Mountain", 28), ("Lightning Bolt", 4)],
        REGISTERED_SIDE,
    );
}
