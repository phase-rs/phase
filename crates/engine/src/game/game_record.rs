//! The one writer of [`GameRecord`]: departures as they happen, and the result of each game
//! as it ends.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use super::{elimination, match_flow, players, topology};
use crate::analysis::resource::ResourceAxis;
use crate::types::display_only::DisplayOnly;
use crate::types::events::LossReason;
use crate::types::game_record::{
    DepartedPlayer, FinishedGame, GameDeparture, GameRecord, GameStanding,
};
use crate::types::game_state::{GameState, WaitingFor};
use crate::types::match_config::MatchPhase;
use crate::types::player::PlayerId;

/// CR 104.3 + CR 800.4a: record the players in `leaving`, who leave in one event. `losses`
/// gives the reasons of the players who lost themselves; anyone without one there leaves with a
/// teammate (CR 810.8a).
///
/// Called before the departure is applied. A concession in the sideboarding window takes the
/// same route as one in a game, but the game it would be recorded in is over (CR 104.1).
pub(super) fn record_departure(
    state: &mut GameState,
    leaving: &[(PlayerId, BTreeSet<LossReason>)],
    losses: &BTreeMap<PlayerId, BTreeSet<LossReason>>,
) {
    if leaving.is_empty()
        || state.match_phase != MatchPhase::InGame
        || state.game_end.is_some()
        || matches!(state.waiting_for, WaitingFor::GameOver { .. })
    {
        return;
    }
    let still_in: BTreeSet<PlayerId> = state
        .players
        .iter()
        .filter(|seat| !seat.is_eliminated && leaving.iter().all(|(player, _)| *player != seat.id))
        .map(|seat| seat.id)
        .collect();
    // CR 104.2c: a seat is still ahead while anyone on its side is in, even if it is out.
    let can_still_win = |player: &PlayerId| {
        topology::winning_side(state, *player)
            .iter()
            .any(|member| still_in.contains(member))
    };
    let place = 1 + life_totals(state)
        .iter()
        .filter(|members| members.iter().any(can_still_win))
        .count();
    let players = leaving
        .iter()
        .map(|(player, reasons)| DepartedPlayer {
            player: *player,
            reasons: reasons.clone(),
            with_teammate: losses.get(player).is_none_or(BTreeSet::is_empty),
            place: (!can_still_win(player)).then_some(place),
            life: recorded_life(state, *player),
        })
        .collect();
    let departure = GameDeparture {
        turn: recorded_turn(state),
        players,
    };
    update(state, |record| record.departures.push(departure));
}

/// CR 104.1: freeze the result of the game that just ended, before the match moves on.
/// `winner` is the deciding winner `elimination::end_game` records.
pub(super) fn record_result(state: &mut GameState, winner: Option<PlayerId>) {
    let game_number = state.game_number;
    let recorded = state.game_record.get().as_ref();
    if recorded.is_some_and(|record| {
        record
            .finished
            .iter()
            .any(|game| game.game_number == game_number)
    }) {
        return;
    }
    let departures = recorded.map_or_else(Vec::new, |record| record.departures.clone());
    let winners = winner.map_or_else(Vec::new, |winner| topology::winning_side(state, winner));
    let partial = state
        .players
        .iter()
        .any(|seat| seat.is_eliminated && departure_index(&departures, seat.id).is_none());
    let result = FinishedGame {
        game_number,
        standings: standings(state, &winners, &departures),
        winners,
        turn: recorded_turn(state),
        departures,
        partial,
    };
    update(state, |record| record.finished.push(result));
}

/// The record the next game of the match starts with: the finished games, and nobody out.
pub(super) fn carried_to_next_game(state: &GameState) -> DisplayOnly<Option<Arc<GameRecord>>> {
    let record = state.game_record.get().as_ref();
    DisplayOnly::new(
        record
            .filter(|record| !record.finished.is_empty())
            .map(|record| {
                Arc::new(GameRecord {
                    departures: Vec::new(),
                    finished: record.finished.clone(),
                })
            }),
    )
}

