//! CR 400.7 + CR 601.2c + CR 608.2b: the single writer for target OCCURRENCES.
//!
//! An occurrence is one position of a `ResolvedAbility`'s `targets` together
//! with the incarnation announced for it (`target_pins`, aligned
//! position-for-position). CR 115.3 lets one object fill several target
//! positions, and CR 400.7 makes an object that left and returned a new object
//! that can share its predecessor's id, so a pin belongs to a POSITION, never
//! to an object id. Every operation here moves targets and pins together, so
//! the two vectors cannot drift apart. A share of an announced division (CR 601.2d)
//! belongs to a position for the same reason.
//!
//! Two index domains exist and are never converted implicitly:
//! - a declared address (`RetargetSlotAddress { path, slot }`, or a node-local
//!   declared position) indexes the UNPRUNED announcement on the stack
//!   carrier; the declared view, retarget and the fizzle stamp read through it;
//! - a [`StoredIndex`] indexes the projected execution node that resolution
//!   validation produced, which is what effect handlers read.
//!
//! [`declared_to_stored`] is the only bridge between them.

use std::collections::{HashMap, VecDeque};

use crate::game::ability_utils::checked_division_total;
use crate::game::game_object::ObjectIncarnationRefExt;
use crate::types::ability::{DivisionOrder, ResolvedAbility, TargetRef};
use crate::types::game_state::GameState;
use crate::types::identifiers::{ObjectId, ObjectIncarnationRef};

/// A position in a node's projected (post-validation) `targets`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct StoredIndex(pub(crate) usize);

/// CR 608.2b: what resolution validation decided for one announced occurrence
/// of a node. Storage and declared legality are separate questions: an arm may
/// keep an illegal occurrence in storage so later roles keep their positions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OccurrenceVerdict {
    /// Legal: stored and published.
    Legal,
    /// Illegal, but kept in storage so later roles keep their positions
    /// (multi-role mana, damage-replacement role layouts). Published as a
    /// hole and stamped illegal.
    IllegalRetained,
    /// Illegal and pruned from storage. Published as a hole and stamped
    /// illegal.
    Dropped,
    /// Not validated as a target of this node (an `Attach` node's unclaimed
    /// tail, carried for a downstream sibling): stored unchanged and never
    /// stamped. Its declared position in the view is a hole — unjudged
    /// information is never published — so the view stays numbered like
    /// `declared_targets_in_chain` without exposing it.
    PassThrough,
}

impl OccurrenceVerdict {
    /// Whether the occurrence stays in the projected execution node.
    pub(crate) fn is_stored(self) -> bool {
        !matches!(self, Self::Dropped)
    }

    /// CR 608.2b: whether the occurrence is an illegal declared target — a
    /// hole in the declared view and an illegal slot in the fizzle stamp.
    pub(crate) fn is_declared_illegal(self) -> bool {
        matches!(self, Self::IllegalRetained | Self::Dropped)
    }
}

/// CR 115.3 + CR 400.7: the identity a target position names in a FINAL target
/// set — a retained position names its announced occurrence (target and
/// pin), a changed position names the object it elects as it is now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OccurrenceIdentity {
    pub(crate) target: TargetRef,
    pub(crate) pin: Option<ObjectIncarnationRef>,
}

impl OccurrenceIdentity {
    /// CR 115.3 + CR 400.7: whether two positions name the same object. A
    /// player is compared by id. Two pinned objects are the same only when
    /// their incarnations are (a returned object is a new one); when either
    /// side carries no pin (an unpinned legacy occurrence) the object id
    /// decides.
    pub(crate) fn same_object(&self, other: &OccurrenceIdentity) -> bool {
        if self.target != other.target {
            return false;
        }
        match (&self.target, self.pin, other.pin) {
            (TargetRef::Object(_), Some(a), Some(b)) => a == b,
            _ => true,
        }
    }
}

/// Map each declared (unpruned) occurrence of a node to its position in the
/// projected execution node.
///
/// Input domain: `verdicts`, one per DECLARED occurrence of the node (all of
/// its announced `targets`, aligned position-for-position). Output domain:
/// the same length; `Some(StoredIndex(s))` for a stored occurrence (`Legal`,
/// `IllegalRetained` and `PassThrough` all occupy storage, in declared order),
/// `None` for a `Dropped` one. Whether a stored occurrence is also a published
/// declared slot is a separate question; this map answers only where it is
/// stored.
pub(crate) fn declared_to_stored(verdicts: &[OccurrenceVerdict]) -> Vec<Option<StoredIndex>> {
    let mut next = 0usize;
    verdicts
        .iter()
        .map(|verdict| {
            verdict.is_stored().then(|| {
                let index = StoredIndex(next);
                next += 1;
                index
            })
        })
        .collect()
}

