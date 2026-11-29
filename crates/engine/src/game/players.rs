use serde::{Deserialize, Serialize};

use crate::types::ability::{AggregateFunction, ControllerRef, PlayerRelation, SeatDirection};
use crate::types::events::{GameEvent, PlayerActionKind};
use crate::types::game_state::GameState;
use crate::types::game_state::StackEntry;
use crate::types::game_state::{LinkedExileSnapshot, TriggerSourceContext};
use crate::types::identifiers::ObjectId;
use crate::types::phase::TurnDirection;
use crate::types::player::{Player, PlayerId};
use crate::types::zones::Zone;

/// Returns true if the player exists in the game and is not eliminated.
pub fn is_alive(state: &GameState, player: PlayerId) -> bool {
    state
        .players
        .iter()
        .any(|p| p.id == player && !p.is_eliminated)
}

/// May this seat be CHOSEN AT ALL — whether the choice is a target (CR 115.1) or not
/// (CR 115.10a)? The EXISTENCE half only.
///
/// CR 800.4: "multiplayer games can continue after one or more players have left the
/// game" — a departed seat is no longer one of CR 102.1's "people in the game", so it is
/// not choosable by anything.
///
/// CR 702.26b as an explicit MIRROR, never as authority: 702.26b is PERMANENT phasing
/// ("a phased-out permanent is treated as though it does not exist"); the engine's
/// PLAYER-level phased-out flag mirrors that wording. The MIRROR label is load-bearing —
/// 702.26b is not a rule about players and must not be read as one.
///
/// NOTE the CR set deliberately does NOT include CR 800.4a: that rule governs a departed
/// player's OBJECTS, control effects and priority — not the legality of a choice.
///
/// TARGETED choices need MORE than this: see [`crate::game::targeting::player_is_legal_target`],
/// which adds the targeting-only exclusions. CR 115.10a is the boundary — a seat that is
/// merely *chosen* (CR 701.34a proliferate, CR 701.30b clash, CR 702.132a assist) is not a
/// target, so those exclusions must NOT be applied here. Applying them would refuse a
/// legal choice, which is exactly the over-veto class this split exists to prevent.
///
/// This is the choke point for the CHOICE-ENUMERATION class: every seam that materializes
/// a list of seats offered to a player to pick from routes through this function (directly
/// or through [`choosable_opponents`]), so the enumerating sides cannot drift apart.
pub fn player_exists_for_choice(state: &GameState, player: PlayerId) -> bool {
    is_alive(state, player)
        && !state
            .players
            .iter()
            .any(|p| p.id == player && p.is_phased_out())
}

/// CR 607.2d / CR 607.2m (by analogy): true iff `player`'s durable per-player
/// `chosen_attributes` records a `ChosenAttribute::Label` equal to `label`
/// (case-insensitive). Single authority consulted by every "player who last
/// chose <anchor>" read site — `TargetFilter::PlayerWhoChoseLabel` (land-drop
/// static), `FilterProp::ControllerChoseLabel` (creature anthem), and the
/// `SwapChosenLabels` chaos effect — so the anchor-label predicate is defined
/// exactly once. Case-insensitive so parser canonicalization never desyncs.
pub fn player_last_chose_label(state: &GameState, player: PlayerId, label: &str) -> bool {
    state.players.iter().any(|p| {
        p.id == player
            && p.chosen_attributes.iter().any(|a| {
                matches!(a, crate::types::ability::ChosenAttribute::Label(l)
                    if l.eq_ignore_ascii_case(label))
            })
    })
}

/// CR 102.1 / CR 500.1: Next living player in seat (turn) order.
///
/// Returns the next living player in seat order after `current`, wrapping around.
/// If `current` is the only living player, returns `current`.
pub fn next_player(state: &GameState, current: PlayerId) -> PlayerId {
    let seat_order = &state.seat_order;
    let len = seat_order.len();
    if len == 0 {
        return current;
    }

    let current_idx = seat_order.iter().position(|&id| id == current).unwrap_or(0);

    for offset in 1..=len {
        let idx = (current_idx + offset) % len;
        let candidate = seat_order[idx];
        if is_alive(state, candidate) {
            return candidate;
        }
    }

    // Only living player (or no living players — shouldn't happen)
    current
}

/// CR 102.1 / CR 500.1: Previous living player in seat (turn) order.
///
/// Returns the previous living player in seat order before `current`, wrapping
/// around (the seat to `current`'s right, since turn order proceeds to the
/// left per CR 101.4 / CR 103.1). Skips eliminated players. If `current` is the
/// only living player, returns `current`.
pub fn previous_player(state: &GameState, current: PlayerId) -> PlayerId {
    let seat_order = &state.seat_order;
    let len = seat_order.len();
    if len == 0 {
        return current;
    }

    let current_idx = seat_order.iter().position(|&id| id == current).unwrap_or(0);

    for offset in 1..=len {
        // Walk backward through the seat ring (wrapping) by adding `len - offset`.
        let idx = (current_idx + len - (offset % len)) % len;
        let candidate = seat_order[idx];
        if is_alive(state, candidate) {
            return candidate;
        }
    }

    // Only living player (or no living players — shouldn't happen)
    current
}

/// CR 103.1: Seat index reached by walking `offset` seats from `start_idx` in
/// the current turn-order direction. `Normal` walks forward (clockwise, the
/// CR 103.1 default); `Reversed` walks backward (Temple of Atropos, Aeon Engine,
/// Time Distortion). This is the SINGLE authority for turn-order direction —
/// physical seating (`neighbor`/`next_player`/`previous_player`) is deliberately
/// NOT routed through it, since "the player to your left" is fixed regardless of
/// turn direction (Pramikon, Sky Rampart). The `Reversed` arithmetic matches the
/// backward walk in `previous_player`.
pub(crate) fn turn_order_index(
    start_idx: usize,
    offset: usize,
    len: usize,
    dir: TurnDirection,
) -> usize {
    match dir {
        TurnDirection::Normal => (start_idx + offset) % len,
        TurnDirection::Reversed => (start_idx + len - (offset % len)) % len,
    }
}

/// CR 101.4 / CR 103.1: Next living player to take a turn, in the current
/// turn-order direction. `Normal` == [`next_player`]; `Reversed` ==
/// [`previous_player`]. Use this for turn-order progression; use `next_player` /
/// `previous_player` directly only for fixed physical-seating queries.
pub fn next_player_in_turn_order(state: &GameState, current: PlayerId) -> PlayerId {
    match state.turn_direction {
        TurnDirection::Normal => next_player(state, current),
        TurnDirection::Reversed => previous_player(state, current),
    }
}

/// CR 800.4g + CR 800.4h: an object requires a choice of a player who has left
/// the game. The controller of the object — read now, live while it is on the
/// stack and last-known once it has left (`stack::resolving_object_controller`),
/// never the CR 112.2 default while the spell is on the stack — chooses another
/// player to make it; a controller who has left is a player a rule requires to
/// choose, so the next player in turn order after them elects instead
/// (CR 800.4h). "Another player" is any player other than the one who left —
/// every player still in the game, in APNAP order, the elector included
/// (CR 102.1). The second sentence of CR 800.4g does not apply to either
/// caller: the original choice was the one the object's instructions give its
/// controller (CR 608.2c + CR 608.2d), made by whoever controlled it when the
/// choice was to be made — not by an opponent of the controller. A later change
/// of control (a thief leaving, CR 800.4a) makes another player the object's
/// controller; it does not turn that controller's own choice into an opponent's
/// choice, and the new controller is the player its instructions now name
/// (CR 608.2c).
pub(crate) struct SubstituteChooserElection {
    pub elector: PlayerId,
    pub candidates: Vec<PlayerId>,
}

/// The election of a substitute chooser for a choice that `object` — the
/// resolution carrier — requires of a player who has left (see
/// [`SubstituteChooserElection`]).
pub(crate) fn substitute_chooser_election(
    state: &GameState,
    object: &StackEntry,
) -> SubstituteChooserElection {
    let controller = super::stack::resolving_object_controller(state, object);
    let elector = if is_alive(state, controller) {
        controller
    } else {
        next_player_in_turn_order(state, controller)
    };
    let candidates = apnap_order(state)
        .into_iter()
        .filter(|&player| is_alive(state, player))
        .collect();
    SubstituteChooserElection {
        elector,
        candidates,
    }
}

/// CR 102.1 + CR 103.1: Single authority for seating-neighbor resolution.
///
/// Resolves the living player seated immediately to `controller`'s left or
/// right. Turn order proceeds clockwise to the active player's left
/// (CR 101.4 / CR 103.1), so `Left` walks forward in `seat_order`
/// (`next_player`) and `Right` walks backward (`previous_player`).
pub fn neighbor(state: &GameState, controller: PlayerId, direction: SeatDirection) -> PlayerId {
    match direction {
        SeatDirection::Left => next_player(state, controller),
        SeatDirection::Right => previous_player(state, controller),
    }
}

/// CR 102.2 + CR 508.1c: The nearest *opponent* in the given seating direction,
/// skipping living teammates. In a free-for-all every other seat is an opponent
/// so this equals [`neighbor`], but in team formats (Two-Headed Giant, CR 810)
/// an adjacent teammate is not the "nearest opponent" — the walk continues past
/// them to the first living opponent in that direction.
///
/// Walks the seat ring one living player at a time via [`neighbor`]; returns
/// `None` only if the walk returns to `controller` without finding an opponent
/// (e.g. `controller` is the sole living player). Termination is guaranteed:
/// each step advances deterministically around the finite living-seat ring.
pub fn nearest_opponent(
    state: &GameState,
    controller: PlayerId,
    direction: SeatDirection,
) -> Option<PlayerId> {
    let mut candidate = neighbor(state, controller, direction);
    while candidate != controller {
        if is_opponent(state, controller, candidate) {
            return Some(candidate);
        }
        candidate = neighbor(state, candidate, direction);
    }
    None
}

