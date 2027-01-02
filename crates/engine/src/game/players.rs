use serde::{Deserialize, Serialize};

use crate::game::game_object::{ExileSupplier, ObjectIdentityBindingExt};
use crate::types::ability::{
    AggregateFunction, ControllerRef, PlayerRelation, RelativeTurnOrderAnchor, ResolvedAbility,
    SeatDirection, TurnOrderAnchor,
};
use crate::types::events::{GameEvent, LifeProjection, PlayerActionKind, ReportedLife};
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
/// (CR 102.1). When the original choice was to be made by an opponent of the
/// object's controller, the second sentence of CR 800.4g applies: the elector
/// must choose another opponent of that controller if possible
/// ([`SubstituteChooserPreference::PreserveOpponentRelation`]). It does not
/// apply to a choice the object's instructions give its controller
/// (CR 608.2c + CR 608.2d): a later change of control (a thief leaving,
/// CR 800.4a) makes another player the object's controller without turning
/// that controller's own choice into an opponent's choice, and the new
/// controller is the player its instructions now name
/// ([`SubstituteChooserPreference::Unrestricted`]).
pub(crate) struct SubstituteChooserElection {
    pub elector: PlayerId,
    pub candidates: Vec<PlayerId>,
}

/// CR 800.4g: whether a substitute for a departed chooser must, if possible,
/// be another opponent of the object's controller.
pub(crate) enum SubstituteChooserPreference {
    Unrestricted,
    PreserveOpponentRelation { original: PlayerId },
}

/// The election of a substitute chooser for a choice that `object` — the
/// resolution carrier — requires of a player who has left (see
/// [`SubstituteChooserElection`]).
pub(crate) fn substitute_chooser_election(
    state: &GameState,
    object: &StackEntry,
) -> SubstituteChooserElection {
    substitute_chooser_election_with_preference(
        state,
        object,
        SubstituteChooserPreference::Unrestricted,
    )
}

/// CR 800.4g: an opponent's choice goes to another opponent of the object’s
/// controller if possible. CR 800.4h determines who elects when needed.
pub(crate) fn substitute_chooser_election_with_preference(
    state: &GameState,
    object: &StackEntry,
    preference: SubstituteChooserPreference,
) -> SubstituteChooserElection {
    substitute_chooser_election_for_controller(
        state,
        super::stack::resolving_object_controller(state, object),
        preference,
        is_alive,
    )
}