/// Why a persisted node's occurrence pins were refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetPinAlignmentError {
    /// `target_pins` is non-empty and not the same length as `targets`.
    LengthMismatch,
    /// A pin names a different object than the target at its position.
    IdentityMismatch,
    /// A player position carries a pin.
    PlayerPinned,
    /// Both the positional pins and the legacy keyed alias are present.
    AmbiguousLegacyAlias,
}

impl std::fmt::Display for TargetPinAlignmentError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::LengthMismatch => "target pins are not aligned with targets",
            Self::IdentityMismatch => "a target pin names a different object than its position",
            Self::PlayerPinned => "a player target position carries an object pin",
            Self::AmbiguousLegacyAlias => {
                "both positional target pins and the legacy keyed alias are present"
            }
        })
    }
}

/// CR 400.7: check one node's stored occurrence pins (not its continuations).
fn node_pin_alignment(ability: &ResolvedAbility) -> Result<(), TargetPinAlignmentError> {
    pins_align_with(&ability.targets, &ability.target_pins)
}

/// CR 400.7: whether `pins` is empty (every occurrence unpinned) or aligned
/// position-for-position with `targets`: same length, each pin naming the
/// object at its position, no pinned player.
pub(crate) fn pins_align_with(
    targets: &[TargetRef],
    pins: &[Option<ObjectIncarnationRef>],
) -> Result<(), TargetPinAlignmentError> {
    if pins.is_empty() {
        return Ok(());
    }
    if pins.len() != targets.len() {
        return Err(TargetPinAlignmentError::LengthMismatch);
    }
    for (target, pin) in targets.iter().zip(pins) {
        match (target, pin) {
            (_, None) => {}
            (TargetRef::Object(id), Some(pin)) if pin.object_id == *id => {}
            (TargetRef::Object(_), Some(_)) => {
                return Err(TargetPinAlignmentError::IdentityMismatch)
            }
            (TargetRef::Player(_), Some(_)) => return Err(TargetPinAlignmentError::PlayerPinned),
        }
    }
    Ok(())
}

/// CR 601.2d: why a saved division can't be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecodedDivisionError {
    /// CR 400.7: two shares are for one object, and nothing records which target each
    /// belongs to.
    AmbiguousShares,
    /// The shares add up past `u32::MAX`, which no divided amount can be.
    TotalOverflows,
}

impl std::fmt::Display for DecodedDivisionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::AmbiguousShares => {
                "RESTORE_INCOMPATIBLE_DIVIDED_SHARES: a division saved by an earlier version \
                 does not say which share belongs to which target"
            }
            Self::TotalOverflows => {
                "RESTORE_INCOMPATIBLE_DIVIDED_SHARES: the total of a division's shares overflows"
            }
        })
    }
}

/// CR 601.2d: each target's announced share.
type Shares = Vec<(TargetRef, u32)>;

/// CR 601.2d: `division` in the order of `targets`, or `division` as it was when it is
/// not one share per target.
fn shares_in_target_order(targets: &[TargetRef], division: Shares) -> Result<Shares, Shares> {
    if division.iter().map(|(target, _)| target).eq(targets) {
        return Ok(division);
    }
    if division.len() != targets.len() {
        return Err(division);
    }
    let mut shares: HashMap<&TargetRef, VecDeque<u32>> = HashMap::with_capacity(division.len());
    for (target, share) in &division {
        shares.entry(target).or_default().push_back(*share);
    }
    let ordered = targets
        .iter()
        .map(|target| Some((target.clone(), shares.get_mut(target)?.pop_front()?)))
        .collect::<Option<Vec<_>>>();
    ordered.ok_or(division)
}

/// CR 400.7: validate every node of a chain (sub and else branches included).
pub fn validate_target_pin_alignment(
    ability: &ResolvedAbility,
) -> Result<(), TargetPinAlignmentError> {
    node_pin_alignment(ability)?;
    for (_, child) in ability.child_links() {
        validate_target_pin_alignment(child)?;
    }
    Ok(())
}

/// CR 400.7: the legacy (pre-positional) reading of a keyed pin list against
/// `targets` — the ONLY first-by-id reading in the engine, used solely to
/// decode a legacy save: each object occurrence takes the first legacy pin
/// recorded for its id; players and unmatched occurrences take none; no pin is
/// invented. Compacted to the empty form when nothing is pinned.
pub(crate) fn legacy_keyed_pins_to_positional(
    targets: &[TargetRef],
    legacy: &[ObjectIncarnationRef],
) -> Vec<Option<ObjectIncarnationRef>> {
    let pins: Vec<Option<ObjectIncarnationRef>> = targets
        .iter()
        .map(|target| match target {
            TargetRef::Object(id) => legacy.iter().find(|pin| pin.object_id == *id).copied(),
            TargetRef::Player(_) => None,
        })
        .collect();
    if pins.iter().all(Option::is_none) {
        Vec::new()
    } else {
        pins
    }
}