/// CR 102.2 / CR 102.3: Opponents in two-player and multiplayer games.
///
/// Returns all living players not on the given player's team, in seat order.
pub fn opponents(state: &GameState, player: PlayerId) -> Vec<PlayerId> {
    state
        .seat_order
        .iter()
        .copied()
        .filter(|&id| is_opponent(state, player, id) && is_alive(state, id))
        .collect()
}

/// CR 115.10a: the opponents of `player` that may be CHOSEN — [`opponents`] narrowed by
/// [`player_exists_for_choice`].
///
/// Opponent-hood itself is whatever [`opponents`] says (CR 102.2 in a two-player game,
/// CR 102.3 in a game between teams; a free-for-all has no single defining rule and the
/// engine's authority is `topology::is_opponent`). This function adds no relation — only
/// the existence conjunct.
///
/// This is a SIBLING of [`opponents`], never a conjunct pushed INTO it. `opponents` is the
/// seat-RELATION authority, consumed across the whole engine by combat, targeting,
/// visibility and replacement — each governed by its own CR section — so widening it
/// would silently change every one of them. Same two-layer split as
/// [`crate::game::targeting::player_is_legal_target`] vs [`player_exists_for_choice`]: the
/// CHOICE seam gets the conjunct, the RELATION seam does not.
pub fn choosable_opponents(state: &GameState, player: PlayerId) -> Vec<PlayerId> {
    opponents(state, player)
        .into_iter()
        .filter(|&id| player_exists_for_choice(state, id))
        .collect()
}

/// CR 102.1 + CR 800.4j: the player whose turn it is; `None` while a turn whose active player has
/// left the game continues without one. `state.active_player` keeps naming that seat, because
/// turn order still runs from it.
pub fn active_player(state: &GameState) -> Option<PlayerId> {
    is_alive(state, state.active_player).then_some(state.active_player)
}

/// CR 102.1 + CR 805.4a: the players whose turn it is — every living member of the active
/// player's side on a shared team turn, else the active player; nobody without one (CR 800.4j).
pub fn turn_players(state: &GameState) -> Vec<PlayerId> {
    let Some(active) = active_player(state) else {
        return Vec::new();
    };
    if super::topology::side_takes_shared_turn(state, active) {
        super::topology::team_members(state, active)
    } else {
        vec![active]
    }
}

/// CR 805.4 + CR 805.9: whether it is `player`'s turn — on a shared team turn every member of
/// the active team is an active player, so "your turn" holds for each of them.
pub fn is_turn_player(state: &GameState, player: PlayerId) -> bool {
    turn_players(state).contains(&player)
}

/// CR 102.3 + CR 800.4j: whether it is an opponent's turn for `player`; a turn without an active
/// player is no player's turn.
pub fn is_opponents_turn(state: &GameState, player: PlayerId) -> bool {
    active_player(state).is_some_and(|active| is_opponent(state, player, active))
}

/// CR 102.2 / CR 102.3: Whether `other` is an opponent of `player`.
pub fn is_opponent(state: &GameState, player: PlayerId, other: PlayerId) -> bool {
    super::topology::is_opponent(state, player, other)
}

/// CR 102.1 / CR 102.2 / CR 102.3 / CR 109.5: Match a player against a
/// relation to the resolving effect's controller.
pub fn matches_relation(
    state: &GameState,
    player: PlayerId,
    controller: PlayerId,
    relation: PlayerRelation,
) -> bool {
    match relation {
        PlayerRelation::Controller => player == controller,
        PlayerRelation::Opponent => is_opponent(state, controller, player),
        PlayerRelation::All => true,
    }
}

/// CR 608.2c + CR 109.5: Whether `player` performed `action` during the
/// current top-level resolution.
pub fn performed_action_this_way(
    state: &GameState,
    player: PlayerId,
    action: PlayerActionKind,
) -> bool {
    state.player_actions_this_way.contains(&(player, action))
}

/// CR 101.4: APNAP (Active Player, Non-Active Player) ordering.
///
/// Returns living players in APNAP order, starting from the active player
/// and proceeding in seat order.
pub fn apnap_order(state: &GameState) -> Vec<PlayerId> {
    apnap_order_from(state, None, state.active_player)
}

/// CR 101.4 + CR 800.4 + CR 800.4f: APNAP ordering with an optional turn-order
/// override.
///
/// When `starting_with` is `None`, behaves identically to `apnap_order` —
/// living players are returned starting from the active player and walking
/// forward in seat order, per CR 101.4 (APNAP).
///
/// When `starting_with` is `Some(ControllerRef::You)` the sequence instead
/// begins at `controller`. This is required by Join Forces ("Starting with
/// you, each player may pay any amount of mana") and other effects that
/// override the default APNAP turn-order start (CR 800.4): players act in
/// turn order, but starting from a designated player rather than the active
/// player. Other `ControllerRef` variants are not currently produced as
/// turn-order overrides on `player_scope` iteration and fall back to the
/// APNAP anchor — the match below lists each explicitly so adding a new
/// variant intentionally forces the author to declare whether it shifts
/// the start or not.
///
/// CR 800.4f: For Join Forces in particular, eliminated players cannot pay
/// the cost; for the broader API, eliminated players never act, so they are
/// filtered out regardless of branch.
pub fn apnap_order_from(
    state: &GameState,
    starting_with: Option<ControllerRef>,
    controller: PlayerId,
) -> Vec<PlayerId> {
    let seat_order = &state.seat_order;
    let len = seat_order.len();
    if len == 0 {
        return Vec::new();
    }

    // CR 101.4 + CR 800.4: Resolve the start anchor. Each `ControllerRef`
    // variant is listed explicitly so introducing a new variant produces a
    // compile error here rather than a silent fall-back to APNAP.
    let start_player = match starting_with {
        Some(ControllerRef::You) => controller,
        // CR 101.4 + CR 109.4: a resolution-time snapshot names the anchor
        // outright, so it anchors AT that id. Folding it into the default arm
        // below would silently order from the active player whenever the
        // snapshotted player is not the active one — the exact case the variant
        // exists to represent. Unlike its dynamic siblings there is nothing to
        // resolve and no context to be missing, so there is no reason to fail
        // closed here.
        Some(ControllerRef::SpecificPlayer { id }) => id,
        None
        | Some(
            ControllerRef::Opponent
            | ControllerRef::ScopedPlayer
            | ControllerRef::TargetPlayer
            | ControllerRef::TargetOpponent
            | ControllerRef::DeclaredPlayer { .. }
            | ControllerRef::ParentTargetController
            | ControllerRef::EventTargetController
            | ControllerRef::ParentTargetOwner
            | ControllerRef::DefendingPlayer { .. }
            | ControllerRef::SourceChosenPlayer
            | ControllerRef::ChosenPlayer { .. }
            | ControllerRef::TriggeringPlayer
            // CR 303.4b: Enchanted-player scope is not enumerable. Fail closed.
            | ControllerRef::EnchantedPlayer
            // CR 102.1: the active player is exactly this default anchor.
            | ControllerRef::ActivePlayer,
        ) => state.active_player,
    };

    // CR 101.4 + CR 103.1: APNAP follows the current turn-order direction, with
    // each shared side collapsed to a single choice group and each individual seat
    // its own group (see `topology::apnap_choice_groups_from`). Flattening that is
    // the living APNAP order for every side shape — uniform-individual (one group
    // per seat), uniform-shared, and the mixed Horde game alike — so this is a
    // single delegation rather than a per-format branch.
    super::topology::apnap_order_from(state, start_player)
}

/// CR 603.10a + CR 607.2a: Return the cards linked as "exiled with" `source_id`.
/// Leaves-the-battlefield triggers prefer the trigger event's zone-change snapshot
/// because `TrackedBySource` links are pruned immediately on battlefield exit per
/// CR 400.7. Outside that look-back path, fall back to the exile-link store's
/// links of the incarnation this read is made for. The final linked-exile LKI
/// fallback is incarnation-bounded the same way (CR 400.7). A record with a
/// trigger source context reads `linked_exile_pile`.
pub fn linked_exile_cards_for_source(
    state: &GameState,
    source_id: ObjectId,
) -> Vec<LinkedExileSnapshot> {
    if let Some(GameEvent::ZoneChanged {
        object_id,
        from: Some(Zone::Battlefield),
        record,
        ..
    }) = state.current_trigger_event.as_ref()
    {
        if *object_id == source_id {
            let linked = match record.trigger_source_context() {
                Some(source) => linked_exile_pile(state, source),
                None => record.linked_exile_snapshot.clone(),
            };
            if !linked.is_empty() {
                return linked;
            }
        }
    }

    // CR 113.7a + CR 400.7: an ability of an older incarnation reads only that
    // incarnation's cards, never the pile of the object that replaced it.
    let reader = crate::game::exile_links::linked_exile_incarnation(state, source_id);
    let linked: Vec<LinkedExileSnapshot> =
        crate::game::exile_links::links_for_reader(state, source_id, reader)
            .filter_map(|link| {
                crate::game::exile_links::exiled_card_snapshot(state, link.exiled_id)
            })
            .collect();
    if !linked.is_empty() {
        return linked;
    }

    // CR 607.2a + CR 607.2b + CR 113.7a: The reader has no links (the source left
    // the battlefield, e.g. sacrificed as its own ability's cost, or the reader is
    // a departed incarnation whose tracked links were pruned or never made). Fall
    // back to the linked-exile LKI, again only to the reader's piles.
    crate::game::exile_links::lki_snapshots_for_reader(state, source_id, reader)
        .cloned()
        .collect()
}