pub(crate) fn substitute_chooser_election_for_controller(
    state: &GameState,
    controller: PlayerId,
    preference: SubstituteChooserPreference,
    eligible: fn(&GameState, PlayerId) -> bool,
) -> SubstituteChooserElection {
    let elector = if is_alive(state, controller) {
        controller
    } else {
        next_player_in_turn_order(state, controller)
    };
    let mut candidates: Vec<_> = apnap_order(state)
        .into_iter()
        .filter(|&player| eligible(state, player))
        .collect();
    if matches!(
        preference,
        SubstituteChooserPreference::PreserveOpponentRelation { original }
            if is_opponent(state, controller, original)
    ) && candidates
        .iter()
        .any(|&player| is_opponent(state, controller, player))
    {
        candidates.retain(|&player| is_opponent(state, controller, player));
    }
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

/// CR 801.5c: the closest appropriate player to `controller`'s left — the
/// deterministic fallback chooser when no in-range player can make a singular
/// choice ("an opponent", a targeted chooser, an announcer, a 700.2e modal, a
/// separator, a guesser designation, a resolution divider).
///
/// "Left" is the fixed physical-seating walk ([`neighbor`] with
/// [`SeatDirection::Left`]), over the LIVING ring regardless of range: the
/// closest seat, not the closest in-range seat. "Appropriate" is the
/// `relation`: [`PlayerRelation::Opponent`] walks past living teammates via
/// [`nearest_opponent`]; [`PlayerRelation::All`] takes the first living seat
/// left of the controller (which is never the controller themself);
/// [`PlayerRelation::Controller`] is the controller when alive (no call site
/// needs it; the arm keeps the match total). `None` when no appropriate seat
/// exists (no living opponent / the controller is the sole living player /
/// the controller has left).
///
/// The fallback never prompts: callers bind the returned seat directly. Pair
/// with the offer-side dual-range gates (CR 801.5a + CR 801.4/801.10), which
/// live at each choice seam — this helper answers only WHO chooses.
pub fn closest_chooser_left(
    state: &GameState,
    controller: PlayerId,
    relation: PlayerRelation,
) -> Option<PlayerId> {
    match relation {
        PlayerRelation::Opponent => nearest_opponent(state, controller, SeatDirection::Left),
        PlayerRelation::All => {
            let candidate = neighbor(state, controller, SeatDirection::Left);
            (candidate != controller).then_some(candidate)
        }
        PlayerRelation::Controller => is_alive(state, controller).then_some(controller),
    }
}

/// CR 102.2 / CR 102.3: Opponents in two-player and multiplayer games.
///
/// Returns all living players not on the given player's team, in seat order.
///
/// CR 801.10 + CR 801.14: under a limited range of influence this is further
/// narrowed to the opponents within `player`'s own range — the subject IS the
/// observer, so no other controller is consulted. Both ordinary opponent
/// effects (801.10) and "you win" opponent elimination (801.14: in-range
/// opponents lose instead; others keep playing) rely on this narrowing.
/// `None` snapshot ⟺ unlimited: the fast path below preserves today's
/// semantics exactly.
pub fn opponents(state: &GameState, player: PlayerId) -> Vec<PlayerId> {
    let Some(snapshot) = state.range_snapshot.as_ref() else {
        return opponents_unlimited(state, player);
    };
    opponents_unlimited(state, player)
        .into_iter()
        .filter(|&id| super::range::player_in_range(snapshot, player, id))
        .collect()
}

/// CR 102.2 / CR 102.3: [`opponents`] without the CR 801.10 range conjunct —
/// every living non-teammate in seat order, whatever the range config. Same
/// signatures, same ordering, same liveness semantics as the gated original;
/// only the range conjunct is absent. The single hatch for consumers whose
/// governing rule is range-independent (loop win classification under
/// unmodified CR 104.2a).
pub fn opponents_unlimited(state: &GameState, player: PlayerId) -> Vec<PlayerId> {
    state
        .seat_order
        .iter()
        .copied()
        .filter(|&id| is_opponent(state, player, id) && is_alive(state, id))
        .collect()
}

/// The seats `player`'s tactical decisions weigh as targets: in Star the
/// living enemies (positional enemies filtered by liveness, in seat order) —
/// allies are attackable but never the win condition — and `opponents()`
/// everywhere else. `pub` because phase-ai is a separate crate; ZERO in-phase
/// consumers (P3 consumes; P2 must not).
pub fn tactical_targets(state: &GameState, player: PlayerId) -> Vec<PlayerId> {
    if state.format_config.format.win_rule() == crate::types::format::WinRule::StarEnemies {
        super::star::star_enemies(state, player)
            .into_iter()
            .filter(|&enemy| is_alive(state, enemy))
            .collect()
    } else {
        opponents(state, player)
    }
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
///
/// CR 801.10 reconciliation: the range conjunct does NOT violate this bar — it
/// is not a seam-specific exclusion (choice-only, targeting-only) but a
/// uniform scoping of what the relation means for spells and abilities: CR
/// 801.4/801.10/801.11 scope every spell/ability effect to its controller's
/// range, so the conjunct belongs IN the shared relation authority. Seams
/// whose governing rule is range-independent keep the global relation via
/// [`opponents_unlimited`] / [`choosable_opponents_unlimited`], each naming
/// its rule at its call site.
pub fn choosable_opponents(state: &GameState, player: PlayerId) -> Vec<PlayerId> {
    opponents(state, player)
        .into_iter()
        .filter(|&id| player_exists_for_choice(state, id))
        .collect()
}

/// CR 115.10a: [`choosable_opponents`] without the CR 801.10 range conjunct —
/// [`opponents_unlimited`] narrowed by [`player_exists_for_choice`]. Same
/// signatures, same ordering, same existence semantics as the gated original.
pub fn choosable_opponents_unlimited(state: &GameState, player: PlayerId) -> Vec<PlayerId> {
    opponents_unlimited(state, player)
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
    if action == PlayerActionKind::Discard {
        return state
            .settled_discards_this_way
            .as_ref()
            .is_some_and(|results| results.iter().any(|result| result.player == player));
    }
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
    starting_with: Option<TurnOrderAnchor>,
    controller: PlayerId,
) -> Vec<PlayerId> {
    let anchor = explicit_apnap_anchor(state, starting_with, controller)
        .map(ResolvedTurnOrderAnchor::start_seat)
        .unwrap_or(state.active_player);
    super::topology::apnap_order_from(state, anchor)
}

/// Where a "starting with" walk begins, and whether that seat chooses first.
#[derive(Clone, Copy)]
pub(crate) enum ResolvedTurnOrderAnchor {
    /// CR 101.1: the named player personally makes the first choice.
    Personal(PlayerId),
    /// CR 805.6: the walk starts at this seat's side, and a shared-turn team
    /// orders its own members' choices.
    Side(PlayerId),
}

impl ResolvedTurnOrderAnchor {
    pub(crate) fn start_seat(self) -> PlayerId {
        match self {
            Self::Personal(seat) | Self::Side(seat) => seat,
        }
    }
}

pub(crate) fn explicit_apnap_anchor(
    state: &GameState,
    starting_with: Option<TurnOrderAnchor>,
    controller: PlayerId,
) -> Option<ResolvedTurnOrderAnchor> {
    // CR 101.4 + CR 800.4: Resolve the start anchor. Each `ControllerRef`
    // variant is listed explicitly so introducing a new variant produces a
    // compile error here rather than a silent fall-back to APNAP.
    let reference = match starting_with {
        Some(TurnOrderAnchor::Relative(RelativeTurnOrderAnchor::NextOpponentAfterController)) => {
            return super::topology::apnap_order_from(state, controller)
                .into_iter()
                .find(|&seat| is_opponent(state, controller, seat))
                .map(|seat| {
                    ResolvedTurnOrderAnchor::Side(super::topology::normalize_shared_turn_recipient(
                        state, seat,
                    ))
                });
        }
        Some(TurnOrderAnchor::Player(reference)) => reference,
        None => return None,
    };
    match reference {
        ControllerRef::You => Some(ResolvedTurnOrderAnchor::Personal(controller)),
        // CR 101.4 + CR 109.4: a resolution-time snapshot names the anchor
        // outright, so it anchors AT that id. Folding it into the default arm
        // below would silently order from the active player whenever the
        // snapshotted player is not the active one — the exact case the variant
        // exists to represent. Unlike its dynamic siblings there is nothing to
        // resolve and no context to be missing, so there is no reason to fail
        // closed here.
        ControllerRef::SpecificPlayer { id } => Some(ResolvedTurnOrderAnchor::Personal(id)),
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
            | ControllerRef::ActivePlayer => None,
    }
}

/// CR 603.10a + CR 607.2a: Return the cards linked as "exiled with" `source_id`.
/// Leaves-the-battlefield triggers prefer the trigger event's zone-change snapshot
/// because `TrackedBySource` links are pruned immediately on battlefield exit per
/// CR 400.7. Outside that look-back path, fall back to the exile-link store's
/// links of the incarnation this read is made for. The final linked-exile LKI
/// fallback is incarnation-bounded the same way (CR 400.7). A record with a
/// trigger source context reads `linked_exile_pile`.
///
/// Pair filtering is limited to bound reads through `linked_exile_pile`;
/// a raw zone-change snapshot and `links_for_reader` (e.g. cast permissions)
/// retain their source-scoped reads.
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
                crate::game::exile_links::exiled_card_snapshot(state, link.exiled_id, link.supplier)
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

/// CR 607.5 + CR 607.2a: the resolving ability's provenance for the bound
/// source. `None` is unknown; `Granted` identifies a grant but not its effect.
fn pile_reader_pair(state: &GameState, source: &TriggerSourceContext) -> Option<ExileSupplier> {
    crate::game::exile_links::resolving_exile_supplier(state, source.identity.reference.object_id)
}

/// CR 607.1 + CR 607.5: compatibility for latched, LKI, and casting-permission
/// reads. A characteristic reader (`Paired`) matches the exiling object's
/// incarnation and copiable ability set (`ExileSupplier::pairs_with`), so it
/// refuses a granted exile and a different characteristic set's exile.
/// A granted reader (abilities acquired as a linked pair by one effect,
/// CR 607.5) accepts a `Granted` supplier and refuses a `Paired` one.
/// Unknown provenance (`None`) on either side keeps the legacy
/// fail-open behavior. The grant's effect identity is not tracked, so two
/// unrelated grants on the same object can still share a pile.
/// The strict-pairing sibling is `ExileSupplier::pairs_with`.
pub(crate) fn pair_compatible(
    supplier: Option<ExileSupplier>,
    reader: Option<ExileSupplier>,
) -> bool {
    use ExileSupplier::{Granted, Paired};

    match (supplier, reader) {
        (None, _) | (Some(_), None) => true,
        (Some(Granted), Some(Granted)) => true,
        (Some(Paired(_)), Some(Granted)) | (Some(Granted), Some(Paired(_))) => false,
        (Some(supplier @ Paired(_)), Some(reader @ Paired(_))) => supplier.pairs_with(reader),
    }
}

/// CR 607.2a + CR 607.5: the latched half of a bound trigger's pile — the
/// snapshot taken when the trigger latched, admitted by the pair rule.
fn latched_pile_entries<'a>(
    source: &'a TriggerSourceContext,
    reader: Option<ExileSupplier>,
) -> impl Iterator<Item = LinkedExileSnapshot> + 'a {
    source
        .linked_exile_snapshot
        .iter()
        .filter(move |snap| pair_compatible(snap.supplier, reader))
        .cloned()
}

/// CR 608.2h + CR 607.2a + CR 400.7 + CR 607.5: the links the bound incarnation
/// has made since the latch. A card exiled with the source after the trigger
/// latched (by an earlier instance of the same doubled trigger, CR 603.2d)
/// belongs to a resolving read. It is read only while the bound incarnation is
/// still the current object in the zone it was observed in — a source that
/// changed zones is a new object whose links are not this trigger's — and only
/// for a card exiled by an ability of the reading ability's own pair; with no
/// known reading pair no later link is admitted. The read is the latch's own
/// surface (`live_linked_exile_snapshots`), so an off-battlefield source reads
/// no live links.
fn live_pile_entries<'a>(
    state: &'a GameState,
    source: &'a TriggerSourceContext,
    reader: Option<ExileSupplier>,
) -> impl Iterator<Item = LinkedExileSnapshot> + 'a {
    let bound = source.identity.reference;
    source
        .identity
        .is_current(state)
        .then(|| {
            crate::game::zones::live_linked_exile_snapshots(
                state,
                bound.object_id,
                source.identity.expected_zone,
            )
        })
        .into_iter()
        .flatten()
        .filter(move |snap| {
            snap.supplier
                .zip(reader)
                .is_some_and(|(supplier, reader)| supplier.pairs_with(reader))
        })
}

