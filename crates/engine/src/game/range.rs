//! CR 801.2-801.2d: limited range of influence — the per-observer range
//! authority and its turn-begin snapshot.
//!
//! Almost every CR 801 subrule reduces to one question: may this observer
//! reach this player or object? This module answers it. [`snapshot`] freezes
//! the per-observer in-range player sets as each turn begins (CR 801.2c);
//! [`object_in_range`] extends the answer to objects via their controller,
//! owner, or battle protector (CR 801.2d + CR 108.4).
//!
//! Production-dead until the range gate opens: [`snapshot`] returns `None`
//! before any seat scan whenever no limited range is configured (all of
//! today's games), and every ingress still refuses a limited-range config.
//! First consumers: the central reach gates.
//!
//! CR 801.5a–c (choice offers): a chosen object or player must lie in the
//! CHOOSER's range (801.5a) AND the CONTROLLER's range (801.4/801.10) — the
//! dual-range rule. Every choice-seam gate reads this module twice, once per
//! observer, with the `None`-transparent `*_opt` forms below. When no
//! in-range player can make a singular choice, CR 801.5c substitutes the
//! closest appropriate player to the controller's left
//! ([`crate::game::players::closest_chooser_left`]); options that merely
//! mention out-of-range players stay choosable (801.5b, never gated).

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::game::players::{is_alive, next_player, previous_player};
use crate::types::format::RangeOfInfluenceConfig;
use crate::types::game_state::GameState;
use crate::types::identifiers::ObjectId;
use crate::types::player::PlayerId;

/// CR 801.2c: the per-observer in-range player sets, determined as each turn
/// begins. One entry per living observer, each naming the living players
/// within that observer's own radius — including the observer themself
/// (CR 801.2b). Overwritten wholesale at every turn begin; never mutated
/// mid-turn. `BTreeMap`/`BTreeSet` match the config's keyed containers and
/// give deterministic serialization for save files.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RangeSnapshot(pub BTreeMap<PlayerId, BTreeSet<PlayerId>>);

/// CR 801.2a: the radius a single observer reaches — their per-seat override
/// when one is configured, else the table default. Different players may have
/// different ranges of influence, so an emperor can reach a general who
/// cannot reach back.
pub fn radius_for(config: &RangeOfInfluenceConfig, observer: PlayerId) -> u8 {
    config
        .player_overrides
        .get(&observer)
        .copied()
        .unwrap_or(config.default_range)
}

/// CR 801.2: the distance between two seats, measured in player seats along
/// the seat ring. Each step counts one living seat: both ring walks skip
/// eliminated players, so the ring closes over seats no longer in the game
/// (CR 801.2c example: Rob's departure brings Carissa into Alex's range).
/// The distance is the shorter of the two ring directions. `None` when
/// either seat is absent from the ring or no longer in the game.
pub fn distance_in_seats(state: &GameState, from: PlayerId, to: PlayerId) -> Option<u32> {
    if !state.seat_order.contains(&from) || !state.seat_order.contains(&to) {
        return None;
    }
    if !is_alive(state, from) || !is_alive(state, to) {
        return None;
    }
    // CR 801.2b: a player is always within their own range of influence —
    // self distance is 0, so the radius check below always admits it.
    if from == to {
        return Some(0);
    }
    let living = state
        .seat_order
        .iter()
        .copied()
        .filter(|seat| is_alive(state, *seat))
        .count();
    let clockwise = walk_distance(state, from, to, next_player, living);
    let counterclockwise = walk_distance(state, from, to, previous_player, living);
    match (clockwise, counterclockwise) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }
}

/// Count `step`-walk seats from `from` until `to`, bounded by the living
/// seat count. The bound is pure defense: both seats are alive on one ring,
/// so a connected walk always arrives.
fn walk_distance(
    state: &GameState,
    from: PlayerId,
    to: PlayerId,
    step: fn(&GameState, PlayerId) -> PlayerId,
    bound: usize,
) -> Option<u32> {
    let mut seat = from;
    let mut steps: u32 = 0;
    while seat != to && (steps as usize) < bound {
        seat = step(state, seat);
        steps += 1;
    }
    if seat == to {
        Some(steps)
    } else {
        None
    }
}