impl ResolvedAbility {
    /// CR 400.7: the decode boundary for one node — fold a legacy keyed pin
    /// list into positional pins, then require alignment. A node carrying both
    /// encodings is ambiguous and refused before either is consumed.
    pub(crate) fn normalize_decoded_target_pins(&mut self) -> Result<(), TargetPinAlignmentError> {
        if !self.legacy_selected_target_incarnations.is_empty() {
            if !self.target_pins.is_empty() {
                return Err(TargetPinAlignmentError::AmbiguousLegacyAlias);
            }
            let legacy = std::mem::take(&mut self.legacy_selected_target_incarnations);
            self.target_pins = legacy_keyed_pins_to_positional(&self.targets, &legacy);
        }
        node_pin_alignment(self)
    }

    /// CR 601.2d: store an announced division, each share with its own target.
    pub(crate) fn announce_division(&mut self, division: Vec<(TargetRef, u32)>) {
        let (division, order) = match shares_in_target_order(&self.targets, division) {
            Ok(ordered) => (ordered, DivisionOrder::ByTarget),
            Err(division) => (division, DivisionOrder::ByRecipient),
        };
        self.distribution = Some(division);
        self.distribution_order = order;
    }

    /// CR 400.7 + CR 601.2d: the decode boundary for one node's division. Earlier
    /// versions stored the shares in the order the player listed them, so each is put
    /// with the target it names. Two shares that name one object can be only when they
    /// are equal and that object is targeted twice. In any order, shares whose total
    /// overflows are refused.
    pub(crate) fn normalize_decoded_division(&mut self) -> Result<(), DecodedDivisionError> {
        let shares = self.distribution.iter().flatten().map(|(_, share)| *share);
        if checked_division_total(shares).is_none() {
            return Err(DecodedDivisionError::TotalOverflows);
        }
        if self.distribution_order == DivisionOrder::ByTarget {
            return Ok(());
        }
        let Some(division) = self.distribution.take() else {
            return Ok(());
        };
        let ordered = shares_in_target_order(&self.targets, division);
        let (Ok(shares) | Err(shares)) = &ordered;
        let mut seen = HashMap::with_capacity(shares.len());
        let ambiguous = shares.iter().any(|(target, share)| {
            seen.insert(target, share)
                .is_some_and(|other| ordered.is_err() || other != share)
        });
        if ambiguous {
            return Err(DecodedDivisionError::AmbiguousShares);
        }
        match ordered {
            Ok(ordered) => {
                self.distribution = Some(ordered);
                self.distribution_order = DivisionOrder::ByTarget;
            }
            Err(division) => self.distribution = Some(division),
        }
        Ok(())
    }

    /// CR 601.2d: whether each share is stored at its target's position. A node whose
    /// targets were replaced as a whole no longer matches its division.
    pub(crate) fn shares_follow_targets(&self) -> bool {
        self.distribution_order == DivisionOrder::ByTarget
            && self
                .distribution
                .as_ref()
                .is_some_and(|division| division.iter().map(|(target, _)| target).eq(&self.targets))
    }

    /// CR 400.7: the pin of every occurrence, aligned with `targets`.
    pub fn aligned_target_pins(&self) -> Vec<Option<ObjectIncarnationRef>> {
        (0..self.targets.len())
            .map(|index| self.target_pin_at(index))
            .collect()
    }

    /// CR 400.7: the incarnation announced for the occurrence at `index`, if
    /// any. Positional: two occurrences holding the same id can carry
    /// different pins (a retained old object and an elected new one).
    ///
    /// A reader never panics: decoding refuses misaligned pins, and a pin
    /// that does not name the object at its position reads as no pin.
    pub fn target_pin_at(&self, index: usize) -> Option<ObjectIncarnationRef> {
        let TargetRef::Object(id) = self.targets.get(index)? else {
            return None;
        };
        self.target_pins
            .get(index)
            .copied()
            .flatten()
            .filter(|pin| pin.object_id == *id)
    }

    /// CR 400.7 + CR 608.2b: whether the occurrence at `index` may still be
    /// affected — it is a player, it carries no pin, or its pinned incarnation
    /// is still the live object.
    pub fn target_occurrence_is_current(&self, index: usize, state: &GameState) -> bool {
        self.target_pin_at(index)
            .is_none_or(|pin| pin.is_current(state))
    }