/// CR 607.2a + CR 400.7 + CR 607.5: the linked-exile LKI recorded for the bound
/// incarnation — its departure pile and what it exiled after departing.
/// `departed`, not `admits`: an entry whose successor is this incarnation
/// belongs to an earlier departure, a different object.
fn later_pile_entries<'a>(
    state: &'a GameState,
    source: &'a TriggerSourceContext,
    reader: Option<ExileSupplier>,
) -> impl Iterator<Item = LinkedExileSnapshot> + 'a {
    let bound = source.identity.reference;
    state
        .linked_exile_lki
        .get(&bound.object_id)
        .into_iter()
        .flatten()
        .filter(move |lki| lki.departed == bound.incarnation)
        .flat_map(|lki| &lki.snapshot)
        .filter(move |snap| pair_compatible(snap.supplier, reader))
        .cloned()
}

/// CR 607.2a + CR 400.7 + CR 607.5: every entry of the pile of a trigger bound to
/// `source`, in order, possibly repeating a card: its latched snapshot, then —
/// while the bound incarnation is still the current object in its observed
/// zone — the links that object has made since, then the linked-exile LKI
/// recorded for that incarnation. The one admission rule behind
/// [`linked_exile_pile`], [`linked_exile_pile_holds`] and
/// [`linked_exile_pile_as_latched`].
fn pile_entries<'a>(
    state: &'a GameState,
    source: &'a TriggerSourceContext,
) -> impl Iterator<Item = LinkedExileSnapshot> + 'a {
    let reader = pile_reader_pair(state, source);
    latched_pile_entries(source, reader)
        .chain(live_pile_entries(state, source, reader))
        .chain(later_pile_entries(state, source, reader))
}

/// CR 400.7: one entry per card incarnation, first occurrence wins — the same
/// card exiled again is a new object and keeps its own entry.
fn de_duplicated(entries: impl Iterator<Item = LinkedExileSnapshot>) -> Vec<LinkedExileSnapshot> {
    let mut seen = std::collections::HashSet::new();
    entries
        .filter(|snap| seen.insert((snap.exiled_id, snap.incarnation)))
        .collect()
}

/// CR 607.2a + CR 607.3 + CR 608.2h: read this exact producer's current
/// exiled cards, or its departure record once the source has left.
pub fn linked_exile_cards_for_supplier(
    state: &GameState,
    reader: crate::game::game_object::PairedExileSupplier,
) -> Vec<LinkedExileSnapshot> {
    if reader.slot.is_none() {
        return Vec::new();
    }
    let bound = reader.pair.creator;
    let admits = |entry: &LinkedExileSnapshot| {
        entry.supplier == Some(ExileSupplier::Paired(reader))
            && entry.is_still_exiled(state)
            && state
                .objects
                .get(&entry.exiled_id)
                .is_some_and(|obj| obj.is_represented_by_a_card())
    };
    if state
        .objects
        .get(&bound.object_id)
        .is_some_and(|obj| obj.incarnation == bound.incarnation && obj.zone == Zone::Battlefield)
    {
        de_duplicated(
            crate::game::zones::live_linked_exile_snapshots(
                state,
                bound.object_id,
                Zone::Battlefield,
            )
            .filter(admits),
        )
    } else {
        de_duplicated(
            state
                .linked_exile_lki
                .get(&bound.object_id)
                .into_iter()
                .flatten()
                .filter(|lki| lki.departed == bound.incarnation)
                .flat_map(|lki| &lki.snapshot)
                .filter(|entry| admits(entry))
                .cloned(),
        )
    }
}

/// CR 607.2a + CR 400.7 + CR 607.5: The cards linked to a trigger bound to
/// `source` (see [`pile_entries`]), once per card incarnation.
pub fn linked_exile_pile(
    state: &GameState,
    source: &TriggerSourceContext,
) -> Vec<LinkedExileSnapshot> {
    de_duplicated(pile_entries(state, source))
}

/// CR 608.2h + CR 607.2a: the cards a free grant made by a resolving trigger
/// reads — the latch plus the linked-exile LKI of its bound incarnation, the
/// same admission rule as [`linked_exile_pile`] and de-duplicated the same way.
/// A free grant keeps the pool main gives it, the pile as the trigger latched
/// it. This deliberately does not widen the pool to cards the same resolution
/// exiles: that is main's behaviour, a pre-existing gap relative to CR 607.2a,
/// not a reading the rules require. The engine has no election seam between a
/// free grant and a card's own cast-from-exile permission, so this read
/// preserves the grant's own pool rather than growing it.
pub(crate) fn linked_exile_pile_as_latched(
    state: &GameState,
    source: &TriggerSourceContext,
) -> Vec<LinkedExileSnapshot> {
    let reader = pile_reader_pair(state, source);
    de_duplicated(
        latched_pile_entries(source, reader).chain(later_pile_entries(state, source, reader)),
    )
}

/// CR 607.2a + CR 400.7: whether `exiled_id` is a card of the pile of a trigger
/// bound to `source` that is still in exile as the same object. The same answer
/// as `linked_exile_pile(..).any(..)`, without building and de-duplicating the
/// pile for every candidate of a zone scan.
pub fn linked_exile_pile_holds(
    state: &GameState,
    source: &TriggerSourceContext,
    exiled_id: ObjectId,
) -> bool {
    pile_entries(state, source)
        .any(|snap| snap.exiled_id == exiled_id && snap.is_still_exiled(state))
}

/// CR 607.2a + CR 400.7 + CR 607.5: whether `object_id` is a card "exiled with" the source a
/// filter is read for, still in exile as the object the pile entry captured. A trigger-bound
/// read answers from the pile of the trigger's bound incarnation
/// ([`linked_exile_pile_holds`]); any other context reads the live links of the incarnation
/// the read is made for ([`linked_exile_cards_for_source`]). The per-candidate authority behind
/// the `ExiledBySource` filter arm; [`LinkedExilePile`] is its once-per-scan materialization.
pub fn exiled_by_source_holds(
    state: &GameState,
    source_id: ObjectId,
    trigger_source: Option<&TriggerSourceContext>,
    object_id: ObjectId,
) -> bool {
    match trigger_source {
        Some(source) => linked_exile_pile_holds(state, source, object_id),
        None => linked_exile_cards_for_source(state, source_id)
            .iter()
            .any(|entry| entry.exiled_id == object_id && entry.is_still_exiled(state)),
    }
}

/// CR 607.2a: the linked-exile pile a filter predicate about the exiled cards
/// themselves (their names) is read against. A trigger-bound read answers from
/// the pile of the trigger's bound incarnation; a read made by a resolving or
/// activated ability falls back to last-known information for a departed source
/// (CR 113.7a); a static read sees only the links of the object as it now
/// exists (CR 400.7), never the pile an older incarnation's resolving ability
/// reads.
pub(crate) fn linked_exile_for_filter(
    state: &GameState,
    source_id: ObjectId,
    trigger_source: Option<&TriggerSourceContext>,
    ability: Option<&ResolvedAbility>,
) -> Vec<LinkedExileSnapshot> {
    match (trigger_source, ability) {
        (Some(source), _) => linked_exile_pile(state, source),
        (None, Some(_)) => linked_exile_cards_for_source(state, source_id),
        (None, None) => crate::game::exile_links::live_links_for_source(state, source_id)
            .filter_map(|link| {
                crate::game::exile_links::exiled_card_snapshot(state, link.exiled_id, link.supplier)
            })
            .collect(),
    }
}