/// CR 607.2a + CR 400.7: The cards linked to a trigger bound to `source`: its
/// latched snapshot plus the linked-exile LKI recorded for that incarnation
/// (its departure pile and what it exiled after departing).
pub fn linked_exile_pile(
    state: &GameState,
    source: &TriggerSourceContext,
) -> Vec<LinkedExileSnapshot> {
    let bound = source.identity.reference;
    let mut pile = source.linked_exile_snapshot.clone();
    // `departed`, not `admits`: an entry whose successor is this incarnation
    // belongs to an earlier departure, a different object.
    let later = state
        .linked_exile_lki
        .get(&bound.object_id)
        .into_iter()
        .flatten()
        .filter(|lki| lki.departed == bound.incarnation)
        .flat_map(|lki| &lki.snapshot);
    for snap in later {
        if !pile
            .iter()
            .any(|p| p.exiled_id == snap.exiled_id && p.incarnation == snap.incarnation)
        {
            pile.push(snap.clone());
        }
    }
    pile
}

/// CR 406.6 + CR 607.1: Returns true if `player` owns at least one card currently
/// in exile that is linked to `source_id`.
pub fn owns_card_exiled_by_source(
    state: &GameState,
    player: PlayerId,
    source_id: ObjectId,
) -> bool {
    linked_exile_cards_for_source(state, source_id)
        .iter()
        .any(|entry| entry.owner == player)
}

/// Returns teammates of the given player.
/// For Two-Headed Giant: players 0+1 are team A, players 2+3 are team B.
/// For non-team formats, returns an empty vec.
pub fn teammates(state: &GameState, player: PlayerId) -> Vec<PlayerId> {
    super::topology::teammates(state, player)
}

/// CR 810.9a + CR 810.9d: Fold a player population into one i32 by aggregating
/// each DISTINCT team's exact shared total ([`team_life_sum`]) exactly once
/// (dedup by team), then saturating the result into `i32` once, so a Sum stays
/// exact whenever the result fits, even when a team above `i32::MAX` and a team
/// below 0 fold back into range.
/// Min/Max = extremum over team totals; Sum = Σ team totals (no double-count).
/// Empty population → 0. Off-team every player is its own singleton team, so
/// this matches a per-individual fold: the dedup key is a per-seat variant,
/// distinct per player even when two players share a `team_index` (e.g. a 1v1
/// where players 0 and 1 are both `team_index == 0`) — and distinct from any
/// shared-side key, so a Horde seat never collapses into the survivor pool.
/// CR 810.9d is the confirming example: a per-team extremum (Repay in Kind)
/// reads each team's total once, not each member.
pub(crate) fn aggregate_over_teams<I>(
    state: &GameState,
    players: I,
    aggregate: AggregateFunction,
) -> i32
where
    I: IntoIterator<Item = PlayerId>,
{
    let mut seen = std::collections::BTreeSet::new();
    let team_sums = players.into_iter().filter_map(|pid| {
        let key = super::topology::shared_life_dedup_key(state, pid);
        seen.insert(key).then(|| team_life_sum(state, pid))
    });
    let exact = match aggregate {
        AggregateFunction::Max => super::extremum::greatest(team_sums).unwrap_or(0),
        AggregateFunction::Min => super::extremum::least(team_sums).unwrap_or(0),
        AggregateFunction::Sum => team_sums.sum(),
    };
    super::arithmetic::i64_to_i32_saturating(exact)
}

/// CR 810.4 + CR 810.9a: the exact value of a player's team's shared life
/// total: the sum of the living members' `Player::life` fields, in `i64` so no
/// team can overflow it. Outside a shared-life format it is the player's own
/// life, and a player who has left the game reads 0, as `team_life_total` does.
pub(crate) fn team_life_sum(state: &GameState, player: PlayerId) -> i64 {
    life_fields_total(state, &super::topology::shared_life_members(state, player))
}

/// CR 810.4 + CR 810.9a: A player's team's shared life total. In non-team
/// formats this is just the player's own life total — `teammates` returns
/// empty, so the sum degenerates to the single value. CR 810.9a: "If a cost
/// or effect needs to know the value of an individual player's life total,
/// that cost or effect uses the team's life total instead" — callers that
/// read an individual life total for a comparison, cost, or SBA check in a
/// team-based format must go through this accessor rather than `Player::life`
/// directly. The underlying per-player `life` fields remain the single
/// source of truth (CR 810.9: life loss/gain still happens to "each player
/// individually") — this is a pure derived sum, not a separate stored pool.
/// The reading is the exact [`team_life_sum`] saturated into `i32` once;
/// saturation keeps the sign, so the CR 810.8c / CR 704.5a "0 or less" check
/// answers as the exact total does.
pub fn team_life_total(state: &GameState, player: PlayerId) -> i32 {
    super::arithmetic::i64_to_i32_saturating(team_life_sum(state, player))
}

/// CR 810.4 + CR 810.9: The stored life fields a life change to `player`
/// adjusts, in the order the change is stored: `player`'s own field first,
/// then the other living members of its shared life total in
/// `topology::shared_life_members` order. Outside a shared-life format this is
/// `player` alone; `player` is always included, so a player outside every
/// living team adjusts its own total. Only the writer's life arm
/// (`GameState::apply_resolved_player_edit`) calls this, once per life change.
pub(crate) fn life_change_fields(state: &GameState, player: PlayerId) -> Vec<PlayerId> {
    if !super::topology::has_shared_life(state, player) {
        return vec![player];
    }
    std::iter::once(player)
        .chain(
            super::topology::shared_life_members(state, player)
                .into_iter()
                .filter(|&member| member != player),
        )
        .collect()
}

/// CR 810.4 + CR 810.9: The exact sum of the life fields `fields` names, in
/// `i64` so no team can overflow it. Over [`life_change_fields`] it is the
/// total a life change adjusts; over `topology::shared_life_members` it is
/// [`team_life_sum`].
pub(crate) fn life_fields_total(state: &GameState, fields: &[PlayerId]) -> i64 {
    fields
        .iter()
        .filter_map(|&member| state.players.iter().find(|p| p.id == member))
        .map(|p| i64::from(p.life))
        .sum()
}

/// CR 810.9: Stores a change of the total a life change adjusts across the
/// fields [`life_change_fields`] names. The change lands on the first (the
/// acting player's own) field first, and only the part that field cannot hold
/// within the `i32` limits moves on to its teammates, each field saturating at
/// its own limits. Only the writer's life arm
/// (`GameState::apply_resolved_player_edit`) calls this.
pub(crate) fn spread_life_change(state: &mut GameState, fields: &[PlayerId], change: i64) {
    let mut remaining = change;
    for &member in fields {
        if remaining == 0 {
            break;
        }
        let Some(field) = state.players.iter_mut().find(|p| p.id == member) else {
            continue;
        };
        let before = i64::from(field.life);
        field.life = super::arithmetic::i64_to_i32_saturating(before.saturating_add(remaining));
        remaining -= i64::from(field.life) - before;
    }
    debug_assert_eq!(remaining, 0, "a saturated total always fits its fields");
}

/// CR 810.10 + CR 810.10a: A player's team's shared poison-counter total.
/// Mirrors `team_life_total` — a pure derived sum over `Player::poison_counters`
/// for the player and their (living) teammates. Non-team formats degenerate
/// to the player's own count, as does Archenemy Commander for every seat:
/// CR 904.13c keeps poison individual even though life is shared.
pub fn team_poison_total(state: &GameState, player: PlayerId) -> u32 {
    super::topology::shared_poison_members(state, player)
        .into_iter()
        .filter_map(|member| state.players.iter().find(|p| p.id == member))
        .map(|p| p.poison_counters)
        .sum()
}

/// CR 704.5c / CR 704.6b + CR 810.8d / CR 904.13c: whose poison counters a
/// poison loss is measured on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PoisonLossScope {
    /// CR 704.5c / CR 904.13c: the player's own counters.
    Player,
    /// CR 704.6b + CR 810.10: the team's shared counters.
    Team,
}

/// CR 704.6b / CR 810.8d: fifteen shared poison counters.
pub const TEAM_POISON_LOSS_THRESHOLD: u32 = 15;

/// The poison count that decides a player's poison loss and the threshold it
/// is checked against, as returned by [`poison_loss_measure`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PoisonLossMeasure {
    pub scope: PoisonLossScope,
    pub count: u32,
    pub threshold: u32,
}

impl PoisonLossMeasure {
    /// CR 704.5c / CR 704.6b: "… or more poison counters" — the count reaching
    /// the threshold is a loss.
    pub fn is_lethal(self) -> bool {
        self.count >= self.threshold
    }
}

/// The poison count that decides `player`'s poison loss and the threshold it
/// is checked against: the team's shared total against fifteen where poison
/// is shared (`topology::has_shared_poison`), else the player's own counters
/// against the format's individual threshold. `None` when no poison-loss rule
/// applies to `player` (individual branch with `poison_counter_threshold:
/// None`). The single authority: `LossPool::poison` and the HUD's
/// `DerivedViews.poison_loss` read it.
pub fn poison_loss_measure(state: &GameState, player: &Player) -> Option<PoisonLossMeasure> {
    if super::topology::has_shared_poison(state, player.id) {
        // CR 704.6b + CR 810.8d / CR 810.10: the team's shared total.
        Some(PoisonLossMeasure {
            scope: PoisonLossScope::Team,
            count: team_poison_total(state, player.id),
            threshold: TEAM_POISON_LOSS_THRESHOLD,
        })
    } else {
        // CR 704.5c / CR 904.13c: the player's own counters against the
        // format's individual threshold.
        state
            .format_config
            .poison_counter_threshold
            .map(|threshold| PoisonLossMeasure {
                scope: PoisonLossScope::Player,
                count: player.poison_counters,
                threshold: u32::from(threshold),
            })
    }
}