    /// CR 400.7: the announced incarnation for one targeted object —
    /// positional occurrence pins first (announced targets), then keyed pins
    /// (delayed-trigger referents). `None` when nothing pinned the object.
    /// First-match by id: suspension capture's fallback only. Live
    /// characteristic reads select positionally (`target_pin_at` /
    /// `DeclaredTargetEntry`) and never consult this.
    pub fn occurrence_pin_for(&self, object_id: ObjectId) -> Option<ObjectIncarnationRef> {
        if let Some(index) = self
            .targets
            .iter()
            .position(|target| matches!(target, TargetRef::Object(id) if *id == object_id))
        {
            if let Some(pin) = self.target_pin_at(index) {
                return Some(pin);
            }
        }
        self.target_incarnations
            .iter()
            .find(|pin| pin.object_id == object_id)
            .copied()
    }

    /// CR 115.7 + CR 400.7: whether writing `new` at `index` changes the
    /// occurrence — a different target, or the same id whose announced
    /// incarnation is gone (so `new` names the new object).
    pub fn retarget_requires_pin_refresh_at(
        &self,
        index: usize,
        new: &TargetRef,
        state: &GameState,
    ) -> bool {
        self.targets.get(index) != Some(new)
            || (matches!(new, TargetRef::Object(_))
                && !self.target_occurrence_is_current(index, state))
    }

    /// The aligned pins for mutation. Every writer below starts here.
    fn begin_occurrence_write(&self) -> Vec<Option<ObjectIncarnationRef>> {
        self.aligned_target_pins()
    }

    /// Store `pins` (aligned with the already-written `targets`), compacting
    /// an all-unpinned node to the empty form.
    fn finish_occurrence_write(&mut self, pins: Vec<Option<ObjectIncarnationRef>>) {
        debug_assert_eq!(pins.len(), self.targets.len());
        self.target_pins = if pins.iter().all(Option::is_none) {
            Vec::new()
        } else {
            pins
        };
        debug_assert_eq!(node_pin_alignment(self), Ok(()));
    }

    /// CR 601.2c + CR 400.7: announce — pin every object occurrence to the
    /// live incarnation it names now. Non-recursive; the chain-wide wrapper is
    /// `capture_target_incarnations_recursive`.
    pub fn announce_target_pins(&mut self, state: &GameState) {
        let pins = self
            .targets
            .iter()
            .map(|target| match target {
                TargetRef::Object(id) => {
                    state.objects.get(id).map(ObjectIncarnationRef::from_object)
                }
                TargetRef::Player(_) => None,
            })
            .collect();
        self.finish_occurrence_write(pins);
    }

    /// FRESH RESEED: replace every occurrence with unpinned `targets` —
    /// objects or players chosen, found or produced at resolution (a search
    /// result, a vote winner, an event subject, an enumerated pool), which
    /// were never announced as targets of this node. Any incarnation identity
    /// such a population needs travels in its own authority
    /// (`target_incarnations`, forwarded-result pins).
    pub fn set_unpinned_targets(&mut self, targets: Vec<TargetRef>) {
        self.targets = targets;
        self.finish_occurrence_write(vec![None; self.targets.len()]);
        self.chosen_target_slots.remap(|_| None);
        self.declared_player_target_slots.clear();
    }

    /// CR 115.1: keep the declared player-role map aligned with the stored
    /// occurrence vector whenever that vector is projected. A role whose
    /// stored position is removed stops naming a target; every surviving role
    /// follows its occurrence to the new index.
    fn remap_declared_player_target_slots(&mut self, moved: impl Fn(usize) -> Option<usize>) {
        for slot in &mut self.declared_player_target_slots {
            slot.stored_position = slot.stored_position.and_then(&moved);
        }
    }

    /// SOURCE INHERITANCE: copy `source`'s occurrences (targets and pins,
    /// position for position) — a parent handing its targets to a child, a
    /// pending effect handing its targets to a continuation.
    pub fn mirror_targets_from(&mut self, source: &ResolvedAbility) {
        self.targets = source.targets.clone();
        self.finish_occurrence_write(source.aligned_target_pins());
        self.chosen_target_slots.remap(|_| None);
        self.declared_player_target_slots.clear();
    }

    /// SOURCE PROJECTION: replace every occurrence with the occurrences of
    /// `source` its predicate keeps, in order, each with its own pin.
    pub fn inherit_target_occurrences_where(
        &mut self,
        source: &ResolvedAbility,
        keep: impl Fn(&TargetRef) -> bool,
    ) {
        let occurrences = source
            .target_occurrences()
            .into_iter()
            .filter(|(target, _)| keep(target))
            .collect();
        self.replace_target_occurrences(occurrences);
    }