/// CR 607.2a + CR 400.7 + CR 607.5: the cards of one "cards exiled with ~" pile, materialized
/// once for a whole zone scan.
///
/// A per-candidate membership probe scans the flat link store (O(candidates x links)); the
/// pile is instead read once per zone scan
/// (`filter::with_scan_linked_pile`) from the same admission rule (`pile_entries` /
/// `linked_exile_cards_for_source`), so direct `ExiledBySource` membership reads the store once
/// per scan. Nested quantity reads still look up per candidate as on main: a `Cmc` threshold
/// through `resolve_filter_threshold`, an `ObjectScope::OwnedLinkedExileCard` read through
/// `linked_exile_cards_for_source` (e.g. Triple Triad); a candidate whose context is not served
/// by the view (a different source or trigger) falls back to the direct probe
/// ([`exiled_by_source_holds`]), so answers never depend on the view.
///
/// The view is a scan-local borrowed value carried by `FilterContext`; it is never stored on
/// state, so it cannot go stale across a mutation.
#[derive(Debug)]
pub struct LinkedExilePile<'a> {
    source_id: ObjectId,
    trigger_source: Option<&'a TriggerSourceContext>,
    /// Exiled ids with at least one admitted entry that is still in exile as the captured object:
    /// exactly the ids [`exiled_by_source_holds`] answers `true` for.
    members: std::collections::HashSet<ObjectId>,
}

impl<'a> LinkedExilePile<'a> {
    /// Read the pile of `source_id` (or of the trigger's bound incarnation) once.
    pub fn read(
        state: &GameState,
        source_id: ObjectId,
        trigger_source: Option<&'a TriggerSourceContext>,
    ) -> Self {
        let members = match trigger_source {
            Some(source) => pile_entries(state, source)
                .filter(|snap| snap.is_still_exiled(state))
                .map(|snap| snap.exiled_id)
                .collect(),
            None => linked_exile_cards_for_source(state, source_id)
                .into_iter()
                .filter(|snap| snap.is_still_exiled(state))
                .map(|snap| snap.exiled_id)
                .collect(),
        };
        Self {
            source_id,
            trigger_source,
            members,
        }
    }

    /// Whether this view answers a read made for `source_id` / `trigger_source`. A nested
    /// evaluation that rebinds either is a different pile and falls back to the direct probe.
    /// The pile of a trigger read is a function of the whole latched context (its bound
    /// incarnation, latched snapshot and observed zone), so the context compares whole.
    pub fn serves(
        &self,
        source_id: ObjectId,
        trigger_source: Option<&TriggerSourceContext>,
    ) -> bool {
        self.source_id == source_id
            && match (self.trigger_source, trigger_source) {
                (None, None) => true,
                (Some(read_for), Some(asked)) => std::ptr::eq(read_for, asked) || read_for == asked,
                (Some(_), None) | (None, Some(_)) => false,
            }
    }