/// CR 704.5a + CR 704.5c + CR 704.6a + CR 704.6b: the seats whose life or poison one state-based
/// loss is checked against together, and how far that total still is from it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LossPool {
    /// CR 810.4 / CR 904.13b + CR 810.10: the living seats sharing the total; the player alone where
    /// nothing is shared.
    pub(crate) members: Vec<PlayerId>,
    /// How far the total is from the threshold; 0 or less once reached.
    pub(crate) to_threshold: i64,
}

impl LossPool {
    /// CR 704.5a / CR 704.6a: 0 or less life loses. `None` for a seat out of the game or with no
    /// life total.
    pub(crate) fn life(state: &GameState, player: PlayerId) -> Option<LossPool> {
        if !is_alive(state, player) || super::horde::player_has_no_life_total(state, player) {
            return None;
        }
        Some(LossPool {
            members: super::topology::shared_life_members(state, player),
            to_threshold: i64::from(team_life_total(state, player)),
        })
    }

    /// CR 704.5c / CR 704.6b: the poison-loss rule [`poison_loss_measure`] applies. `None` for a
    /// seat out of the game or one no poison-loss rule applies to.
    pub(crate) fn poison(state: &GameState, player: PlayerId) -> Option<LossPool> {
        if !is_alive(state, player) {
            return None;
        }
        let measure = poison_loss_measure(state, state.players.iter().find(|p| p.id == player)?)?;
        Some(LossPool {
            members: super::topology::shared_poison_members(state, player),
            to_threshold: i64::from(measure.threshold) - i64::from(measure.count),
        })
    }

    pub(crate) fn reached(&self) -> bool {
        self.to_threshold <= 0
    }

    /// CR 810.9 / CR 810.10: what `axis` moves the pool's total by, summed over its members.
    pub(crate) fn moved_by(&self, axis: &std::collections::BTreeMap<PlayerId, i64>) -> i64 {
        self.members
            .iter()
            .map(|member| axis.get(member).copied().unwrap_or(0))
            .sum()
    }
}

#[cfg(test)]
mod tests {

    /// CR 101.4 + CR 109.4: a snapshotted anchor orders from ITS OWN player, not
    /// from the active player.
    ///
    /// The fixture deliberately makes the snapshotted player NON-ACTIVE — that is
    /// the only configuration in which the bug is visible, since folding
    /// `SpecificPlayer` into the default arm returns the active player and a
    /// same-player fixture would pass either way.
    #[test]
    fn specific_player_anchor_orders_from_the_snapshotted_player() {
        let mut state = make_state(3, FormatConfig::free_for_all());
        state.active_player = PlayerId(0);

        let anchored = apnap_order_from(
            &state,
            Some(ControllerRef::SpecificPlayer { id: PlayerId(2) }),
            PlayerId(0),
        );
        assert_eq!(
            anchored.first(),
            Some(&PlayerId(2)),
            "the snapshotted (non-active) player anchors the order"
        );

        // Paired guard: the default anchor really is the active player, so the
        // assertion above is not passing for an unrelated reason.
        let default_anchored = apnap_order_from(&state, None, PlayerId(0));
        assert_eq!(
            default_anchored.first(),
            Some(&PlayerId(0)),
            "with no anchor the order still starts at the active player"
        );
    }
    use super::*;
    use crate::game::zones::{create_object, move_to_zone};
    use crate::types::ability::{Effect, QuantityExpr, ResolvedAbility, TargetFilter};
    use crate::types::format::FormatConfig;
    use crate::types::game_state::{CastingVariant, LinkedExileLki, StackEntry, StackEntryKind};
    use crate::types::identifiers::CardId;
    use crate::types::resolved_commands::ResolvedPlayerEdit;

    fn make_state(player_count: u8, config: FormatConfig) -> GameState {
        GameState::new(config, player_count, 0)
    }

    fn eliminate(state: &mut GameState, player: PlayerId) {
        if let Some(p) = state.players.iter_mut().find(|p| p.id == player) {
            p.is_eliminated = true;
        }
        state.eliminated_players.push(player);
    }

    // --- turn-order direction (CR 103.1) ---

    #[test]
    fn turn_order_index_walks_backward_when_reversed() {
        // Seat ring of 4: from index 1, offset 1.
        assert_eq!(turn_order_index(1, 1, 4, TurnDirection::Normal), 2);
        assert_eq!(turn_order_index(1, 1, 4, TurnDirection::Reversed), 0);
        // Wrap: from index 0 backward one seat → 3.
        assert_eq!(turn_order_index(0, 1, 4, TurnDirection::Reversed), 3);
        // offset 0 is the start seat regardless of direction.
        assert_eq!(turn_order_index(2, 0, 4, TurnDirection::Normal), 2);
        assert_eq!(turn_order_index(2, 0, 4, TurnDirection::Reversed), 2);
    }

    #[test]
    fn next_player_in_turn_order_follows_direction() {
        let mut state = make_state(4, FormatConfig::free_for_all());
        // Normal: next of P1 is P2; Reversed: next of P1 is P0.
        assert_eq!(next_player_in_turn_order(&state, PlayerId(1)), PlayerId(2));
        state.turn_direction = TurnDirection::Reversed;
        assert_eq!(next_player_in_turn_order(&state, PlayerId(1)), PlayerId(0));
        // Physical seating (neighbor) is unaffected by turn direction.
        assert_eq!(
            neighbor(&state, PlayerId(1), SeatDirection::Left),
            PlayerId(2),
            "left neighbor is fixed regardless of turn direction"
        );
    }

    #[test]
    fn apnap_order_reverses_with_turn_direction() {
        let mut state = make_state(4, FormatConfig::free_for_all());
        state.active_player = PlayerId(0);
        assert_eq!(
            apnap_order(&state),
            vec![PlayerId(0), PlayerId(1), PlayerId(2), PlayerId(3)],
        );
        state.turn_direction = TurnDirection::Reversed;
        assert_eq!(
            apnap_order(&state),
            vec![PlayerId(0), PlayerId(3), PlayerId(2), PlayerId(1)],
            "CR 101.4: APNAP follows the reversed turn order",
        );
    }

    /// CR 800.4g + CR 800.4h: a living controller elects the substitute
    /// chooser; a departed controller's election passes to the next player in
    /// turn order after them, in the current turn direction. The candidates are
    /// every player still in the game in APNAP order, the elector included.
    /// The controller is the object's (CR 113.8: an ability's, fixed at
    /// activation; CR 613.1b: a spell's live controller on the stack, not its
    /// CR 112.2 default).
    ///
    /// REVERT-FAILING: the stolen-spell case names P0 when the election reads
    /// the entry's default controller.
    #[test]
    fn substitute_chooser_election_names_the_controller_or_the_next_player() {
        let mut state = make_state(4, FormatConfig::free_for_all());
        state.active_player = PlayerId(0);
        // An activated ability of P1's (no object row): its controller is P1.
        let ability_id = ObjectId(900);
        assert!(!state.objects.contains_key(&ability_id));
        let ability = StackEntry {
            id: ability_id,
            source_id: ability_id,
            controller: PlayerId(1),
            kind: StackEntryKind::ActivatedAbility {
                source_id: ability_id,
                ability: Box::new(ResolvedAbility::new(
                    Effect::Draw {
                        count: QuantityExpr::Fixed { value: 1 },
                        target: TargetFilter::Controller,
                    },
                    vec![],
                    ability_id,
                    PlayerId(1),
                )),
            },
        };

        // A spell P0 cast, controlled on the stack by P2 (CR 613.1b).
        let stolen = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Stolen Spell".to_string(),
            Zone::Stack,
        );
        state.objects.get_mut(&stolen).unwrap().controller = PlayerId(2);
        let spell = StackEntry {
            id: stolen,
            source_id: stolen,
            controller: PlayerId(0),
            kind: StackEntryKind::Spell {
                card_id: CardId(1),
                ability: None,
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        };
        assert_eq!(
            substitute_chooser_election(&state, &spell).elector,
            PlayerId(2),
            "the spell's controller now elects, not its caster"
        );

        let living = substitute_chooser_election(&state, &ability);
        assert_eq!(living.elector, PlayerId(1), "a living controller elects");
        assert_eq!(
            living.candidates,
            vec![PlayerId(0), PlayerId(1), PlayerId(2), PlayerId(3)],
            "every player in the game, in APNAP order"
        );

        eliminate(&mut state, PlayerId(1));
        let departed = substitute_chooser_election(&state, &ability);
        assert_eq!(
            departed.elector,
            PlayerId(2),
            "CR 800.4h: the next player in turn order after the departed controller"
        );
        assert_eq!(
            departed.candidates,
            vec![PlayerId(0), PlayerId(2), PlayerId(3)],
            "CR 102.1: a departed player is not a candidate"
        );

        state.turn_direction = TurnDirection::Reversed;
        let reversed = substitute_chooser_election(&state, &ability);
        assert_eq!(
            reversed.elector,
            PlayerId(0),
            "CR 800.4h: the next player in the reversed turn order"
        );
        assert_eq!(
            reversed.candidates,
            vec![PlayerId(0), PlayerId(3), PlayerId(2)],
            "APNAP follows the reversed turn order"
        );
    }

    // --- nearest_opponent ---

    #[test]
    fn nearest_opponent_equals_neighbor_in_free_for_all() {
        // Individual seats: every other player is an opponent, so the nearest
        // opponent is just the adjacent seat.
        let state = make_state(4, FormatConfig::free_for_all());
        for dir in [SeatDirection::Left, SeatDirection::Right] {
            assert_eq!(
                nearest_opponent(&state, PlayerId(0), dir),
                Some(neighbor(&state, PlayerId(0), dir)),
                "free-for-all nearest opponent is the adjacent seat ({dir:?})"
            );
        }
    }