    /// Replace every occurrence with explicit `(target, pin)` occurrences.
    pub fn replace_target_occurrences(
        &mut self,
        occurrences: Vec<(TargetRef, Option<ObjectIncarnationRef>)>,
    ) {
        let (targets, pins): (Vec<_>, Vec<_>) = occurrences
            .into_iter()
            .map(|(target, pin)| {
                let pin = match &target {
                    TargetRef::Object(id) => pin.filter(|pin| pin.object_id == *id),
                    TargetRef::Player(_) => None,
                };
                (target, pin)
            })
            .unzip();
        self.targets = targets;
        self.finish_occurrence_write(pins);
        self.declared_player_target_slots.clear();
    }

    /// The node's occurrences as `(target, pin)` pairs.
    pub fn target_occurrences(&self) -> Vec<(TargetRef, Option<ObjectIncarnationRef>)> {
        self.targets
            .iter()
            .cloned()
            .zip(self.aligned_target_pins())
            .collect()
    }

    /// CR 115.7: write one occurrence — `target` with exactly `pin`. The
    /// caller decides the pin: the live incarnation for a changed occurrence,
    /// the announced one (`target_pin_at`) for an unchanged one. CR 115.7f: the
    /// occurrence's share of a division stays with it.
    pub fn set_target_at(
        &mut self,
        index: usize,
        target: TargetRef,
        pin: Option<ObjectIncarnationRef>,
    ) {
        let mut pins = self.begin_occurrence_write();
        if index >= self.targets.len() {
            self.finish_occurrence_write(pins);
            return;
        }
        let pin = match &target {
            TargetRef::Object(id) => pin.filter(|pin| pin.object_id == *id),
            TargetRef::Player(_) => None,
        };
        if self.shares_follow_targets() {
            if let Some(division) = self.distribution.as_mut() {
                division[index].0 = target.clone();
            }
        }
        self.targets[index] = target;
        pins[index] = pin;
        self.finish_occurrence_write(pins);
    }

    /// Append an unpinned occurrence (announcement-time assignment, before
    /// pins are captured, or a resolution-time choice).
    pub fn push_target(&mut self, target: TargetRef) {
        let mut pins = self.begin_occurrence_write();
        self.targets.push(target);
        pins.push(None);
        self.finish_occurrence_write(pins);
    }

    /// Insert an occurrence at `index` with exactly `pin`.
    pub(crate) fn insert_target(
        &mut self,
        index: usize,
        target: TargetRef,
        pin: Option<ObjectIncarnationRef>,
    ) {
        let mut pins = self.begin_occurrence_write();
        let index = index.min(self.targets.len());
        let pin = match &target {
            TargetRef::Object(id) => pin.filter(|pin| pin.object_id == *id),
            TargetRef::Player(_) => None,
        };
        self.targets.insert(index, target);
        pins.insert(index, pin);
        self.finish_occurrence_write(pins);
        self.chosen_target_slots
            .remap(|slot| Some(if slot < index { slot } else { slot + 1 }));
        self.remap_declared_player_target_slots(|slot| {
            Some(if slot < index { slot } else { slot + 1 })
        });
    }

    /// Remove every occurrence.
    pub fn clear_targets(&mut self) {
        self.targets.clear();
        self.finish_occurrence_write(Vec::new());
        self.chosen_target_slots.remap(|_| None);
        self.declared_player_target_slots.clear();
    }

    /// CR 608.2b: storage projection of resolution validation — keep the
    /// occurrences whose verdict is stored (`Legal`, `IllegalRetained`,
    /// `PassThrough`), removing `Dropped` ones from targets and pins
    /// together. `verdicts` is aligned with the node's announced occurrences.
    ///
    /// Returns the declared-to-stored mapping the projection used, so callers
    /// that must stamp declared positions (`stamp_declared_player_target_slots`)
    /// never rebuild it.
    pub(crate) fn retain_target_occurrences(
        &mut self,
        verdicts: &[OccurrenceVerdict],
    ) -> Vec<Option<usize>> {
        debug_assert_eq!(verdicts.len(), self.targets.len());
        let stored_by_declared = declared_to_stored(verdicts);
        let positions: Vec<usize> = stored_by_declared
            .iter()
            .enumerate()
            .filter_map(|(declared, stored)| stored.map(|_| declared))
            .collect();
        self.project_target_occurrences(&positions);
        stored_by_declared
            .into_iter()
            .map(|stored| stored.map(|StoredIndex(index)| index))
            .collect()
    }