    pub fn contains(&self, object_id: ObjectId) -> bool {
        self.members.contains(&object_id)
    }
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
#[cfg(test)]
fn aggregate_over_teams<I>(state: &GameState, players: I, aggregate: AggregateFunction) -> i32
where
    I: IntoIterator<Item = PlayerId>,
{
    aggregate_over_teams_with_override(state, players, aggregate, None)
}

/// CR 810.9a + CR 810.9d + CR 614.12: team-deduped life fold using an optional
/// pre-choice life override during simultaneous battlefield entry conditions.
pub(crate) fn aggregate_over_teams_with_override<I>(
    state: &GameState,
    players: I,
    aggregate: AggregateFunction,
    life_override: Option<&[crate::types::game_state::PreChoicePlayerLife]>,
) -> i32
where
    I: IntoIterator<Item = PlayerId>,
{
    let mut seen = std::collections::BTreeSet::new();
    let team_sums = players.into_iter().filter_map(|pid| {
        let key = super::topology::shared_life_dedup_key(state, pid);
        seen.insert(key)
            .then(|| team_life_sum_with_override(state, pid, life_override))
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
    team_life_sum_with_override(state, player, None)
}

/// CR 810.4 + CR 810.9a + CR 614.12: exact team shared life total, reading each
/// living team member's life from `life_override` when present (pre-choice life
/// totals for simultaneous entry conditions).
pub(crate) fn team_life_sum_with_override(
    state: &GameState,
    player: PlayerId,
    life_override: Option<&[crate::types::game_state::PreChoicePlayerLife]>,
) -> i64 {
    let members = super::topology::shared_life_members(state, player);
    let Some(overrides) = life_override else {
        return life_fields_total(state, &members);
    };
    members
        .iter()
        .filter_map(|pid| {
            overrides
                .iter()
                .find(|entry| entry.player == *pid)
                .map(|entry| i64::from(entry.life))
                .or_else(|| {
                    state
                        .players
                        .iter()
                        .find(|p| p.id == *pid)
                        .map(|p| i64::from(p.life))
                })
        })
        .sum()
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
    team_life_total_with_override(state, player, None)
}

/// CR 810.4 + CR 810.9a + CR 614.12: `team_life_total` with an optional
/// pre-choice life override for simultaneous battlefield entry conditions.
pub(crate) fn team_life_total_with_override(
    state: &GameState,
    player: PlayerId,
    life_override: Option<&[crate::types::game_state::PreChoicePlayerLife]>,
) -> i32 {
    super::arithmetic::i64_to_i32_saturating(team_life_sum_with_override(
        state,
        player,
        life_override,
    ))
}

/// CR 119.3 + CR 810.9a: event-time readback after a settled life change.
/// Shared seats display the pool; individual seats display their stored life.
pub fn displayed_life_total(state: &GameState, player: PlayerId) -> Option<i32> {
    let seat = state.players.iter().find(|p| p.id == player)?;
    if super::topology::has_shared_life(state, player) {
        Some(team_life_total(state, player))
    } else {
        Some(seat.life)
    }
}

/// CR 119.3 + CR 810.9a: the displayed total and its projection against the
/// seat's (or shared side's) starting life total. A seat with no life total, and
/// a departed seat of a shared side, has no projection.
pub fn reported_life(state: &GameState, player: PlayerId) -> Option<ReportedLife> {
    let seat = state.players.iter().find(|p| p.id == player)?;
    let total = displayed_life_total(state, player)?;
    let departed_from_pool =
        super::topology::has_shared_life(state, player) && !is_alive(state, player);
    let projection = if seat.has_no_life_total || departed_from_pool {
        None
    } else {
        LifeProjection::of(total, state.starting_life_total(player))
    };
    Some(ReportedLife { total, projection })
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

/// CR 704.6b / CR 810.8d: fifteen shared poison counters (2HG baseline).
pub const TEAM_POISON_LOSS_THRESHOLD: u32 = 15;

/// CR 704.6b / CR 810.8d / CR 810.11: shared poison loss threshold for the
/// current format — fifteen for teams of two (2HG), plus five for each player
/// a team has beyond the second (3HG: 20, 4HG: 25).
pub fn team_poison_loss_threshold(state: &GameState) -> u32 {
    match state.format_config.topology() {
        crate::types::format::FormatTopology::FixedTeams { team_size, .. } if team_size > 2 => {
            TEAM_POISON_LOSS_THRESHOLD + 5 * u32::from(team_size - 2)
        }
        _ => TEAM_POISON_LOSS_THRESHOLD,
    }
}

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
/// is checked against: the team's shared total against the CR 810.8d / CR 810.11
/// team threshold where poison is shared (`topology::has_shared_poison`), else
/// the player's own counters against the format's individual threshold. `None`
/// when no poison-loss rule applies to `player` (individual branch with
/// `poison_counter_threshold: None`). The single authority: `LossPool::poison`
/// and the HUD's `DerivedViews.poison_loss` read it.
pub fn poison_loss_measure(state: &GameState, player: &Player) -> Option<PoisonLossMeasure> {
    if super::topology::has_shared_poison(state, player.id) {
        // CR 704.6b + CR 810.8d / CR 810.10 / CR 810.11: the team's shared total.
        Some(PoisonLossMeasure {
            scope: PoisonLossScope::Team,
            count: team_poison_total(state, player.id),
            threshold: team_poison_loss_threshold(state),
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

/// Whether this seat has a life total that can be checked for a loss.
pub(crate) fn has_life_loss_total(state: &GameState, player: PlayerId) -> bool {
    is_alive(state, player) && !super::horde::player_has_no_life_total(state, player)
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
        if !has_life_loss_total(state, player) {
            return None;
        }
        Some(LossPool {
            members: super::topology::shared_life_members(state, player),
            to_threshold: Self::life_distance(state, player),
        })
    }

    /// For a seat already checked by [`has_life_loss_total`], the distance to zero life.
    fn life_distance(state: &GameState, player: PlayerId) -> i64 {
        i64::from(team_life_total(state, player))
    }

    /// Requires a seat already checked by [`has_life_loss_total`].
    /// CR 704.5a / CR 704.6a: zero or less life reaches the individual or team loss threshold.
    /// CR 904.13b applies CR 810.8c to Archenemy Commander's shared hero life total.
    pub(crate) fn life_reached(state: &GameState, player: PlayerId) -> bool {
        Self::threshold_reached(Self::life_distance(state, player))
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

    fn threshold_reached(to_threshold: i64) -> bool {
        to_threshold <= 0
    }

    pub(crate) fn reached(&self) -> bool {
        Self::threshold_reached(self.to_threshold)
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
            Some(ControllerRef::SpecificPlayer { id: PlayerId(2) }.into()),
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
        let order = apnap_order_from(&state, Some(ControllerRef::You.into()), PlayerId(0));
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
        let order = apnap_order_from(&state, Some(ControllerRef::You.into()), PlayerId(0));
        assert_eq!(order, vec![PlayerId(0), PlayerId(1), PlayerId(2)]);
    }

    #[test]
    fn apnap_order_from_skips_eliminated_with_override() {
        // CR 800.4f: Eliminated players are filtered out of the starting-with
        // iteration just like the default APNAP path.
        let mut state = make_state(4, FormatConfig::commander());
        state.active_player = PlayerId(3);
        eliminate(&mut state, PlayerId(1));
        let order = apnap_order_from(&state, Some(ControllerRef::You.into()), PlayerId(0));
        assert_eq!(order, vec![PlayerId(0), PlayerId(2), PlayerId(3)]);
    }

    #[test]
    fn apnap_order_from_other_controller_refs_fall_back_to_apnap() {
        // Only `Some(You)` shifts the start; other refs (Opponent, etc.) are
        // not currently produced as turn-order overrides — fall back to APNAP.
        let mut state = make_state(3, FormatConfig::free_for_all());
        state.active_player = PlayerId(1);
        let order = apnap_order_from(&state, Some(ControllerRef::Opponent.into()), PlayerId(0));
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
                supplier: None,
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
            supplier: None,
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

    /// A battlefield source and two cards in exile, neither linked yet.
    fn live_source_with_exiles() -> (GameState, ObjectId, ObjectId, ObjectId) {
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Source".into(),
            Zone::Battlefield,
        );
        let [first, second] = [CardId(2), CardId(3)].map(|card_id| {
            create_object(
                &mut state,
                card_id,
                PlayerId(1),
                "Exiled Card".into(),
                Zone::Exile,
            )
        });
        (state, source, first, second)
    }

    fn pile_ids(state: &GameState, context: &TriggerSourceContext) -> Vec<ObjectId> {
        linked_exile_pile(state, context)
            .iter()
            .map(|snapshot| snapshot.exiled_id)
            .collect()
    }

    /// An activated ability of `source` whose copiable set is `set` is resolving
    /// (the live object's incarnation names its creator).
    fn resolving_characteristic(
        state: &mut GameState,
        source: ObjectId,
        set: crate::types::ability::CharacteristicSetRef,
    ) {
        resolving_ability_of(state, source, state.objects[&source].incarnation);
        let Some(StackEntryKind::ActivatedAbility { ability, .. }) = state
            .resolving_stack_entry
            .as_mut()
            .map(|entry| &mut entry.kind)
        else {
            unreachable!("resolving_ability_of pushes an activated ability");
        };
        ability.set_source_ability_provenance_recursive(Some(
            crate::types::ability::AbilityProvenance::Characteristic(set),
        ));
    }

    fn copied_set(effect: u64) -> crate::types::ability::CharacteristicSetRef {
        crate::types::ability::CharacteristicSetRef::Copied(
            crate::types::ability::CopyEffectInstanceRef {
                continuous_effect_id: effect,
                modification_index: 0,
            },
        )
    }

    /// CR 608.2h + CR 607.2a + CR 607.5: while the bound incarnation is still
    /// current, a card linked to it after the trigger latched by an ability of
    /// the reading ability's own pair is in the pile, alongside (and
    /// deduplicated against) the latched snapshot.
    #[test]
    fn linked_exile_pile_reads_links_made_after_the_latch_by_the_bound_incarnation() {
        use crate::types::ability::CharacteristicSetRef::Own;
        let (mut state, source, first, second) = live_source_with_exiles();
        resolving_characteristic(&mut state, source, Own);
        crate::game::exile_links::push_tracked_by_source(&mut state, first, source);
        let context = crate::game::triggers::trigger_source_context_for_latch(
            &state,
            &state.objects[&source],
        );
        assert_eq!(pile_ids(&state, &context), vec![first]);

        crate::game::exile_links::push_tracked_by_source(&mut state, second, source);
        assert_eq!(pile_ids(&state, &context), vec![first, second]);
        assert!(linked_exile_pile_holds(&state, &context, second));
    }

    /// CR 607.2a: the pile reader holds no exclusion of its own for "the card the
    /// preceding instruction moved" (a card the resolution's ledger names); an
    /// "other" that means that is written into the reading ability's filter.
    #[test]
    fn linked_exile_pile_keeps_a_link_the_resolution_ledger_names() {
        use crate::types::ability::CharacteristicSetRef::Own;
        let (mut state, source, first, second) = live_source_with_exiles();
        resolving_characteristic(&mut state, source, Own);
        crate::game::exile_links::push_tracked_by_source(&mut state, first, source);
        let context = crate::game::triggers::trigger_source_context_for_latch(
            &state,
            &state.objects[&source],
        );
        crate::game::exile_links::push_tracked_by_source(&mut state, second, source);
        state.last_zone_changed_ids = vec![second];
        assert_eq!(pile_ids(&state, &context), vec![first, second]);
        assert!(linked_exile_pile_holds(&state, &context, second));
    }

    /// CR 607.5: a card exiled after the latch by another ability pair of the
    /// same object (a later copy effect's ability) is not the reading
    /// ability's, whether it is read live or from the latch.
    #[test]
    fn linked_exile_pile_excludes_links_of_another_ability_pair() {
        use crate::types::ability::CharacteristicSetRef::Own;
        let (mut state, source, first, second) = live_source_with_exiles();
        resolving_characteristic(&mut state, source, Own);
        crate::game::exile_links::push_tracked_by_source(&mut state, first, source);
        let context = crate::game::triggers::trigger_source_context_for_latch(
            &state,
            &state.objects[&source],
        );
        // After the latch, an ability of another copiable set exiles `second`.
        resolving_characteristic(&mut state, source, copied_set(7));
        crate::game::exile_links::push_tracked_by_source(&mut state, second, source);
        // The reading ability is the original pair.
        resolving_characteristic(&mut state, source, Own);
        assert_eq!(pile_ids(&state, &context), vec![first]);
        assert!(!linked_exile_pile_holds(&state, &context, second));
        assert!(linked_exile_pile_holds(&state, &context, first));

        // Reverse order: a card exiled by the other pair BEFORE the latch is
        // dropped from the latched snapshot when the reader is the original pair.
        let latched_late = crate::game::triggers::trigger_source_context_for_latch(
            &state,
            &state.objects[&source],
        );
        assert_eq!(latched_late.linked_exile_snapshot.len(), 2);
        assert_eq!(pile_ids(&state, &latched_late), vec![first]);
    }

    /// CR 607.5: a later link no attributable ability made (a cost, a
    /// replacement effect), and any later link read with no resolving ability of
    /// the bound source, is not admitted; the latched snapshot is read as before.
    #[test]
    fn linked_exile_pile_admits_no_later_link_without_a_known_pair() {
        use crate::types::ability::CharacteristicSetRef::Own;
        let (mut state, source, first, second) = live_source_with_exiles();
        crate::game::exile_links::push_tracked_by_source(&mut state, first, source);
        let context = crate::game::triggers::trigger_source_context_for_latch(
            &state,
            &state.objects[&source],
        );
        // Unattributed exile, read by an attributable reader.
        crate::game::exile_links::push_tracked_by_source(&mut state, second, source);
        resolving_characteristic(&mut state, source, Own);
        assert_eq!(pile_ids(&state, &context), vec![first]);
        // Attributed exile, read with no resolving ability.
        let third = create_object(
            &mut state,
            CardId(4),
            PlayerId(1),
            "Third".into(),
            Zone::Exile,
        );
        resolving_characteristic(&mut state, source, Own);
        crate::game::exile_links::push_tracked_by_source(&mut state, third, source);
        state.resolving_stack_entry = None;
        assert_eq!(pile_ids(&state, &context), vec![first]);
    }

    /// CR 607.1 + CR 607.5: characteristic readers exclude foreign pairs and
    /// grants; a granted reader excludes every characteristic pair's pile
    /// (Koh's own ETB exile is not read by its granted trigger). The
    /// latched/LKI fallback admits unknown provenance and does not distinguish
    /// grants by effect.
    #[test]
    fn linked_exile_pile_supplier_admission_matrix() {
        use crate::game::game_object::LinkedAbilitySource;
        use crate::types::ability::CharacteristicSetRef::Own;
        use crate::types::identifiers::ObjectIncarnationRef;
        use ExileSupplier::{Granted, Paired};

        let creator = ObjectIncarnationRef::of(ObjectId(1), 1);
        let own = Paired(
            LinkedAbilitySource {
                creator,
                characteristic_set: Own,
            }
            .into(),
        );
        let other = Paired(
            LinkedAbilitySource {
                creator,
                characteristic_set: copied_set(7),
            }
            .into(),
        );
        let readers = [None, Some(Granted), Some(own)];
        for (supplier, expected) in [
            (None, [true, true, true]),
            (Some(Granted), [true, true, false]),
            (Some(own), [true, false, true]),
            (Some(other), [true, false, false]),
        ] {
            for (reader, admitted) in readers.into_iter().zip(expected) {
                assert_eq!(
                    pair_compatible(supplier, reader),
                    admitted,
                    "supplier {supplier:?}, reader {reader:?}"
                );
            }
        }
    }

    #[test]
    fn definite_exile_reader_requires_the_exact_slot_before_deduplication() {
        use crate::game::game_object::{
            CharacteristicTriggerSlot, LinkedAbilitySource, PairedExileSupplier,
        };
        use crate::types::ability::{CharacteristicSetRef, TriggerBaseSetInstanceRef};
        use crate::types::game_state::{ExileLink, ExileLinkKind};
        use crate::types::identifiers::ObjectIncarnationRef;

        let (mut state, source, donor, decoy) = live_source_with_exiles();
        let creator = ObjectIncarnationRef::of(source, state.objects[&source].incarnation);
        let printed = |base, index| CharacteristicTriggerSlot::Printed {
            base_set: TriggerBaseSetInstanceRef(base),
            printed_index: index,
        };
        for (set, slot, sibling) in [
            (CharacteristicSetRef::Own, printed(2, 1), printed(2, 0)),
            (
                copied_set(9),
                CharacteristicTriggerSlot::CopiedValue { copied_slot: 2 },
                CharacteristicTriggerSlot::CopiedValue { copied_slot: 0 },
            ),
        ] {
            let pair = LinkedAbilitySource {
                creator,
                characteristic_set: set,
            };
            let reader = PairedExileSupplier {
                pair,
                slot: Some(slot),
            };
            let link = |exiled_id, supplier| ExileLink {
                source_id: source,
                exiled_id,
                supplier,
                kind: ExileLinkKind::TrackedBySource,
            };
            state.exile_links.clear();
            // One card has multiple records. A foreign writer listed first cannot
            // hide the correct writer; duplicate exact records still give one token.
            state.exile_links.push(link(donor, None));
            for supplier in [
                None,
                Some(ExileSupplier::Granted),
                Some(ExileSupplier::Paired(pair.into())),
                Some(ExileSupplier::Paired(PairedExileSupplier {
                    slot: Some(sibling),
                    ..reader
                })),
                Some(ExileSupplier::Paired(PairedExileSupplier {
                    slot: Some(printed(8, 1)),
                    ..reader
                })),
                Some(ExileSupplier::Paired(PairedExileSupplier {
                    pair: LinkedAbilitySource {
                        characteristic_set: copied_set(11),
                        ..pair
                    },
                    ..reader
                })),
                Some(ExileSupplier::Paired(PairedExileSupplier {
                    pair: LinkedAbilitySource {
                        creator: ObjectIncarnationRef::of(decoy, creator.incarnation),
                        ..pair
                    },
                    ..reader
                })),
            ] {
                state.exile_links.push(link(decoy, supplier));
            }
            for _ in 0..2 {
                state
                    .exile_links
                    .push(link(donor, Some(ExileSupplier::Paired(reader))));
            }
            resolving_characteristic(&mut state, decoy, copied_set(99));
            assert_eq!(
                linked_exile_cards_for_supplier(&state, reader)
                    .iter()
                    .map(|entry| entry.exiled_id)
                    .collect::<Vec<_>>(),
                vec![donor]
            );
            assert!(linked_exile_cards_for_supplier(&state, pair.into()).is_empty());
        }
    }

    /// CR 607.1 + CR 607.5: LKI entries made by a foreign pair or a grant
    /// are dropped; entries of the reading pair and unattributed ones are kept.
    #[test]
    fn linked_exile_pile_scopes_lki_entries_to_the_reading_pair() {
        use crate::game::game_object::LinkedAbilitySource;
        use crate::types::ability::CharacteristicSetRef::Own;
        use crate::types::identifiers::ObjectIncarnationRef;
        let (mut state, source, own, other) = live_source_with_exiles();
        let unattributed = create_object(
            &mut state,
            CardId(4),
            PlayerId(1),
            "Unattributed".into(),
            Zone::Exile,
        );
        // Synthetic object: this name is fictional, not a real card.
        let granted = create_object(
            &mut state,
            CardId(5),
            PlayerId(1),
            "Synthetic Granted Exile".into(),
            Zone::Exile,
        );
        let incarnation = state.objects[&source].incarnation;
        let pair = |set| {
            Some(ExileSupplier::Paired(
                LinkedAbilitySource {
                    creator: ObjectIncarnationRef::of(source, incarnation),
                    characteristic_set: set,
                }
                .into(),
            ))
        };
        let snap = |id, supplier| LinkedExileSnapshot {
            exiled_id: id,
            owner: PlayerId(1),
            mana_value: 0,
            incarnation: state.objects[&id].incarnation,
            supplier,
        };
        let entry = LinkedExileLki {
            departed: incarnation,
            successor: incarnation + 1,
            snapshot: vec![
                snap(own, pair(Own)),
                snap(other, pair(copied_set(7))),
                snap(granted, Some(ExileSupplier::Granted)),
                snap(unattributed, None),
            ],
        };
        state.linked_exile_lki.insert(source, vec![entry]);
        let context = crate::game::triggers::trigger_source_context_for_latch(
            &state,
            &state.objects[&source],
        );
        resolving_characteristic(&mut state, source, Own);
        assert_eq!(pile_ids(&state, &context), vec![own, unattributed]);
        assert!(!linked_exile_pile_holds(&state, &context, other));
        assert!(!linked_exile_pile_holds(&state, &context, granted));
    }

    /// The membership form answers exactly what the vector form does.
    #[test]
    fn linked_exile_pile_holds_agrees_with_the_pile() {
        use crate::types::ability::CharacteristicSetRef::Own;
        let (mut state, source, first, second) = live_source_with_exiles();
        resolving_characteristic(&mut state, source, Own);
        crate::game::exile_links::push_tracked_by_source(&mut state, first, source);
        let context = crate::game::triggers::trigger_source_context_for_latch(
            &state,
            &state.objects[&source],
        );
        crate::game::exile_links::push_tracked_by_source(&mut state, second, source);
        let mut events = Vec::new();
        for card in [first, second] {
            for leave_first in [false, true] {
                if leave_first {
                    move_to_zone(&mut state, card, Zone::Graveyard, &mut events);
                }
                let expected = linked_exile_pile(&state, &context)
                    .iter()
                    .any(|entry| entry.exiled_id == card && entry.is_still_exiled(&state));
                assert_eq!(linked_exile_pile_holds(&state, &context, card), expected);
            }
        }
    }

    /// Every object id of `state`, in order, with the view's answer next to the direct probe's.
    fn view_and_probe_answers(
        state: &GameState,
        source: ObjectId,
        trigger_source: Option<&TriggerSourceContext>,
    ) -> Vec<(ObjectId, bool, bool)> {
        let view = LinkedExilePile::read(state, source, trigger_source);
        let mut ids: Vec<ObjectId> = state.objects.keys().copied().collect();
        ids.sort();
        ids.into_iter()
            .map(|id| {
                (
                    id,
                    view.contains(id),
                    exiled_by_source_holds(state, source, trigger_source, id),
                )
            })
            .collect()
    }

    /// CR 607.2a + CR 400.7 + CR 607.5: the once-per-scan view answers exactly what the
    /// per-candidate probe answers, for the trigger-bound reading (latched pile, live links
    /// made since, a card that left exile) and for the live-link reading, with the CR-derived
    /// expectation asserted beside the equality.
    ///
    /// Mutant: dropping `is_still_exiled` from `LinkedExilePile::read` makes the left-exile
    /// row answer `true` from the view and `false` from the probe.
    #[test]
    fn linked_exile_pile_view_agrees_with_the_direct_probe() {
        use crate::types::ability::CharacteristicSetRef::Own;
        let (mut state, source, first, second) = live_source_with_exiles();
        resolving_characteristic(&mut state, source, Own);
        crate::game::exile_links::push_tracked_by_source(&mut state, first, source);
        let context = crate::game::triggers::trigger_source_context_for_latch(
            &state,
            &state.objects[&source],
        );
        // `second` is exiled with the source after the trigger latched: the pile reads it live.
        crate::game::exile_links::push_tracked_by_source(&mut state, second, source);
        for trigger_source in [Some(&context), None] {
            let rows = view_and_probe_answers(&state, source, trigger_source);
            for (id, from_view, from_probe) in &rows {
                assert_eq!(from_view, from_probe, "{id:?} for {trigger_source:?}");
            }
            // Reach guards: both pile cards are members, the source itself is not.
            assert!(rows.iter().any(|(id, held, _)| *id == first && *held));
            assert!(rows.iter().any(|(id, held, _)| *id == second && *held));
            assert!(rows.iter().any(|(id, held, _)| *id == source && !*held));
        }
        // CR 400.7: a card that left exile is not a pile card even while its link entry or
        // latched snapshot remains.
        let mut events = Vec::new();
        move_to_zone(&mut state, first, Zone::Graveyard, &mut events);
        for trigger_source in [Some(&context), None] {
            let rows = view_and_probe_answers(&state, source, trigger_source);
            for (id, from_view, from_probe) in &rows {
                assert_eq!(from_view, from_probe, "{id:?} for {trigger_source:?}");
            }
            assert!(rows.iter().any(|(id, held, _)| *id == first && !*held));
        }
        // CR 400.7 + CR 603.10a: after the bound incarnation left, its trigger reads the pile it
        // departed with (the linked-exile LKI); the view agrees with the probe for every card,
        // including one the successor exiles (the admission rule is `pile_entries`' alone).
        move_to_zone(&mut state, source, Zone::Graveyard, &mut events);
        move_to_zone(&mut state, source, Zone::Battlefield, &mut events);
        let successor_card = create_object(
            &mut state,
            CardId(9),
            PlayerId(1),
            "Successor Card".into(),
            Zone::Exile,
        );
        crate::game::exile_links::push_tracked_by_source(&mut state, successor_card, source);
        let rows = view_and_probe_answers(&state, source, Some(&context));
        for (id, from_view, from_probe) in &rows {
            assert_eq!(
                from_view, from_probe,
                "{id:?} after the source changed zones"
            );
        }
        assert!(
            rows.iter().any(|(id, held, _)| *id == second && *held),
            "reach guard: the pile it departed with is still read"
        );
    }

    /// CR 607.2a: a view answers only the read it was made for. A nested evaluation that
    /// rebinds the source, or the trigger context, is not served and reads the store itself.
    #[test]
    fn linked_exile_pile_view_serves_only_the_read_it_was_made_for() {
        let (mut state, source, first, _) = live_source_with_exiles();
        crate::game::exile_links::push_tracked_by_source(&mut state, first, source);
        let context = crate::game::triggers::trigger_source_context_for_latch(
            &state,
            &state.objects[&source],
        );
        // A second trigger context for the same incarnation whose latched pile differs.
        let mut other_pile = context.clone();
        other_pile.linked_exile_snapshot.clear();
        assert_ne!(context, other_pile, "the two latches read different piles");

        let view = LinkedExilePile::read(&state, source, Some(&context));
        assert!(view.serves(source, Some(&context)));
        assert!(
            view.serves(source, Some(&context.clone())),
            "a clone of the bound context is the same read"
        );
        assert!(!view.serves(source, Some(&other_pile)));
        assert!(!view.serves(source, None));
        assert!(!view.serves(ObjectId(source.0 + 1), Some(&context)));
        let live = LinkedExilePile::read(&state, source, None);
        assert!(live.serves(source, None));
        assert!(!live.serves(source, Some(&context)));
        // Reach guard: a view that served the wrong read would change the answer.
        assert!(view.contains(first));
    }

    /// CR 400.7: once the bound incarnation has left, the object that later
    /// holds the same id is a new object, and its links are not the trigger's.
    #[test]
    fn linked_exile_pile_ignores_links_of_a_later_incarnation() {
        let (mut state, source, first, _) = live_source_with_exiles();
        let context = crate::game::triggers::trigger_source_context_for_latch(
            &state,
            &state.objects[&source],
        );
        let mut events = Vec::new();
        move_to_zone(&mut state, source, Zone::Graveyard, &mut events);
        move_to_zone(&mut state, source, Zone::Battlefield, &mut events);
        crate::game::exile_links::push_tracked_by_source(&mut state, first, source);
        assert!(linked_ids(&state, source).contains(&first));
        assert!(
            pile_ids(&state, &context).is_empty(),
            "the departed incarnation's trigger must not read its successor's links"
        );
    }

    /// Like `resolving_characteristic`, for an ability put on the stack while
    /// `source` had incarnation `stamp` (a stale reader when `source` has since
    /// become a new incarnation).
    fn resolving_characteristic_at(
        state: &mut GameState,
        source: ObjectId,
        stamp: u64,
        set: crate::types::ability::CharacteristicSetRef,
    ) {
        resolving_ability_of(state, source, stamp);
        let Some(StackEntryKind::ActivatedAbility { ability, .. }) = state
            .resolving_stack_entry
            .as_mut()
            .map(|entry| &mut entry.kind)
        else {
            unreachable!("resolving_ability_of pushes an activated ability");
        };
        ability.set_source_ability_provenance_recursive(Some(
            crate::types::ability::AbilityProvenance::Characteristic(set),
        ));
    }

    /// CR 400.7 + CR 607.2a + CR 608.2h: a trigger bound to an incarnation that
    /// has since left reads NONE of the links the object that replaced it holds,
    /// whatever the link kind. `links_for_reader` admits `UntilSourceLeaves`,
    /// `UntilOpponentBecomesMonarch`, `ParadigmSource`, `Cipher`, `Haunt` and
    /// `CraftMaterial` links to every reader (the object they were made for may
    /// be a later incarnation of the one that made them, CR 400.7d/j), so the
    /// only thing that stops a stale reader from reading them is the live leg's
    /// `identity.is_current` gate in `pile_entries`. The fixture makes the link's
    /// pair EQUAL the stale reader's pair (the link was recorded by an ability of
    /// the stale incarnation), so the pair filter admits it and only the gate
    /// refuses; a reader bound to the live incarnation reads the same kind of
    /// link (the positive control, so the refusal is not vacuous).
    ///
    /// Mutant: delete `source.identity.is_current(state)` from the live leg of
    /// `pile_entries`: every stale-reader assertion below fails (all nine arms).
    #[test]
    fn a_stale_reader_never_reads_a_successor_incarnations_link_of_any_kind() {
        use crate::game::game_object::LinkedAbilitySource;
        use crate::types::ability::CharacteristicSetRef::Own;
        use crate::types::game_state::{ExileLink, ExileLinkKind, LookGrant};
        use crate::types::identifiers::ObjectIncarnationRef;

        // Every kind `links_for_reader` matches, each in the form the live
        // incarnation `live` itself would read.
        let kinds = |live: u64| {
            vec![
                ExileLinkKind::TrackedBySource,
                ExileLinkKind::CastCost,
                ExileLinkKind::UntilSourceLeaves {
                    return_zone: Zone::Battlefield,
                },
                ExileLinkKind::UntilOpponentBecomesMonarch {
                    return_zone: Zone::Battlefield,
                    controller: PlayerId(0),
                },
                ExileLinkKind::ParadigmSource {
                    player: PlayerId(0),
                },
                ExileLinkKind::Cipher,
                ExileLinkKind::Haunt,
                ExileLinkKind::CraftMaterial,
                ExileLinkKind::HideawayLookable {
                    grant: LookGrant::SourceController,
                    lookers: std::collections::BTreeSet::from([PlayerId(0)]),
                    source_incarnation: live,
                },
            ]
        };
        let arms = kinds(0).len();
        assert_eq!(arms, 9, "one row per ExileLinkKind arm");
        for position in 0..arms {
            let (mut state, source, stale_card, live_card) = live_source_with_exiles();
            let stale_incarnation = state.objects[&source].incarnation;
            let stale_context = crate::game::triggers::trigger_source_context_for_latch(
                &state,
                &state.objects[&source],
            );
            // The source leaves and returns: a new incarnation holds the id.
            let mut events = Vec::new();
            move_to_zone(&mut state, source, Zone::Graveyard, &mut events);
            move_to_zone(&mut state, source, Zone::Battlefield, &mut events);
            let live_incarnation = state.objects[&source].incarnation;
            assert_ne!(live_incarnation, stale_incarnation, "a new incarnation");
            let kind = kinds(live_incarnation)[position].clone();

            // A link of this kind, recorded by an ability of the STALE
            // incarnation's own pair, on the card the stale reader could read.
            let pair = |incarnation| {
                Some(ExileSupplier::Paired(
                    LinkedAbilitySource {
                        creator: ObjectIncarnationRef::of(source, incarnation),
                        characteristic_set: Own,
                    }
                    .into(),
                ))
            };
            state.exile_links.push(ExileLink {
                exiled_id: stale_card,
                source_id: source,
                kind: kind.clone(),
                supplier: pair(stale_incarnation),
            });
            resolving_characteristic_at(&mut state, source, stale_incarnation, Own);
            assert!(
                !pile_ids(&state, &stale_context).contains(&stale_card),
                "{kind:?}: the stale reader must not read the successor's link"
            );
            assert!(
                !linked_exile_pile_holds(&state, &stale_context, stale_card),
                "{kind:?}: and the membership form agrees"
            );

            // Positive control: a reader bound to the live incarnation, latched
            // before its own link existed, reads a link of the same kind made by
            // an ability of ITS incarnation.
            let live_context = crate::game::triggers::trigger_source_context_for_latch(
                &state,
                &state.objects[&source],
            );
            state.exile_links.push(ExileLink {
                exiled_id: live_card,
                source_id: source,
                kind: kind.clone(),
                supplier: pair(live_incarnation),
            });
            resolving_characteristic_at(&mut state, source, live_incarnation, Own);
            assert!(
                pile_ids(&state, &live_context).contains(&live_card),
                "{kind:?}: the live reader reads a link of its own incarnation (control)"
            );
            assert!(
                linked_exile_pile_holds(&state, &live_context, live_card),
                "{kind:?}: control, membership form"
            );
        }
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
            supplier: None,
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

    // --- CR 801.5c fallback chooser (C13) ---

    #[test]
    fn closest_chooser_left_walks_ffa_left() {
        let state = make_state(6, FormatConfig::free_for_all());
        // Left is forward in seat order; FFA has no teammates to skip.
        assert_eq!(
            closest_chooser_left(&state, PlayerId(0), PlayerRelation::Opponent),
            Some(PlayerId(1))
        );
        assert_eq!(
            closest_chooser_left(&state, PlayerId(0), PlayerRelation::All),
            Some(PlayerId(1))
        );
        assert_eq!(
            closest_chooser_left(&state, PlayerId(5), PlayerRelation::Opponent),
            Some(PlayerId(0)),
            "the walk wraps around the seat ring"
        );
    }

    #[test]
    fn closest_chooser_left_skips_teammates_for_opponent() {
        // 2HG seats {0,1} vs {2,3}: P1 is P0's teammate, P2 the nearest
        // opponent left.
        let state = make_state(4, FormatConfig::two_headed_giant());
        assert_eq!(
            closest_chooser_left(&state, PlayerId(0), PlayerRelation::Opponent),
            Some(PlayerId(2))
        );
        assert_eq!(
            closest_chooser_left(&state, PlayerId(0), PlayerRelation::All),
            Some(PlayerId(1)),
            "the All walk takes the first living seat left, teammate or not"
        );
    }

    #[test]
    fn closest_chooser_left_skips_departed_seats() {
        let mut state = make_state(4, FormatConfig::free_for_all());
        eliminate(&mut state, PlayerId(1));
        assert_eq!(
            closest_chooser_left(&state, PlayerId(0), PlayerRelation::Opponent),
            Some(PlayerId(2))
        );
        assert_eq!(
            closest_chooser_left(&state, PlayerId(0), PlayerRelation::All),
            Some(PlayerId(2))
        );
    }

    #[test]
    fn closest_chooser_left_returns_none_when_nobody_is_appropriate() {
        // Sole living player: the Opponent walk finds no opponent and the All
        // walk returns to the controller.
        let mut state = make_state(3, FormatConfig::free_for_all());
        eliminate(&mut state, PlayerId(1));
        eliminate(&mut state, PlayerId(2));
        assert_eq!(
            closest_chooser_left(&state, PlayerId(0), PlayerRelation::Opponent),
            None
        );
        assert_eq!(
            closest_chooser_left(&state, PlayerId(0), PlayerRelation::All),
            None
        );
        // The Controller arm names the controller themself while alive.
        assert_eq!(
            closest_chooser_left(&state, PlayerId(0), PlayerRelation::Controller),
            Some(PlayerId(0))
        );
    }
}