    #[test]
    fn nearest_opponent_skips_teammate_in_two_headed_giant() {
        // 2HG: teams {P0,P1} and {P2,P3}, seat order [P0,P1,P2,P3]. P0's left
        // neighbor P1 is a TEAMMATE; the nearest opponent to the left is P2.
        let state = make_state(4, FormatConfig::two_headed_giant());
        assert!(
            !is_opponent(&state, PlayerId(0), PlayerId(1)),
            "P1 is P0's teammate in 2HG"
        );
        assert_eq!(
            neighbor(&state, PlayerId(0), SeatDirection::Left),
            PlayerId(1),
            "the adjacent left seat is the teammate"
        );
        assert_eq!(
            nearest_opponent(&state, PlayerId(0), SeatDirection::Left),
            Some(PlayerId(2)),
            "nearest opponent skips the teammate to the first opponent P2"
        );
        assert_eq!(
            nearest_opponent(&state, PlayerId(0), SeatDirection::Right),
            Some(PlayerId(3)),
            "to the right, P3 is the first opponent"
        );
    }

    #[test]
    fn nearest_opponent_none_when_sole_survivor() {
        let mut state = make_state(4, FormatConfig::free_for_all());
        for p in [PlayerId(1), PlayerId(2), PlayerId(3)] {
            eliminate(&mut state, p);
        }
        assert_eq!(
            nearest_opponent(&state, PlayerId(0), SeatDirection::Left),
            None,
            "no living opponent in any direction → None"
        );
    }

    // --- is_alive ---

    #[test]
    fn is_alive_returns_true_for_living_player() {
        let state = make_state(3, FormatConfig::free_for_all());
        assert!(is_alive(&state, PlayerId(0)));
        assert!(is_alive(&state, PlayerId(1)));
        assert!(is_alive(&state, PlayerId(2)));
    }

    #[test]
    fn is_alive_returns_false_for_eliminated_player() {
        let mut state = make_state(3, FormatConfig::free_for_all());
        eliminate(&mut state, PlayerId(1));
        assert!(!is_alive(&state, PlayerId(1)));
    }

    #[test]
    fn is_alive_returns_false_for_nonexistent_player() {
        let state = make_state(2, FormatConfig::standard());
        assert!(!is_alive(&state, PlayerId(5)));
    }

    // --- next_player ---

    #[test]
    fn next_player_returns_next_in_seat_order() {
        let state = make_state(3, FormatConfig::free_for_all());
        assert_eq!(next_player(&state, PlayerId(0)), PlayerId(1));
        assert_eq!(next_player(&state, PlayerId(1)), PlayerId(2));
    }

    #[test]
    fn next_player_wraps_around() {
        let state = make_state(3, FormatConfig::free_for_all());
        assert_eq!(next_player(&state, PlayerId(2)), PlayerId(0));
    }

    #[test]
    fn next_player_skips_eliminated() {
        let mut state = make_state(3, FormatConfig::free_for_all());
        eliminate(&mut state, PlayerId(1));
        assert_eq!(next_player(&state, PlayerId(0)), PlayerId(2));
    }

    #[test]
    fn next_player_returns_self_if_only_living() {
        let mut state = make_state(3, FormatConfig::free_for_all());
        eliminate(&mut state, PlayerId(1));
        eliminate(&mut state, PlayerId(2));
        assert_eq!(next_player(&state, PlayerId(0)), PlayerId(0));
    }

    #[test]
    fn next_player_two_player_standard() {
        let state = make_state(2, FormatConfig::standard());
        assert_eq!(next_player(&state, PlayerId(0)), PlayerId(1));
        assert_eq!(next_player(&state, PlayerId(1)), PlayerId(0));
    }

    // --- previous_player ---

    #[test]
    fn previous_player_returns_previous_in_seat_order() {
        let state = make_state(3, FormatConfig::free_for_all());
        // seat_order [P0,P1,P2]: previous of P1 is P0, previous of P2 is P1.
        assert_eq!(previous_player(&state, PlayerId(1)), PlayerId(0));
        assert_eq!(previous_player(&state, PlayerId(2)), PlayerId(1));
    }

    #[test]
    fn previous_player_wraps_around() {
        let state = make_state(3, FormatConfig::free_for_all());
        // previous of P0 wraps to the last seat P2.
        assert_eq!(previous_player(&state, PlayerId(0)), PlayerId(2));
    }

    #[test]
    fn previous_player_skips_eliminated() {
        let mut state = make_state(4, FormatConfig::free_for_all());
        // seat_order [P0,P1,P2,P3]: immediate previous of P0 is P3; eliminate it.
        eliminate(&mut state, PlayerId(3));
        assert_eq!(previous_player(&state, PlayerId(0)), PlayerId(2));
    }

    #[test]
    fn previous_player_returns_self_if_only_living() {
        let mut state = make_state(3, FormatConfig::free_for_all());
        eliminate(&mut state, PlayerId(1));
        eliminate(&mut state, PlayerId(2));
        assert_eq!(previous_player(&state, PlayerId(0)), PlayerId(0));
    }

    #[test]
    fn previous_player_two_player_standard() {
        let state = make_state(2, FormatConfig::standard());
        assert_eq!(previous_player(&state, PlayerId(0)), PlayerId(1));
        assert_eq!(previous_player(&state, PlayerId(1)), PlayerId(0));
    }

    // --- neighbor ---

    #[test]
    fn neighbor_left_is_next_right_is_previous() {
        let state = make_state(3, FormatConfig::free_for_all());
        // seat_order [P0,P1,P2], controller P0: left = next = P1, right = prev = P2.
        assert_eq!(
            neighbor(&state, PlayerId(0), SeatDirection::Left),
            PlayerId(1)
        );
        assert_eq!(
            neighbor(&state, PlayerId(0), SeatDirection::Right),
            PlayerId(2)
        );
    }

    // --- opponents ---

    #[test]
    fn opponents_returns_all_living_except_self() {
        let state = make_state(3, FormatConfig::free_for_all());
        assert_eq!(
            opponents(&state, PlayerId(0)),
            vec![PlayerId(1), PlayerId(2)]
        );
    }

    #[test]
    fn opponents_skips_eliminated() {
        let mut state = make_state(3, FormatConfig::free_for_all());
        eliminate(&mut state, PlayerId(1));
        assert_eq!(opponents(&state, PlayerId(0)), vec![PlayerId(2)]);
    }

    #[test]
    fn opponents_two_player() {
        let state = make_state(2, FormatConfig::standard());
        assert_eq!(opponents(&state, PlayerId(0)), vec![PlayerId(1)]);
        assert_eq!(opponents(&state, PlayerId(1)), vec![PlayerId(0)]);
        assert!(is_opponent(&state, PlayerId(0), PlayerId(1)));
    }

    #[test]
    fn opponents_two_headed_giant_excludes_teammate() {
        let state = make_state(4, FormatConfig::two_headed_giant());
        assert_eq!(
            opponents(&state, PlayerId(0)),
            vec![PlayerId(2), PlayerId(3)]
        );
        assert!(!is_opponent(&state, PlayerId(0), PlayerId(1)));
        assert!(is_opponent(&state, PlayerId(0), PlayerId(2)));
    }

    #[test]
    fn matches_relation_opponent_excludes_two_headed_giant_teammate() {
        let state = make_state(4, FormatConfig::two_headed_giant());
        assert!(!matches_relation(
            &state,
            PlayerId(1),
            PlayerId(0),
            PlayerRelation::Opponent
        ));
        assert!(matches_relation(
            &state,
            PlayerId(2),
            PlayerId(0),
            PlayerRelation::Opponent
        ));
    }

    // --- apnap_order ---

    #[test]
    fn apnap_order_starts_from_active_player() {
        let mut state = make_state(3, FormatConfig::free_for_all());
        state.active_player = PlayerId(1);
        assert_eq!(
            apnap_order(&state),
            vec![PlayerId(1), PlayerId(2), PlayerId(0)]
        );
    }

    #[test]
    fn apnap_order_skips_eliminated() {
        let mut state = make_state(3, FormatConfig::free_for_all());
        state.active_player = PlayerId(0);
        eliminate(&mut state, PlayerId(1));
        assert_eq!(apnap_order(&state), vec![PlayerId(0), PlayerId(2)]);
    }

    #[test]
    fn apnap_order_two_player_active_first() {
        let mut state = make_state(2, FormatConfig::standard());
        state.active_player = PlayerId(1);
        assert_eq!(apnap_order(&state), vec![PlayerId(1), PlayerId(0)]);
    }

    #[test]
    fn apnap_order_six_player_commander() {
        let mut state = make_state(6, FormatConfig::commander());
        state.active_player = PlayerId(3);
        assert_eq!(
            apnap_order(&state),
            vec![
                PlayerId(3),
                PlayerId(4),
                PlayerId(5),
                PlayerId(0),
                PlayerId(1),
                PlayerId(2)
            ]
        );
    }

    // --- apnap_order_from ---

    #[test]
    fn apnap_order_from_none_defaults_to_active_player() {
        // CR 101.4: With no override, the order begins at the active player.
        let mut state = make_state(4, FormatConfig::commander());
        state.active_player = PlayerId(2);
        let order = apnap_order_from(&state, None, PlayerId(0));
        assert_eq!(
            order,
            vec![PlayerId(2), PlayerId(3), PlayerId(0), PlayerId(1)],
        );
    }

    #[test]
    fn apnap_order_from_starting_with_you_uses_controller() {
        // CR 101.4 + CR 800.4: Join Forces "Starting with you" overrides APNAP
        // so the controller is prompted first regardless of whose turn it is.
        let mut state = make_state(4, FormatConfig::commander());
        state.active_player = PlayerId(2);
        let order = apnap_order_from(&state, Some(ControllerRef::You), PlayerId(0));
        assert_eq!(
            order,
            vec![PlayerId(0), PlayerId(1), PlayerId(2), PlayerId(3)],
        );
    }

