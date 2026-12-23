//! CR 702.122a: Prepared tap-payment authority for Crew / Saddle / Station.
//!
//! Phase 1 owns this API; Phase 2A wires the tap/payment events onto it. It is the
//! "single authority for ability costs" rule applied to tap payment: the payer set
//! is validated and each payer's power contribution is captured atomically against
//! the immutable **pre-mutation** `GameState`, so threshold validation and commit
//! never re-read live power, toughness, or statics after preparation.

use crate::game::engine::{EngineError, PriorityAnnouncementFacadeAccess, PriorityPrincipal};
use crate::game::game_object::ObjectIncarnationRefExt;
use crate::game::static_abilities::object_crew_power_contribution;
use crate::types::card_type::CoreType;
use crate::types::game_state::GameState;
use crate::types::identifiers::{ObjectId, ObjectIncarnationRef};
use crate::types::keywords::Keyword;
use crate::types::statics::CrewAction;
use serde::{Deserialize, Serialize};

/// CR 702.122b + CR 702.122c + CR 400.7: one recorded crew payment — `crewer`
/// was tapped to pay `vehicle`'s crew cost, so `crewer` crewed `vehicle` and
/// `vehicle` was crewed by `crewer`. Each end is pinned to its exact
/// incarnation, so an object that left and returned is not mistaken for the one
/// that crewed or was crewed. Stored in `GameState::crew_history_this_turn`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct CrewHistoryPair {
    pub vehicle: ObjectIncarnationRef,
    pub crewer: ObjectIncarnationRef,
}

/// An engine-authored Crew announcement for the Priority preflight. The vehicle
/// identity remains provider-owned until the Priority facade rebuilds the
/// reducer primer.
pub(in crate::game) struct PriorityCrewAnnouncement {
    vehicle_id: ObjectId,
}

impl PriorityCrewAnnouncement {
    fn new(vehicle_id: ObjectId) -> Self {
        Self { vehicle_id }
    }

    pub(in crate::game) fn vehicle_id(
        &self,
        _access: &PriorityAnnouncementFacadeAccess,
    ) -> ObjectId {
        self.vehicle_id
    }
}

/// An engine-authored Station announcement for the Priority preflight.
pub(in crate::game) struct PriorityStationAnnouncement {
    spacecraft_id: ObjectId,
}

impl PriorityStationAnnouncement {
    fn new(spacecraft_id: ObjectId) -> Self {
        Self { spacecraft_id }
    }

    pub(in crate::game) fn spacecraft_id(
        &self,
        _access: &PriorityAnnouncementFacadeAccess,
    ) -> ObjectId {
        self.spacecraft_id
    }
}

/// An engine-authored Saddle announcement for the Priority preflight.
pub(in crate::game) struct PrioritySaddleAnnouncement {
    mount_id: ObjectId,
}

impl PrioritySaddleAnnouncement {
    fn new(mount_id: ObjectId) -> Self {
        Self { mount_id }
    }

    pub(in crate::game) fn mount_id(&self, _access: &PriorityAnnouncementFacadeAccess) -> ObjectId {
        self.mount_id
    }
}

/// The provider's complete, family-partitioned tap-payment announcements.
pub(in crate::game) struct PriorityTapPaymentAnnouncements {
    crew: Vec<PriorityCrewAnnouncement>,
    station: Vec<PriorityStationAnnouncement>,
    saddle: Vec<PrioritySaddleAnnouncement>,
}

impl PriorityTapPaymentAnnouncements {
    pub(in crate::game) fn into_partitioned(
        self,
    ) -> (
        Vec<PriorityCrewAnnouncement>,
        Vec<PriorityStationAnnouncement>,
        Vec<PrioritySaddleAnnouncement>,
    ) {
        (self.crew, self.station, self.saddle)
    }
}