/// The index in [`GameRecord::finished`] of the result of the game on the board, once it has
/// ended. `None` during a game, and when a match forfeit or settlement decided the match
/// instead: the last recorded game is then an earlier one, or one whose result no longer
/// stands. A settlement that agrees with a match its games already completed changes
/// nothing, so that game's result still shows.
pub(super) fn result_on_board(state: &GameState) -> Option<usize> {
    let finished = &state.game_record.get().as_ref()?.finished;
    let last = finished.last()?;
    let stands = match state.match_phase {
        MatchPhase::BetweenGames => true,
        MatchPhase::InGame | MatchPhase::Completed => {
            matches!(state.waiting_for, WaitingFor::GameOver { .. })
                && state.match_forfeit_result.is_none()
                && last.winners == elimination::game_winners(state)
        }
    };
    (stands && last.game_number == match_flow::game_on_board(state)).then(|| finished.len() - 1)
}

fn update(state: &mut GameState, edit: impl FnOnce(&mut GameRecord)) {
    let mut record = std::mem::take(&mut state.game_record)
        .into_inner()
        .unwrap_or_default();
    edit(Arc::make_mut(&mut record));
    state.game_record = DisplayOnly::new(Some(record));
}

fn recorded_turn(state: &GameState) -> Option<u32> {
    (state.turn_number > 0).then_some(state.turn_number)
}

/// CR 119.3 + CR 810.9a: the life total `player` plays with, read while they are in the game.
/// `None` where an accepted loop marked it unbounded in `unbounded_resources`: the stored
/// number is then only where the shortcut stopped.
fn recorded_life(state: &GameState, player: PlayerId) -> Option<i32> {
    let has_no_life_total = state
        .players
        .iter()
        .any(|seat| seat.id == player && seat.has_no_life_total);
    let shared_with = topology::shared_life_members(state, player);
    let unbounded = state
        .unbounded_resources
        .values()
        .flatten()
        .any(|axis| matches!(axis, ResourceAxis::Life(seat) if shared_with.contains(seat)));
    if has_no_life_total || unbounded {
        return None;
    }
    players::displayed_life_total(state, player)
}

/// Every seat, grouped by the life total it plays with, in seat order.
fn life_totals(state: &GameState) -> Vec<Vec<PlayerId>> {
    let mut seats: Vec<PlayerId> = state.players.iter().map(|seat| seat.id).collect();
    seats.sort_unstable();
    let mut totals: Vec<(topology::SharedLifeKey, Vec<PlayerId>)> = Vec::new();
    for seat in seats {
        let key = topology::shared_life_dedup_key(state, seat);
        match totals.iter_mut().find(|(known, _)| *known == key) {
            Some((_, members)) => members.push(seat),
            None => totals.push((key, vec![seat])),
        }
    }
    totals.into_iter().map(|(_, members)| members).collect()
}

/// The life of one life total: what its members still in the game have, else what the last of
/// them left with.
fn final_life(
    state: &GameState,
    members: &[PlayerId],
    departures: &[GameDeparture],
) -> Option<i32> {
    let still_in = state
        .players
        .iter()
        .find(|seat| members.contains(&seat.id) && !seat.is_eliminated);
    match still_in {
        Some(seat) => recorded_life(state, seat.id),
        None => departures
            .iter()
            .rev()
            .flat_map(|departure| &departure.players)
            .find(|departed| members.contains(&departed.player))
            .and_then(|departed| departed.life),
    }
}

fn departure_index(departures: &[GameDeparture], player: PlayerId) -> Option<usize> {
    departures.iter().position(|departure| {
        departure
            .players
            .iter()
            .any(|departed| departed.player == player)
    })
}

/// How far a side got, worst first.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Finish {
    /// Out, but the departure was not recorded.
    Unrecorded,
    /// Out with the departure at this index.
    Out(usize),
    /// In the game when it ended, or on a side that drew it.
    StillIn,
    Won,
}