    #[test]
    fn apnap_order_from_starting_with_you_three_player_active_p2() {
        // 3-player game, AP=P2, controller=P0 → P0 first, then P1, then P2.
        let mut state = make_state(3, FormatConfig::commander());
        state.active_player = PlayerId(2);
        let order = apnap_order_from(&state, Some(ControllerRef::You), PlayerId(0));
        assert_eq!(order, vec![PlayerId(0), PlayerId(1), PlayerId(2)]);
    }

    #[test]
    fn apnap_order_from_skips_eliminated_with_override() {
        // CR 800.4f: Eliminated players are filtered out of the starting-with
        // iteration just like the default APNAP path.
        let mut state = make_state(4, FormatConfig::commander());
        state.active_player = PlayerId(3);
        eliminate(&mut state, PlayerId(1));
        let order = apnap_order_from(&state, Some(ControllerRef::You), PlayerId(0));
        assert_eq!(order, vec![PlayerId(0), PlayerId(2), PlayerId(3)]);
    }

    #[test]
    fn apnap_order_from_other_controller_refs_fall_back_to_apnap() {
        // Only `Some(You)` shifts the start; other refs (Opponent, etc.) are
        // not currently produced as turn-order overrides — fall back to APNAP.
        let mut state = make_state(3, FormatConfig::free_for_all());
        state.active_player = PlayerId(1);
        let order = apnap_order_from(&state, Some(ControllerRef::Opponent), PlayerId(0));
        assert_eq!(order, vec![PlayerId(1), PlayerId(2), PlayerId(0)]);
    }

    // --- teammates ---

    #[test]
    fn teammates_empty_for_non_team_format() {
        let state = make_state(4, FormatConfig::commander());
        assert!(teammates(&state, PlayerId(0)).is_empty());
    }

    #[test]
    fn teammates_2hg_player_0_has_teammate_1() {
        let state = make_state(4, FormatConfig::two_headed_giant());
        assert_eq!(teammates(&state, PlayerId(0)), vec![PlayerId(1)]);
        assert!(!is_opponent(&state, PlayerId(0), PlayerId(1)));
        assert!(is_opponent(&state, PlayerId(0), PlayerId(2)));
        assert!(is_opponent(&state, PlayerId(0), PlayerId(3)));
    }

    #[test]
    fn teammates_2hg_player_1_has_teammate_0() {
        let state = make_state(4, FormatConfig::two_headed_giant());
        assert_eq!(teammates(&state, PlayerId(1)), vec![PlayerId(0)]);
    }

    #[test]
    fn teammates_2hg_player_2_has_teammate_3() {
        let state = make_state(4, FormatConfig::two_headed_giant());
        assert_eq!(teammates(&state, PlayerId(2)), vec![PlayerId(3)]);
    }

    #[test]
    fn teammates_2hg_player_3_has_teammate_2() {
        let state = make_state(4, FormatConfig::two_headed_giant());
        assert_eq!(teammates(&state, PlayerId(3)), vec![PlayerId(2)]);
    }

    #[test]
    fn teammates_2hg_eliminated_teammate_not_returned() {
        let mut state = make_state(4, FormatConfig::two_headed_giant());
        eliminate(&mut state, PlayerId(1));
        assert!(teammates(&state, PlayerId(0)).is_empty());
    }

    // --- team_life_total / team_poison_total ---

    /// CR 810.4: "Each team has a shared life total, which starts at 30
    /// life" — the TEAM's combined total at game start must be 30, not 30
    /// per player (60 per team). Regression for a bug where `GameState::new`
    /// gave every player the full `starting_life` regardless of team size.
    #[test]
    fn team_life_total_at_game_start_is_30_not_60() {
        let state = GameState::new(FormatConfig::two_headed_giant(), 4, 0);
        assert_eq!(team_life_total(&state, PlayerId(0)), 30);
        assert_eq!(team_life_total(&state, PlayerId(1)), 30);
        assert_eq!(team_life_total(&state, PlayerId(2)), 30);
        assert_eq!(team_life_total(&state, PlayerId(3)), 30);
    }

    #[test]
    fn new_two_hg_initializes_15_per_seat_30_team_total() {
        let state = GameState::new(FormatConfig::two_headed_giant(), 4, 0);
        assert!(state.players.iter().all(|player| player.life == 15));
        assert_eq!(team_life_total(&state, PlayerId(0)), 30);
        assert_eq!(team_life_total(&state, PlayerId(2)), 30);

        let standard = GameState::new(FormatConfig::standard(), 2, 0);
        assert_eq!(standard.players[0].life, 20);
        assert_eq!(standard.players[1].life, 20);

        let commander = GameState::new(FormatConfig::commander(), 4, 0);
        assert!(commander.players.iter().all(|player| player.life == 40));
    }

    /// Outside team-based formats, `team_life_total` degenerates to the
    /// player's own (full, unsplit) starting life — no regression from the
    /// 2HG even-split fix.
    #[test]
    fn team_life_total_non_team_format_is_full_starting_life() {
        let state = GameState::new(FormatConfig::commander(), 4, 0);
        assert_eq!(team_life_total(&state, PlayerId(0)), 40);
    }

    #[test]
    fn team_poison_total_sums_living_teammates() {
        let mut state = GameState::new(FormatConfig::two_headed_giant(), 4, 0);
        state.players[0].poison_counters = 6;
        state.players[1].poison_counters = 9;
        assert_eq!(team_poison_total(&state, PlayerId(0)), 15);
        assert_eq!(team_poison_total(&state, PlayerId(1)), 15);
        // Opposing team is unaffected.
        assert_eq!(team_poison_total(&state, PlayerId(2)), 0);
    }

    /// CR 810.4 + CR 810.9a: a Two-Headed Giant team's shared total is the exact
    /// `i64` sum of its living members' life fields, and the `i32` reading
    /// saturates it at both limits while keeping its sign: two members at
    /// `i32::MAX` (or `i32::MIN`) no longer overflow the team reading.
    #[test]
    fn team_life_sum_is_exact_and_team_life_total_saturates_at_both_limits() {
        let mut state = GameState::new(FormatConfig::two_headed_giant(), 4, 0);

        state.players[0].life = i32::MAX;
        state.players[1].life = i32::MAX;
        assert_eq!(team_life_sum(&state, PlayerId(0)), 4_294_967_294);
        assert_eq!(team_life_total(&state, PlayerId(0)), i32::MAX);

        state.players[0].life = i32::MIN;
        state.players[1].life = i32::MIN;
        assert_eq!(team_life_sum(&state, PlayerId(0)), -4_294_967_296);
        assert_eq!(team_life_total(&state, PlayerId(0)), i32::MIN);

        // In range: (MAX, MIN) sums to -1 exactly, and both members read the
        // same team total (CR 810.9a). The opposing team keeps its own 30.
        state.players[0].life = i32::MAX;
        state.players[1].life = i32::MIN;
        assert_eq!(team_life_sum(&state, PlayerId(0)), -1);
        assert_eq!(team_life_total(&state, PlayerId(0)), -1);
        assert_eq!(team_life_sum(&state, PlayerId(1)), -1);
        assert_eq!(team_life_total(&state, PlayerId(1)), -1);
        assert_eq!(team_life_sum(&state, PlayerId(2)), 30);
        assert_eq!(team_life_total(&state, PlayerId(2)), 30);

        // Only living members count: an eliminated teammate at MAX adds nothing.
        state.players[0].life = i32::MAX;
        state.players[1].life = i32::MAX;
        eliminate(&mut state, PlayerId(1));
        assert_eq!(team_life_sum(&state, PlayerId(0)), i64::from(i32::MAX));
        assert_eq!(team_life_total(&state, PlayerId(0)), i32::MAX);

        // Off-team, the exact sum is the player's own life.
        let mut commander = GameState::new(FormatConfig::commander(), 4, 0);
        commander.players[0].life = i32::MIN;
        assert_eq!(team_life_sum(&commander, PlayerId(0)), i64::from(i32::MIN));
        assert_eq!(team_life_total(&commander, PlayerId(0)), i32::MIN);
    }

    /// CR 810.4 + CR 810.9: an eliminated teammate is not part of the shared
    /// total a life change adjusts. With P1 eliminated at -5 and P0 at
    /// `i32::MAX`, a gain of 3 for P0 holds P0 at the cap and leaves P1's stored
    /// field alone; were P1 still counted, the part P0's field cannot hold
    /// would move P1 to -2.
    #[test]
    fn life_gain_at_the_cap_leaves_an_eliminated_teammates_field_alone() {
        let mut state = GameState::new(FormatConfig::two_headed_giant(), 4, 0);
        state.players[0].life = i32::MAX;
        state.players[1].life = -5;
        eliminate(&mut state, PlayerId(1));

        state
            .resolve_and_apply_player_edit(PlayerId(0), ResolvedPlayerEdit::Life { delta: 3 })
            .unwrap();

        assert_eq!(state.players[0].life, i32::MAX);
        assert_eq!(state.players[1].life, -5);
    }

    #[test]
    fn archenemy_life_and_poison_are_individual_not_shared_by_side() {
        let mut state = GameState::new(FormatConfig::archenemy(), 4, 0);
        state.players[1].poison_counters = 6;
        state.players[2].poison_counters = 9;

        assert_eq!(team_life_total(&state, PlayerId(0)), 40);
        assert_eq!(team_life_total(&state, PlayerId(1)), 20);
        assert_eq!(team_life_total(&state, PlayerId(2)), 20);
        assert_eq!(team_poison_total(&state, PlayerId(1)), 6);
        assert_eq!(team_poison_total(&state, PlayerId(2)), 9);
    }

    fn pool(members: &[u8], to_threshold: i64) -> Option<LossPool> {
        Some(LossPool {
            members: members.iter().map(|&n| PlayerId(n)).collect(),
            to_threshold,
        })
    }

