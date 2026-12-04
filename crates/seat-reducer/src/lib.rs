pub mod types;

use engine::types::format::{FormatConfig, GameFormat};
use engine::types::player::PlayerId;

use types::{ReducerCtx, SeatDelta, SeatError, SeatKind, SeatMutation, SeatState};

/// Apply a seat mutation to the current state.
///
/// Supports starting a full room, changing a non-host seat's kind, and removing
/// an unclaimed non-host seat while respecting the format's minimum player count.
/// All mutations are rejected once the game has started.
pub fn apply(
    state: &mut SeatState,
    mutation: SeatMutation,
    ctx: &ReducerCtx,
) -> Result<SeatDelta, SeatError> {
    if !state.is_pregame() {
        return Err(SeatError::GameStarted);
    }

    match mutation {
        SeatMutation::Start => apply_start(state, ctx),
        SeatMutation::SetKind {
            seat_index,
            kind,
            expected_kind,
        } => apply_set_kind(state, seat_index, kind, expected_kind, ctx),
        SeatMutation::Remove { seat_index } => apply_remove(state, seat_index),
    }
}

fn apply_start(state: &mut SeatState, _ctx: &ReducerCtx) -> Result<SeatDelta, SeatError> {
    if !state.is_full() {
        return Err(SeatError::NotFull);
    }

    state.game_started = true;
    Ok(SeatDelta {
        now_started: true,
        ..SeatDelta::empty()
    })
}

fn apply_set_kind(
    state: &mut SeatState,
    seat_index: u8,
    kind: SeatKind,
    expected_kind: Option<SeatKind>,
    ctx: &ReducerCtx,
) -> Result<SeatDelta, SeatError> {
    let seat = seat_index as usize;
    if seat == 0 || seat >= state.seats.len() {
        return Err(SeatError::SeatImmutable);
    }

    if expected_kind
        .as_ref()
        .is_some_and(|expected| expected != &state.seats[seat])
    {
        return Ok(SeatDelta::empty());
    }

    let current = state.seats[seat].clone();
    if current == kind {
        return Ok(SeatDelta::empty());
    }

    let mut delta = SeatDelta::empty();
    delta.mutated_seats.push(seat_index);

    match (current, kind.clone()) {
        (SeatKind::HostHuman, _) => Err(SeatError::SeatImmutable),
        (SeatKind::WaitingHuman, SeatKind::JoinedHuman)
        | (SeatKind::Ai { .. }, SeatKind::JoinedHuman)
        | (SeatKind::JoinedHuman, SeatKind::HostHuman)
        | (SeatKind::WaitingHuman, SeatKind::HostHuman)
        | (SeatKind::Ai { .. }, SeatKind::HostHuman) => Err(SeatError::InvalidTransition),
        (SeatKind::WaitingHuman, SeatKind::WaitingHuman)
        | (SeatKind::JoinedHuman, SeatKind::JoinedHuman) => Ok(delta),
        (SeatKind::WaitingHuman, SeatKind::Ai { difficulty, deck }) => {
            let resolved = ctx
                .deck_resolver
                .resolve(&deck)
                .map_err(SeatError::DeckResolutionFailed)?;
            state.seats[seat] = kind;
            state.tokens[seat].clear();
            delta.new_ai.push((seat_index, difficulty, resolved));
            Ok(delta)
        }
        (SeatKind::Ai { .. }, SeatKind::WaitingHuman) => {
            state.seats[seat] = SeatKind::WaitingHuman;
            state.tokens[seat].clear();
            delta.removed_ai.push(seat_index);
            Ok(delta)
        }
        (SeatKind::Ai { .. }, SeatKind::Ai { difficulty, deck }) => {
            let resolved = ctx
                .deck_resolver
                .resolve(&deck)
                .map_err(SeatError::DeckResolutionFailed)?;
            state.seats[seat] = kind;
            state.tokens[seat].clear();
            delta.removed_ai.push(seat_index);
            delta.new_ai.push((seat_index, difficulty, resolved));
            Ok(delta)
        }
        (SeatKind::JoinedHuman, SeatKind::WaitingHuman) => {
            delta.invalidated_tokens.push(state.tokens[seat].clone());
            state.tokens[seat].clear();
            state.seats[seat] = SeatKind::WaitingHuman;
            Ok(delta)
        }
        (SeatKind::JoinedHuman, SeatKind::Ai { difficulty, deck }) => {
            let resolved = ctx
                .deck_resolver
                .resolve(&deck)
                .map_err(SeatError::DeckResolutionFailed)?;
            delta.invalidated_tokens.push(state.tokens[seat].clone());
            state.tokens[seat].clear();
            state.seats[seat] = kind;
            delta.new_ai.push((seat_index, difficulty, resolved));
            Ok(delta)
        }
    }
}