/// Enumerates the tap-payment families that have a possible non-source payer.
/// The normal reducers remain authoritative for chosen payer legality and for
/// payment, including all threshold validation. `split_second_active` is this
/// window's `keywords::stack_has_split_second`.
pub(in crate::game) fn priority_tap_payment_announcements(
    state: &GameState,
    principal: &PriorityPrincipal,
    split_second_active: bool,
) -> PriorityTapPaymentAnnouncements {
    let controller = principal.semantic_holder();
    let can_tap_creature = |object_id: ObjectId| {
        state.objects.get(&object_id).is_some_and(|object| {
            object.controller == controller
                && !object.tapped
                && object.card_types.core_types.contains(&CoreType::Creature)
                && !super::restrictions::object_cant_tap(state, object_id)
        })
    };
    let sorcery_speed = super::restrictions::is_sorcery_speed_window(state, controller);
    let mut crew = Vec::new();
    let mut station = Vec::new();
    let mut saddle = Vec::new();

    for &object_id in &state.battlefield {
        let Some(object) = state.objects.get(&object_id) else {
            continue;
        };
        if object.controller != controller {
            continue;
        }
        let has_other_tappable = state
            .battlefield
            .iter()
            .copied()
            .any(|candidate_id| candidate_id != object_id && can_tap_creature(candidate_id));
        if !has_other_tappable {
            continue;
        }
        // CR 602.5 + CR 702.61a + CR 702.122a + CR 702.171a + CR 702.184a: Crew,
        // Saddle, and Station are non-mana activated abilities; omit announcements
        // when split second or a `CantActivateDuring` static prohibits activating
        // abilities of this permanent so `preflight_priority_window` never hits
        // `ReducerRejected`.
        if super::casting::non_mana_keyword_activation_block_reason(
            state,
            controller,
            object_id,
            split_second_active,
        )
        .is_some()
        {
            continue;
        }
        if object
            .keywords
            .iter()
            .any(|keyword| matches!(keyword, Keyword::Crew { .. }))
        {
            crew.push(PriorityCrewAnnouncement::new(object_id));
        }
        if sorcery_speed
            && object
                .keywords
                .iter()
                .any(|keyword| matches!(keyword, Keyword::Station))
        {
            station.push(PriorityStationAnnouncement::new(object_id));
        }
        if sorcery_speed
            && object
                .keywords
                .iter()
                .any(|keyword| matches!(keyword, Keyword::Saddle(_)))
        {
            saddle.push(PrioritySaddleAnnouncement::new(object_id));
        }
    }

    PriorityTapPaymentAnnouncements {
        crew,
        station,
        saddle,
    }
}

/// CR 702.122a: a prepared, pre-validated Crew/Saddle/Station tap payment. Holds
/// the payer set keyed by `ObjectIncarnationRef` so a payer that changes zones
/// between preparation and commit cannot be confused with a new object at the same
/// storage id (CR 400.7).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedTapPayment {
    /// The permanent being crewed/saddled/stationed, at its current incarnation.
    pub vehicle: ObjectIncarnationRef,
    /// Which action is being paid for (Crew / Saddle / Station).
    pub action: CrewAction,
    /// Minimum total power required (Crew N / Saddle N / Station N).
    pub required_power: i32,
    /// The prepared payers (creatures to tap), each keyed by its incarnation.
    pub payers: Vec<ObjectIncarnationRef>,
}

impl PreparedTapPayment {
    /// Validate that the vehicle and every payer creature exist and resolve each to
    /// its current `ObjectIncarnationRef`. Performs **no** mutation (no tap, no
    /// events) — payment side effects are Phase 2A's responsibility.
    pub fn prepare(
        state: &GameState,
        vehicle_id: ObjectId,
        action: CrewAction,
        required_power: i32,
        payer_ids: &[ObjectId],
    ) -> Result<Self, EngineError> {
        let vehicle = state
            .objects
            .get(&vehicle_id)
            .map(ObjectIncarnationRef::from_object)
            .ok_or_else(|| EngineError::InvalidAction("Crew vehicle not found".to_string()))?;
        let mut payers = Vec::with_capacity(payer_ids.len());
        for &pid in payer_ids {
            let payer = state
                .objects
                .get(&pid)
                .map(ObjectIncarnationRef::from_object)
                .ok_or_else(|| EngineError::InvalidAction("Crew payer not found".to_string()))?;
            payers.push(payer);
        }
        Ok(Self {
            vehicle,
            action,
            required_power,
            payers,
        })
    }