    /// CR 704.5a + CR 704.5c: one-member pools read the player's own life and ten poison.
    #[test]
    fn loss_pool_of_an_unshared_seat_is_the_seat() {
        let mut state = make_state(2, FormatConfig::standard());
        state.players[1].life = 7;
        state.players[1].poison_counters = 3;
        assert_eq!(LossPool::life(&state, PlayerId(1)), pool(&[1], 7));
        assert_eq!(LossPool::poison(&state, PlayerId(1)), pool(&[1], 7));

        eliminate(&mut state, PlayerId(1));
        assert_eq!(LossPool::life(&state, PlayerId(1)), None);
        assert_eq!(LossPool::poison(&state, PlayerId(1)), None);
    }

    /// CR 704.6a + CR 704.6b: a Two-Headed Giant team is one pool, at team life and fifteen
    /// shared poison.
    #[test]
    fn loss_pool_of_a_two_headed_giant_team_is_the_team() {
        let mut state = make_state(4, FormatConfig::two_headed_giant());
        state.players[2].life = 4;
        state.players[3].life = 9;
        state.players[2].poison_counters = 6;
        state.players[3].poison_counters = 2;
        for seat in [2, 3] {
            assert_eq!(LossPool::life(&state, PlayerId(seat)), pool(&[2, 3], 13));
            assert_eq!(LossPool::poison(&state, PlayerId(seat)), pool(&[2, 3], 7));
        }

        eliminate(&mut state, PlayerId(3));
        assert_eq!(LossPool::life(&state, PlayerId(3)), None);
        assert_eq!(LossPool::poison(&state, PlayerId(3)), None);
    }

    /// CR 904.13b + CR 904.13c: Archenemy Commander heroes pool life but not poison.
    #[test]
    fn loss_pool_of_an_archenemy_commander_hero_shares_life_only() {
        let mut state = make_state(4, FormatConfig::archenemy_commander());
        state.players[1].poison_counters = 6;
        assert_eq!(LossPool::life(&state, PlayerId(1)), pool(&[1, 2, 3], 60));
        assert_eq!(LossPool::poison(&state, PlayerId(1)), pool(&[1], 4));
        assert_eq!(LossPool::life(&state, PlayerId(0)), pool(&[0], 60));
        assert_eq!(LossPool::poison(&state, PlayerId(0)), pool(&[0], 10));
    }

    #[test]
    fn loss_pool_of_horde_seats() {
        let state = GameState::new(
            FormatConfig::horde(
                crate::types::format::ChallengeDeck::CybermanHorde.default_ruleset(),
            ),
            3,
            42,
        );
        assert_eq!(LossPool::life(&state, PlayerId(0)), None);
        assert_eq!(LossPool::poison(&state, PlayerId(0)), pool(&[0], 10));
        let survivors = LossPool::life(&state, PlayerId(1)).unwrap();
        assert_eq!(survivors.members, [PlayerId(1), PlayerId(2)]);
        assert_eq!(
            survivors.to_threshold,
            i64::from(team_life_total(&state, PlayerId(1)))
        );
        assert_eq!(LossPool::poison(&state, PlayerId(1)), pool(&[1, 2], 15));
    }

    /// CR 704.5a + CR 704.5c + CR 704.6b: a pool is reached at 0 life, ten poison, and fifteen
    /// shared poison, and not one short of each.
    #[test]
    fn loss_pool_reached_at_each_threshold() {
        let mut state = make_state(2, FormatConfig::standard());
        for (life, poison, reached) in [(0, 10, true), (1, 9, false)] {
            state.players[1].life = life;
            state.players[1].poison_counters = poison;
            assert_eq!(
                LossPool::life(&state, PlayerId(1)).unwrap().reached(),
                reached
            );
            assert_eq!(
                LossPool::poison(&state, PlayerId(1)).unwrap().reached(),
                reached
            );
        }
        let mut team = make_state(4, FormatConfig::two_headed_giant());
        for (held, reached) in [(15, true), (14, false)] {
            team.players[2].poison_counters = held - 5;
            team.players[3].poison_counters = 5;
            assert_eq!(
                LossPool::poison(&team, PlayerId(2)).unwrap().reached(),
                reached
            );
        }
    }

    // --- aggregate_over_teams ---

    /// CR 810.9a + CR 810.9d: aggregating life over a population folds each
    /// DISTINCT team's shared total exactly once. Over the two opponents of
    /// team A (players 2 and 3 with 9 and 5 = team total 14), Sum/Max/Min all
    /// read 14 ONCE — not 28 (double-counted) and not 9 (individual). This is
    /// the byte-distinguishing regression for Malignus-style off-team reads.
    #[test]
    fn aggregate_over_teams_dedups_a_shared_team() {
        let mut state = GameState::new(FormatConfig::two_headed_giant(), 4, 0);
        state.players[2].life = 9;
        state.players[3].life = 5;
        let opp_team = vec![PlayerId(2), PlayerId(3)];
        assert_eq!(
            aggregate_over_teams(&state, opp_team.clone(), AggregateFunction::Sum),
            14,
            "Sum must count the shared team total once, not 28"
        );
        assert_eq!(
            aggregate_over_teams(&state, opp_team.clone(), AggregateFunction::Max),
            14
        );
        assert_eq!(
            aggregate_over_teams(&state, opp_team, AggregateFunction::Min),
            14
        );
    }

    /// The dedup key is a per-seat variant off-team so two players that share a
    /// `team_index` in a NON-team format are NOT collapsed. In Commander,
    /// players 0 and 1 both have `team_index == 0` (0/2 and 1/2); a bare
    /// `team_index` key would drop one and break Sum. With the per-seat guard,
    /// Sum over [11, 7] is 18 (both counted as singleton teams).
    #[test]
    fn aggregate_over_teams_non_team_format_keeps_players_distinct() {
        let mut state = GameState::new(FormatConfig::commander(), 4, 0);
        state.players[0].life = 11;
        state.players[1].life = 7;
        assert_eq!(
            aggregate_over_teams(
                &state,
                vec![PlayerId(0), PlayerId(1)],
                AggregateFunction::Sum
            ),
            18,
            "non-team players sharing a team_index must stay distinct via the pid.0 guard"
        );
    }

    /// Empty population → 0 for every aggregate.
    #[test]
    fn aggregate_over_teams_empty_population_is_zero() {
        let state = GameState::new(FormatConfig::two_headed_giant(), 4, 0);
        let empty: Vec<PlayerId> = Vec::new();
        assert_eq!(
            aggregate_over_teams(&state, empty.clone(), AggregateFunction::Max),
            0
        );
        assert_eq!(
            aggregate_over_teams(&state, empty, AggregateFunction::Sum),
            0
        );
    }

    /// CR 810.9a + CR 810.9d: the aggregate folds each team's EXACT shared total
    /// and saturates into `i32` once at the end, so a team above `i32::MAX` and
    /// a team below 0 sum back into range exactly.
    #[test]
    fn aggregate_over_teams_folds_exact_team_sums_and_saturates_once() {
        let mut state = GameState::new(FormatConfig::two_headed_giant(), 4, 0);
        // Team A (P0 + P1) = 3,000,000,000; team B (P2 + P3) = -2,000,000,000.
        state.players[0].life = 2_000_000_000;
        state.players[1].life = 1_000_000_000;
        state.players[2].life = -1_000_000_000;
        state.players[3].life = -1_000_000_000;
        let population = vec![PlayerId(0), PlayerId(2)];
        // Saturating each team first would give MAX + (-2e9) = 147,483,647.
        assert_eq!(
            aggregate_over_teams(&state, population.clone(), AggregateFunction::Sum),
            1_000_000_000
        );
        assert_eq!(
            aggregate_over_teams(&state, population.clone(), AggregateFunction::Max),
            i32::MAX
        );
        assert_eq!(
            aggregate_over_teams(&state, population.clone(), AggregateFunction::Min),
            -2_000_000_000
        );

        // Two teams at (MAX, 0) each: the exact Sum saturates once at MAX.
        state.players[0].life = i32::MAX;
        state.players[1].life = 0;
        state.players[2].life = i32::MAX;
        state.players[3].life = 0;
        assert_eq!(
            aggregate_over_teams(&state, population, AggregateFunction::Sum),
            i32::MAX
        );
    }

    /// CR 904.13b + CR 810.9d: in Archenemy Commander the archenemy's
    /// dedup key must stay distinct from the heroes' shared key even when
    /// the archenemy sits in seat 1 — a bare `TeamId(player.0)` key
    /// collides with the heroes' shared `TeamId(1)` and drops one side
    /// from the fold (a Repay-in-Kind Min over archenemy-at-10 plus
    /// heroes-sharing-60 would read 60 instead of 10).
    #[test]
    fn aggregate_over_teams_archenemy_commander_seat_one_keeps_sides_distinct() {
        let mut config = FormatConfig::archenemy_commander();
        config.archenemy_player = Some(PlayerId(1));
        let mut state = GameState::new(config, 4, 0);
        state.players[1].life = 10;
        state.players[0].life = 20;
        state.players[2].life = 20;
        state.players[3].life = 20;
        let all = vec![PlayerId(0), PlayerId(1), PlayerId(2), PlayerId(3)];
        assert_eq!(
            aggregate_over_teams(&state, all.clone(), AggregateFunction::Min),
            10,
            "seat-1 archenemy's 10 must survive the fold, not collapse into the heroes' 60"
        );
        assert_eq!(
            aggregate_over_teams(&state, all.clone(), AggregateFunction::Max),
            60
        );
        assert_eq!(
            aggregate_over_teams(&state, all, AggregateFunction::Sum),
            70,
            "both sides' totals must be counted exactly once"
        );
    }

