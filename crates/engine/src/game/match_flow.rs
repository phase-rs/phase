use std::collections::HashMap;

use crate::game::deck_loading::{
    add_deck_copies, hydrate_loaded_game_from_card_db, load_next_game_decks, DeckEntry,
    DeckPayload, PlayerDeckPayload,
};
use crate::types::events::GameEvent;
use crate::types::format::{CompanionSlot, SideboardPolicy};
use crate::types::game_state::{GameState, PlayerDeckPool, WaitingFor};
use crate::types::match_config::{
    DeckCardCount, MatchForfeitCause, MatchForfeitResult, MatchPhase, MatchType,
};
use crate::types::player::PlayerId;

fn opponent(player: PlayerId) -> PlayerId {
    if player == PlayerId(0) {
        PlayerId(1)
    } else {
        PlayerId(0)
    }
}

fn bo3_sideboard_players(state: &GameState) -> Vec<PlayerId> {
    if crate::game::topology::archenemy(state).is_some() {
        state.deck_pools.iter().map(|pool| pool.player).collect()
    } else {
        vec![PlayerId(0), PlayerId(1)]
    }
}

fn next_unsubmitted_sideboard_player(state: &GameState) -> Option<PlayerId> {
    bo3_sideboard_players(state)
        .into_iter()
        .find(|player| !state.sideboard_submitted.contains(player))
}

fn total_count(entries: &[DeckEntry]) -> u32 {
    entries.iter().map(|e| e.count).sum()
}

/// Sums decklist copy counts, or `None` when the total does not fit in `u32`.
/// Submitted counts are client-supplied and the release profiles wrap on
/// overflow, so the sum is checked (the fold `ability_utils::validate_distribution` uses).
fn checked_count_total(counts: impl IntoIterator<Item = u32>) -> Option<u32> {
    counts.into_iter().try_fold(0u32, u32::checked_add)
}

/// Copies per card name across `rows`, or `None` when any name's copies do not
/// fit in `u32`. A name on several rows (repeated in one list, or in both the
/// main deck and the sideboard) counts the sum of its rows; zero-count rows are ignored.
fn checked_name_counts<'a>(
    rows: impl IntoIterator<Item = (&'a str, u32)>,
) -> Option<HashMap<String, u32>> {
    let mut map: HashMap<String, u32> = HashMap::new();
    for (name, count) in rows.into_iter().filter(|&(_, count)| count > 0) {
        let total = map.entry(name.to_owned()).or_insert(0);
        *total = total.checked_add(count)?;
    }
    Some(map)
}

/// Projects every companion copy held outside the editable partitions back into
/// `current_sideboard` before a BetweenGames sideboard submission, so the
/// published `current_main` + `current_sideboard` is exactly the registered pool
/// that `handle_submit_sideboard` checks against. Registered sideboards remain
/// immutable: legal post-board swaps are kept in `current_main`/`current_sideboard`.
///
/// The commander family is untouched: its dedicated companion is an external
/// slot that never joins a sideboard (CR 903.5e).
fn restore_revealed_sideboard_companions(state: &mut GameState) {
    match state.format_config.companion_slot() {
        CompanionSlot::CommanderFamily => return,
        CompanionSlot::SideboardOnly | CompanionSlot::LimitedPool => {}
    }

    // CR 100.4b: a Limited designation that was never revealed is a sideboard
    // card. The reveal window normally released it already; a game conceded
    // during the window did not get that far.
    crate::game::companion::close_companion_reveals(state);

    for pool in &mut state.deck_pools {
        // CR 400.11a + CR 100.4b: the revealed companion was one card from
        // outside the game, either a sideboard card or a Limited designation,
        // and both are sideboard cards between games.
        let Some(companion) = state
            .players
            .iter()
            .find(|player| player.id == pool.player)
            .and_then(|player| player.companion.as_ref())
        else {
            continue;
        };
        add_deck_copies(
            std::sync::Arc::make_mut(&mut pool.current_sideboard),
            &companion.card,
            1,
        );
    }
}

fn counts_to_entries(
    counts: &[DeckCardCount],
    card_faces: &HashMap<String, crate::types::card::CardFace>,
) -> Result<Vec<DeckEntry>, String> {
    let mut entries = Vec::new();
    for card in counts {
        if card.count == 0 {
            continue;
        }
        let face = card_faces
            .get(&card.name)
            .ok_or_else(|| format!("Unknown card in sideboard submission: {}", card.name))?;
        entries.push(DeckEntry {
            card: face.clone(),
            count: card.count,
        });
    }
    Ok(entries)
}

fn build_card_face_map(pool: &PlayerDeckPool) -> HashMap<String, crate::types::card::CardFace> {
    let mut faces = HashMap::new();
    for entry in pool
        .registered_main
        .iter()
        .chain(pool.registered_sideboard.iter())
        .chain(pool.registered_commander.iter())
        .chain(pool.registered_companion.iter())
    {
        faces
            .entry(entry.card.name.clone())
            .or_insert_with(|| entry.card.clone());
    }
    faces
}

fn companion_for_rebuild(pool: &PlayerDeckPool, companion_slot: CompanionSlot) -> Vec<DeckEntry> {
    if companion_slot != CompanionSlot::LimitedPool {
        return (*pool.registered_companion).clone();
    }
    // CR 100.4b + CR 702.139a/b: In Limited, the dedicated companion represents a physical
    // card set aside from the pool outside the main deck. Count all copies of the designated
    // companion across the registered pool (main + sideboard + companion) and subtract those
    // committed to the current main deck. If no copy remains outside the main deck, suppress
    // the outside-game companion designation.
    let mut rebuilt = Vec::new();
    for comp in pool.registered_companion.iter() {
        let total_registered: u32 = pool
            .registered_main
            .iter()
            .chain(pool.registered_sideboard.iter())
            .chain(pool.registered_companion.iter())
            .filter(|e| e.card.name == comp.card.name)
            .map(|e| e.count)
            .sum();
        let in_current_main: u32 = pool
            .current_main
            .iter()
            .filter(|e| e.card.name == comp.card.name)
            .map(|e| e.count)
            .sum();
        if total_registered > in_current_main {
            let mut entry = comp.clone();
            entry.count = 1;
            rebuilt.push(entry);
        }
    }
    rebuilt
}

fn deck_payload_from_current_pools(state: &GameState) -> Result<DeckPayload, String> {
    let p0 = state
        .deck_pools
        .iter()
        .find(|p| p.player == PlayerId(0))
        .ok_or_else(|| "Missing player 0 deck pool".to_string())?;
    let p1 = state
        .deck_pools
        .iter()
        .find(|p| p.player == PlayerId(1))
        .ok_or_else(|| "Missing player 1 deck pool".to_string())?;

    let seat_payload = |pool: &PlayerDeckPool| PlayerDeckPayload {
        main_deck: (*pool.current_main).clone(),
        sideboard: (*pool.current_sideboard).clone(),
        commander: (*pool.current_commander).clone(),
        companion: companion_for_rebuild(pool, state.format_config.companion_slot()),
        attraction_deck: (*pool.registered_attraction_deck).clone(),
        contraption_deck: (*pool.registered_contraption_deck).clone(),
        planar_deck: if pool.player == PlayerId(0) {
            (*pool.registered_planar_deck).clone()
        } else {
            Vec::new()
        },
        scheme_deck: (*pool.registered_scheme_deck).clone(),
        sticker_sheets: pool
            .registered_sticker_sheets
            .as_deref()
            .or_else(|| {
                state
                    .players
                    .iter()
                    .find(|player| player.id == pool.player)
                    .map(|player| &player.sticker_sheets)
            })
            .cloned()
            .unwrap_or_default(),
        signature_spell: (*pool.current_signature_spell).clone(),
        bracket_tier: pool.bracket_tier,
        estimated_bracket_tier: pool.estimated_bracket_tier,
        ..Default::default()
    };
    // Payload index n represents PlayerId(n + 2).
    let mut ai_pools: Vec<_> = state
        .deck_pools
        .iter()
        .filter(|pool| pool.player.0 >= 2)
        .collect();
    ai_pools.sort_unstable_by_key(|pool| pool.player);

    Ok(DeckPayload {
        player: seat_payload(p0),
        opponent: seat_payload(p1),
        ai_decks: ai_pools.into_iter().map(seat_payload).collect(),
        // cEDH bracket validation ran at game 1 setup; decks haven't
        // changed between games, so re-validation is unnecessary.
        ai_difficulties: vec![],
        booster_pack_pool: state.booster_pack_pool.as_deref().cloned(),
    })
}

pub fn handle_game_over_transition(state: &mut GameState) {
    if state.match_phase != MatchPhase::InGame {
        return;
    }

    let winner = match state.waiting_for {
        WaitingFor::GameOver { winner } => winner,
        _ => return,
    };

    let archenemy = crate::game::topology::archenemy(state);
    if state.match_config.match_type != MatchType::Bo3
        || (state.players.len() != 2 && archenemy.is_none())
    {
        state.match_phase = MatchPhase::Completed;
        return;
    }

    if let Some(archenemy) = archenemy {
        match winner {
            Some(winner) if winner == archenemy => {
                state.match_score.p0_wins = state.match_score.p0_wins.saturating_add(1)
            }
            Some(_) => state.match_score.p1_wins = state.match_score.p1_wins.saturating_add(1),
            None => state.match_score.draws = state.match_score.draws.saturating_add(1),
        }
    } else {
        match winner {
            Some(PlayerId(0)) => {
                state.match_score.p0_wins = state.match_score.p0_wins.saturating_add(1)
            }
            Some(PlayerId(1)) => {
                state.match_score.p1_wins = state.match_score.p1_wins.saturating_add(1)
            }
            Some(_) => {}
            None => state.match_score.draws = state.match_score.draws.saturating_add(1),
        }
    }

    let match_complete = state.match_score.p0_wins >= 2 || state.match_score.p1_wins >= 2;
    if match_complete {
        state.match_phase = MatchPhase::Completed;
        return;
    }

    state.match_phase = MatchPhase::BetweenGames;
    state.game_number = state.game_number.saturating_add(1);
    state.sideboard_submitted.clear();
    restore_revealed_sideboard_companions(state);
    state.next_game_chooser = if let Some(archenemy) = archenemy {
        Some(archenemy)
    } else {
        match winner {
            Some(w) => Some(opponent(w)),
            None => state
                .next_game_chooser
                .or(Some(state.current_starting_player)),
        }
    };
    state.set_waiting_for(between_games_sideboard_prompt(state, PlayerId(0)));
}

/// The game of the match whose position `state` holds: the game in progress,
/// or, between games, the game that just ended.
///
/// `handle_game_over_transition` numbers the next game as soon as one ends,
/// while the board and the log still hold the game that ended, and the
/// decisions taken before the restart (the sideboarding, CR 100.4, and the
/// loser's play/draw choice, CR 103.1) are made on that position. A match a
/// game's end completes keeps that game's number. One a trusted forfeit
/// completes between games
/// (`apply_trusted_match_forfeit`) keeps the number of a game that never
/// began, but no caller logs its events and a completed match asks no
/// decision.
pub fn game_on_board(state: &GameState) -> u8 {
    match state.match_phase {
        MatchPhase::InGame | MatchPhase::Completed => state.game_number,
        MatchPhase::BetweenGames => state.game_number.saturating_sub(1),
    }
}

/// Completes an unfinished two-seat best-of-three through a transport-trusted
/// match forfeit. This is intentionally not a `GameAction`: callers must bind
/// the forfeiting seat to authenticated transport identity before selecting the
/// closed cause.
pub fn apply_trusted_match_forfeit(
    state: &mut GameState,
    forfeiting_player: PlayerId,
    cause: MatchForfeitCause,
) -> Result<Vec<GameEvent>, String> {
    if state.match_config.match_type != MatchType::Bo3 {
        return Err("Match forfeits require a best-of-three match".to_string());
    }
    if state.players.len() != 2 {
        return Err("Match forfeits require exactly two players".to_string());
    }
    if state.match_phase == MatchPhase::Completed {
        return Err("Match is already complete".to_string());
    }
    let winner = match forfeiting_player {
        PlayerId(0) => PlayerId(1),
        PlayerId(1) => PlayerId(0),
        _ => return Err("Forfeiting player is not a match seat".to_string()),
    };

    // A match forfeit ends the match rather than manufacturing a current-game
    // elimination. Retain already-earned games and make the winner's clinch
    // explicit in the frozen score used by terminal presentation.
    if winner == PlayerId(0) {
        state.match_score.p0_wins = state.match_score.p0_wins.max(2);
    } else {
        state.match_score.p1_wins = state.match_score.p1_wins.max(2);
    }
    state.match_phase = MatchPhase::Completed;
    state.match_forfeit_result = Some(MatchForfeitResult {
        winner,
        forfeiting_player,
        cause,
    });
    state.sideboard_submitted.clear();
    state.next_game_chooser = None;
    state.set_waiting_for(WaitingFor::GameOver {
        winner: Some(winner),
    });

    // The admitted, recorded match forfeit is a terminal authority of its own.
    // Retire the abandoned resolution here, outside any active resolver, without
    // manufacturing a game result or running the spell's remaining instructions.
    super::elimination::retire_finished_game_resolution(state);

    // CR 104.1 + CR 723.1: a match forfeit does not go through
    // `elimination::end_game`, so it ends player control itself.
    crate::game::turn_control::end_all_player_control(state);
    // A trusted match forfeit changes the delivered rules state outside the action boundary
    // (no `apply` wraps it), and the revision is the clients' staleness key, so the forfeit
    // advances it itself.
    crate::game::public_state::bump_state_revision(state);
    // For the same reason it reconciles the prompts itself: a finished match
    // asks nobody for a decision, so the interrupted prompt's slot must go.
    crate::game::interaction::ensure_interaction_authority(state);

    Ok(vec![GameEvent::GameOver {
        winner: Some(winner),
    }])
}