/// Horde Magic: the lowest seat anchoring one contiguous run of AI seats
/// covering the whole Horde roster, or `None` when the layout has no such run.
/// The roster is one seat per Horde library (1 for a single-Horde deck, 2 for
/// the LOTR "Two Towers" pairing). There is deliberately no lowest-AI-seat
/// fallback: anchoring a partial run would load the challenge library onto a
/// human seat.
pub fn horde_anchor(
    format: &FormatConfig,
    player_count: u8,
    is_ai: impl Fn(PlayerId) -> bool,
) -> Option<PlayerId> {
    let horde_seat_count = format
        .horde_ruleset
        .as_ref()
        .map_or(1, |rules| rules.horde_decks().len()) as u8;
    (0..player_count)
        .find(|&start| {
            (0..horde_seat_count).all(|offset| is_ai(PlayerId(start.saturating_add(offset))))
        })
        .map(PlayerId)
}

/// The format as the session rebuilds it once `seat` is removed. A Horde room
/// anchors its Horde through [`horde_anchor`], so the anchor must be recomputed
/// over the smaller roster rather than read from the room's current format.
fn roster_after_removal(state: &SeatState, seat: usize) -> FormatConfig {
    let mut format = state.format.clone();
    if format.format != GameFormat::Horde {
        return format;
    }
    let mut seats: Vec<&SeatKind> = state.seats.iter().collect();
    seats.remove(seat);
    format.archenemy_player = horde_anchor(&format, seats.len() as u8, |player| {
        matches!(seats.get(player.0 as usize), Some(SeatKind::Ai { .. }))
    });
    format
}

fn apply_remove(state: &mut SeatState, seat_index: u8) -> Result<SeatDelta, SeatError> {
    let seat = seat_index as usize;
    if seat == 0 || seat >= state.seats.len() {
        return Err(SeatError::SeatImmutable);
    }
    if state.seats.len() <= state.format.min_players as usize {
        return Err(SeatError::BelowFormatMin);
    }

    match &state.seats[seat] {
        SeatKind::JoinedHuman => return Err(SeatError::SeatClaimed),
        SeatKind::HostHuman => return Err(SeatError::SeatImmutable),
        SeatKind::Ai { .. } | SeatKind::WaitingHuman => {}
    }

    // The smaller roster must still be one the format can deal: Horde sizes the
    // survivor pool by seat count, so a ruleset admitted at N seats can have a
    // pool below 1 at N-1. Refuse here, before any seat is dropped, so the
    // session rebuild never sees a roster the engine would panic on. This runs
    // after the seat-kind checks so an unremovable seat keeps its own error.
    // The check reads the format the session will rebuild, not the one the
    // room holds now: removing a lower seat moves the Horde down with it.
    roster_after_removal(state, seat)
        .validate_restored_for_player_count((state.seats.len() - 1) as u8)
        .map_err(SeatError::InvalidRoster)?;

    let removed_kind = state.seats.remove(seat);
    state.tokens.remove(seat);

    let mut delta = SeatDelta::empty();
    delta.mutated_seats = (seat_index..state.seats.len() as u8).collect();
    if matches!(removed_kind, SeatKind::Ai { .. }) {
        delta.removed_ai.push(seat_index);
    }

    delta.renumbering = Some(types::Renumbering {
        removed_index: seat_index,
        remapping: (seat_index + 1..=state.seats.len() as u8)
            .map(|old| (old, old - 1))
            .collect(),
    });

    Ok(delta)
}

#[cfg(test)]
mod tests;