    /// Default Archenemy keeps per-seat keys: every seat reads its own
    /// life, so a seat-1 archenemy at 40 beside 20-life heroes folds as
    /// four distinct totals. Pins the non-Commander side of the seat-1
    /// key fix.
    #[test]
    fn aggregate_over_teams_default_archenemy_seat_one_stays_per_seat() {
        let mut config = FormatConfig::archenemy();
        config.archenemy_player = Some(PlayerId(1));
        let mut state = GameState::new(config, 4, 0);
        state.players[1].life = 40;
        state.players[0].life = 20;
        state.players[2].life = 20;
        state.players[3].life = 20;
        let all = vec![PlayerId(0), PlayerId(1), PlayerId(2), PlayerId(3)];
        assert_eq!(
            aggregate_over_teams(&state, all.clone(), AggregateFunction::Min),
            20
        );
        assert_eq!(
            aggregate_over_teams(&state, all, AggregateFunction::Sum),
            100
        );
    }

    // --- linked-exile LKI incarnation bounds (CR 400.7 + CR 113.7a) ---

    /// The incarnation the source had when it left the battlefield.
    const DEPARTED: u64 = 4;

    fn departure(departed: u64, card: ObjectId) -> LinkedExileLki {
        LinkedExileLki {
            departed,
            successor: departed + 1,
            snapshot: vec![LinkedExileSnapshot {
                exiled_id: card,
                owner: PlayerId(1),
                mana_value: 0,
                // `departed_pile` makes the card directly in exile.
                incarnation: 0,
            }],
        }
    }

    /// Source `S` with no live links, a card in exile, and one departure entry
    /// `{DEPARTED, DEPARTED + 1, [card]}`. `live` is S's current incarnation;
    /// `None` removes S from the game.
    fn departed_pile(live: Option<u64>) -> (GameState, ObjectId, ObjectId) {
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Source".into(),
            Zone::Graveyard,
        );
        let card = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Exiled Card".into(),
            Zone::Exile,
        );
        match live {
            Some(incarnation) => {
                state.objects.get_mut(&source).unwrap().incarnation = incarnation;
            }
            None => {
                state.objects.remove(&source);
            }
        }
        state
            .linked_exile_lki
            .insert(source, vec![departure(DEPARTED, card)]);
        (state, source, card)
    }

    /// An activated ability of `source`, put on the stack while `source` had
    /// incarnation `stamp`, is resolving.
    fn resolving_ability_of(state: &mut GameState, source: ObjectId, stamp: u64) {
        let mut ability = ResolvedAbility::new(
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
            vec![],
            source,
            PlayerId(0),
        );
        ability.source_incarnation = Some(stamp);
        state.resolving_stack_entry = Some(StackEntry {
            id: ObjectId(900),
            source_id: source,
            controller: PlayerId(0),
            kind: StackEntryKind::ActivatedAbility {
                source_id: source,
                ability: Box::new(ability),
            },
        });
    }

    fn linked_ids(state: &GameState, source: ObjectId) -> Vec<ObjectId> {
        linked_exile_cards_for_source(state, source)
            .iter()
            .map(|snapshot| snapshot.exiled_id)
            .collect()
    }

    /// CR 607.2a + CR 400.7: the pile is the snapshot plus the bound
    /// incarnation's later exiles, deduplicated, never an earlier departure's.
    #[test]
    fn linked_exile_pile_reads_only_the_bound_incarnation() {
        let (mut state, source, card) = departed_pile(Some(DEPARTED + 1));
        let other = create_object(
            &mut state,
            CardId(5),
            PlayerId(1),
            "Other".into(),
            Zone::Exile,
        );
        let later = create_object(
            &mut state,
            CardId(6),
            PlayerId(1),
            "Later".into(),
            Zone::Exile,
        );
        let snap = |id| LinkedExileSnapshot {
            exiled_id: id,
            owner: PlayerId(1),
            mana_value: 0,
            incarnation: 0,
        };
        let entries = state.linked_exile_lki.get_mut(&source).unwrap();
        entries.push(LinkedExileLki {
            departed: DEPARTED,
            successor: DEPARTED,
            snapshot: vec![snap(later)],
        });
        entries.push(LinkedExileLki {
            departed: DEPARTED - 1,
            successor: DEPARTED,
            snapshot: vec![snap(other)],
        });
        let mut context = state.objects[&source]
            .snapshot_for_zone_change(source, Some(Zone::Battlefield), Zone::Graveyard)
            .trigger_source_context
            .expect("context");
        context.identity.reference.incarnation = DEPARTED;
        context.linked_exile_snapshot = vec![snap(card)];
        let ids: Vec<ObjectId> = linked_exile_pile(&state, &context)
            .iter()
            .map(|s| s.exiled_id)
            .collect();
        assert_eq!(ids, vec![card, later]);
    }

    /// CR 603.10a + CR 607.2a: a leaves record carrying a trigger source context
    /// also reads what the bound incarnation exiled after departing.
    #[test]
    fn record_branch_reads_the_bound_incarnations_later_exiles() {
        let (mut state, source, card) = departed_pile(Some(DEPARTED + 1));
        let later = create_object(
            &mut state,
            CardId(6),
            PlayerId(1),
            "Later".into(),
            Zone::Exile,
        );
        let snap = |id| LinkedExileSnapshot {
            exiled_id: id,
            owner: PlayerId(1),
            mana_value: 0,
            incarnation: 0,
        };
        state
            .linked_exile_lki
            .get_mut(&source)
            .unwrap()
            .push(LinkedExileLki {
                departed: DEPARTED,
                successor: DEPARTED,
                snapshot: vec![snap(later)],
            });
        let mut record = state.objects[&source].snapshot_for_zone_change(
            source,
            Some(Zone::Battlefield),
            Zone::Graveyard,
        );
        record.linked_exile_snapshot = vec![snap(card)];
        record.sync_trigger_source_context();
        record
            .trigger_source_context
            .as_mut()
            .unwrap()
            .identity
            .reference
            .incarnation = DEPARTED;
        state.current_trigger_event = Some(GameEvent::ZoneChanged {
            object_id: source,
            from: Some(Zone::Battlefield),
            to: Zone::Graveyard,
            record: Box::new(record),
        });
        assert_eq!(linked_ids(&state, source), vec![card, later]);
    }

    /// CR 113.7a + CR 400.7: a departure entry admits exactly the object that
    /// left and the object it became.
    #[test]
    fn linked_exile_lki_admits_only_its_departure_incarnations() {
        let lki = LinkedExileLki {
            departed: 4,
            successor: 5,
            snapshot: Vec::new(),
        };
        assert!(lki.admits(4));
        assert!(lki.admits(5));
        assert!(!lki.admits(3));
        assert!(!lki.admits(6));
    }

    /// CR 400.7: the object the source became still reads the pile; a later
    /// object under the same id does not.
    #[test]
    fn linked_exile_lki_is_not_read_by_a_later_incarnation() {
        let (state, source, card) = departed_pile(Some(DEPARTED + 1));
        assert_eq!(linked_ids(&state, source), vec![card]);

        let (state, source, _) = departed_pile(Some(DEPARTED + 2));
        assert!(linked_ids(&state, source).is_empty());
    }

    /// CR 113.7a + CR 607.2a: an ability of the departed object, resolving after
    /// its source came back, reads the departed object's pile; an ability of the
    /// returned object, or of another source, does not.
    #[test]
    fn linked_exile_lki_is_read_by_a_resolving_ability_of_the_departed_object() {
        let (mut state, source, card) = departed_pile(Some(DEPARTED + 2));
        resolving_ability_of(&mut state, source, DEPARTED);
        assert_eq!(linked_ids(&state, source), vec![card]);

        resolving_ability_of(&mut state, source, DEPARTED + 2);
        assert!(linked_ids(&state, source).is_empty());

        let other = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Other Source".into(),
            Zone::Battlefield,
        );
        resolving_ability_of(&mut state, other, DEPARTED);
        assert!(
            linked_ids(&state, source).is_empty(),
            "another source's ability reads for the live object"
        );
    }

    /// A source that no longer exists (a token) left once, so its only
    /// departure entry is read.
    #[test]
    fn linked_exile_lki_is_read_when_the_source_no_longer_exists() {
        let (state, source, card) = departed_pile(None);
        assert_eq!(linked_ids(&state, source), vec![card]);
    }

    /// CR 113.7a + CR 400.7: two departures of one id in one step keep two
    /// entries, and each is read only for its own incarnations.
    #[test]
    fn linked_exile_lki_keeps_each_departure_for_its_own_incarnation() {
        let (mut state, source, first) = departed_pile(Some(DEPARTED + 4));
        let second = create_object(
            &mut state,
            CardId(4),
            PlayerId(1),
            "Second Exiled Card".into(),
            Zone::Exile,
        );
        state
            .linked_exile_lki
            .get_mut(&source)
            .unwrap()
            .push(departure(DEPARTED + 2, second));

        resolving_ability_of(&mut state, source, DEPARTED);
        assert_eq!(linked_ids(&state, source), vec![first]);
        resolving_ability_of(&mut state, source, DEPARTED + 2);
        assert_eq!(linked_ids(&state, source), vec![second]);
    }

    /// CR 607.2a + CR 400.7: a pile member that leaves exile is not read, and it
    /// is still not read once it is exiled again, because the card in exile is
    /// a new object. Checked for a source that no longer exists and for the
    /// object the source became.
    #[test]
    fn linked_exile_lki_drops_a_member_that_left_exile_and_was_exiled_again() {
        for live in [None, Some(DEPARTED + 1)] {
            let (mut state, source, card) = departed_pile(live);
            assert_eq!(
                linked_ids(&state, source),
                vec![card],
                "positive control: the member is read while it stays in exile"
            );
            let mut events = Vec::new();
            move_to_zone(&mut state, card, Zone::Graveyard, &mut events);
            assert!(linked_ids(&state, source).is_empty(), "it left exile");
            move_to_zone(&mut state, card, Zone::Exile, &mut events);
            assert!(
                linked_ids(&state, source).is_empty(),
                "CR 400.7: the card exiled again is a new object, not the member"
            );
        }
    }
}