/// CR 801.2c: determine every living observer's in-range set. `None` input
/// config yields `None` before any seat scan (the unlimited fast path), so
/// unlimited games execute one added `is_none()` check per turn begin.
/// Called only from turn-begin sites (`turns::begin_next_turn`'s committed
/// path and both `engine::start_game_*` turn-1 blocks); gates read the
/// stored snapshot and never call this themselves.
pub fn snapshot(state: &GameState) -> Option<RangeSnapshot> {
    let config = state.format_config.range_of_influence.as_deref()?;
    let mut observers = BTreeMap::new();
    for observer in state
        .seat_order
        .iter()
        .copied()
        .filter(|seat| is_alive(state, *seat))
    {
        let radius = u32::from(radius_for(config, observer));
        let mut in_range = BTreeSet::new();
        // CR 801.2b: a player is always within their own range of influence,
        // even at radius 0.
        in_range.insert(observer);
        for candidate in state
            .seat_order
            .iter()
            .copied()
            .filter(|seat| is_alive(state, *seat))
        {
            if let Some(distance) = distance_in_seats(state, observer, candidate) {
                if distance <= radius {
                    in_range.insert(candidate);
                }
            }
        }
        observers.insert(observer, in_range);
    }
    Some(RangeSnapshot(observers))
}

/// CR 801.2d + CR 108.4/108.4a: the players whose range decides whether
/// `object_id` is within an observer's range of influence — the controller
/// on the battlefield (CR 110.2) or the stack (CR 112.2), else the owner —
/// plus a battlefield battle's protector (CR 801.2d, second sentence; CR
/// 400.7 admits no off-battlefield protector). Empty when the id names
/// neither a known object nor a stack entry.
pub fn object_authorities(state: &GameState, object_id: ObjectId) -> Vec<PlayerId> {
    let mut authorities = Vec::new();
    if state.battlefield.contains(&object_id) {
        if let Some(object) = state.objects.get(&object_id) {
            authorities.push(object.controller);
        }
    } else if let Some(entry) = state
        .stack
        .iter()
        .find(|entry| entry.id == object_id || entry.source_id == object_id)
    {
        authorities.push(entry.controller);
    } else if let Some(object) = state.objects.get(&object_id) {
        authorities.push(object.owner);
    }
    // CR 400.7 + CR 310.9a: the protector is designated as the battle
    // enters the battlefield, and a zone change makes a new object with no
    // memory of its previous existence. `protector()` reads unzoned chosen
    // attributes the zone pipeline clears only on battlefield entry, so an
    // off-battlefield battle would report a phantom protector — gate on
    // battlefield membership.
    if state.battlefield.contains(&object_id) {
        if let Some(protector) = state
            .objects
            .get(&object_id)
            .and_then(|object| object.protector())
        {
            if !authorities.contains(&protector) {
                authorities.push(protector);
            }
        }
    }
    authorities
}

/// CR 801.2d: whether `object_id` is within `observer`'s range of influence
/// — any of its authorities is in the observer's snapshot set. An observer
/// with no snapshot entry (not in the game when the turn began) reaches no
/// object.
pub fn object_in_range(
    state: &GameState,
    snapshot: &RangeSnapshot,
    observer: PlayerId,
    object_id: ObjectId,
) -> bool {
    match snapshot.0.get(&observer) {
        Some(in_range) => object_authorities(state, object_id)
            .iter()
            .any(|authority| in_range.contains(authority)),
        None => false,
    }
}

/// CR 801.2 + CR 801.2b: whether `candidate` is within `observer`'s range
/// of influence — frozen-set membership in the observer's snapshot entry.
/// Self membership holds by construction (CR 801.2b self-insert); an
/// observer with no snapshot entry (not in the game when the turn began)
/// reaches no player, not even themself.
pub fn player_in_range(snapshot: &RangeSnapshot, observer: PlayerId, candidate: PlayerId) -> bool {
    snapshot
        .0
        .get(&observer)
        .is_some_and(|in_range| in_range.contains(&candidate))
}

/// CR 801: the `None`-transparent [`player_in_range`] read. `None` snapshot
/// ⟺ unlimited range, so every gate checks `None` first and allows — one
/// added `is_none()` per call on unlimited boards.
pub fn player_in_range_opt(
    snapshot: Option<&RangeSnapshot>,
    observer: PlayerId,
    candidate: PlayerId,
) -> bool {
    snapshot.is_none_or(|snapshot| player_in_range(snapshot, observer, candidate))
}

/// CR 801: the `None`-transparent [`object_in_range`] read. `None` snapshot
/// ⟺ unlimited range, so every gate checks `None` first and allows.
pub fn object_in_range_opt(
    state: &GameState,
    snapshot: Option<&RangeSnapshot>,
    observer: PlayerId,
    object_id: ObjectId,
) -> bool {
    snapshot.is_none_or(|snapshot| object_in_range(state, snapshot, observer, object_id))
}