/// Games a seat must win to take a two-seat match of `match_type`.
fn wins_to_take_match(match_type: MatchType) -> u8 {
    match match_type {
        MatchType::Bo1 => 1,
        MatchType::Bo3 => 2,
    }
}

/// Ends a two-seat match with an outcome the organized event decided outside
/// the game, such as a drop that settled the pairing before the match's own
/// result was recorded. The event's outcome supersedes the games', so unlike
/// [`apply_trusted_match_forfeit`] it also applies to a match the games already
/// completed, and it may name no winner (an event that ended with the match
/// unresolved). Games already won stay in the score as the match's history; a
/// named winner is credited with the games needed to take the match.
///
/// Like a forfeit this is not a `GameAction`: only a transport that holds the
/// event's settlement may apply it. Returns no events when the state already
/// shows this outcome.
pub fn apply_trusted_match_settlement(
    state: &mut GameState,
    winner: Option<PlayerId>,
) -> Result<Vec<GameEvent>, String> {
    if state.players.len() != 2 {
        return Err("Match settlements require exactly two players".to_string());
    }
    let forfeiting_player = match winner {
        Some(PlayerId(0)) => Some(PlayerId(1)),
        Some(PlayerId(1)) => Some(PlayerId(0)),
        Some(_) => return Err("Settled winner is not a match seat".to_string()),
        None => None,
    };
    if state.match_phase == MatchPhase::Completed
        && state.waiting_for == (WaitingFor::GameOver { winner })
    {
        return Ok(Vec::new());
    }

    let needed = wins_to_take_match(state.match_config.match_type);
    match winner {
        Some(PlayerId(0)) => state.match_score.p0_wins = state.match_score.p0_wins.max(needed),
        Some(_) => state.match_score.p1_wins = state.match_score.p1_wins.max(needed),
        None => {}
    }
    state.match_phase = MatchPhase::Completed;
    state.match_forfeit_result =
        winner
            .zip(forfeiting_player)
            .map(|(winner, forfeiting_player)| MatchForfeitResult {
                winner,
                forfeiting_player,
                cause: MatchForfeitCause::EventSettlement,
            });
    state.sideboard_submitted.clear();
    state.next_game_chooser = None;
    state.set_waiting_for(WaitingFor::GameOver { winner });

    // The settlement is a terminal authority of its own, entered outside any
    // active resolver, as `apply_trusted_match_forfeit` is.
    super::elimination::retire_game_resolution(state);
    // CR 104.1 + CR 723.1: the match is over, so player control ends with it.
    crate::game::turn_control::end_all_player_control(state);
    // Outside the action boundary: advance the clients' staleness key and
    // reconcile the prompts here, as the forfeit does.
    crate::game::public_state::bump_state_revision(state);
    crate::game::interaction::ensure_interaction_authority(state);

    Ok(vec![GameEvent::GameOver { winner }])
}

/// CR 100.2a / CR 100.4a / CR 100.5: the size bounds a between-games
/// submission must satisfy for `player`.
///
/// Single authority for the sideboarding gate: `handle_submit_sideboard`
/// validates against it, and `WaitingFor::BetweenGamesSideboard` publishes it
/// so the client's submit button enforces the engine's own predicate rather
/// than a reimplementation of it.
///
/// Returns `(min_main_deck_size, max_sideboard_size)`; a `None` sideboard cap
/// means the format imposes none.
pub(crate) fn sideboard_submission_bounds(
    state: &GameState,
    player: PlayerId,
) -> (u32, Option<u32>) {
    // CR 100.2a / CR 100.2b: `deck_size.min_cards()` is the floor of the
    // format's `DeckSizeRule`, and CR 100.5 adds that there is no maximum deck
    // size for non-Commander decks (the `Minimum` variant). Sideboarding is
    // therefore not a one-for-one swap: under a `Minimum` rule a player who
    // registered 60/15 may legally present 61, 70, or all 75 cards in their
    // main deck. The registered total bounds the *pool* (checked separately),
    // never the main-deck size.
    //
    // Clamping to the registered total keeps the floor satisfiable: a match
    // whose deck was registered below the format minimum (scenario decks, and
    // any deck the session admitted without a legality gate) would otherwise
    // have no legal submission at all, softlocking the between-games step. The
    // clamp still forbids shrinking the deck below what was already in play,
    // which is the property the minimum exists to protect.
    let registered_main_total = state
        .deck_pools
        .iter()
        .find(|p| p.player == player)
        .map_or(0, |pool| total_count(&pool.registered_main));
    let min_main_deck_size =
        u32::from(state.format_config.deck_size.min_cards()).min(registered_main_total);

    // CR 100.4a: the sideboard cap is per-format. `Forbidden` formats (the
    // Commander family) have no sideboard at all, which bounds it at zero and
    // therefore pins the whole pool in the main deck.
    let max_sideboard_size = match state.format_config.sideboard_policy {
        SideboardPolicy::Forbidden => Some(0),
        SideboardPolicy::Limited(max) => Some(max),
        SideboardPolicy::Unlimited => None,
    };

    (min_main_deck_size, max_sideboard_size)
}

/// Build the between-games prompt for `player`, stamping the submission bounds
/// the client gates on.
fn between_games_sideboard_prompt(state: &GameState, player: PlayerId) -> WaitingFor {
    let (min_main_deck_size, max_sideboard_size) = sideboard_submission_bounds(state, player);
    WaitingFor::BetweenGamesSideboard {
        player,
        game_number: state.game_number,
        score: state.match_score,
        min_main_deck_size,
        max_sideboard_size,
    }
}