fn standings(
    state: &GameState,
    winners: &[PlayerId],
    departures: &[GameDeparture],
) -> Vec<GameStanding> {
    // CR 104.4a + CR 104.4d: the last departure drew the game when it left nobody who could
    // play on. A Horde seat has no life total and never leaves, so it does not count as
    // playing on.
    let drawing_departure = (winners.is_empty()
        && state
            .players
            .iter()
            .all(|seat| seat.is_eliminated || seat.has_no_life_total))
    .then(|| departures.len().checked_sub(1))
    .flatten();
    let is_in = |player: &PlayerId| {
        state
            .players
            .iter()
            .any(|seat| seat.id == *player && !seat.is_eliminated)
    };
    // CR 104.2c + CR 104.3g + CR 104.4d: a side stands or falls together, so a member who left
    // earlier did as well as the rest of their side, whether it won, drew or lost. It is out
    // with its last member.
    let finish_of = |player: PlayerId| {
        let side = topology::winning_side(state, player);
        let last_out = departures.iter().rposition(|departure| {
            departure
                .players
                .iter()
                .any(|departed| side.contains(&departed.player))
        });
        if side.iter().any(|member| winners.contains(member)) {
            Finish::Won
        } else if side.iter().any(is_in)
            || (drawing_departure.is_some() && last_out == drawing_departure)
        {
            Finish::StillIn
        } else {
            last_out.map_or(Finish::Unrecorded, Finish::Out)
        }
    };
    // Players who share a life total are on one side.
    let finishes: Vec<(Vec<PlayerId>, Finish)> = life_totals(state)
        .into_iter()
        .map(|members| {
            let finish = finish_of(members[0]);
            (members, finish)
        })
        .collect();
    let mut standings: Vec<GameStanding> = finishes
        .iter()
        .map(|(members, finish)| GameStanding {
            players: members.clone(),
            place: 1 + finishes.iter().filter(|(_, other)| other > finish).count(),
            won: *finish == Finish::Won,
            life: final_life(state, members, departures),
        })
        .collect();
    standings.sort_by_key(|standing| standing.place);
    standings
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::elimination::{concede, end_game};
    use crate::types::format::FormatConfig;

    const P0: PlayerId = PlayerId(0);
    const P1: PlayerId = PlayerId(1);
    const P2: PlayerId = PlayerId(2);

    fn recorded(state: &GameState) -> &GameRecord {
        let record = state.game_record.get().as_ref();
        record.expect("something is recorded")
    }

    fn places(state: &GameState) -> Vec<(PlayerId, usize, bool)> {
        let record = recorded(state);
        assert_eq!(record.finished.len(), 1);
        record.finished[0]
            .standings
            .iter()
            .map(|standing| (standing.players[0], standing.place, standing.won))
            .collect()
    }

    /// CR 104.4b: a mandatory loop draws the game for those still in it. A player who left
    /// earlier did worse.
    #[test]
    fn a_loop_draw_ranks_an_earlier_departure_below_those_still_in() {
        let mut state = GameState::new(FormatConfig::free_for_all(), 3, 1);
        state.turn_number = 2;
        let _ = concede(&mut state, P1, &mut Vec::new());
        end_game(&mut state, None, &mut Vec::new());
        assert_eq!(
            places(&state),
            [(P0, 1, false), (P2, 1, false), (P1, 3, false)]
        );
    }

    #[test]
    fn unbounded_life_is_left_out() {
        let mut state = GameState::new(FormatConfig::free_for_all(), 2, 1);
        state
            .unbounded_resources
            .insert(P0, BTreeSet::from([ResourceAxis::Life(P1)]));
        end_game(&mut state, Some(P0), &mut Vec::new());
        let record = recorded(&state);
        let life: Vec<Option<i32>> = record.finished[0]
            .standings
            .iter()
            .map(|standing| standing.life)
            .collect();
        assert_eq!(life, [Some(20), None]);
    }

    /// A loop can win outright, with nobody eliminated.
    #[test]
    fn opponents_still_in_when_a_player_wins_share_the_next_place() {
        let mut state = GameState::new(FormatConfig::free_for_all(), 3, 1);
        end_game(&mut state, Some(P1), &mut Vec::new());
        assert_eq!(
            places(&state),
            [(P1, 1, true), (P0, 2, false), (P2, 2, false)]
        );
    }

    #[test]
    fn a_game_has_one_result() {
        let mut state = GameState::new(FormatConfig::free_for_all(), 2, 1);
        end_game(&mut state, Some(P0), &mut Vec::new());
        end_game(&mut state, None, &mut Vec::new());
        assert_eq!(places(&state), [(P0, 1, true), (P1, 2, false)]);
    }

    #[test]
    fn a_departure_before_the_starting_player_is_known_has_no_turn() {
        let mut state = GameState::new(FormatConfig::free_for_all(), 3, 1);
        state.turn_number = 0;
        let _ = concede(&mut state, P1, &mut Vec::new());
        assert_eq!(recorded(&state).departures[0].turn, None);
    }
}
