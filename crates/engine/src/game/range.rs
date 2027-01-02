//! CR 801.2-801.2d: limited range of influence — the per-observer range
//! authority and its turn-begin snapshot.
//!
//! Almost every CR 801 subrule reduces to one question: may this observer
//! reach this player or object? This module answers it. [`snapshot`] freezes
//! the per-observer in-range player sets as each turn begins (CR 801.2c);
//! [`object_in_range`] extends the answer to objects via their controller,
//! owner, or battle protector (CR 801.2d + CR 108.4).
//!
//! [`snapshot`] returns `None` before any seat scan whenever no limited range
//! is configured (all unlimited games), preserving the zero-overhead fast path.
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
use crate::types::zones::Zone;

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
    // One O(1) record read decides battlefield membership via the object's
    // own zone — never a linear `battlefield.contains` scan. This runs once
    // per object a filter tests, so a scan here makes board-wide filters
    // quadratic (~2·N² vector visits at N objects). The record zone is the
    // same membership every other battlefield test reads, and the zone
    // pipeline keeps it in sync with the vector.
    let object = state.objects.get(&object_id);
    let on_battlefield = object.is_some_and(|object| object.zone == Zone::Battlefield);
    if on_battlefield {
        if let Some(object) = object {
            authorities.push(object.controller);
        }
    } else if let Some(entry) = state
        .stack
        .iter()
        .find(|entry| entry.id == object_id || entry.source_id == object_id)
    {
        authorities.push(entry.controller);
    } else if let Some(object) = object {
        authorities.push(object.owner);
    }
    // CR 400.7 + CR 310.9a: the protector is designated as the battle
    // enters the battlefield, and a zone change makes a new object with no
    // memory of its previous existence. `protector()` reads unzoned chosen
    // attributes the zone pipeline clears only on battlefield entry, so an
    // off-battlefield battle would report a phantom protector — gate on
    // battlefield membership.
    if on_battlefield {
        if let Some(protector) = object.and_then(|object| object.protector()) {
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

/// CR 801.18: the effective range snapshot for an ability or effect whose
/// source is `source_id`. Returns `None` (unlimited) when no limited range is
/// active OR when `source_id` is a plane/phenomenon card or planar ability
/// sentinel (CR 901). Single authority for source-bearing range gates.
pub fn snapshot_for_source(state: &GameState, source_id: ObjectId) -> Option<&RangeSnapshot> {
    if crate::game::planechase::is_range_exempt_planar_source(state, source_id) {
        return None;
    }
    state.range_snapshot.as_ref()
}

/// CR 801.7 + CR 801.7a + CR 801.18: true iff `event` happened entirely within
/// `observer`'s range of influence for a triggered ability on `source_id`.
///
/// For `GameEvent::ZoneChanged`, `before_state` selects the CR 801.7a state
/// side: `true` for look-back triggers (leaves-the-battlefield, dies, etc.,
/// reading `record.controller` / `record.owner`) and `false` for arrival
/// triggers (reading `record.arrival.controller` / `record.arrival.owner`, plus
/// battlefield battle protector when entering the battlefield).
///
/// Planar trigger sources (CR 801.18) are always exempt via
/// [`snapshot_for_source`]. Exhaustive match (no wildcard) so new `GameEvent`
/// variants must classify their range participants at compile time.
pub fn trigger_event_in_range(
    state: &GameState,
    source_id: ObjectId,
    observer: PlayerId,
    event: &crate::types::events::GameEvent,
    before_state: bool,
) -> bool {
    let Some(snapshot) = snapshot_for_source(state, source_id) else {
        return true;
    };
    event_participants_in_range(state, snapshot, observer, event, before_state)
}

fn event_participants_in_range(
    state: &GameState,
    snapshot: &RangeSnapshot,
    observer: PlayerId,
    event: &crate::types::events::GameEvent,
    before_state: bool,
) -> bool {
    use crate::game::combat::AttackTarget;
    use crate::types::ability::TargetRef;
    use crate::types::events::GameEvent;
    use crate::types::zones::Zone;

    let p_ok = |pid: PlayerId| player_in_range(snapshot, observer, pid);
    let o_ok = |oid: ObjectId| object_in_range(state, snapshot, observer, oid);
    let o_ok_before = |oid: ObjectId| {
        if before_state {
            if let Some(lki) = state.lki_cache.get(&oid) {
                return p_ok(lki.controller);
            }
        }
        o_ok(oid)
    };
    let t_ok = |target: &TargetRef| match target {
        TargetRef::Player(pid) => p_ok(*pid),
        TargetRef::Object(oid) => o_ok(*oid),
    };
    let atk_ok = |target: &AttackTarget| match target {
        AttackTarget::Player(pid) => p_ok(*pid),
        AttackTarget::Planeswalker(oid) | AttackTarget::Battle(oid) => o_ok(*oid),
    };

    match event {
        // Purely global / non-player / debug events
        GameEvent::GameStarted
        | GameEvent::LibraryPileDisclosed(_)
        | GameEvent::PhaseChanged { .. }
        | GameEvent::MulliganStarted
        | GameEvent::GameOver { .. }
        | GameEvent::DayNightChanged { .. }
        | GameEvent::DebugActionUsed { .. }
        | GameEvent::DebugPermissionGranted { .. }
        | GameEvent::DebugPermissionRevoked { .. } => true,

        // Single-player events
        GameEvent::TurnStarted { player_id, .. }
        | GameEvent::PhaseChangedFor {
            player: player_id, ..
        }
        | GameEvent::PriorityPassed { player_id }
        | GameEvent::ManaBurn { player_id, .. }
        | GameEvent::ManaRecolored { player_id, .. }
        | GameEvent::PlayerLost { player_id, .. }
        | GameEvent::CardsDrawn { player_id, .. }
        | GameEvent::PlayerPhasedOut { player_id }
        | GameEvent::PlayerPhasedIn { player_id }
        | GameEvent::PlayerEliminated { player_id }
        | GameEvent::CrimeCommitted { player_id }
        | GameEvent::PlayerPerformedAction { player_id, .. }
        | GameEvent::FaceDilemmaPlaced { player_id }
        | GameEvent::MonarchChanged { player_id }
        | GameEvent::CityBlessingGained { player_id }
        | GameEvent::EnduringStoryGained { player_id }
        | GameEvent::DieRollIgnored { player_id, .. }
        | GameEvent::CoinFlipped { player_id, .. }
        | GameEvent::RoomEntered { player_id, .. }
        | GameEvent::DungeonCompleted { player_id, .. }
        | GameEvent::PlanarDieRolled { player_id, .. }
        | GameEvent::InitiativeTaken { player_id }
        | GameEvent::AttractionsRolledToVisit { player_id, .. }
        | GameEvent::CompanionRevealed {
            player: player_id, ..
        }
        | GameEvent::CompanionMovedToHand {
            player: player_id, ..
        }
        | GameEvent::EnergyChanged {
            player: player_id, ..
        }
        | GameEvent::SpeedChanged {
            player: player_id, ..
        }
        | GameEvent::PlayerCounterChanged {
            player: player_id, ..
        }
        | GameEvent::ManaExpended { player_id, .. }
        | GameEvent::ShortcutRepetition {
            controller: player_id,
            ..
        }
        | GameEvent::UnTellPerformed {
            player: player_id, ..
        }
        | GameEvent::PhraseSaid {
            player: player_id, ..
        }
        | GameEvent::StartingPlayerContest {
            winner: player_id, ..
        } => p_ok(*player_id),

        GameEvent::ExtraTurnCreated { player_id, anchor } => p_ok(*player_id) && p_ok(*anchor),
        GameEvent::HiddenSearchViewed {
            searcher, audience, ..
        } => p_ok(*searcher) && audience.iter().all(|&pid| p_ok(pid)),
        GameEvent::ChosenNumbersRevealed { numbers } => numbers.iter().all(|&(pid, _)| p_ok(pid)),
        GameEvent::PhysicalContestStarted { participants, .. }
        | GameEvent::PhysicalContestResolved { participants, .. } => {
            participants.iter().all(|&pid| p_ok(pid))
        }
        GameEvent::Clash {
            controller,
            opponent,
            ..
        } => p_ok(*controller) && p_ok(*opponent),

        // Single-object events
        GameEvent::PermanentTapped {
            object_id,
            caused_by,
            ..
        } => o_ok(*object_id) && caused_by.is_none_or(o_ok),
        GameEvent::PermanentUntapped { object_id }
        | GameEvent::PermanentPhasedOut { object_id, .. }
        | GameEvent::PermanentPhasedIn { object_id }
        | GameEvent::StackPushed { object_id }
        | GameEvent::StackResolved { object_id, .. }
        | GameEvent::DamageCleared { object_id }
        | GameEvent::BecameForetold { object_id }
        | GameEvent::ObjectIntensified { object_id, .. }
        | GameEvent::Evolved { object_id }
        | GameEvent::TokenCreated { object_id, .. }
        | GameEvent::ObjectConjured { object_id, .. }
        | GameEvent::CardCopyCreated { object_id, .. }
        | GameEvent::Transformed { object_id }
        | GameEvent::Flipped { object_id }
        | GameEvent::Specialized { object_id, .. }
        | GameEvent::TurnedFaceUp { object_id, .. }
        | GameEvent::TurnedFaceDown { object_id }
        | GameEvent::Regenerated { object_id }
        | GameEvent::CreatureSuspected { object_id }
        | GameEvent::CreatureNoLongerSuspected { object_id }
        | GameEvent::Detained { object_id }
        | GameEvent::BecamePrepared { object_id }
        | GameEvent::BecameUnprepared { object_id }
        | GameEvent::CaseSolved { object_id }
        | GameEvent::ClassLevelGained { object_id, .. }
        | GameEvent::ReplacementApplied {
            source_id: object_id,
            ..
        }
        | GameEvent::ChaosEnsued {
            plane_id: object_id,
        }
        | GameEvent::PowerToughnessChanged { object_id, .. } => o_ok(*object_id),

        GameEvent::EffectResolved {
            source_id, subject, ..
        } => {
            o_ok(*source_id)
                && subject
                    .as_deref()
                    .is_none_or(|snap| o_ok(snap.identity.object_id))
        }
        GameEvent::GotchaSaid {
            source, returns, ..
        } => o_ok(source.reference.object_id) && o_ok(returns.reference.object_id),
        GameEvent::ResolutionHalted { involved } => involved.iter().all(|&oid| o_ok(oid)),

        // Player + object events
        GameEvent::SpellCast {
            controller,
            object_id,
            ..
        }
        | GameEvent::Firebend {
            controller,
            source_id: object_id,
        }
        | GameEvent::Airbend {
            controller,
            source_id: object_id,
        }
        | GameEvent::Earthbend {
            controller,
            source_id: object_id,
        }
        | GameEvent::Waterbend {
            controller,
            source_id: object_id,
        }
        | GameEvent::CascadeMissed {
            controller,
            source_id: object_id,
            ..
        }
        | GameEvent::XValueChosen {
            player: controller,
            object_id,
            ..
        }
        | GameEvent::AbilityActivated {
            player_id: controller,
            source_id: object_id,
            ..
        }
        | GameEvent::ManaAdded {
            player_id: controller,
            source_id: object_id,
            ..
        }
        | GameEvent::TappedForMana {
            player_id: controller,
            source_id: object_id,
            ..
        }
        | GameEvent::ManaAbilityProduced {
            player_id: controller,
            source_id: object_id,
            ..
        }
        | GameEvent::ManaPoolEmptied {
            player_id: controller,
            source_id: object_id,
            ..
        }
        | GameEvent::Foretold {
            player_id: controller,
            object_id,
        }
        | GameEvent::CardDrawn {
            player_id: controller,
            object_id,
            ..
        }
        | GameEvent::LandPlayed {
            player_id: controller,
            object_id,
            ..
        }
        | GameEvent::Milled {
            player_id: controller,
            object_id,
            ..
        }
        | GameEvent::SpellCastCancelled {
            player_id: controller,
            object_id,
            ..
        }
        | GameEvent::CounterAdded {
            actor: controller,
            object_id,
            ..
        }
        | GameEvent::ObjectTouched {
            player: controller,
            object_id,
        }
        | GameEvent::ContinuousEffectEnded {
            player: controller,
            source_id: object_id,
            ..
        }
        | GameEvent::Cycled {
            player_id: controller,
            object_id,
        }
        | GameEvent::RoomDoorUnlocked {
            player_id: controller,
            object_id,
            ..
        }
        | GameEvent::BecomesPlotted {
            player_id: controller,
            object_id,
        }
        | GameEvent::SchemeSetInMotion {
            player_id: controller,
            scheme_id: object_id,
        }
        | GameEvent::SchemeAbandoned {
            player_id: controller,
            scheme_id: object_id,
        }
        | GameEvent::AttractionOpened {
            player_id: controller,
            object_id,
        }
        | GameEvent::ContraptionAssembled {
            player_id: controller,
            object_id,
            ..
        }
        | GameEvent::StickerPlaced {
            player_id: controller,
            object_id,
            ..
        }
        | GameEvent::AttractionVisited {
            player_id: controller,
            attraction_id: object_id,
            ..
        }
        | GameEvent::ContraptionCranked {
            player_id: controller,
            contraption_id: object_id,
            ..
        }
        | GameEvent::NinjutsuActivated {
            player_id: controller,
            source_id: object_id,
        }
        | GameEvent::KeywordAbilityActivated {
            player_id: controller,
            source_id: object_id,
            ..
        }
        | GameEvent::VoteCast {
            voter: controller,
            source_id: object_id,
            ..
        } => p_ok(*controller) && o_ok(*object_id),

        GameEvent::CounterRemoved { object_id, .. } => o_ok(*object_id),
        GameEvent::VoteResolved { source_id, .. } => o_ok(*source_id),
        GameEvent::EmblemCreated {
            player_id,
            object_id,
        } => p_ok(*player_id) && o_ok(*object_id),
        GameEvent::Discarded {
            player_id,
            object_id,
            source_id,
        } => p_ok(*player_id) && o_ok(*object_id) && source_id.is_none_or(o_ok),
        GameEvent::CardsRevealed {
            player, card_ids, ..
        } => p_ok(*player) && card_ids.iter().all(|&oid| o_ok(oid)),
        GameEvent::CardPredicateGuessMade {
            player_id,
            source_id,
            ..
        }
        | GameEvent::CardNamed {
            player_id,
            source_id,
            ..
        } => p_ok(*player_id) && source_id.is_none_or(o_ok),
        GameEvent::DieRolled {
            player_id,
            pre_entry_source,
            ..
        } => p_ok(*player_id) && pre_entry_source.is_none_or(o_ok),
        GameEvent::RingTemptsYou {
            player_id,
            chosen_bearer,
        } => p_ok(*player_id) && chosen_bearer.is_none_or(o_ok),
        GameEvent::Planeswalked {
            player_id,
            from,
            to,
        } => p_ok(*player_id) && from.is_none_or(o_ok) && to.is_none_or(o_ok),
        GameEvent::SagaChapterAbilityResolved {
            saga, controller, ..
        } => p_ok(*controller) && o_ok(saga.identity.reference.object_id),

        // Multi-object / merge / copy / counter events
        GameEvent::Mutated {
            merged_id,
            merging_id,
            controller,
        } => p_ok(*controller) && o_ok(*merged_id) && o_ok(*merging_id),
        GameEvent::Augmented {
            merged_id,
            augmenting_id,
            controller,
        } => p_ok(*controller) && o_ok(*merged_id) && o_ok(*augmenting_id),
        GameEvent::Melded {
            object_id,
            partner_id,
            controller,
        } => p_ok(*controller) && o_ok(*object_id) && o_ok(*partner_id),
        GameEvent::SpellCopied {
            controller,
            object_id,
            original_id,
            ..
        } => p_ok(*controller) && o_ok(*object_id) && o_ok(*original_id),
        GameEvent::ArmyAmassed {
            object_id,
            source_id,
            controller,
        } => p_ok(*controller) && o_ok(*object_id) && o_ok(*source_id),
        GameEvent::Explored { explorer, .. } => explorer
            .as_deref()
            .is_none_or(|snap| o_ok(snap.identity.object_id)),
        GameEvent::CreatureExerted {
            object_id, player, ..
        } => o_ok(*object_id) && player.is_none_or(p_ok),
        GameEvent::CreatureEnlisted {
            attacker, tapped, ..
        } => o_ok(*attacker) && o_ok(*tapped),
        GameEvent::CreatureDestroyed {
            object_id,
            source_id,
            ..
        } => o_ok_before(*object_id) && source_id.is_none_or(o_ok),
        GameEvent::PermanentSacrificed {
            object_id,
            player_id,
            ..
        } => p_ok(*player_id) && o_ok_before(*object_id),
        GameEvent::CreatureExploited {
            exploiter,
            sacrificed,
            record,
            ..
        } => o_ok(*exploiter) && (o_ok_before(*sacrificed) || p_ok(record.controller)),
        GameEvent::ControllerChanged {
            object_id,
            old_controller,
            new_controller,
            ..
        } => {
            if before_state {
                p_ok(*old_controller)
            } else {
                o_ok(*object_id) && p_ok(*new_controller)
            }
        }
        GameEvent::SpellCountered {
            object_id,
            countered_by,
            countered_by_controller,
        } => o_ok(*object_id) && o_ok(*countered_by) && p_ok(*countered_by_controller),
        GameEvent::Attached {
            attachment_id,
            target,
        } => o_ok(*attachment_id) && t_ok(target),
        GameEvent::Unattached {
            attachment_id,
            old_target,
            ..
        } => o_ok(*attachment_id) && t_ok(old_target),
        GameEvent::BecomesTarget {
            target,
            source_id,
            source_controller,
            ..
        } => t_ok(target) && o_ok(*source_id) && p_ok(*source_controller),
        GameEvent::VehicleCrewed {
            vehicle_id,
            source,
            creatures,
        } => {
            vehicle_id.is_none_or(o_ok)
                && source.is_none_or(|s| o_ok(s.object_id))
                && creatures.iter().all(|&c| o_ok(c))
        }
        GameEvent::Stationed {
            spacecraft_id,
            creature_id,
            ..
        } => o_ok(*spacecraft_id) && o_ok(*creature_id),
        GameEvent::Saddled {
            mount_id,
            source,
            creatures,
        } => {
            mount_id.is_none_or(o_ok)
                && source.is_none_or(|s| o_ok(s.object_id))
                && creatures.iter().all(|&c| o_ok(c))
        }

        // CR 801.7a: zone changes use before-state or after-state authorities
        // as appropriate for the observing trigger (see Extractor Demon example).
        GameEvent::ZoneChanged {
            object_id,
            from,
            to,
            record,
        } => {
            if before_state {
                let auth = if matches!(from, Some(Zone::Battlefield | Zone::Stack)) {
                    record.controller
                } else {
                    record.owner
                };
                p_ok(auth)
            } else if *to == Zone::Battlefield {
                p_ok(record.arrival.controller) || o_ok(*object_id)
            } else if *to == Zone::Stack {
                p_ok(record.arrival.controller)
            } else {
                p_ok(record.arrival.owner)
            }
        }

        // Life & damage events
        GameEvent::LifeChanged { player_id, .. } => p_ok(*player_id),
        GameEvent::DamageDealt {
            source_id, target, ..
        }
        | GameEvent::DamagePrevented {
            source_id, target, ..
        } => o_ok(*source_id) && t_ok(target),
        GameEvent::CombatDamageDealtToPlayer {
            player_id,
            source_amounts,
            ..
        } => p_ok(*player_id) && source_amounts.iter().all(|&(src, _)| o_ok(src)),

        // Combat events — CR 801.7 Aura example:
        // AttackerBecameBlocked carries only the attacker;
        // AttackerBecameBlockedByFilteredBlocker also carries the blocker.
        GameEvent::AttackersDeclared {
            attacker_ids,
            defending_player,
            attacks,
            ..
        } => {
            p_ok(*defending_player)
                && attacker_ids.iter().all(|&oid| o_ok(oid))
                && attacks
                    .iter()
                    .all(|(oid, target)| o_ok(*oid) && atk_ok(target))
        }
        GameEvent::BlockersDeclared { assignments, .. } => assignments
            .iter()
            .all(|&(blocker, attacker)| o_ok(blocker) && o_ok(attacker)),
        GameEvent::AttackerBecameBlocked { attacker, .. } => o_ok(*attacker),
        GameEvent::AttackerBecameBlockedByFilteredBlocker { attacker, blocker } => {
            o_ok(*attacker) && o_ok(*blocker)
        }
        GameEvent::CombatTaxPaid { player, .. } => p_ok(*player),
        GameEvent::CombatTaxDeclined { player, dropped } => {
            p_ok(*player) && dropped.iter().all(|&oid| o_ok(oid))
        }

        // Recursive trigger event
        GameEvent::AbilityTriggered {
            source_id,
            controller,
            causes,
            ..
        } => {
            p_ok(*controller)
                && o_ok(*source_id)
                && causes.iter().all(|cause| {
                    event_participants_in_range(state, snapshot, observer, cause, before_state)
                })
        }
    }
}