    /// Keep exactly the occurrences at `positions` (in that order), moving
    /// each pin and each share of a division with its target. An occurrence
    /// projection (mana role scoping, survivor storage), never a re-derivation by
    /// object id.
    pub(crate) fn project_target_occurrences(&mut self, positions: &[usize]) {
        let pins = self.begin_occurrence_write();
        let kept: Vec<usize> = positions
            .iter()
            .copied()
            .filter(|&index| index < self.targets.len())
            .collect();
        let (targets, pins): (Vec<_>, Vec<_>) = kept
            .iter()
            .map(|&index| (self.targets[index].clone(), pins[index]))
            .unzip();
        // CR 601.2d + CR 608.2b: a dropped target's share goes with it.
        if self.shares_follow_targets() {
            if let Some(division) = self.distribution.as_mut() {
                *division = kept.iter().map(|&index| division[index].clone()).collect();
            }
        }
        self.targets = targets;
        self.finish_occurrence_write(pins);
        self.chosen_target_slots
            .remap(|slot| kept.iter().position(|&index| index == slot));
        self.remap_declared_player_target_slots(|slot| {
            kept.iter().position(|&index| index == slot)
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::ability::{ChosenTargetSlots, Effect, ResolvedAbility};
    use crate::types::identifiers::ObjectId;
    use crate::types::player::PlayerId;

    fn pin(id: u64, incarnation: u64) -> ObjectIncarnationRef {
        ObjectIncarnationRef::of(ObjectId(id), incarnation)
    }

    fn node(targets: Vec<TargetRef>) -> ResolvedAbility {
        ResolvedAbility::new(
            Effect::Unimplemented {
                name: "test".to_string(),
                description: None,
            },
            targets,
            ObjectId(99),
            PlayerId(0),
        )
    }

    fn decode(value: serde_json::Value) -> Result<ResolvedAbility, String> {
        serde_json::from_value(value).map_err(|error| error.to_string())
    }

    /// CR 400.7 + CR 601.2d: v0.153.0 saved the shares in the order the player listed
    /// them. Each goes back to the target it names, unless two shares name one object. A
    /// current save records the order, so it keeps even those.
    #[test]
    fn a_decoded_division_is_put_in_target_order_or_refused() {
        let object = |id| TargetRef::Object(ObjectId(id));
        let saved = |targets: [TargetRef; 2], division: [(TargetRef, u32); 2]| {
            let mut ability = node(targets.to_vec());
            ability.distribution = Some(division.to_vec());
            serde_json::to_value(&ability).expect("the ability serializes")
        };

        let reordered = decode(saved(
            [object(1), object(2)],
            [(object(2), 2), (object(1), 1)],
        ))
        .expect("distinct targets identify their shares");
        assert_eq!(
            reordered.distribution,
            Some(vec![(object(1), 1), (object(2), 2)])
        );
        assert!(reordered.shares_follow_targets());

        // v0.153.0 moved both shares of a returned creature when its second target
        // changed, so the last two can no longer be told apart either.
        for (targets, shares) in [
            ([1, 1], [(1, 2), (1, 1)]),
            ([1, 3], [(3, 1), (3, 3)]),
            ([1, 3], [(3, 2), (3, 2)]),
        ] {
            let refused = decode(saved(
                targets.map(object),
                shares.map(|(id, share)| (object(id), share)),
            ))
            .expect_err("nothing says which share is which");
            assert!(refused.contains("RESTORE_INCOMPATIBLE_DIVIDED_SHARES"));
        }

        let mut current = reordered;
        current.set_target_at(1, object(1), None);
        let current = decode(serde_json::to_value(&current).expect("the ability serializes"))
            .expect("the save records the order");
        assert_eq!(
            current.distribution,
            Some(vec![(object(1), 1), (object(1), 2)])
        );
    }

    /// CR 601.2d: shares whose total overflows are refused in either order and on every
    /// node of a chain, whatever else the node holds. A total of `u32::MAX` decodes.
    #[test]
    fn a_decoded_division_whose_total_overflows_is_refused_on_every_node() {
        let targets = [
            TargetRef::Object(ObjectId(1)),
            TargetRef::Player(PlayerId(1)),
            TargetRef::Object(ObjectId(2)),
        ];
        let divided = |shares: [u32; 3], order| {
            let mut ability = node(targets.to_vec());
            ability.distribution = Some(targets.iter().cloned().zip(shares).collect());
            ability.distribution_order = order;
            ability
        };
        for order in [DivisionOrder::ByTarget, DivisionOrder::ByRecipient] {
            for (shares, fits) in [
                ([u32::MAX - 3, 1, 2], true),
                ([u32::MAX - 3, 2, 2], false),
                ([1, 2, u32::MAX - 2], false),
                ([u32::MAX; 3], false),
            ] {
                let own = divided(shares, order);
                let mut sub = node(Vec::new());
                sub.sub_ability = Some(Box::new(own.clone()));
                let mut otherwise = node(Vec::new());
                otherwise.else_ability = Some(Box::new(sub.clone()));
                for ability in [own, sub, otherwise] {
                    let saved = serde_json::to_value(&ability).expect("the ability serializes");
                    match decode(saved) {
                        Ok(decoded) => {
                            assert!(fits, "{shares:?} {order:?}");
                            let again = serde_json::to_value(&decoded).expect("it serializes");
                            assert_eq!(decode(again), Ok(decoded));
                        }
                        Err(error) => {
                            assert!(!fits, "{shares:?} {order:?}: {error}");
                            assert!(error.contains("RESTORE_INCOMPATIBLE_DIVIDED_SHARES"));
                            assert!(error.contains("overflows"), "{error}");
                        }
                    }
                }
            }
        }
    }

    /// CR 400.7 + CR 115.3: decoding a legacy keyed pin list for `[P1, A, A]`
    /// gives each object occurrence the first legacy pin with its id, the
    /// player none, and invents nothing — and the decoded node is already
    /// positional, so it re-serializes without the legacy key.
    #[test]
    fn legacy_wire_decodes_to_first_matching_positional_pins() {
        let a = ObjectId(7);
        let ability = node(vec![
            TargetRef::Player(PlayerId(1)),
            TargetRef::Object(a),
            TargetRef::Object(a),
        ]);
        let mut legacy = serde_json::to_value(&ability).unwrap();
        legacy["selected_target_incarnations"] =
            serde_json::json!([pin(7, 3), pin(7, 4), pin(9, 1)]);
        let decoded = decode(legacy).unwrap();
        assert!(decoded.legacy_selected_target_incarnations.is_empty());
        assert_eq!(
            decoded.target_pins,
            vec![None, Some(pin(7, 3)), Some(pin(7, 3))]
        );
        let json = serde_json::to_value(&decoded).unwrap();
        assert!(json.get("selected_target_incarnations").is_none());
        assert_eq!(decode(json).unwrap(), decoded);
    }

    /// CR 400.7 (R9-1): legacy pins survive a DOUBLE round trip with no
    /// occurrence write in between — on every node of a chain.
    #[test]
    fn legacy_pins_survive_a_double_round_trip_without_a_write() {
        let mut ability = node(vec![TargetRef::Object(ObjectId(7))]);
        ability.sub_ability = Some(Box::new(node(vec![TargetRef::Object(ObjectId(8))])));
        let mut legacy = serde_json::to_value(&ability).unwrap();
        legacy["selected_target_incarnations"] = serde_json::json!([pin(7, 2)]);
        legacy["sub_ability"]["selected_target_incarnations"] = serde_json::json!([pin(8, 5)]);
        let first = decode(legacy).unwrap();
        let second = decode(serde_json::to_value(&first).unwrap()).unwrap();
        assert_eq!(second.target_pins, vec![Some(pin(7, 2))]);
        assert_eq!(
            second.sub_ability.as_deref().unwrap().target_pins,
            vec![Some(pin(8, 5))]
        );
    }

    /// CR 400.7 (R9-2): decoding refuses — with an error, never a panic — a pin
    /// naming another object, a length drift, a pinned player, and a node
    /// carrying both encodings; a misaligned continuation is refused too.
    #[test]
    fn decode_refuses_misaligned_pins() {
        let wire = |targets: Vec<TargetRef>, edit: &dyn Fn(&mut serde_json::Value)| {
            let mut value = serde_json::to_value(node(targets)).unwrap();
            edit(&mut value);
            value
        };
        let object = || vec![TargetRef::Object(ObjectId(7))];
        let identity = decode(wire(object(), &|v| {
            v["target_pins"] = serde_json::json!([pin(8, 1)]);
        }))
        .unwrap_err();
        assert!(identity.contains("different object"), "{identity}");
        let length = decode(wire(object(), &|v| {
            v["target_pins"] = serde_json::json!([pin(7, 1), null]);
        }))
        .unwrap_err();
        assert!(length.contains("not aligned"), "{length}");
        let player = decode(wire(vec![TargetRef::Player(PlayerId(0))], &|v| {
            v["target_pins"] = serde_json::json!([pin(7, 1)]);
        }))
        .unwrap_err();
        assert!(player.contains("player"), "{player}");
        let both = decode(wire(object(), &|v| {
            v["target_pins"] = serde_json::json!([pin(7, 1)]);
            v["selected_target_incarnations"] = serde_json::json!([pin(7, 1)]);
        }))
        .unwrap_err();
        assert!(both.contains("legacy"), "{both}");
        let nested = decode(wire(object(), &|v| {
            let mut sub = serde_json::to_value(node(object())).unwrap();
            sub["target_pins"] = serde_json::json!([pin(9, 1)]);
            v["sub_ability"] = sub;
        }))
        .unwrap_err();
        assert!(nested.contains("different object"), "{nested}");
        // A reader on a hand-built misaligned node degrades to "no pin".
        let mut drifted = node(object());
        drifted.target_pins = vec![Some(pin(8, 1))];
        assert_eq!(drifted.target_pin_at(0), None);
        assert_eq!(
            validate_target_pin_alignment(&drifted),
            Err(TargetPinAlignmentError::IdentityMismatch)
        );
    }

    /// CR 601.2c: `set_unpinned_targets` keeps no recorded slot, and leaves a
    /// node without a record without one.
    #[test]
    fn unpinned_targets_keep_no_recorded_slot() {
        let mut recorded = node(vec![]);
        recorded.push_chosen_target(TargetRef::Object(ObjectId(7)));
        recorded.set_unpinned_targets(vec![
            TargetRef::Object(ObjectId(8)),
            TargetRef::Player(PlayerId(1)),
        ]);
        assert_eq!(
            recorded.chosen_target_slots,
            ChosenTargetSlots::Recorded(Vec::new())
        );
        let mut unrecorded = node(vec![TargetRef::Object(ObjectId(7))]);
        unrecorded.set_unpinned_targets(vec![TargetRef::Object(ObjectId(8))]);
        assert_eq!(
            unrecorded.chosen_target_slots,
            ChosenTargetSlots::Unrecorded
        );
    }

    /// CR 601.2c: `mirror_targets_from` keeps no recorded slot of the
    /// receiver, and leaves a receiver without a record without one.
    #[test]
    fn mirrored_targets_keep_no_recorded_slot() {
        let source = node(vec![TargetRef::Object(ObjectId(8))]);
        let mut recorded = node(vec![]);
        recorded.push_chosen_target(TargetRef::Player(PlayerId(1)));
        recorded.mirror_targets_from(&source);
        assert_eq!(recorded.targets, source.targets);
        assert_eq!(
            recorded.chosen_target_slots,
            ChosenTargetSlots::Recorded(Vec::new())
        );
        let mut unrecorded = node(vec![TargetRef::Player(PlayerId(1))]);
        unrecorded.mirror_targets_from(&source);
        assert_eq!(
            unrecorded.chosen_target_slots,
            ChosenTargetSlots::Unrecorded
        );
    }

    /// CR 608.2b: the storage projection keeps `Legal`, `IllegalRetained` and
    /// `PassThrough` occurrences with their own pins, removes `Dropped` ones,
    /// and `declared_to_stored` maps each declared position to its projected
    /// index.
    #[test]
    fn retain_moves_pins_with_their_occurrences() {
        let a = ObjectId(7);
        let mut ability = node(vec![
            TargetRef::Object(a),
            TargetRef::Object(a),
            TargetRef::Object(ObjectId(8)),
            TargetRef::Object(ObjectId(9)),
        ]);
        ability.replace_target_occurrences(vec![
            (TargetRef::Object(a), Some(pin(7, 1))),
            (TargetRef::Object(a), Some(pin(7, 2))),
            (TargetRef::Object(ObjectId(8)), Some(pin(8, 1))),
            (TargetRef::Object(ObjectId(9)), None),
        ]);
        let verdicts = [
            OccurrenceVerdict::Dropped,
            OccurrenceVerdict::Legal,
            OccurrenceVerdict::IllegalRetained,
            OccurrenceVerdict::PassThrough,
        ];
        ability.retain_target_occurrences(&verdicts);
        assert_eq!(
            ability.target_occurrences(),
            vec![
                (TargetRef::Object(a), Some(pin(7, 2))),
                (TargetRef::Object(ObjectId(8)), Some(pin(8, 1))),
                (TargetRef::Object(ObjectId(9)), None),
            ],
            "the surviving A keeps ITS pin, not the dropped occurrence's"
        );
        assert_eq!(
            declared_to_stored(&verdicts),
            vec![
                None,
                Some(StoredIndex(0)),
                Some(StoredIndex(1)),
                Some(StoredIndex(2))
            ]
        );
    }
}