    /// CR 608.2h: capture each payer's crew power contribution against the immutable
    /// **pre-mutation** `GameState`. Delegates entirely to
    /// `object_crew_power_contribution` — toughness substitution, accumulated power
    /// deltas, granted contribution statics, Crew-vs-Saddle action filtering, and
    /// active static/layer gates all live there; Phase 1 re-implements none of them.
    /// Each captured value is keyed by `ObjectIncarnationRef`.
    pub fn prepare_contribution_snapshot(&self, state: &GameState) -> PreparedContributionSnapshot {
        let contributions = self
            .payers
            .iter()
            .map(|&payer| {
                (
                    payer,
                    object_crew_power_contribution(state, payer.object_id, self.action),
                )
            })
            .collect();
        PreparedContributionSnapshot {
            contributions,
            required_power: self.required_power,
        }
    }
}

/// CR 702.122a: the captured per-payer contribution snapshot. Every threshold query
/// reads **only** these stored values — never `state.objects`, live power,
/// toughness, or statics.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedContributionSnapshot {
    contributions: Vec<(ObjectIncarnationRef, i32)>,
    required_power: i32,
}

impl PreparedContributionSnapshot {
    /// Total captured power across all payers (pre-mutation values).
    pub fn total_contribution(&self) -> i32 {
        crate::game::arithmetic::sum_saturating_i32(self.contributions.iter().map(|(_, p)| *p))
    }

    /// CR 702.122a: whether the captured total meets the required power. Reads only
    /// stored values.
    pub fn meets_threshold(&self) -> bool {
        self.total_contribution() >= self.required_power
    }

    /// Consume the snapshot, yielding the prepared payer set. Infallible: no
    /// rediscovery, no revalidation, no live-state read.
    pub fn commit(self) -> Vec<ObjectIncarnationRef> {
        self.contributions
            .into_iter()
            .map(|(payer, _)| payer)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::scenario::GameScenario;
    use crate::types::player::PlayerId;

    const P0: PlayerId = PlayerId(0);

    // T-prepare: the contribution snapshot is captured against the pre-mutation
    // state; a later live-state change must NOT alter the stored value, and commit
    // re-reads nothing. Reverting `prepare_contribution_snapshot` to read live
    // power at threshold/commit time would flip the post-mutation assertion.
    #[test]
    fn contribution_snapshot_reads_pre_mutation_and_commit_reads_nothing() {
        let mut scenario = GameScenario::new();
        let vehicle = scenario.add_vanilla(P0, 0, 4);
        let payer = scenario.add_vanilla(P0, 3, 3);
        let mut runner = scenario.build();

        let prepared =
            PreparedTapPayment::prepare(runner.state(), vehicle, CrewAction::Crew, 2, &[payer])
                .expect("vehicle and payer exist");
        let snapshot = prepared.prepare_contribution_snapshot(runner.state());
        assert_eq!(
            snapshot.total_contribution(),
            3,
            "captures pre-mutation power"
        );
        assert!(snapshot.meets_threshold(), "3 power meets Crew 2");

        // Mutate live power AFTER the snapshot. A snapshot that (incorrectly)
        // re-read live state would now report 8; the stored value must stay 3.
        runner
            .state_mut()
            .objects
            .get_mut(&payer)
            .unwrap()
            .set_power(Some(8));
        assert_eq!(
            snapshot.total_contribution(),
            3,
            "snapshot is immutable to post-preparation live-state changes"
        );

        let committed = snapshot.commit();
        assert_eq!(committed.len(), 1);
        assert_eq!(committed[0].object_id, payer);
    }

    // Sibling: a missing payer fails preparation before any capture.
    #[test]
    fn prepare_rejects_unknown_payer() {
        let mut scenario = GameScenario::new();
        let vehicle = scenario.add_vanilla(P0, 0, 4);
        let runner = scenario.build();
        let missing = crate::types::identifiers::ObjectId(999_999);
        assert!(PreparedTapPayment::prepare(
            runner.state(),
            vehicle,
            CrewAction::Crew,
            1,
            &[missing]
        )
        .is_err());
    }
}