pub fn handle_submit_sideboard(
    state: &mut GameState,
    player: PlayerId,
    main: Vec<DeckCardCount>,
    sideboard: Vec<DeckCardCount>,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, String> {
    if state.match_phase != MatchPhase::BetweenGames {
        return Err("Cannot submit sideboard outside BetweenGames phase".to_string());
    }

    // Resolve the bounds before borrowing `state.deck_pools` mutably below.
    let (min_main_deck_size, max_sideboard_size) = sideboard_submission_bounds(state, player);

    let Some(pool) = state.deck_pools.iter_mut().find(|p| p.player == player) else {
        return Err("Deck pool not found for player".to_string());
    };

    // CR 100.2a / CR 100.2b + CR 100.5: the main deck must reach the minimum deck size. Counts
    // are client-supplied: an overflowing total is refused, never wrapped.
    let submitted_main_total = checked_count_total(main.iter().map(|card| card.count))
        .ok_or_else(|| "Main deck card count overflows".to_string())?;
    if submitted_main_total < min_main_deck_size {
        return Err(format!(
            "Main deck has {submitted_main_total} cards (minimum {min_main_deck_size})"
        ));
    }
    // CR 100.4a: the sideboard cap is per-format (fifteen cards in constructed play). Counts
    // are client-supplied: an overflowing total is refused, never wrapped.
    let submitted_sideboard_total = checked_count_total(sideboard.iter().map(|card| card.count))
        .ok_or_else(|| "Sideboard card count overflows".to_string())?;
    if let Some(max) = max_sideboard_size {
        if submitted_sideboard_total > max {
            return Err(format!(
                "Sideboard has {submitted_sideboard_total} cards (maximum {max})"
            ));
        }
    }

    // CR 100.4: a player may modify their deck with their sideboard between
    // games of a match. Phase validates the submission as a partition of the
    // registered match pool, so it must equal that pool exactly.
    let submitted_pool_map = checked_name_counts(
        main.iter()
            .chain(&sideboard)
            .map(|card| (card.name.as_str(), card.count)),
    )
    .ok_or_else(|| "Submitted card counts overflow".to_string())?;
    let registered_pool_map = checked_name_counts(
        pool.registered_main
            .iter()
            .chain(pool.registered_sideboard.iter())
            .chain(pool.registered_companion.iter())
            .map(|entry| (entry.card.name.as_str(), entry.count)),
    )
    .ok_or_else(|| "Registered card pool count overflows".to_string())?;
    if submitted_pool_map != registered_pool_map {
        return Err("Submitted main+sideboard must match registered card pool".to_string());
    }

    let face_map = build_card_face_map(pool);
    pool.current_main = std::sync::Arc::new(counts_to_entries(&main, &face_map)?);
    pool.current_sideboard = std::sync::Arc::new(counts_to_entries(&sideboard, &face_map)?);

    if !state.sideboard_submitted.contains(&player) {
        state.sideboard_submitted.push(player);
    }

    let waiting_for = if next_unsubmitted_sideboard_player(state).is_none() {
        if let Some(archenemy) = crate::game::topology::archenemy(state) {
            return restart_between_games_with_starting_player(state, archenemy, archenemy, events);
        }
        let chooser = state.next_game_chooser.unwrap_or(PlayerId(0));
        WaitingFor::BetweenGamesChoosePlayDraw {
            player: chooser,
            game_number: state.game_number,
            score: state.match_score,
        }
    } else {
        between_games_sideboard_prompt(
            state,
            next_unsubmitted_sideboard_player(state).unwrap_or_else(|| opponent(player)),
        )
    };
    state.set_waiting_for(waiting_for.clone());
    Ok(waiting_for)
}

fn restart_between_games_with_starting_player(
    state: &mut GameState,
    chooser: PlayerId,
    starting_player: PlayerId,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, String> {
    let payload = deck_payload_from_current_pools(state)?;

    let mut next_state = GameState::new(
        state.format_config.clone(),
        state.players.len() as u8,
        state.rng_seed.wrapping_add(state.game_number as u64 + 1),
    );
    // The next game replaces this one in place (same match, same client session): continue
    // the replaced state's revision, so no later snapshot repeats one already used.
    // `start_game_with_starting_player` and the outer action boundary then advance it.
    next_state.state_revision = state.state_revision;
    // Same reason for the priority-window counter: a later window must not repeat a value this
    // session already published.
    next_state.priority_windows_opened = state.priority_windows_opened;
    // CR 732.2a: the between-games rebuild is a fresh `GameState::new` (loop_detection
    // defaults Off), so adopt the match config through the single authority — a raw
    // `next_state.match_config = …` would copy the struct but leave the runtime
    // `loop_detection` flag at the default, silently dropping the opt-in for game 2/3 of
    // a Bo3 (and archenemy restarts). `set_match_config` projects it, keeping the
    // detector setting consistent and immutable across every game of the match (#4603).
    next_state.set_match_config(state.match_config);
    next_state.match_phase = MatchPhase::InGame;
    next_state.match_score = state.match_score;
    next_state.game_record = super::game_record::carried_to_next_game(state);
    next_state.game_number = state.game_number;
    next_state.current_starting_player = starting_player;
    // If the game is drawn, this chooser gets to choose again. Archenemy fixes
    // the chooser/starter to the archenemy per CR 904.6.
    next_state.next_game_chooser = Some(chooser);
    // Debug capability is a property of the match, not of a single game: it is
    // derived once (from the sandbox format flag, or from a single-user server
    // instance) and must survive this rebuild exactly as `match_config` does.
    // `GameState::new` defaults these to false/empty, so without an explicit
    // carry the sandbox panel silently stops working from game 2 onward.
    // Revocations are preserved because this is a continuation of the same
    // match — unlike `GameSession::rebuild_pregame_state`, which resets them
    // because it builds a fresh pregame context.
    //
    // A verbatim carry, not a re-derivation: this is engine state continuity
    // and must stay ignorant of the server's deployment shape. Re-seeding from
    // `format_config.allow_debug_actions` here would work for sandbox games and
    // would silently break desktop solo, whose flag is false.
    //
    // No CR annotation: debug capability implements no game rule (see
    // `visibility.rs` — "CR is silent; this is an out-of-game capability").
    // In particular this is NOT covered by the CR 732.2a note above.
    next_state.debug_mode = state.debug_mode;
    next_state.debug_permitted = state.debug_permitted.clone();

    // Interaction authority is likewise a property of the match, not of a single
    // game, and has the identical failure shape: `GameState::new` leaves
    // `interaction_session_id` as `None`, and while it is unset
    // `derive_viewer_interaction` yields no opportunities at all — so without this
    // carry every interaction surface silently goes dark from game 2 onward.
    //
    // Captured before the rebuild overwrites `state`, and re-applied after
    // `waiting_for` is final (below) rather than copied field-by-field, so the
    // slots the engine binds match the new game's pause.
    let interaction_session = state.interaction_session_id.clone();

    // The card database is a property of the engine instance, not of a single
    // game, and `GameState::new` leaves the `#[serde(skip)]` handle as `None`.
    // Without this carry every later game of the match loses its whole-corpus
    // draw source — the Momir Basic emblem's `{X}` ability (CR 707.2 + CR 202.3)
    // resolves to no token — and the database-derived registries below are
    // never rebuilt.
    next_state.card_db = state.card_db.clone();
    next_state.card_identity_rules = state.card_identity_rules;
    next_state.copied_card_data = state.copied_card_data;

    load_next_game_decks(&mut next_state, &payload, &state.deck_pools);
    for (next, current) in next_state.players.iter_mut().zip(&state.players) {
        next.sleeve = current.sleeve;
    }
    // `load_next_game_decks` (through `load_decks`) resets the booster shelf, and the hydration below
    // stocks one only when it is empty. Carry it for every source, set products
    // and Cube alike, before hydrating so game one's shelf is kept. Whether a
    // game stocks one depends only on the registered deck pools, sideboards
    // included, which sideboarding cannot extend; what it holds comes from the
    // card database and `booster_pack_pool`, neither of which changes within a
    // match. Game one's shelf (for set products, game one's seeded sample of
    // sets) therefore still serves every later game, and without it a pack
    // opener in game two opens nothing. A restore of a later game re-stocks
    // set products from that game's own seed, so its sample of sets can differ
    // from the carried one. The shelf is `#[serde(skip)]` and outside state
    // identity, and either sample is an equally random draw of sets.
    next_state.booster_shelf = state.booster_shelf.clone();
    // Hydrate game two exactly as the canonical init hydrates game one: printed
    // faces (`back_face` for DFCs), the Conjure / meld / card-name registries,
    // and the full-corpus creature subtype vocabulary are all `#[serde(skip)]`
    // or reset by `GameState::new`. The payload synthesis half of
    // `load_and_hydrate_decks` is deliberately skipped — the pools already hold
    // game one's synthesized decks. A game built without a database (tests)
    // had nothing to hydrate in game one either.
    if let Some(db) = next_state.card_db.clone() {
        hydrate_loaded_game_from_card_db(&mut next_state, &db);
    }
    // Standing preferences belong to the match's actors; interruption latches
    // and pending pass cycles belong only to the replaced game. Phase stops are
    // actor-keyed and carry over with the mode. A live AutoPass does not: it
    // ends first, so the mode held before it is the one carried.
    let seats: Vec<PlayerId> = state.priority_passing_modes.keys().copied().collect();
    for seat in seats {
        state.end_standing_auto_pass(seat);
    }
    // The end of the game is an expiry boundary for every seat, and the count
    // carries on, so an Auto-pass pick made in the replaced game can never match
    // the next game's count.
    let everyone: Vec<PlayerId> = state.players.iter().map(|player| player.id).collect();
    for seat in everyone {
        state.cross_auto_pass_boundary(seat);
    }
    for (next, current) in next_state.players.iter_mut().zip(&state.players) {
        next.auto_pass_boundary = current.auto_pass_boundary;
    }
    next_state.priority_passing_modes = std::mem::take(&mut state.priority_passing_modes);
    next_state.phase_stops = std::mem::take(&mut state.phase_stops);
    let start = super::engine::start_game_with_starting_player(&mut next_state, starting_player);
    events.extend(start.events);

    let waiting_for = start.waiting_for.clone();
    *state = next_state;
    state.set_waiting_for(waiting_for.clone());
    if let Some(session) = interaction_session {
        // Same `debug_assert` discipline as `ensure_interaction_authority`: the only
        // failure is decimal-serial exhaustion, which must not fail a live match.
        let bound = super::interaction::bind_interaction_authority(state, session);
        debug_assert!(bound.is_ok(), "between-games interaction rebind failed");
    }
    Ok(waiting_for)
}

pub fn handle_choose_play_draw(
    state: &mut GameState,
    chooser: PlayerId,
    play_first: bool,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, String> {
    if state.match_phase != MatchPhase::BetweenGames {
        return Err("Cannot choose play/draw outside BetweenGames phase".to_string());
    }
    let expected_chooser = state.next_game_chooser.unwrap_or(PlayerId(0));
    if chooser != expected_chooser {
        return Err("Only the designated chooser may choose play/draw".to_string());
    }

    let starting_player = if play_first {
        chooser
    } else {
        opponent(chooser)
    };
    restart_between_games_with_starting_player(state, chooser, starting_player, events)
}

/// CR 103.1: the chooser decides which candidate takes the first turn. The
/// chooser is latched as `next_game_chooser` first: if this game is a draw,
/// the same player chooses again (CR 103.1). Game one runs in place; there is
/// no between-games rebuild.
pub fn handle_choose_starting_player(
    state: &mut GameState,
    chooser: PlayerId,
    candidates: &[PlayerId],
    chosen: PlayerId,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, String> {
    if !candidates.contains(&chosen) {
        return Err("Chosen player is not a candidate to take the first turn".to_string());
    }
    state.next_game_chooser = Some(chooser);
    let start = super::engine::start_game_with_starting_player(state, chosen);
    events.extend(start.events);
    Ok(start.waiting_for)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::deck_loading::load_deck_into_state;
    use crate::game::deck_loading::PlayerDeckPayload;
    use crate::game::derived_views::ClientGameStateRef;
    use crate::game::engine::{
        apply, apply_as_current, start_game, start_game_skip_mulligan,
        start_game_winner_plays_first, start_game_with_starting_player,
    };
    use crate::game::stickers::{available_sticker_candidates, sticker_registration};
    use crate::test_support::shared_card_db;
    use crate::types::ability::ControlWindow;
    use crate::types::actions::{GameAction, MulliganChoice};
    use crate::types::card::CardFace;
    use crate::types::card_type::{CardType, CoreType};
    use crate::types::format::FormatConfig;
    use crate::types::game_state::{
        ActivePlayerControl, CompanionDeclaration, PersistedGameState,
        PersistedRestoreFinalization, ScheduledTurnControl, TrustedGameStateEnvelope,
    };
    use crate::types::mana::ManaCost;
    use crate::types::stickers::StickerKind;
    use std::collections::BTreeSet;

    fn basic_land(name: &str) -> CardFace {
        CardFace {
            name: name.to_string(),
            mana_cost: ManaCost::NoCost,
            card_type: CardType {
                supertypes: vec![],
                core_types: vec![CoreType::Land],
                subtypes: vec!["Plains".to_string()],
            },
            power: None,
            toughness: None,
            loyalty: None,
            defense: None,
            oracle_text: None,
            non_ability_text: None,
            flavor_name: None,
            keywords: vec![],
            abilities: vec![],
            triggers: vec![],
            static_abilities: vec![],
            replacements: vec![],
            cleave_variant: None,
            color_override: None,
            color_identity: vec![],
            scryfall_oracle_id: None,
            modal: None,
            additional_cost: None,
            strive_cost: None,
            casting_restrictions: vec![],
            casting_options: vec![],
            solve_condition: None,
            parse_warnings: vec![],
            brawl_commander: false,
            is_commander: false,
            is_oathbreaker: false,
            deck_copy_limit: None,
            deck_size_override: None,
            pregame_color_choice: None,
            metadata: Default::default(),
            rarities: Default::default(),
            attraction_lights: vec![],
        }
    }

    fn entry(name: &str, count: u32) -> DeckEntry {
        DeckEntry {
            card: basic_land(name),
            count,
        }
    }

    fn plane_entry(name: &str, count: u32) -> DeckEntry {
        let mut card = basic_land(name);
        card.card_type.core_types = vec![CoreType::Plane];
        card.card_type.subtypes = Vec::new();
        DeckEntry { card, count }
    }

    /// A forfeit interrupts whoever was being asked for a decision. No prompt
    /// may outlive the match: deriving a viewer's interaction from the finished
    /// state checks that the bound slots match it.
    #[test]
    fn a_trusted_match_forfeit_retires_the_interrupted_prompt() {
        for cause in [
            MatchForfeitCause::MatchConcede,
            MatchForfeitCause::HostKick,
            MatchForfeitCause::DisconnectedForfeit,
        ] {
            let mut state = GameState::new_two_player(7);
            state.match_config.match_type = MatchType::Bo3;
            state.waiting_for = WaitingFor::Priority {
                player: PlayerId(0),
            };
            crate::game::interaction::bind_interaction_authority(
                &mut state,
                crate::types::interaction::InteractionSessionId("forfeit-test".to_string()),
            )
            .expect("bind");
            assert_eq!(
                state.active_interaction_slots.len(),
                1,
                "reach guard: a player is being asked for a decision"
            );

            apply_trusted_match_forfeit(&mut state, PlayerId(1), cause).expect("forfeit");

            assert!(state.active_interaction_slots.is_empty(), "{cause:?}");
            crate::game::interaction::derive_viewer_interaction(&state, &state, PlayerId(0));
        }
    }

    #[test]
    fn bo3_progression_reaches_match_completion() {
        let mut state = GameState::new_two_player(7);
        state.match_config.match_type = MatchType::Bo3;
        state.match_phase = MatchPhase::InGame;

        state.waiting_for = WaitingFor::GameOver {
            winner: Some(PlayerId(0)),
        };
        handle_game_over_transition(&mut state);
        assert_eq!(state.match_phase, MatchPhase::BetweenGames);
        assert_eq!(state.match_score.p0_wins, 1);
        assert_eq!(state.match_score.p1_wins, 0);
        assert_eq!(state.game_number, 2);
        assert_eq!(state.next_game_chooser, Some(PlayerId(1)));

        state.match_phase = MatchPhase::InGame;
        state.waiting_for = WaitingFor::GameOver {
            winner: Some(PlayerId(1)),
        };
        handle_game_over_transition(&mut state);
        assert_eq!(state.match_phase, MatchPhase::BetweenGames);
        assert_eq!(state.match_score.p0_wins, 1);
        assert_eq!(state.match_score.p1_wins, 1);
        assert_eq!(state.game_number, 3);
        assert_eq!(state.next_game_chooser, Some(PlayerId(0)));

        state.match_phase = MatchPhase::InGame;
        state.waiting_for = WaitingFor::GameOver {
            winner: Some(PlayerId(0)),
        };
        handle_game_over_transition(&mut state);
        assert_eq!(state.match_phase, MatchPhase::Completed);
        assert_eq!(state.match_score.p0_wins, 2);
        assert_eq!(state.match_score.p1_wins, 1);
    }

    #[test]
    fn trusted_match_concede_completes_bo3_without_entering_sideboarding() {
        let mut state = GameState::new_two_player(7);
        state.match_config.match_type = MatchType::Bo3;
        state.match_score.p0_wins = 1;
        state.sideboard_submitted = vec![PlayerId(0)];
        let before = state.state_revision;

        let events =
            apply_trusted_match_forfeit(&mut state, PlayerId(0), MatchForfeitCause::MatchConcede)
                .expect("two-seat Bo3 match concede is trusted");

        assert!(state.state_revision > before);
        assert_eq!(state.match_phase, MatchPhase::Completed);
        assert_eq!(state.match_score.p0_wins, 1);
        assert_eq!(state.match_score.p1_wins, 2);
        assert!(state.sideboard_submitted.is_empty());
        assert_eq!(
            state.waiting_for,
            WaitingFor::GameOver {
                winner: Some(PlayerId(1))
            }
        );
        assert_eq!(
            state.match_forfeit_result,
            Some(MatchForfeitResult {
                winner: PlayerId(1),
                forfeiting_player: PlayerId(0),
                cause: MatchForfeitCause::MatchConcede,
            })
        );
        assert_eq!(
            events,
            vec![GameEvent::GameOver {
                winner: Some(PlayerId(1))
            }]
        );
    }

    /// CR 723.1: a two-seat game in a live match with one player-control effect
    /// over the active seat. The controller is deliberately *not* the active
    /// player: a latch whose controller is the active seat routes every seat to
    /// itself and reads identically to no latch at all.
    fn state_with_live_player_control(match_type: MatchType) -> GameState {
        let mut state = GameState::new_two_player(7);
        state.match_config.match_type = match_type;
        state.match_phase = MatchPhase::InGame;

        let target_player = state.active_player;
        let controller = opponent(target_player);
        state.scheduled_turn_controls.push(ScheduledTurnControl {
            target_player,
            controller,
            timestamp: 1,
            grant_extra_turn_after: false,
            window: ControlWindow::NextTurn,
        });
        state.active_full_turn_control = Some(ActivePlayerControl {
            controller,
            timestamp: 1,
        });
        crate::game::turn_control::recompute_active_player_control(&mut state);

        assert_ne!(
            controller, state.active_player,
            "reach guard: a latch controlling the active seat is invisible to every routed read"
        );
        assert_eq!(
            state.match_phase,
            MatchPhase::InGame,
            "reach guard: the transition's `match_phase` guard is passable"
        );
        assert_eq!(
            state.turn_decision_controller,
            Some(controller),
            "reach guard: CR 723.1 control is live before the game ends"
        );
        state
    }

    /// CR 104.1 + CR 723.1: no player-control effect survives the game, in any of
    /// the places one is recorded. `clause` names what the calling row discriminates.
    fn assert_no_control_survives(state: &GameState, clause: &str) {
        assert_eq!(
            state.turn_decision_controller, None,
            "a decision controller outlived the game (clause: {clause})"
        );
        assert_eq!(
            state.turn_decision_control_timestamp, None,
            "a control timestamp outlived the game (clause: {clause})"
        );
        assert_eq!(
            state.active_full_turn_control, None,
            "a full-turn control window outlived the game (clause: {clause})"
        );
        assert_eq!(
            state.active_combat_phase_control, None,
            "a combat-phase control window outlived the game (clause: {clause})"
        );
        assert!(
            state.scheduled_turn_controls.is_empty(),
            "a scheduled control outlived the game (clause: {clause})"
        );
    }

    /// CR 104.1 + CR 723.1: a match forfeit does not go through
    /// `elimination::end_game`, so it ends player control itself.
    #[test]
    fn a_trusted_match_forfeit_ends_player_control() {
        let mut state = state_with_live_player_control(MatchType::Bo3);

        let events =
            apply_trusted_match_forfeit(&mut state, PlayerId(0), MatchForfeitCause::MatchConcede)
                .expect("two-seat Bo3 match concede is trusted");

        assert_eq!(
            events.len(),
            1,
            "reach guard: the forfeit ran and emitted its game-over event"
        );
        assert!(
            state.match_forfeit_result.is_some(),
            "reach guard: the forfeit recorded its result"
        );
        assert_eq!(
            state.waiting_for,
            WaitingFor::GameOver {
                winner: Some(PlayerId(1))
            },
            "reach guard: the forfeit parked the terminal wait"
        );
        assert!(
            state.game_end.is_none(),
            "reach guard: a forfeit never routes through `end_game`"
        );
        assert_no_control_survives(
            &state,
            "the teardown's call in `apply_trusted_match_forfeit`",
        );
    }

    #[test]
    fn trusted_match_forfeit_rejects_non_bo3_and_completed_matches_without_mutation() {
        let mut state = GameState::new_two_player(7);
        let before = state.clone();
        assert!(apply_trusted_match_forfeit(
            &mut state,
            PlayerId(0),
            MatchForfeitCause::MatchConcede,
        )
        .is_err());
        assert_eq!(state, before);

        state.match_config.match_type = MatchType::Bo3;
        state.match_phase = MatchPhase::Completed;
        let before = state.clone();
        assert!(apply_trusted_match_forfeit(
            &mut state,
            PlayerId(0),
            MatchForfeitCause::MatchConcede,
        )
        .is_err());
        assert_eq!(state, before);
    }

    /// A completed Bo3 the games gave seat 0, as the engine leaves it.
    fn bo3_won_by_seat_zero() -> GameState {
        let mut state = GameState::new_two_player(7);
        state.match_config.match_type = MatchType::Bo3;
        state.match_phase = MatchPhase::Completed;
        state.match_score.p0_wins = 2;
        state.match_score.p1_wins = 1;
        state.waiting_for = WaitingFor::GameOver {
            winner: Some(PlayerId(0)),
        };
        state
    }

    #[test]
    fn a_settlement_replaces_the_outcome_of_a_completed_match() {
        let mut state = bo3_won_by_seat_zero();
        let before = state.state_revision;

        let events = apply_trusted_match_settlement(&mut state, Some(PlayerId(1)))
            .expect("a two-seat match can be settled");

        assert_eq!(
            events,
            vec![GameEvent::GameOver {
                winner: Some(PlayerId(1))
            }]
        );
        assert_eq!(
            state.waiting_for,
            WaitingFor::GameOver {
                winner: Some(PlayerId(1))
            }
        );
        assert_eq!(state.match_phase, MatchPhase::Completed);
        // The games won stay as history; the settled winner takes the match.
        assert_eq!(state.match_score.p0_wins, 2);
        assert_eq!(state.match_score.p1_wins, 2);
        assert_eq!(
            state.match_forfeit_result,
            Some(MatchForfeitResult {
                winner: PlayerId(1),
                forfeiting_player: PlayerId(0),
                cause: MatchForfeitCause::EventSettlement,
            })
        );
        assert!(state.state_revision > before);
    }

    #[test]
    fn a_settlement_credits_the_games_a_bo1_needs() {
        let mut state = GameState::new_two_player(7);
        state.match_config.match_type = MatchType::Bo1;

        apply_trusted_match_settlement(&mut state, Some(PlayerId(0))).expect("settled");

        assert_eq!(state.match_score.p0_wins, 1);
        assert_eq!(state.match_score.p1_wins, 0);
        assert_eq!(state.match_phase, MatchPhase::Completed);
    }

    #[test]
    fn a_settlement_without_a_winner_ends_a_game_in_progress() {
        let mut state = GameState::new_two_player(7);
        state.match_config.match_type = MatchType::Bo3;
        state.match_score.p0_wins = 1;
        let score = state.match_score;

        let events = apply_trusted_match_settlement(&mut state, None).expect("settled");

        assert_eq!(events, vec![GameEvent::GameOver { winner: None }]);
        assert_eq!(state.waiting_for, WaitingFor::GameOver { winner: None });
        assert_eq!(state.match_phase, MatchPhase::Completed);
        assert_eq!(state.match_score, score);
        assert_eq!(state.match_forfeit_result, None);
    }

    #[test]
    fn a_settlement_matching_the_outcome_changes_nothing() {
        let mut state = bo3_won_by_seat_zero();
        let before = state.clone();

        let events =
            apply_trusted_match_settlement(&mut state, Some(PlayerId(0))).expect("settled");

        assert!(events.is_empty());
        assert_eq!(state, before);
    }

    #[test]
    fn a_settlement_rejects_a_winner_outside_the_match_without_mutation() {
        let mut state = bo3_won_by_seat_zero();
        let before = state.clone();

        assert!(apply_trusted_match_settlement(&mut state, Some(PlayerId(2))).is_err());
        assert_eq!(state, before);
    }

    #[test]
    fn draw_keeps_existing_chooser() {
        let mut state = GameState::new_two_player(9);
        state.match_config.match_type = MatchType::Bo3;
        state.match_phase = MatchPhase::InGame;
        state.next_game_chooser = Some(PlayerId(1));
        state.current_starting_player = PlayerId(0);
        state.waiting_for = WaitingFor::GameOver { winner: None };

        handle_game_over_transition(&mut state);

        assert_eq!(state.match_phase, MatchPhase::BetweenGames);
        assert_eq!(state.match_score.draws, 1);
        assert_eq!(state.next_game_chooser, Some(PlayerId(1)));
    }

    #[test]
    fn sideboard_validation_rejects_bad_submissions() {
        let mut state = GameState::new_two_player(3);
        state.match_phase = MatchPhase::BetweenGames;
        state.deck_pools = vec![PlayerDeckPool {
            player: PlayerId(0),
            registered_main: std::sync::Arc::new(vec![entry("A", 2)]),
            registered_sideboard: std::sync::Arc::new(vec![entry("B", 1)]),
            current_main: std::sync::Arc::new(vec![entry("A", 2)]),
            current_sideboard: std::sync::Arc::new(vec![entry("B", 1)]),
            ..Default::default()
        }];

        let mut events = Vec::new();
        // CR 100.2a: shrinking the main deck below the minimum is illegal. The
        // minimum here is the registered 2 (clamped down from Standard's 60),
        // so dropping to 1 main card must be rejected. The pool is kept intact
        // so this isolates the minimum check from the pool-equality check.
        let below_minimum = handle_submit_sideboard(
            &mut state,
            PlayerId(0),
            vec![DeckCardCount {
                name: "A".to_string(),
                count: 1,
            }],
            vec![
                DeckCardCount {
                    name: "A".to_string(),
                    count: 1,
                },
                DeckCardCount {
                    name: "B".to_string(),
                    count: 1,
                },
            ],
            &mut events,
        );
        assert_eq!(
            below_minimum,
            Err("Main deck has 1 cards (minimum 2)".to_string())
        );

        let bad_pool = handle_submit_sideboard(
            &mut state,
            PlayerId(0),
            vec![DeckCardCount {
                name: "A".to_string(),
                count: 2,
            }],
            vec![DeckCardCount {
                name: "C".to_string(),
                count: 1,
            }],
            &mut events,
        );
        assert!(bad_pool.is_err());
    }

    /// CR 100.2a + CR 100.5: under a `DeckSizeRule::Minimum` rule
    /// `deck_size.min_cards()` is a floor, not an exact size, so a player may
    /// side a card *in* without siding one out and submit a larger main deck
    /// than they registered. This is the case the old exact-equality check
    /// rejected.
    #[test]
    fn sideboard_accepts_main_deck_larger_than_registered() {
        let mut state = GameState::new_two_player(3);
        state.match_phase = MatchPhase::BetweenGames;
        state.deck_pools = vec![PlayerDeckPool {
            player: PlayerId(0),
            registered_main: std::sync::Arc::new(vec![entry("A", 2)]),
            registered_sideboard: std::sync::Arc::new(vec![entry("B", 1)]),
            current_main: std::sync::Arc::new(vec![entry("A", 2)]),
            current_sideboard: std::sync::Arc::new(vec![entry("B", 1)]),
            ..Default::default()
        }];

        let mut events = Vec::new();
        let accepted = handle_submit_sideboard(
            &mut state,
            PlayerId(0),
            vec![
                DeckCardCount {
                    name: "A".to_string(),
                    count: 2,
                },
                DeckCardCount {
                    name: "B".to_string(),
                    count: 1,
                },
            ],
            Vec::new(),
            &mut events,
        );
        assert!(accepted.is_ok(), "{accepted:?}");

        let pool = &state.deck_pools[0];
        assert_eq!(total_count(&pool.current_main), 3);
        assert!(pool.current_sideboard.is_empty());
    }

    /// CR 100.4a: the sideboard may not exceed the format's cap. Standard is
    /// `Limited(15)`, so a 16-card sideboard is rejected even though the
    /// combined pool matches what was registered.
    #[test]
    fn sideboard_rejects_submission_over_the_format_cap() {
        let mut state = GameState::new_two_player(3);
        state.match_phase = MatchPhase::BetweenGames;
        state.deck_pools = vec![PlayerDeckPool {
            player: PlayerId(0),
            registered_main: std::sync::Arc::new(vec![entry("A", 60), entry("B", 16)]),
            registered_sideboard: std::sync::Arc::new(vec![]),
            current_main: std::sync::Arc::new(vec![entry("A", 60), entry("B", 16)]),
            current_sideboard: std::sync::Arc::new(vec![]),
            ..Default::default()
        }];

        let mut events = Vec::new();
        let over_cap = handle_submit_sideboard(
            &mut state,
            PlayerId(0),
            vec![DeckCardCount {
                name: "A".to_string(),
                count: 60,
            }],
            vec![DeckCardCount {
                name: "B".to_string(),
                count: 16,
            }],
            &mut events,
        );
        assert!(over_cap.is_err());
    }

    #[test]
    fn bo3_game_one_chooser_is_randomized() {
        let mut saw_p0 = false;
        let mut saw_p1 = false;

        for seed in 0..64u64 {
            let mut state = GameState::new_two_player(seed);
            state.match_config.match_type = MatchType::Bo3;
            state.game_number = 1;
            let _ = start_game(&mut state);
            // CR 103.1: the contest decides who chooses.
            let WaitingFor::ChooseStartingPlayer { player, .. } = state.waiting_for else {
                panic!("the start rests at the CR 103.1 choice");
            };
            if player == PlayerId(0) {
                saw_p0 = true;
            }
            if player == PlayerId(1) {
                saw_p1 = true;
            }
            if saw_p0 && saw_p1 {
                break;
            }
        }

        assert!(saw_p0 && saw_p1);
    }

    #[test]
    fn sleeves_survive_between_games_rebuild() {
        use crate::types::sleeve::{SleeveColor, SleevePattern, SleeveRef};

        let mut state = GameState::new_two_player(11);
        state.match_config.match_type = MatchType::Bo3;
        let db = crate::test_support::shared_card_db();
        let sleeves = [
            (SleevePattern::Panel, 0x171e2a),
            (SleevePattern::Slash, 0x763137),
        ]
        .map(|(pattern, color)| {
            Some(SleeveRef::Pattern {
                pattern,
                color: SleeveColor::from_rgb(color),
            })
        });
        let deck = |name, sleeve| PlayerDeckPayload {
            sleeve,
            main_deck: vec![DeckEntry {
                card: db.get_face_by_name(name).expect("basic land").clone(),
                count: 10,
            }],
            ..Default::default()
        };
        load_deck_into_state(
            &mut state,
            &DeckPayload {
                player: deck("Forest", sleeves[0]),
                opponent: deck("Island", sleeves[1]),
                ..Default::default()
            },
        );
        state.game_number = 2;
        state.match_phase = MatchPhase::BetweenGames;

        restart_between_games_with_starting_player(
            &mut state,
            PlayerId(1),
            PlayerId(1),
            &mut vec![],
        )
        .expect("game two starts");
        assert_eq!(state.game_number, 2);
        assert_eq!(state.match_phase, MatchPhase::InGame);
        for (player, sleeve) in state.players.iter().zip(sleeves) {
            assert_eq!(*player.sleeve.get(), sleeve);
        }
    }

    /// Each finished game of a match keeps its result through sideboarding and the next
    /// game. Neither a concession in the sideboarding window nor a match forfeit adds one.
    #[test]
    fn a_match_keeps_the_record_of_its_finished_games() {
        let seat = |main: &str, side: &str| PlayerDeckPayload {
            main_deck: vec![entry(main, 7)],
            sideboard: vec![entry(side, 1)],
            ..Default::default()
        };
        let mut state = GameState::new_two_player(11);
        state.match_config.match_type = MatchType::Bo3;
        let payload = DeckPayload {
            player: seat("P0", "P0SB"),
            opponent: seat("P1", "P1SB"),
            ..Default::default()
        };
        load_deck_into_state(&mut state, &payload);
        let _ = start_game_winner_plays_first(&mut state);

        let concede = |state: &mut GameState, player_id| {
            apply(state, player_id, GameAction::Concede { player_id }).expect("concede");
        };
        let results = |state: &GameState| -> Vec<(u8, Vec<PlayerId>)> {
            let record = state.game_record.get().as_ref().expect("a game has ended");
            record
                .finished
                .iter()
                .map(|game| (game.game_number, game.winners.clone()))
                .collect()
        };
        let shown = |state: &GameState| {
            crate::game::derived_views::derive_views(state, Some(PlayerId(0))).shown_result
        };
        let forfeit = |state: &GameState| {
            let mut state = state.clone();
            apply_trusted_match_forfeit(&mut state, PlayerId(0), MatchForfeitCause::MatchConcede)
                .expect("forfeit the match");
            state
        };
        let settle = |state: &GameState, winner| {
            let mut state = state.clone();
            apply_trusted_match_settlement(&mut state, winner).expect("settle the match");
            state
        };
        let first = (1, vec![PlayerId(0)]);

        assert!(
            forfeit(&state).game_record.is_none(),
            "a forfeit in game one"
        );

        concede(&mut state, PlayerId(1));
        assert_eq!(state.match_phase, MatchPhase::BetweenGames);
        assert_eq!(results(&state), std::slice::from_ref(&first));
        assert_eq!(shown(&state), Some(0));
        for decided in [forfeit(&state), settle(&state, None)] {
            assert_eq!(results(&decided), std::slice::from_ref(&first));
            assert_eq!(shown(&decided), None, "game one did not decide the match");
        }

        // `game_end` is not saved, so after a load only the match phase says that game one is
        // over.
        let saved = serde_json::to_string(&TrustedGameStateEnvelope::capture(state.clone()))
            .expect("save while sideboarding");
        let mut left_while_sideboarding = serde_json::from_str::<PersistedGameState>(&saved)
            .expect("read the save")
            .prepare_for_restore(PersistedRestoreFinalization::Immediate)
            .and_then(|prepared| prepared.finalize_immediately())
            .expect("restore");
        assert!(left_while_sideboarding.game_end.is_none());
        assert_eq!(
            left_while_sideboarding.match_phase,
            MatchPhase::BetweenGames
        );
        concede(&mut left_while_sideboarding, PlayerId(0));
        assert!(left_while_sideboarding.players[0].is_eliminated);
        assert_eq!(
            left_while_sideboarding.game_record.get(),
            state.game_record.get()
        );

        restart_between_games_with_starting_player(
            &mut state,
            PlayerId(1),
            PlayerId(1),
            &mut vec![],
        )
        .expect("game two starts");
        assert_eq!(results(&state), std::slice::from_ref(&first));
        let record = state.game_record.get().as_ref().expect("carried over");
        assert!(record.departures.is_empty(), "nobody has left game two");
        assert_eq!(shown(&state), None, "game two is being played");
        for decided in [forfeit(&state), settle(&state, None)] {
            assert_eq!(results(&decided), std::slice::from_ref(&first));
            assert_eq!(shown(&decided), None, "game one did not decide the match");
        }

        let mut won = state.clone();
        concede(&mut won, PlayerId(1));
        assert_eq!(won.match_phase, MatchPhase::Completed);
        assert_eq!(results(&won), [first.clone(), (2, vec![PlayerId(0)])]);
        assert_eq!(shown(&won), Some(1));
        assert_eq!(
            shown(&settle(&won, None)),
            None,
            "the event took the result back"
        );

        concede(&mut state, PlayerId(0));
        assert_eq!(results(&state), [first, (2, vec![PlayerId(1)])]);
        assert_eq!(shown(&state), Some(1));
    }

    /// A drawn game has no winners, and neither has a match its event settles without one, so
    /// only the game's number tells the two results apart.
    #[test]
    fn a_drawn_game_is_not_the_result_of_a_match_settled_without_a_winner() {
        let seat = |main: &str| PlayerDeckPayload {
            main_deck: vec![entry(main, 7)],
            ..Default::default()
        };
        let mut state = GameState::new_two_player(11);
        state.match_config.match_type = MatchType::Bo3;
        let payload = DeckPayload {
            player: seat("P0"),
            opponent: seat("P1"),
            ..Default::default()
        };
        load_deck_into_state(&mut state, &payload);
        let _ = start_game_winner_plays_first(&mut state);

        let shown =
            |state: &GameState| crate::game::derived_views::derive_views(state, None).shown_result;
        let settled = |state: &GameState| {
            let mut state = state.clone();
            apply_trusted_match_settlement(&mut state, None).expect("settle the match");
            assert!(state.match_forfeit_result.is_none());
            let record = state.game_record.get().as_ref().expect("game one ended");
            assert_eq!(record.finished.len(), 1);
            state
        };

        // CR 104.4b: a loop of mandatory actions draws game one.
        crate::game::elimination::end_game(&mut state, None, &mut Vec::new());
        handle_game_over_transition(&mut state);
        assert_eq!(state.match_phase, MatchPhase::BetweenGames);
        assert_eq!(shown(&state), Some(0));
        assert_eq!(shown(&settled(&state)), None, "settled between the games");

        restart_between_games_with_starting_player(
            &mut state,
            PlayerId(1),
            PlayerId(1),
            &mut vec![],
        )
        .expect("game two starts");
        assert_eq!(shown(&state), None);
        assert_eq!(shown(&settled(&state)), None, "settled during game two");
    }

    #[test]
    fn apply_between_games_actions_restarts_next_game() {
        let mut state = GameState::new_two_player(11);
        state.match_config.match_type = MatchType::Bo3;

        let payload = DeckPayload {
            player: PlayerDeckPayload {
                main_deck: vec![entry("P0", 7)],
                sideboard: vec![entry("P0SB", 1)],
                commander: vec![],
                ..Default::default()
            },
            opponent: PlayerDeckPayload {
                main_deck: vec![entry("P1", 7)],
                sideboard: vec![entry("P1SB", 1)],
                commander: vec![],
                ..Default::default()
            },
            ..Default::default()
        };
        load_deck_into_state(&mut state, &payload);
        let _ = start_game_winner_plays_first(&mut state);

        state.match_phase = MatchPhase::BetweenGames;
        state.match_score = crate::types::match_config::MatchScore {
            p0_wins: 1,
            p1_wins: 0,
            draws: 0,
        };
        state.game_number = 2;
        state.next_game_chooser = Some(PlayerId(1));
        state.sideboard_submitted.clear();
        state.waiting_for = WaitingFor::BetweenGamesSideboard {
            player: PlayerId(0),
            game_number: 2,
            score: state.match_score,
            min_main_deck_size: 0,
            max_sideboard_size: None,
        };

        let submit_p0 = apply_as_current(
            &mut state,
            GameAction::SubmitSideboard {
                main: vec![DeckCardCount {
                    name: "P0".to_string(),
                    count: 7,
                }],
                sideboard: vec![DeckCardCount {
                    name: "P0SB".to_string(),
                    count: 1,
                }],
            },
        )
        .unwrap();
        assert!(matches!(
            submit_p0.waiting_for,
            WaitingFor::BetweenGamesSideboard {
                player: PlayerId(1),
                ..
            }
        ));

        let submit_p1 = apply_as_current(
            &mut state,
            GameAction::SubmitSideboard {
                main: vec![DeckCardCount {
                    name: "P1".to_string(),
                    count: 7,
                }],
                sideboard: vec![DeckCardCount {
                    name: "P1SB".to_string(),
                    count: 1,
                }],
            },
        )
        .unwrap();
        assert!(matches!(
            submit_p1.waiting_for,
            WaitingFor::BetweenGamesChoosePlayDraw {
                player: PlayerId(1),
                ..
            }
        ));
        state
            .outside_game_cards_brought_in
            .push(crate::types::game_state::OutsideGameCardUse {
                player: PlayerId(0),
                sideboard_index: 0,
                count: 1,
            });

        let choose =
            apply_as_current(&mut state, GameAction::ChoosePlayDraw { play_first: true }).unwrap();

        assert_eq!(state.match_phase, MatchPhase::InGame);
        assert_eq!(state.match_score.p0_wins, 1);
        assert_eq!(state.game_number, 2);
        assert_eq!(state.current_starting_player, PlayerId(1));
        assert!(state.outside_game_cards_brought_in.is_empty());
        assert!(!state.players[0].hand.is_empty());
        assert!(!state.players[1].hand.is_empty());
        assert!(!matches!(choose.waiting_for, WaitingFor::GameOver { .. }));
    }

    /// CR 732.2a opt-in persistence across the ENGINE between-games rebuild. A Bo3 match
    /// created with the detector Interactive (projected onto `loop_detection` by
    /// `set_match_config`) must KEEP it Interactive after `restart_between_games_with_starting_player` builds a fresh
    /// `GameState::new` for game 2. This guards the engine `match_flow` rebuild — distinct
    /// from the server-core `rebuild_pregame_state` path — which a raw `match_config = …`
    /// assignment silently drops, because a fresh `GameState::new` defaults the runtime
    /// `loop_detection` flag to Off (#4603 opt-in/immutability invariant).
    ///
    /// REVERT-FAIL: change the rebuild back to `next_state.match_config = state.match_config;`
    /// ⇒ `next_state.loop_detection` stays at the `GameState::new` default Off and the
    /// post-restart `Interactive` assertion fails (the opt-in vanishes for game 2/3 of the match).
    #[test]
    fn bo3_restart_preserves_loop_detection_opt_in() {
        use crate::types::game_state::LoopDetectionMode;
        use crate::types::match_config::MatchConfig;

        let mut state = GameState::new_two_player(17);
        state.set_match_config(MatchConfig {
            match_type: MatchType::Bo3,
            loop_detection: LoopDetectionMode::Interactive,
        });
        // Creation-time projection holds for game 1.
        assert_eq!(state.loop_detection, LoopDetectionMode::Interactive);

        let payload = DeckPayload {
            player: PlayerDeckPayload {
                main_deck: vec![entry("P0", 7)],
                sideboard: vec![entry("P0SB", 1)],
                commander: vec![],
                ..Default::default()
            },
            opponent: PlayerDeckPayload {
                main_deck: vec![entry("P1", 7)],
                sideboard: vec![entry("P1SB", 1)],
                commander: vec![],
                ..Default::default()
            },
            ..Default::default()
        };
        load_deck_into_state(&mut state, &payload);
        let _ = start_game_winner_plays_first(&mut state);

        // Drive to the between-games rebuild for game 2.
        state.match_phase = MatchPhase::BetweenGames;
        state.match_score = crate::types::match_config::MatchScore {
            p0_wins: 1,
            p1_wins: 0,
            draws: 0,
        };
        state.game_number = 2;
        state.next_game_chooser = Some(PlayerId(1));
        state.sideboard_submitted.clear();
        state.waiting_for = WaitingFor::BetweenGamesSideboard {
            player: PlayerId(0),
            game_number: 2,
            score: state.match_score,
            min_main_deck_size: 0,
            max_sideboard_size: None,
        };

        apply_as_current(
            &mut state,
            GameAction::SubmitSideboard {
                main: vec![DeckCardCount {
                    name: "P0".to_string(),
                    count: 7,
                }],
                sideboard: vec![DeckCardCount {
                    name: "P0SB".to_string(),
                    count: 1,
                }],
            },
        )
        .unwrap();
        apply_as_current(
            &mut state,
            GameAction::SubmitSideboard {
                main: vec![DeckCardCount {
                    name: "P1".to_string(),
                    count: 7,
                }],
                sideboard: vec![DeckCardCount {
                    name: "P1SB".to_string(),
                    count: 1,
                }],
            },
        )
        .unwrap();
        apply_as_current(&mut state, GameAction::ChoosePlayDraw { play_first: true }).unwrap();

        // Game 2 is live again...
        assert_eq!(state.match_phase, MatchPhase::InGame);
        assert_eq!(state.game_number, 2);
        // ...and the detector opt-in survived the fresh-state rebuild.
        assert_eq!(
            state.loop_detection,
            LoopDetectionMode::Interactive,
            "detector opt-in must persist across the engine between-games rebuild"
        );
        assert_eq!(
            state.match_config.loop_detection,
            LoopDetectionMode::Interactive
        );
    }

    /// Debug capability must survive the ENGINE between-games rebuild, exactly
    /// as the `loop_detection` opt-in above does. Without the carry, a sandbox
    /// or desktop-solo match gets a working debug panel for game 1 and a
    /// silently dead one from game 2 onward: `GameState::new` defaults
    /// `debug_mode` to false and `debug_permitted` to empty, and this rebuild
    /// never touches `GameSession`, so no server-side seeding authority can
    /// reach it.
    ///
    /// Mode-agnostic by construction (it drives the engine directly), which is
    /// why the two-line carry repairs desktop solo, browser solo, and sandbox
    /// multiplayer at once.
    ///
    /// REVERT-FAIL: remove either carry ⇒ that field reverts to its
    /// `GameState::new` default and its assertion below fails.
    #[test]
    fn bo3_restart_preserves_debug_capability() {
        let mut state = GameState::new_two_player(19);
        state.match_config.match_type = MatchType::Bo3;

        // Seat 0 only — the desktop-solo shape. Seat 1 must stay absent, which
        // is what proves the carry is a copy and not a re-seed of all seats.
        state.debug_mode = true;
        state.debug_permitted.insert(PlayerId(0));
        // The capability did NOT come from the sandbox format flag: this is
        // the desktop-solo case, where the flag is false and only a verbatim
        // carry can preserve it.
        assert!(!state.format_config.allow_debug_actions);

        let payload = DeckPayload {
            player: PlayerDeckPayload {
                main_deck: vec![entry("P0", 7)],
                sideboard: vec![entry("P0SB", 1)],
                commander: vec![],
                ..Default::default()
            },
            opponent: PlayerDeckPayload {
                main_deck: vec![entry("P1", 7)],
                sideboard: vec![entry("P1SB", 1)],
                commander: vec![],
                ..Default::default()
            },
            ..Default::default()
        };
        load_deck_into_state(&mut state, &payload);
        let _ = start_game_winner_plays_first(&mut state);

        state.match_phase = MatchPhase::BetweenGames;
        state.match_score = crate::types::match_config::MatchScore {
            p0_wins: 1,
            p1_wins: 0,
            draws: 0,
        };
        state.game_number = 2;
        state.next_game_chooser = Some(PlayerId(1));
        state.sideboard_submitted.clear();
        state.waiting_for = WaitingFor::BetweenGamesSideboard {
            player: PlayerId(0),
            game_number: 2,
            score: state.match_score,
            min_main_deck_size: 0,
            max_sideboard_size: None,
        };

        apply_as_current(
            &mut state,
            GameAction::SubmitSideboard {
                main: vec![DeckCardCount {
                    name: "P0".to_string(),
                    count: 7,
                }],
                sideboard: vec![DeckCardCount {
                    name: "P0SB".to_string(),
                    count: 1,
                }],
            },
        )
        .unwrap();
        apply_as_current(
            &mut state,
            GameAction::SubmitSideboard {
                main: vec![DeckCardCount {
                    name: "P1".to_string(),
                    count: 7,
                }],
                sideboard: vec![DeckCardCount {
                    name: "P1SB".to_string(),
                    count: 1,
                }],
            },
        )
        .unwrap();
        apply_as_current(&mut state, GameAction::ChoosePlayDraw { play_first: true }).unwrap();

        // Sibling probe: if these fail, the test drove the wrong path and the
        // capability assertions below would be meaningless.
        assert_eq!(state.match_phase, MatchPhase::InGame);
        assert_eq!(state.game_number, 2);
        assert_eq!(state.match_score.p0_wins, 1);

        // Asserted AFTER `*state = next_state`, against a state this test did
        // not construct.
        assert!(
            state.debug_mode,
            "debug_mode must survive the between-games rebuild"
        );
        assert!(state.debug_permitted.contains(&PlayerId(0)));
        assert!(
            !state.debug_permitted.contains(&PlayerId(1)),
            "the carry is a copy, not a re-seed of every seat"
        );
    }

    const SUPPLEMENTARY_SEATS: [(&str, &str, &str, [&str; 3]); 3] = [
        (
            "Plains",
            "Clown Extruder",
            "Arms Depot",
            [
                "Playable Delusionary Hydra",
                "Notorious Sliver War",
                "Demonic Tourist Laser",
            ],
        ),
        (
            "Island",
            "Balloon Stand",
            "Auto-Key",
            [
                "Night Brushwagg Ringmaster",
                "Sassy Gremlin Blood",
                "Giant Mana Cake",
            ],
        ),
        (
            "Forest",
            "Bounce Chamber",
            "Bee-Bee Gun",
            [
                "Weird Angel Flame",
                "Slimy Burrito Illusion",
                "Narrow-Minded Baloney Fireworks",
            ],
        ),
    ];

    fn supplementary_match() -> GameState {
        let artifact = |name: &str, subtype: &str, count| DeckEntry {
            card: CardFace {
                name: name.to_string(),
                card_type: CardType {
                    core_types: vec![CoreType::Artifact],
                    subtypes: vec![subtype.to_string()],
                    ..Default::default()
                },
                ..Default::default()
            },
            count,
        };
        let [player, opponent, ai] = std::array::from_fn(|seat| {
            let (main, attraction, contraption, sheets) = SUPPLEMENTARY_SEATS[seat];
            let count = seat as u32 + 3;
            PlayerDeckPayload {
                main_deck: vec![entry(main, 40)],
                attraction_deck: vec![artifact(attraction, "Attraction", count)],
                contraption_deck: vec![artifact(contraption, "Contraption", count - 2)],
                sticker_sheets: sheets.map(str::to_owned).to_vec(),
                ..Default::default()
            }
        });
        let mut state = GameState::new(FormatConfig::limited(), 3, 7);
        state.match_config.match_type = MatchType::Bo3;
        load_deck_into_state(
            &mut state,
            &DeckPayload {
                player,
                opponent,
                ai_decks: vec![ai],
                ..Default::default()
            },
        );
        start_game_with_starting_player(&mut state, PlayerId(0));
        // Exercise reconstruction of all seats using the existing three-seat Bo3 fixture.
        state.match_config.match_type = MatchType::Bo3;
        state
    }

    fn submit_supplementary_match_sideboards(state: &mut GameState, game_number: u8, count: u32) {
        state.match_phase = MatchPhase::BetweenGames;
        state.game_number = game_number;
        state.next_game_chooser = Some(PlayerId(1));
        state.sideboard_submitted.clear();
        state.waiting_for = between_games_sideboard_prompt(state, PlayerId(0));
        for (main, ..) in &SUPPLEMENTARY_SEATS[..2] {
            apply_as_current(
                state,
                GameAction::SubmitSideboard {
                    main: vec![DeckCardCount {
                        name: (*main).to_string(),
                        count,
                    }],
                    sideboard: vec![],
                },
            )
            .unwrap();
        }
        apply_as_current(state, GameAction::ChoosePlayDraw { play_first: true }).unwrap();
        assert_eq!(state.game_number, game_number);
        assert_eq!(state.match_phase, MatchPhase::InGame);
    }

    fn printed_entry(name: &str, count: u32) -> DeckEntry {
        DeckEntry {
            card: shared_card_db().get_face_by_name(name).unwrap().clone(),
            count,
        }
    }

    fn sticker_deck(land: &str, count: u32, sticker_sheets: Vec<String>) -> PlayerDeckPayload {
        PlayerDeckPayload {
            main_deck: vec![printed_entry(land, count)],
            sticker_sheets,
            ..Default::default()
        }
    }

    fn restore_setup(state: &GameState) -> GameState {
        let mut captured = state.clone();
        captured.capture_rng_word_pos();
        serde_json::from_value::<PersistedGameState>(
            serde_json::to_value(PersistedGameState::capture(captured)).unwrap(),
        )
        .unwrap()
        .into_game_state()
        .unwrap()
    }

    fn active_sheets(state: &GameState) -> Vec<Vec<String>> {
        state
            .players
            .iter()
            .map(|p| p.sticker_sheets.clone())
            .collect()
    }

    #[test]
    fn bo3_constructed_retains_ten_registered_sheets_across_games() {
        let sheets = sticker_registration(0, 10);
        let play = |seed| {
            let mut state = GameState::new(FormatConfig::standard(), 2, seed);
            state.match_config.match_type = MatchType::Bo3;
            load_deck_into_state(
                &mut state,
                &DeckPayload {
                    player: sticker_deck("Plains", 60, sheets.clone()),
                    opponent: sticker_deck("Island", 60, vec![]),
                    ..Default::default()
                },
            );
            assert_eq!(
                state.deck_pools[0].registered_sticker_sheets.as_deref(),
                Some(&sheets)
            );
            assert!(state.players[0].sticker_sheets.is_empty());
            start_game_with_starting_player(&mut state, PlayerId(0));
            let selection = |state: &GameState| {
                assert!(matches!(
                    state.waiting_for,
                    WaitingFor::MulliganDecision { .. }
                ));
                assert_eq!(
                    state.deck_pools[0].registered_sticker_sheets.as_deref(),
                    Some(&sheets)
                );
                assert_eq!(
                    deck_payload_from_current_pools(state)
                        .unwrap()
                        .player
                        .sticker_sheets,
                    sheets
                );
                let active = &state.players[0].sticker_sheets;
                assert_eq!(active.iter().collect::<BTreeSet<_>>().len(), 3);
                assert!(active.iter().all(|name| sheets.contains(name)));
                assert!(state.players[1].sticker_sheets.is_empty());
                (active.clone(), state.rng.get_word_pos())
            };
            let first = selection(&state);
            submit_supplementary_match_sideboards(&mut state, 2, 60);
            (first, selection(&state))
        };
        let mut memberships = BTreeSet::new();
        let mut redrew = false;
        for seed in 0..4 {
            let (first, second) = play(seed);
            assert_eq!(play(seed), (first.clone(), second.clone()));
            memberships.insert(first.0.iter().cloned().collect::<BTreeSet<_>>());
            redrew |= second.0.iter().any(|name| !first.0.contains(name));
        }
        assert!(redrew && memberships.len() > 1);
    }

    /// The match's actors keep their standing preferences into the next game
    /// (a product rule: a preference belongs to its player, not to the game).
    /// A live AutoPass ends first, so its owner carries the mode held before it. The interruption
    /// latch belongs to the replaced game and is not carried.
    #[test]
    fn between_games_rebuild_keeps_modes_and_stops_but_not_the_latch() {
        use crate::types::game_state::PriorityPassingMode;
        use crate::types::phase::{Phase, PhaseStop, PhaseStopScope};

        let mut state = supplementary_match();
        let stops = vec![PhaseStop {
            phase: Phase::End,
            scope: PhaseStopScope::OpponentsTurns,
        }];
        for mode in [
            PriorityPassingMode::FullControl,
            PriorityPassingMode::AutoPass,
        ] {
            crate::game::engine::select_priority_passing_mode(&mut state, PlayerId(0), mode)
                .unwrap();
        }
        assert_eq!(
            state.priority_passing_mode(PlayerId(0)),
            PriorityPassingMode::AutoPass
        );
        state
            .priority_passing_modes
            .insert(PlayerId(1), PriorityPassingMode::FullControl);
        state.phase_stops.insert(PlayerId(1), stops.clone());
        state.priority_passing_interrupted.insert(PlayerId(0));
        // An Auto-pass pick made on the replaced game's board.
        let stale = GameAction::pick_priority_passing_mode(
            &state,
            PlayerId(0),
            PriorityPassingMode::AutoPass,
        );

        submit_supplementary_match_sideboards(&mut state, 2, 40);

        assert_eq!(state.game_number, 2);
        crate::game::engine::apply(&mut state, PlayerId(0), stale)
            .expect("a stale pick is dropped, not refused");
        assert_eq!(
            state.priority_passing_mode(PlayerId(0)),
            PriorityPassingMode::FullControl,
            "an Auto-pass pick from the replaced game must not start in the next one"
        );
        assert_eq!(
            state.priority_passing_mode(PlayerId(0)),
            PriorityPassingMode::FullControl
        );
        assert!(state.priority_passing_returns.is_empty());
        assert_eq!(
            state.priority_passing_mode(PlayerId(1)),
            PriorityPassingMode::FullControl
        );
        assert_eq!(state.phase_stops.get(&PlayerId(1)), Some(&stops));
        assert!(state.priority_passing_interrupted.is_empty());
    }

    #[test]
    fn contest_withholds_registrations_until_the_sheet_step_for_every_seat() {
        let first = sticker_registration(0, 12);
        let second = sticker_registration(12, 12);
        for registered_seat in [0, 1] {
            let setup = |register: bool| {
                let deck = |seat, name, sheets: &[String]| {
                    sticker_deck(
                        name,
                        60,
                        if register && (seat == registered_seat || seat == 2) {
                            sheets.to_vec()
                        } else {
                            vec![]
                        },
                    )
                };
                let mut state = GameState::new(FormatConfig::standard(), 3, 9);
                load_deck_into_state(
                    &mut state,
                    &DeckPayload {
                        player: deck(0, "Plains", &first),
                        opponent: deck(1, "Island", &first),
                        ai_decks: vec![deck(2, "Forest", &second)],
                        ..Default::default()
                    },
                );
                state
            };
            let mut state = setup(true);
            let mut control = setup(false);
            assert_eq!(state.rng.outcome_draws(), control.rng.outcome_draws());
            assert!(state.players.iter().all(|p| p.sticker_sheets.is_empty()));
            assert!(available_sticker_candidates(
                &state,
                PlayerId(2),
                Some(StickerKind::Name),
                Some(0),
                false
            )
            .is_empty());
            assert_eq!(
                start_game(&mut state).events,
                start_game(&mut control).events
            );
            assert_eq!(state.waiting_for, control.waiting_for);
            assert_eq!(state.rng.get_word_pos(), control.rng.get_word_pos());
            let WaitingFor::ChooseStartingPlayer { player, .. } = state.waiting_for else {
                panic!("contest")
            };
            let starter = PlayerId((player.0 + 1) % 3);
            for viewer in [None, Some(PlayerId((1 - registered_seat) as u8))] {
                let public =
                    serde_json::to_value(ClientGameStateRef::wrap(&state, viewer)).unwrap();
                for seat in [registered_seat, 2] {
                    assert!(public["state"]["deck_pools"][seat]
                        .get("registered_sticker_sheets")
                        .is_none());
                }
            }
            let mut restored = restore_setup(&state);
            for candidate in [&mut state, &mut restored, &mut control] {
                apply(
                    candidate,
                    player,
                    GameAction::ChooseStartingPlayer { player: starter },
                )
                .unwrap();
            }
            assert_eq!(state.current_starting_player, starter);
            assert_eq!(state.waiting_for, restored.waiting_for);
            assert!(matches!(
                state.waiting_for,
                WaitingFor::MulliganDecision { .. }
            ));
            assert_eq!(state.rng.get_word_pos(), restored.rng.get_word_pos());
            assert_eq!(active_sheets(&state), active_sheets(&restored));
            assert_eq!(state.rng.outcome_draws(), control.rng.outcome_draws() + 2);
            assert!(!state.players[1 - registered_seat].library.is_empty());
            for (seat, pool) in [(registered_seat, &first), (2, &second)] {
                let active = &state.players[seat].sticker_sheets;
                let candidates: BTreeSet<_> = available_sticker_candidates(
                    &state,
                    PlayerId(seat as u8),
                    Some(StickerKind::Name),
                    Some(0),
                    false,
                )
                .into_iter()
                .map(|s| s.sticker.locator().sheet.clone())
                .collect();
                assert_eq!(candidates.len(), 3);
                assert_eq!(candidates, active.iter().cloned().collect());
                assert!(active.iter().all(|s| pool.contains(s)));
                let viewer = Some(PlayerId((1 - registered_seat) as u8));
                for viewer in [None, viewer] {
                    let public =
                        serde_json::to_value(ClientGameStateRef::wrap(&state, viewer)).unwrap();
                    assert_eq!(
                        public["state"]["deck_pools"][seat]["registered_sticker_sheets"],
                        serde_json::json!(pool)
                    );
                    assert_eq!(
                        public["state"]["players"][seat]["sticker_sheets"],
                        serde_json::json!(active)
                    );
                }
            }
            assert!([(registered_seat, &first), (2, &second)]
                .into_iter()
                .any(|(i, pool)| state.players[i]
                    .sticker_sheets
                    .iter()
                    .any(|s| !pool[..3].contains(s))));
        }
    }

    #[test]
    fn pregame_bypasses_select_only_participating_registrations() {
        for skip_mulligan in [true, false] {
            let run = |names| {
                let mut state = GameState::new(FormatConfig::standard(), 2, 11);
                let deck = |land, sheets| {
                    if skip_mulligan {
                        sticker_deck(land, 60, sheets)
                    } else {
                        PlayerDeckPayload {
                            sticker_sheets: sheets,
                            ..Default::default()
                        }
                    }
                };
                load_deck_into_state(
                    &mut state,
                    &DeckPayload {
                        player: deck("Plains", names),
                        opponent: deck("Island", vec![]),
                        ..Default::default()
                    },
                );
                if skip_mulligan {
                    start_game_skip_mulligan(&mut state);
                } else {
                    start_game_with_starting_player(&mut state, PlayerId(1));
                }
                assert_eq!(
                    state.current_starting_player,
                    PlayerId(if skip_mulligan { 0 } else { 1 })
                );
                assert!(state.turn_number >= 1);
                state
            };
            let registration = sticker_registration(0, 12);
            let state = run(registration.clone());
            assert_eq!(
                state.rng.outcome_draws(),
                run(vec![]).rng.outcome_draws() + 1
            );
            assert_eq!(
                state.players[0]
                    .sticker_sheets
                    .iter()
                    .collect::<BTreeSet<_>>()
                    .len(),
                3
            );
            assert!(state.players[0]
                .sticker_sheets
                .iter()
                .all(|s| registration.contains(s)));
        }
    }

    #[test]
    fn limited_sheet_choices_preserve_physical_copies_without_rng() {
        let sheets = sticker_registration(0, 2);
        let picks = vec![
            sheets[0].to_lowercase(),
            sheets[0].clone(),
            sheets[1].clone(),
        ];
        for format in [FormatConfig::limited(), FormatConfig::commander_draft()] {
            let run = |names| {
                let mut state = GameState::new(format.clone(), 2, 19);
                load_deck_into_state(
                    &mut state,
                    &DeckPayload {
                        player: sticker_deck("Plains", 60, names),
                        opponent: sticker_deck("Island", 60, vec![]),
                        ..Default::default()
                    },
                );
                assert!(state.players[0].sticker_sheets.is_empty());
                start_game_with_starting_player(&mut state, PlayerId(0));
                assert!(matches!(
                    state.waiting_for,
                    WaitingFor::MulliganDecision { .. }
                ));
                assert!(!state.players[0].library.is_empty());
                state
            };
            let selected = run(picks.clone());
            let blank = run(vec![]);
            assert_eq!(
                selected.players[0].sticker_sheets,
                [sheets[0].clone(), sheets[0].clone(), sheets[1].clone()]
            );
            assert_eq!(selected.rng.get_word_pos(), blank.rng.get_word_pos());
            assert_eq!(selected.rng.outcome_draws(), blank.rng.outcome_draws());
        }
    }

    #[test]
    fn companion_reveals_and_saved_prompts_select_constructed_sheets_once() {
        let mut state = GameState::new(FormatConfig::standard(), 2, 37);
        let deck = |name, offset| PlayerDeckPayload {
            sideboard: vec![printed_entry("Lurrus of the Dream-Den", 1)],
            ..sticker_deck(name, 60, sticker_registration(offset, 12))
        };
        load_deck_into_state(
            &mut state,
            &DeckPayload {
                player: deck("Plains", 0),
                opponent: deck("Island", 12),
                ..Default::default()
            },
        );
        state.match_config.match_type = MatchType::Bo3;
        start_game_with_starting_player(&mut state, PlayerId(1));
        let mut ended = state.clone();
        apply(
            &mut ended,
            PlayerId(1),
            GameAction::Concede {
                player_id: PlayerId(1),
            },
        )
        .unwrap();
        assert_eq!(ended.match_phase, MatchPhase::BetweenGames);
        assert_eq!(ended.rng.outcome_draws(), state.rng.outcome_draws());
        assert!(ended.players.iter().all(|p| p.sticker_sheets.is_empty()));

        for seat in [1, 0] {
            let WaitingFor::CompanionReveal {
                player,
                ref eligible_companions,
            } = state.waiting_for
            else {
                panic!("companion offer")
            };
            assert_eq!(player, PlayerId(seat));
            assert_eq!(eligible_companions[0].name, "Lurrus of the Dream-Den");
            let choice = if seat == 1 {
                CompanionDeclaration::Reveal(eligible_companions[0].clone())
            } else {
                CompanionDeclaration::Decline
            };
            let public = serde_json::to_value(ClientGameStateRef::wrap(&state, None)).unwrap();
            assert!(state.players.iter().all(|p| p.sticker_sheets.is_empty()));
            assert!(public["state"]["deck_pools"]
                .as_array()
                .unwrap()
                .iter()
                .all(|pool| pool.get("registered_sticker_sheets").is_none()));
            let mut restored = restore_setup(&state);
            let before = state.rng.outcome_draws();
            for candidate in [&mut state, &mut restored] {
                apply(
                    candidate,
                    player,
                    GameAction::DeclareCompanion {
                        choice: choice.clone(),
                    },
                )
                .unwrap();
            }
            assert_eq!(
                state.rng.outcome_draws() - before,
                if seat == 0 { 2 } else { 0 }
            );
            assert_eq!(state.rng.get_word_pos(), restored.rng.get_word_pos());
            assert_eq!(active_sheets(&state), active_sheets(&restored));
            assert_eq!(state.waiting_for, restored.waiting_for);
        }
        assert!(state.players[1].companion.is_some());
        assert!(state.players[0].companion.is_none());
        assert!(matches!(
            state.waiting_for,
            WaitingFor::MulliganDecision { .. }
        ));
        let selected = active_sheets(&state);
        assert!(selected.iter().all(|s| s.len() == 3));
        let mut restored = restore_setup(&state);
        for candidate in [&mut state, &mut restored] {
            apply(
                candidate,
                PlayerId(0),
                GameAction::MulliganDecision {
                    choice: MulliganChoice::Keep,
                },
            )
            .unwrap();
            assert_eq!(active_sheets(candidate), selected);
        }
        assert_eq!(state.rng.get_word_pos(), restored.rng.get_word_pos());
        assert_eq!(state.waiting_for, restored.waiting_for);
    }

    #[test]
    fn departed_companion_chooser_has_no_sheet_draw() {
        let mut state = GameState::new(FormatConfig::standard(), 3, 17);
        let deck = |name, offset| sticker_deck(name, 60, sticker_registration(offset, 12));
        load_deck_into_state(
            &mut state,
            &DeckPayload {
                player: PlayerDeckPayload {
                    sideboard: vec![printed_entry("Lurrus of the Dream-Den", 1)],
                    ..deck("Plains", 0)
                },
                opponent: deck("Island", 12),
                ai_decks: vec![deck("Forest", 24)],
                ..Default::default()
            },
        );
        start_game_with_starting_player(&mut state, PlayerId(0));
        assert!(matches!(
            state.waiting_for,
            WaitingFor::CompanionReveal {
                player: PlayerId(0),
                ..
            }
        ));
        let before = state.rng.outcome_draws();
        apply(
            &mut state,
            PlayerId(0),
            GameAction::Concede {
                player_id: PlayerId(0),
            },
        )
        .unwrap();
        assert!(matches!(
            state.waiting_for,
            WaitingFor::MulliganDecision { .. }
        ));
        assert_eq!(state.rng.outcome_draws(), before + 2);
        assert!(state.players[0].is_eliminated && state.players[0].sticker_sheets.is_empty());
        assert!(state.players[1..]
            .iter()
            .all(|p| p.sticker_sheets.len() == 3));
    }

    #[test]
    fn agenda_decisions_and_departure_keep_revealed_sheets() {
        let mut state = GameState::new(FormatConfig::limited_with_command_zone(), 3, 13);
        let deck = |name, offset| PlayerDeckPayload {
            commander: vec![printed_entry("Brago's Favor", 1)],
            ..sticker_deck(name, 40, sticker_registration(offset, 3))
        };
        load_deck_into_state(
            &mut state,
            &DeckPayload {
                player: deck("Plains", 0),
                opponent: deck("Island", 3),
                ai_decks: vec![deck("Forest", 6)],
                ..Default::default()
            },
        );
        state.all_card_names = vec!["Plains".to_owned()].into();
        start_game_with_starting_player(&mut state, PlayerId(0));
        let selections = active_sheets(&state);
        assert!(selections.iter().all(|s| s.len() == 3));
        let before = state.rng.outcome_draws();
        for index in 0..3 {
            let WaitingFor::SecretAgendaChoice { player, .. } = state.waiting_for else {
                panic!("agenda {index}")
            };
            let action = if index == 1 {
                GameAction::Concede { player_id: player }
            } else {
                GameAction::ChooseSecretAgendaNames {
                    names: vec!["Plains".to_owned()],
                }
            };
            apply(&mut state, player, action).unwrap();
            assert_eq!(state.rng.outcome_draws(), before);
            for seat in state.players.iter().filter(|p| !p.is_eliminated) {
                assert_eq!(seat.sticker_sheets, selections[seat.id.0 as usize]);
            }
        }
        assert!(matches!(
            state.waiting_for,
            WaitingFor::MulliganDecision { .. }
        ));
    }

    #[test]
    fn constructed_restart_preserves_unknown_pool_without_spending_a_draw() {
        let mut state = GameState::new(FormatConfig::standard(), 2, 41);
        state.match_config.match_type = MatchType::Bo3;
        load_deck_into_state(
            &mut state,
            &DeckPayload {
                player: sticker_deck("Plains", 60, sticker_registration(0, 12)),
                opponent: sticker_deck("Island", 60, sticker_registration(12, 12)),
                ..Default::default()
            },
        );
        start_game_with_starting_player(&mut state, PlayerId(0));
        state.deck_pools[0].registered_sticker_sheets = None;
        state.players[0].sticker_sheets = vec![
            "playable delusionary hydra".into(),
            "Historic insert".into(),
        ];
        let historical = state.players[0].sticker_sheets.clone();
        let mut control = state.clone();
        control.players[0].sticker_sheets.clear();
        for candidate in [&mut state, &mut control] {
            submit_supplementary_match_sideboards(candidate, 2, 60);
            assert!(candidate.deck_pools[0].registered_sticker_sheets.is_none());
            assert_eq!(candidate.players[1].sticker_sheets.len(), 3);
            assert_eq!(candidate.rng.outcome_draws(), 1);
        }
        assert_eq!(state.players[0].sticker_sheets, historical);
        assert_eq!(state.rng.get_word_pos(), control.rng.get_word_pos());
        assert_eq!(
            state.players[1].sticker_sheets,
            control.players[1].sticker_sheets
        );
    }

    #[test]
    fn bo3_supplementary_decks_rebuild_from_each_seats_full_registration() {
        let mut state = supplementary_match();
        for (seat, (_, attraction, contraption, sheets)) in SUPPLEMENTARY_SEATS.iter().enumerate() {
            let pool = &state.deck_pools[seat];
            assert_eq!(pool.registered_attraction_deck[0].card.name, *attraction);
            assert_eq!(pool.registered_attraction_deck[0].count, seat as u32 + 3);
            assert_eq!(pool.registered_contraption_deck[0].card.name, *contraption);
            assert_eq!(pool.registered_contraption_deck[0].count, seat as u32 + 1);
            assert_eq!(
                pool.registered_sticker_sheets.as_ref().unwrap().as_slice(),
                sheets
            );
            let player = &mut state.players[seat];
            assert!(player.attraction_deck.pop_front().is_some());
            assert!(player.contraption_deck.pop_front().is_some());
            player.sticker_sheets = vec![sheets[2].to_string()];
        }
        submit_supplementary_match_sideboards(&mut state, 2, 40);
        for (seat, (main, attraction, contraption, sheets)) in
            SUPPLEMENTARY_SEATS.iter().enumerate()
        {
            let player = &state.players[seat];
            for (deck, expected, count) in [
                (&player.attraction_deck, attraction, seat + 3),
                (&player.contraption_deck, contraption, seat + 1),
            ] {
                assert_eq!(deck.len(), count);
                for id in deck {
                    let object = &state.objects[id];
                    assert_eq!(object.name, *expected);
                    assert_eq!(object.owner, player.id);
                }
            }
            assert_eq!(player.sticker_sheets.as_slice(), sheets);
            assert!(!player.library.is_empty());
            assert!(player
                .library
                .iter()
                .all(|id| state.objects[id].name == *main));
            assert_eq!(
                state.deck_pools[seat]
                    .registered_sticker_sheets
                    .as_ref()
                    .unwrap()
                    .as_slice(),
                sheets
            );
        }
    }

    #[test]
    fn bo3_supplementary_restore_distinguishes_missing_registration_from_empty() {
        let mut state = supplementary_match();
        let active = state.players[0].sticker_sheets.clone();
        let known_empty_active = state.players[1].sticker_sheets.clone();
        let mut snapshot = serde_json::to_value(PersistedGameState::capture(state)).unwrap();
        let pools = snapshot["state"]["deck_pools"].as_array_mut().unwrap();
        for key in [
            "registered_attraction_deck",
            "registered_contraption_deck",
            "registered_sticker_sheets",
        ] {
            assert!(pools[0].as_object_mut().unwrap().remove(key).is_some());
        }
        pools[1]["registered_sticker_sheets"] = serde_json::json!([]);
        for game_number in 2..=3 {
            state = serde_json::from_value::<PersistedGameState>(snapshot)
                .unwrap()
                .into_game_state()
                .unwrap();
            assert_eq!(state.players[0].sticker_sheets, active);
            if game_number == 2 {
                assert_eq!(state.players[1].sticker_sheets, known_empty_active);
            }
            submit_supplementary_match_sideboards(&mut state, game_number, 40);
            assert_eq!(state.players[0].sticker_sheets, active);
            assert!(state.players[0].attraction_deck.is_empty());
            assert!(state.players[0].contraption_deck.is_empty());
            assert!(state.players[1].sticker_sheets.is_empty());
            assert_eq!(state.players[2].attraction_deck.len(), 5);
            assert_eq!(state.players[2].contraption_deck.len(), 3);
            assert_eq!(
                state.deck_pools[2]
                    .registered_sticker_sheets
                    .as_ref()
                    .unwrap()
                    .as_slice(),
                &SUPPLEMENTARY_SEATS[2].3
            );
            snapshot = serde_json::to_value(PersistedGameState::capture(state)).unwrap();
            assert!(snapshot["state"]["deck_pools"][0]
                .get("registered_sticker_sheets")
                .is_none());
            assert_eq!(
                snapshot["state"]["deck_pools"][1]["registered_sticker_sheets"],
                serde_json::json!([])
            );
        }
    }

    #[test]
    fn bo3_planechase_restart_preserves_custom_planar_deck() {
        let mut state = GameState::new(crate::types::format::FormatConfig::planechase(), 2, 13);
        state.match_config.match_type = MatchType::Bo3;

        let custom_planes = vec![
            plane_entry("Custom Plane Alpha", 1),
            plane_entry("Custom Plane Beta", 1),
        ];
        let payload = DeckPayload {
            player: PlayerDeckPayload {
                main_deck: vec![entry("P0", 7)],
                planar_deck: custom_planes.clone(),
                ..Default::default()
            },
            opponent: PlayerDeckPayload {
                main_deck: vec![entry("P1", 7)],
                ..Default::default()
            },
            ..Default::default()
        };
        load_deck_into_state(&mut state, &payload);
        let _ = start_game_winner_plays_first(&mut state);

        state.match_phase = MatchPhase::BetweenGames;
        state.match_score = crate::types::match_config::MatchScore {
            p0_wins: 1,
            p1_wins: 0,
            draws: 0,
        };
        state.game_number = 2;
        state.next_game_chooser = Some(PlayerId(1));
        state.sideboard_submitted.clear();
        state.waiting_for = WaitingFor::BetweenGamesSideboard {
            player: PlayerId(0),
            game_number: 2,
            score: state.match_score,
            min_main_deck_size: 0,
            max_sideboard_size: None,
        };

        apply_as_current(
            &mut state,
            GameAction::SubmitSideboard {
                main: vec![DeckCardCount {
                    name: "P0".to_string(),
                    count: 7,
                }],
                sideboard: vec![],
            },
        )
        .unwrap();
        apply_as_current(
            &mut state,
            GameAction::SubmitSideboard {
                main: vec![DeckCardCount {
                    name: "P1".to_string(),
                    count: 7,
                }],
                sideboard: vec![],
            },
        )
        .unwrap();
        apply_as_current(&mut state, GameAction::ChoosePlayDraw { play_first: true }).unwrap();

        let registered_planar_names: Vec<_> = state.deck_pools[0]
            .registered_planar_deck
            .iter()
            .map(|entry| entry.card.name.as_str())
            .collect();
        assert_eq!(
            registered_planar_names,
            vec!["Custom Plane Alpha", "Custom Plane Beta"]
        );

        let live_planar_names: std::collections::HashSet<_> = state
            .planar_deck
            .iter()
            .map(|id| state.objects[id].name.as_str())
            .collect();
        assert_eq!(
            live_planar_names,
            ["Custom Plane Alpha", "Custom Plane Beta"]
                .into_iter()
                .collect()
        );
    }

    #[test]
    fn deck_payload_from_current_pools_propagates_ai_seat_bracket_tier() {
        use crate::game::bracket_estimate::CommanderBracketTier;
        use crate::types::game_state::PlayerDeckPool;

        let mut state = GameState::new_two_player(42);

        // Seed deck pools for seats 0, 1, and 2 (AI seat).
        state.deck_pools = vec![
            PlayerDeckPool {
                player: PlayerId(0),
                bracket_tier: Some(CommanderBracketTier::Core),
                current_main: std::sync::Arc::new(vec![entry("P0", 1)]),
                ..Default::default()
            },
            PlayerDeckPool {
                player: PlayerId(1),
                bracket_tier: Some(CommanderBracketTier::Optimized),
                current_main: std::sync::Arc::new(vec![entry("P1", 1)]),
                ..Default::default()
            },
            PlayerDeckPool {
                player: PlayerId(2),
                bracket_tier: Some(CommanderBracketTier::Cedh),
                current_main: std::sync::Arc::new(vec![entry("AI", 1)]),
                ..Default::default()
            },
        ];

        let payload = deck_payload_from_current_pools(&state)
            .expect("deck_payload_from_current_pools must succeed with three pools");

        assert_eq!(
            payload.player.bracket_tier,
            Some(CommanderBracketTier::Core),
            "player seat bracket_tier must round-trip"
        );
        assert!(
            payload.player.planar_deck.is_empty(),
            "no custom Planechase payload should remain empty so the default planar deck path can inject defaults"
        );
        assert_eq!(
            payload.opponent.bracket_tier,
            Some(CommanderBracketTier::Optimized),
            "opponent seat bracket_tier must round-trip"
        );
        assert_eq!(
            payload.ai_decks.len(),
            1,
            "AI seat at index >= 2 must be collected into ai_decks"
        );
        assert_eq!(
            payload.ai_decks[0].bracket_tier,
            Some(CommanderBracketTier::Cedh),
            "AI seat bracket_tier (Cedh) must be propagated — not silently dropped"
        );
    }

    #[test]
    fn deck_payload_from_current_pools_propagates_estimated_bracket_tier() {
        use crate::game::bracket_estimate::CommanderBracketTier;
        use crate::types::game_state::PlayerDeckPool;

        let mut state = GameState::new_two_player(42);
        state.deck_pools = vec![
            PlayerDeckPool {
                player: PlayerId(0),
                estimated_bracket_tier: Some(CommanderBracketTier::Upgraded),
                ..Default::default()
            },
            PlayerDeckPool {
                player: PlayerId(1),
                estimated_bracket_tier: Some(CommanderBracketTier::Optimized),
                ..Default::default()
            },
            PlayerDeckPool {
                player: PlayerId(2),
                estimated_bracket_tier: Some(CommanderBracketTier::Core),
                ..Default::default()
            },
        ];

        let payload = deck_payload_from_current_pools(&state)
            .expect("deck_payload_from_current_pools must succeed with three pools");

        assert_eq!(
            payload.player.estimated_bracket_tier,
            Some(CommanderBracketTier::Upgraded)
        );
        assert_eq!(
            payload.opponent.estimated_bracket_tier,
            Some(CommanderBracketTier::Optimized)
        );
        assert_eq!(
            payload.ai_decks[0].estimated_bracket_tier,
            Some(CommanderBracketTier::Core)
        );
    }

    /// CR 100.4 + CR 203.1 + CR 206.1: every seat loads its own retained printings.
    #[test]
    fn continuation_load_binds_every_seat_from_its_own_record() {
        use crate::types::card_printing::{
            CardPrinting, DeckFaceLookupName, DeckPrinting, DeckPrintingRecord, DeckSection,
        };
        use crate::types::display_only::DisplayOnly;

        let mut state = GameState::new_two_player(42);
        state.deck_pools = (0..3u8)
            .map(|seat| {
                let name = format!("P{seat}");
                let row = DeckPrinting {
                    section: DeckSection::MainDeck,
                    name: name.clone(),
                    count: 2,
                    printing: CardPrinting::owner(format!("seat-{seat}"), "1"),
                };
                let lookup =
                    DeckFaceLookupName::of(DeckSection::MainDeck, &basic_land(&name), name.clone());
                PlayerDeckPool {
                    player: PlayerId(seat),
                    current_main: std::sync::Arc::new(vec![entry(&name, 2)]),
                    printings: DisplayOnly::new(Some(std::sync::Arc::new(
                        DeckPrintingRecord::new(vec![row], vec![lookup]),
                    ))),
                    ..Default::default()
                }
            })
            .collect();

        let payload = deck_payload_from_current_pools(&state)
            .expect("deck_payload_from_current_pools must succeed with three pools");

        assert_eq!(
            payload.ai_decks.len(),
            1,
            "reach: seat 2 is an ai_decks seat"
        );
        let mut next = GameState::new(state.format_config.clone(), 3, 42);
        load_next_game_decks(&mut next, &payload, &state.deck_pools);
        for seat in 0..3 {
            let objects: Vec<_> = next
                .objects
                .values()
                .filter(|object| object.owner == PlayerId(seat))
                .collect();
            assert_eq!(objects.len(), 2, "seat {seat} loads both copies");
            let expected = CardPrinting::owner(format!("seat-{seat}"), "1");
            for object in objects {
                assert_eq!(object.name, format!("P{seat}"));
                assert_eq!(object.printing.get().as_deref(), Some(&expected));
                assert_eq!(object.base_printing.get().as_deref(), Some(&expected));
            }
        }
    }

    /// Game 2 of a Bo3 is a fresh `GameState::new`, which defaults
    /// `interaction_session_id` to `None`. Without an explicit carry, every
    /// interaction surface reports `AuthorityUnbound` from game 2 onward — the
    /// same silent-from-game-2 failure the `debug_mode` carry above exists to
    /// prevent.
    #[test]
    fn between_games_restart_carries_interaction_authority() {
        use crate::game::interaction::bind_interaction_authority;
        use crate::types::game_state::PlayerDeckPool;
        use crate::types::interaction::InteractionSessionId;

        let mut state = GameState::new_two_player(21);
        state.match_config.match_type = MatchType::Bo3;
        state.match_phase = MatchPhase::BetweenGames;
        state.next_game_chooser = Some(PlayerId(0));
        state.deck_pools = vec![
            PlayerDeckPool {
                player: PlayerId(0),
                current_main: std::sync::Arc::new(vec![entry("P0", 40)]),
                ..Default::default()
            },
            PlayerDeckPool {
                player: PlayerId(1),
                current_main: std::sync::Arc::new(vec![entry("P1", 40)]),
                ..Default::default()
            },
        ];

        let session = InteractionSessionId("match-authority-carry".to_string());
        bind_interaction_authority(&mut state, session.clone())
            .expect("game 1 binds authority the way its creator does");
        state.state_revision = 41;
        state.priority_windows_opened = 9;

        let mut events = Vec::new();
        handle_choose_play_draw(&mut state, PlayerId(0), true, &mut events)
            .expect("game 2 of the Bo3 must start");
        assert_eq!(state.match_phase, MatchPhase::InGame);
        assert!(state.state_revision > 41);
        // Runtime-only counter: `GameState::new` restarts it at 0, so this is 0 without the
        // carry; a later window of game 2 must not repeat a value game 1 published. The handler
        // runs below the action boundary, so it carries the value exactly and advances nothing.
        assert_eq!(state.priority_windows_opened, 9);

        // The rebuild replaces `state` wholesale with a `GameState::new`, so if
        // that constructor ever started binding authority itself the assertion
        // below would pass without the carry existing at all.
        assert_eq!(
            GameState::new(state.format_config.clone(), 2, 1).interaction_session_id,
            None,
            "probe is vacuous: a freshly constructed state is already bound, so \
             the carry is no longer what makes the next assertion hold"
        );

        assert_eq!(
            state.interaction_session_id.as_ref(),
            Some(&session),
            "the rebuilt game must keep the match's session; `GameState::new` \
             leaves it None, so this is None without the carry"
        );

        // The carry re-binds rather than copying the old slots, so the slots must
        // describe game 2's pause — stale game-1 slots would authorize decisions
        // that no longer exist.
        let acting = state.waiting_for.acting_players();
        assert!(
            !acting.is_empty(),
            "fixture must land on a pause with an acting player, or the slot \
             assertions below prove nothing"
        );
        for owner in acting {
            assert!(
                state
                    .active_interaction_slots
                    .iter()
                    .any(|slot| slot.semantic_owner == owner.0),
                "no slot bound for {owner:?}, who is acting in game 2"
            );
        }

        // The next boundary that ends at ordinary Priority continues from the carried value: it
        // is exactly the carried 9 plus one, never a repeat of a value game 1 published.
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };
        crate::game::public_state::advance_priority_window(&mut state);
        assert_eq!(state.priority_windows_opened, 10);
    }

    #[test]
    fn choose_play_draw_logs_new_game_context_not_the_previous_game() {
        use crate::types::game_state::PlayerDeckPool;
        use crate::types::phase::Phase;

        let mut state = GameState::new_two_player(21);
        state.match_config.match_type = MatchType::Bo3;
        state.match_phase = MatchPhase::BetweenGames;
        state.game_number = 2;
        state.next_game_chooser = Some(PlayerId(0));
        // This is the action boundary snapshot consumed by the log resolver.
        // A restart must not stamp its GameStarted or TurnStarted entries with it.
        state.turn_number = 73;
        state.phase = Phase::End;
        state.deck_pools = vec![
            PlayerDeckPool {
                player: PlayerId(0),
                current_main: std::sync::Arc::new(vec![entry("P0", 40)]),
                ..Default::default()
            },
            PlayerDeckPool {
                player: PlayerId(1),
                current_main: std::sync::Arc::new(vec![entry("P1", 40)]),
                ..Default::default()
            },
        ];
        state.waiting_for = WaitingFor::BetweenGamesChoosePlayDraw {
            player: PlayerId(0),
            game_number: 2,
            score: state.match_score,
        };

        let result = apply_as_current(&mut state, GameAction::ChoosePlayDraw { play_first: true })
            .expect("between-games choose play/draw must start game two");

        assert!(matches!(
            result.events.as_slice(),
            [
                GameEvent::GameStarted,
                GameEvent::TurnStarted {
                    player_id: PlayerId(0),
                    turn_number: 1,
                },
                ..
            ]
        ));
        assert_eq!(result.log_entries[0].turn, 0);
        assert_eq!(result.log_entries[0].phase, Phase::Untap);
        assert_eq!(result.log_entries[1].turn, 1);
        assert_eq!(result.log_entries[1].phase, Phase::Untap);
        assert!(
            result.log_entries.iter().all(|entry| entry.turn <= 1),
            "a fresh game must not inherit the previous game's turn 73 context"
        );
        assert!(
            !result.log_entries.is_empty()
                && result
                    .log_entries
                    .iter()
                    .all(|entry| entry.game_number == 2),
            "the action that starts game two logs it in game two"
        );
    }
}
