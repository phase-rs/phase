//! Mana source analysis for auto-pay and AI candidate generation.
//!
//! `ManaSourceOption` describes a single activatable mana path, annotated
//! with a single typed `ManaSourcePenalty` that captures the full penalty
//! axis (damage on resolution, pay-life on activation, sacrifice) plus its
//! amount where known. Every consumer (auto-tap sort, penalty-free
//! shard reservation, `UntapLandForMana` undoability) reads the penalty
//! via the enum's methods — no consumer re-inspects the underlying
//! `AbilityDefinition`, eliminating the drift class where independent bool
//! flags could diverge between construction and consumption.
//!
//! CR 605.3a defines mana abilities; CR 605.3b establishes their atomic
//! inline resolution — which is why any irreversible sub-effect (damage,
//! life loss, sacrifice) disqualifies a source from UI-level undo.

use crate::game::game_object::{GameObject, ObjectIncarnationRefExt};
use crate::game::object_reads::Reader;
use crate::types::ability::{
    cost_has_component, is_variable_remove_counter_cost_count, CounterCostSelection,
    ManaSpendRestriction,
};
use crate::types::ability::{
    AbilityCost, AbilityDefinition, AbilityKind, ActivationRestriction, ControllerRef,
    CostPaidObjectSnapshot, Effect, ManaProduction, PlayerFilter, QuantityExpr, ResolvedAbility,
    SacrificeCost, TapStateChange, TargetFilter, TriggerDefinition, TriggerDefinitionRef,
    TypedFilter,
};
use crate::types::actions::GameAction;
use crate::types::card_type::CoreType;
use crate::types::card_type::Supertype;
use crate::types::counter::CounterMatch;
use crate::types::events::{BoundActivationCost, GameEvent, ManaTapState};
use crate::types::game_state::{
    CastPaymentMode, GameState, ManaAbilityResume, ProductionOverride, TapsForManaOccurrence,
    WaitingFor,
};
use crate::types::identifiers::ObjectId;
use crate::types::keywords::Keyword;
use crate::types::mana::{
    ManaColor, ManaCost, ManaCostShard, ManaPip, ManaRestriction, ManaSourceOutput,
    ManaSourceQuantity, ManaSourceSelection, ManaType, PaymentContext, TapsForManaSelection,
};
use crate::types::player::PlayerId;
use crate::types::zones::Zone;
use crate::types::TriggerMode;

use super::could_produce;
use super::engine::{EngineError, PriorityAnnouncementFacadeAccess, PriorityPrincipal};
use super::mana_abilities;
use super::mana_abilities::{ManaActivationPurpose, ManaPayabilityMode};
use super::mana_payment;
use super::restrictions;
use super::triggers::trigger_source_context_for_latch;
use super::turn_control;

pub use crate::types::mana::ManaSourcePenalty;

/// The producer's potential colors, independently of a unit's chosen type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceColorCapability {
    OneOrFewer,
    TwoOrMore,
}

impl From<bool> for SourceColorCapability {
    fn from(could_produce_two_or_more_colors: bool) -> Self {
        match could_produce_two_or_more_colors {
            false => Self::OneOrFewer,
            true => Self::TwoOrMore,
        }
    }
}

/// One concrete mana unit a currently legal land-mana selection would produce.
///
/// This is a read-only projection, not a `ManaUnit`: no pool identity, source
/// bookkeeping, or spend grants exist until the activation resolves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveManaOutputUnit {
    pub mana_type: ManaType,
    /// CR 106.3 + CR 106.7: retain the actual producer's potential colors,
    /// independently of the color selected for this unit.
    pub source_color_capability: SourceColorCapability,
    /// CR 106.3 + CR 107.4h: the producing ability, including an Aura trigger,
    /// supplies the snow provenance of its own units.
    pub supertype: Option<crate::types::mana::ManaSupertype>,
    pub restrictions: Vec<ManaRestriction>,
}

/// The reducer-owned Priority entry point for a selected mana source.
///
/// This is intentionally a route rather than a legality result. The normal
/// reducer remains responsible for validating the frozen selection before it
/// activates the source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PriorityManaRoute {
    LandTap,
    // Uses ActivateManaSource, including land abilities that need an explicit choice.
    NonlandActivation,
}

/// An engine-authored land-mana announcement for the Priority preflight.
/// Its frozen selection can cross into the reducer facade only through the
/// engine-only conversion capability.
pub(in crate::game) struct PriorityLandManaAnnouncement {
    selection: ManaSourceSelection,
}

impl PriorityLandManaAnnouncement {
    fn new(selection: ManaSourceSelection) -> Self {
        Self { selection }
    }

    pub(in crate::game) fn selection(
        &self,
        _access: &PriorityAnnouncementFacadeAccess,
    ) -> &ManaSourceSelection {
        &self.selection
    }
}

/// An engine-authored explicit mana activation for the Priority preflight.
/// Its frozen selection can cross into the reducer facade only through the
/// engine-only conversion capability.
pub(in crate::game) struct PriorityNonlandManaAnnouncement {
    selection: ManaSourceSelection,
}

impl PriorityNonlandManaAnnouncement {
    fn new(selection: ManaSourceSelection) -> Self {
        Self { selection }
    }

    pub(in crate::game) fn selection(
        &self,
        _access: &PriorityAnnouncementFacadeAccess,
    ) -> &ManaSourceSelection {
        &self.selection
    }
}

/// The provider's complete, family-partitioned mana announcements. The
/// partition is intentionally opaque: only the Priority facade can consume it
/// through its internal access capability.
pub(in crate::game) struct PriorityManaAnnouncements {
    land_taps: Vec<PriorityLandManaAnnouncement>,
    nonland_activations: Vec<PriorityNonlandManaAnnouncement>,
}

/// An engine-authored undo announcement for a land tapped for mana in the
/// current Priority window. The tracked object identity stays provider-owned
/// until the Priority facade reconstructs the reducer primer.
pub(in crate::game) struct PriorityUntapLandAnnouncement {
    object_id: ObjectId,
}

impl PriorityUntapLandAnnouncement {
    fn new(object_id: ObjectId) -> Self {
        Self { object_id }
    }

    pub(in crate::game) fn object_id(
        &self,
        _access: &PriorityAnnouncementFacadeAccess,
    ) -> ObjectId {
        self.object_id
    }
}

impl PriorityManaAnnouncements {
    pub(in crate::game) fn into_partitioned(
        self,
    ) -> (
        Vec<PriorityLandManaAnnouncement>,
        Vec<PriorityNonlandManaAnnouncement>,
    ) {
        (self.land_taps, self.nonland_activations)
    }
}

/// Classifies a selection using the source's current characteristics and
/// the selected ability, matching the reducer's mana-action partition.
pub(crate) fn priority_mana_route(
    state: &GameState,
    selection: &ManaSourceSelection,
) -> Option<PriorityManaRoute> {
    let object = state.objects.get(&selection.source.object_id)?;
    // CR 205.1b + CR 305.7 + CR 305.6: An additive type change can retain
    // the permanent's types and printed abilities while granting the intrinsic
    // mana ability of a gained basic land type. Recipient choices and deferred
    // colors require explicit activation. Land taps validate concrete rows.
    let chooses_recipient = selection
        .ability_index
        .and_then(|index| object.abilities.get(index))
        .and_then(crate::types::ability::chosen_player_mana_production)
        .is_some();
    if object.card_types.core_types.contains(&CoreType::Land)
        && !chooses_recipient
        && matches!(selection.output, ManaSourceOutput::Concrete(_))
    {
        Some(PriorityManaRoute::LandTap)
    } else {
        Some(PriorityManaRoute::NonlandActivation)
    }
}

/// Enumerates the mana provider's complete finite Priority announcements for
/// the authenticated Priority holder. The normal reducer remains responsible
/// for validating the frozen selection when the announcement is replayed.
pub(in crate::game) fn priority_mana_announcements(
    state: &GameState,
    principal: &PriorityPrincipal,
) -> PriorityManaAnnouncements {
    let mut land_taps = Vec::new();
    let mut nonland_activations = Vec::new();
    let holder = principal.semantic_holder();
    for selection in mana_source_selections(state, holder, ManaActivationPurpose::Explicit) {
        match priority_mana_route(state, &selection) {
            Some(PriorityManaRoute::LandTap) => {
                land_taps.push(PriorityLandManaAnnouncement::new(selection));
            }
            Some(PriorityManaRoute::NonlandActivation) => {
                nonland_activations.push(PriorityNonlandManaAnnouncement::new(selection));
            }
            None => {}
        }
    }
    PriorityManaAnnouncements {
        land_taps,
        nonland_activations,
    }
}

/// Enumerates the current holder's existing mana-undo eligibility. The normal
/// reducer remains authoritative for tracked membership and current object
/// validity when the announcement is replayed on a clone.
pub(in crate::game) fn priority_untap_land_announcements(
    state: &GameState,
    principal: &PriorityPrincipal,
) -> Vec<PriorityUntapLandAnnouncement> {
    state
        .lands_tapped_for_mana
        .get(&principal.semantic_holder())
        .into_iter()
        .flatten()
        .copied()
        .map(PriorityUntapLandAnnouncement::new)
        .collect()
}

impl ManaSourcePenalty {
    /// High-order auto-tap bucket. **Lower = preferred.** The sort caller
    /// composes this with `card_tier` (land vs creature-animated vs dork vs
    /// deprioritized) and `priority_amount()` to form the final key.
    ///
    /// Bucket layout:
    ///   0 → None, HasIrreversibleContinuation, DealsDamageOnResolution,
    ///       PaysLifeOnActivation (all live in the card-type-dominated
    ///        ordering — a painland producing colored mana should still
    ///        outrank a combat-relevant mana dork of the same color)
    ///   1 → Sacrifices (always last — source will not come back)
    ///
    /// This preserves the historical behavior where painlands (tier 0 +
    /// `harms_controller=true`) sorted before mana dorks (tier 1 +
    /// `harms_controller=false`): `card_tier` dominates, penalty is a
    /// *within-card-tier* tiebreak via `priority_amount()`.
    pub fn tier_byte(self) -> u8 {
        match self {
            Self::None
            | Self::HasIrreversibleContinuation
            | Self::DealsDamageOnResolution { .. }
            | Self::PaysLifeOnActivation { .. } => 0,
            Self::Sacrifices => 1,
        }
    }

    /// Within-bucket tiebreak. **Lower = preferred.** Packs a sub-tier into
    /// the high 16 bits and the fixed amount into the low 16 bits:
    ///
    ///   sub_tier 0 → None (no penalty at all)
    ///   sub_tier 1 → HasIrreversibleContinuation (unknown side effect)
    ///   sub_tier 2 → DealsDamageOnResolution (sort by amount)
    ///   sub_tier 3 → PaysLifeOnActivation    (sort by amount)
    ///
    /// `Some(n)` → `n`, `None` → `u16::MAX` (conservative "unknown = worst"
    /// tiebreak). Sacrifices returns 0 because `tier_byte()` already sorts
    /// it last — no within-bucket distinction is needed.
    pub fn priority_amount(self) -> u32 {
        const SUB_NONE: u32 = 0 << 16;
        const SUB_IRREVERSIBLE: u32 = 1 << 16;
        const SUB_DAMAGE: u32 = 2 << 16;
        const SUB_PAY_LIFE: u32 = 3 << 16;

        fn amt(a: Option<u16>) -> u32 {
            a.unwrap_or(u16::MAX) as u32
        }

        match self {
            Self::None => SUB_NONE,
            Self::HasIrreversibleContinuation => SUB_IRREVERSIBLE,
            Self::DealsDamageOnResolution { fixed_amount } => SUB_DAMAGE | amt(fixed_amount),
            Self::PaysLifeOnActivation { fixed_amount } => SUB_PAY_LIFE | amt(fixed_amount),
            Self::Sacrifices => 0,
        }
    }

    /// CR 120.3: Damage dealt to a player by a source without infect causes
    /// that player to lose that much life — so damage-to-controller and
    /// pay-life are equivalent 1:1 life debits for AI scoring purposes.
    /// Sacrifice is not a life cost (scored elsewhere in AI); `None`
    /// amounts return 0 rather than guessing — AI policies that care about
    /// variable cost must score it themselves with game context.
    pub fn expected_life_cost(self) -> u32 {
        match self {
            Self::None | Self::HasIrreversibleContinuation | Self::Sacrifices => 0,
            Self::DealsDamageOnResolution { fixed_amount }
            | Self::PaysLifeOnActivation { fixed_amount } => fixed_amount.unwrap_or(0) as u32,
        }
    }

    /// CR 605.3b: An activation is undoable only when nothing irreversible
    /// happens — no damage, no life pay, no sacrifice, no unclassified
    /// non-mana sub-effect. The classification precedence in
    /// `mana_ability_penalty` guarantees that `None` is reached *only* when
    /// the resolution chain is pure `Effect::Mana`; every other chain shape
    /// routes to `HasIrreversibleContinuation` or a more specific harm
    /// variant. So this collapses cleanly into a single arm.
    /// A cost component other than {T} (mana, energy, tapping another
    /// permanent, counters, …) is a separate axis, refused by
    /// `record_undoable_mana_tap` (CR 602.1a, CR 107.5).
    pub fn is_undoable(self) -> bool {
        matches!(self, Self::None)
    }

    /// True when the source imposes no irreversible cost on activation.
    pub fn is_free(self) -> bool {
        matches!(self, Self::None)
    }

    /// CR 605.3a: a player may activate a mana ability whenever they have
    /// priority, so a priority window offering one is only auto-passable when
    /// the activation is pure, reversible mana production. A `Sacrifices`
    /// activation is different: the sacrificed permanent leaving the
    /// battlefield is a goal a player may independently want (CR 603.6
    /// leaves-the-battlefield triggers, recursion engines, graveyard-matters,
    /// sac-fodder), so it is a meaningful priority decision. Life/damage/
    /// depletion penalties are pure costs no rational player pays with nothing
    /// to spend the mana on (mana empties at end of step per CR 500.5), so they
    /// stay auto-passable.
    pub fn is_meaningful_priority_activation(self) -> bool {
        matches!(self, Self::Sacrifices)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManaSourceOption {
    pub object_id: ObjectId,
    pub ability_index: Option<usize>,
    /// Indexing/representative color for this row.
    /// For normal sources this is the exact mana type produced.
    /// For multi-mana rows (`atomic_combination.is_some()`),
    /// this mirrors the first color of the combination and is used only for
    /// shard-matching lookup; the full mana production is driven by
    /// `atomic_combination`.
    pub mana_type: ManaType,
    /// True when the source object could produce two or more colors of mana.
    /// Used for `{Z}` cost payment.
    pub source_could_produce_two_or_more_colors: bool,
    /// Engine penalty classification for this activation. Used for auto-tap
    /// prioritization, penalty-free shard reservation, AI life-cost scoring,
    /// and `UntapLandForMana` undoability. `scan_mana_abilities` computes it
    /// with `object_mana_ability_penalty`.
    pub penalty: ManaSourcePenalty,
    /// CR 605.3b + CR 106.1a/b: Complete pre-chosen multi-mana sequence for a
    /// single activation. When `Some`, one activation of this ability produces
    /// **every** mana type listed here atomically — the shard assigner must treat
    /// all combos sharing the same `(object_id, ability_index)` as alternatives
    /// (pick at most one).
    ///
    /// For aura-bonus options (Wild Growth, Fertile Ground), the land's own types
    /// come first followed by the aura's bonus types. `taps_for_mana_overrides`
    /// holds the per-aura color choice for the resolver so the land's own ability
    /// is not incorrectly asked to over-produce.
    pub atomic_combination: Option<Vec<ManaType>>,
    /// CR 106.6: Resolved spend restrictions attached to the mana this option
    /// produces. Auto-tap filters with the same `PaymentContext` used by the
    /// eventual pool spend, so it does not tap a source whose mana would be
    /// rejected after production.
    pub restrictions: Vec<ManaRestriction>,
    /// Per-aura color overrides for inline `TapsForMana` trigger resolution.
    /// Each entry maps an exact live trigger definition to the `ProductionOverride` the
    /// auto-tap resolver should use when that aura's triggered mana ability fires.
    /// Empty for options that carry no aura bonus.
    pub taps_for_mana_overrides: Vec<(TriggerDefinitionRef, ProductionOverride)>,
}

impl ManaSourceOption {
    pub(super) fn selected_taps_for_mana(&self) -> Vec<TapsForManaSelection> {
        self.taps_for_mana_overrides
            .iter()
            .map(
                |(definition_ref, production_override)| TapsForManaSelection {
                    source: definition_ref.source,
                    occurrence: definition_ref.occurrence.clone(),
                    production_override: production_override.clone(),
                },
            )
            .collect()
    }

    /// CR 608.2d: this row's selections keyed by the occurrence they belong
    /// to, the tap of this row's own source.
    pub(super) fn taps_for_mana_occurrence_selections(
        &self,
    ) -> impl Iterator<Item = (TapsForManaOccurrence, ProductionOverride)> + '_ {
        self.taps_for_mana_overrides
            .iter()
            .map(|(definition, selection)| {
                (
                    TapsForManaOccurrence {
                        definition: definition.clone(),
                        tapped_source: self.object_id,
                    },
                    selection.clone(),
                )
            })
    }

    pub fn semantic_selection(&self, state: &GameState) -> Option<ManaSourceSelection> {
        let source = state.objects.get(&self.object_id)?;
        Some(ManaSourceSelection {
            source: crate::types::identifiers::ObjectIncarnationRef::from_object(source),
            ability_index: self.ability_index,
            mana_type: self.mana_type,
            output: ManaSourceOutput::Concrete(self.mana_type),
            atomic_combination: self.atomic_combination.clone(),
            restrictions: self.restrictions.clone(),
            penalty: self.penalty,
            taps_for_mana: self.selected_taps_for_mana(),
        })
    }
}

pub(crate) fn has_tap_component(cost: &Option<AbilityCost>) -> bool {
    cost_has_component(cost, |c| matches!(c, AbilityCost::Tap))
}

/// Complete primitive actions for mana sources the player can currently activate.
/// Shared by human interaction authority and AI enumeration so legality cannot drift.
pub fn activatable_mana_actions_for_player(state: &GameState, player: PlayerId) -> Vec<GameAction> {
    mana_actions_for_player(state, player, ManaActivationPurpose::Planning)
}

/// [`activatable_mana_actions_for_player`] for `purpose`: the player's own
/// offers are `Explicit`, automatic and AI enumeration `Planning`.
pub fn mana_actions_for_player(
    state: &GameState,
    player: PlayerId,
    purpose: ManaActivationPurpose,
) -> Vec<GameAction> {
    mana_actions_where(state, player, purpose, |_| true)
}

pub(crate) fn mana_actions_where(
    state: &GameState,
    player: PlayerId,
    purpose: ManaActivationPurpose,
    admits: impl Fn(&GameObject) -> bool,
) -> Vec<GameAction> {
    let aura_sources = taps_for_mana_trigger_sources(state);
    let mana_activation_gates = mana_abilities::ManaActivationGates::compute_for(state, purpose);
    let mut sources: Vec<ObjectId> = state.battlefield.iter().copied().collect();
    // CR 605.3a + CR 608.2g + CR 113.6m: an optional "you may pay {cost}" offer
    // counts mana abilities in every zone they work from (Elvish Spirit Guide's in
    // hand, `casting::has_manual_mana_ability_for_effect_payment`), so it lists them.
    let pays_optional_effect = super::engine_payment_choices::optional_effect_pays_mana(state);
    if pays_optional_effect || super::casting::reserved_suspend_card(state, player).is_some() {
        sources.extend(state.players[player.0 as usize].hand.iter().copied());
    }
    if pays_optional_effect {
        sources.extend(state.graveyard_of(player).iter().copied());
        sources.extend(state.exile.iter().copied());
        sources.extend(state.command_zone.iter().copied());
    }
    let mut actions = Vec::new();
    for object_id in sources {
        let Some(object) = state.objects.get(&object_id) else {
            continue;
        };
        if object.controller_or_owner() != player || !admits(object) {
            continue;
        }
        #[cfg(feature = "test-support")]
        super::perf_counters::record_mana_action_source_scan();

        let mut handled_indices = std::collections::HashSet::new();
        if object.zone == Zone::Battlefield
            && object.card_types.core_types.contains(&CoreType::Land)
        {
            let options = activatable_land_mana_options_indexed_gated(
                state,
                object_id,
                player,
                &aura_sources,
                &mana_activation_gates,
            );
            for option in options {
                if let Some(ability_index) = option.ability_index {
                    handled_indices.insert(ability_index);
                }
                if let Some(selection) = option.semantic_selection(state) {
                    actions.push(GameAction::TapLandForMana {
                        selection,
                        payment_mode: CastPaymentMode::Auto,
                    });
                }
            }
        }

        for (ability_index, ability) in object.abilities.iter().enumerate() {
            if handled_indices.contains(&ability_index)
                || ability.kind != AbilityKind::Activated
                || !mana_abilities::is_mana_ability(ability)
            {
                continue;
            }
            if has_tap_component(&ability.cost)
                && (object.tapped || restrictions::summoning_sick_for_tap_ability(state, object))
            {
                continue;
            }
            if activation_condition_satisfied(state, player, object_id, ability_index, ability)
                && mana_abilities::can_activate_mana_ability_now_gated(
                    state,
                    player,
                    object_id,
                    ability_index,
                    ability,
                    &mana_activation_gates,
                )
            {
                // Interactive costs (for example, "Sacrifice an artifact")
                // deliberately remain the ordinary activation action during a
                // normal ManaPayment window. Its established cost resolver is
                // the authority for the subsequent PayCost choice.
                actions.push(GameAction::ActivateAbility {
                    source_id: object_id,
                    ability_index,
                    payment_mode: crate::types::game_state::CastPaymentMode::Auto,
                });
            }
        }
    }
    actions
}

/// CR 605.3a + CR 701.26b + CR 122.1d: whether untapping `source` gives `player`
/// its mana a second time, a priority hint read from `source` alone (it takes
/// no game state): whether it is a phased-in permanent, its controller, tap
/// state, counters and effective abilities, with no other object,
/// static or cost leg consulted and nothing activated, paid or copied. `source`
/// must be untapped with no stun counter (an untap would remove the counter
/// instead), and have, among its effective abilities, a {T} mana ability whose
/// cost doesn't move it off the battlefield (Treasure, Lotus Petal, Mirrored
/// Lotus). Effective means after layers: a basic land type's intrinsic "{T}:
/// Add" is there (CR 305.6), and an ability a layer-6 effect removed (Humble)
/// isn't (CR 613.1f). Whatever that leaves
/// unchecked (summoning sickness, an activation prohibition or restriction, a
/// cost leg such as Celestial Prism's {2} or Springleaf Drum's creature to tap)
/// counts toward holding, so the hold can stop once where a use turns out
/// impossible, and never passes one the source's own mana ability allows. The
/// live activation stays the authority on what can actually be activated.
pub(crate) fn untap_would_repeat_mana(
    source: &crate::game::game_object::GameObject,
    player: PlayerId,
) -> bool {
    // CR 702.26b: a phased-out permanent is treated as though it doesn't exist.
    if !source.is_phased_in_permanent()
        || source.controller != player
        || source.tapped
        || source
            .counters(Reader::Outside)
            .get(&crate::types::counter::CounterType::Stun)
            .is_some_and(|stun| *stun > 0)
    {
        return false;
    }
    source.abilities.iter().any(|ability| {
        ability.kind == AbilityKind::Activated
            && mana_abilities::is_mana_ability(ability)
            && has_tap_component(&ability.cost)
            && mana_abilities::is_renewable_mana_ability(ability)
            && !cost_has_component(&ability.cost, |component| {
                matches!(
                    component,
                    AbilityCost::Exile {
                        filter: Some(TargetFilter::SelfRef),
                        ..
                    }
                )
            })
    })
}

/// The `TapLandForMana` rows [`activatable_mana_actions_for_player`] emits for
/// one land, without sweeping the rest of the battlefield.
///
/// A land-tap action names its source, so validating one only needs that
/// source's rows. Re-running the board-wide sweep made every simulated land tap
/// pay the readiness simulation of every other costed mana source the player
/// controls (filter lands, Vivid lands), which dominated legality probing on
/// boards with several of them.
fn activatable_land_mana_actions_for_object(
    state: &GameState,
    player: PlayerId,
    object_id: ObjectId,
    aura_sources: &[ObjectId],
    mana_activation_gates: &mana_abilities::ManaActivationGates,
) -> Vec<GameAction> {
    let is_controlled_land = state.battlefield.contains(&object_id)
        && state.objects.get(&object_id).is_some_and(|object| {
            object.controller == player && object.card_types.core_types.contains(&CoreType::Land)
        });
    if !is_controlled_land {
        return Vec::new();
    }
    activatable_land_mana_options_indexed_gated(
        state,
        object_id,
        player,
        aura_sources,
        mana_activation_gates,
    )
    .into_iter()
    .filter_map(|option| option.semantic_selection(state))
    .map(|selection| GameAction::TapLandForMana {
        selection,
        payment_mode: CastPaymentMode::Auto,
    })
    .collect()
}

/// CR 605.3a: Complete semantic capabilities for mana activation, across lands
/// and nonlands. This is intentionally separate from `GameAction` generation:
/// callers can freeze these engine-authored candidates in an interaction and
/// later require an exact fresh match before activation.
pub fn activatable_mana_source_selections(
    state: &GameState,
    player: PlayerId,
) -> Vec<ManaSourceSelection> {
    mana_source_selections(state, player, ManaActivationPurpose::Planning)
}

/// [`activatable_mana_source_selections`] for `purpose`.
pub(crate) fn mana_source_selections(
    state: &GameState,
    player: PlayerId,
    purpose: ManaActivationPurpose,
) -> Vec<ManaSourceSelection> {
    mana_source_selections_where(state, player, purpose, |_| true)
}

/// [`mana_source_selections`] over only the permanents `admits` accepts, for a
/// caller that can rule a permanent out without enumerating its mana options.
/// Every row names its own source and rows of different sources never merge, so
/// the result is the full enumeration's rows for the admitted permanents, in
/// the same order.
pub(crate) fn mana_source_selections_where(
    state: &GameState,
    player: PlayerId,
    purpose: ManaActivationPurpose,
    admits: impl Fn(&crate::game::game_object::GameObject) -> bool,
) -> Vec<ManaSourceSelection> {
    let aura_sources = taps_for_mana_trigger_sources(state);
    let gates = mana_abilities::ManaActivationGates::compute_for(state, purpose);
    let planning_gates = mana_abilities::ManaActivationGates::compute(state);
    let mut selections = Vec::new();

    for &object_id in &state.battlefield {
        let Some(object) = state.objects.get(&object_id) else {
            continue;
        };
        if object.controller != player || !admits(object) {
            continue;
        }

        let options = current_mana_source_options(
            state,
            player,
            object_id,
            &aura_sources,
            &gates,
            &planning_gates,
        );
        for option in options {
            let Some(selection) = manual_selection_for_option(state, &option) else {
                continue;
            };
            if !selections.contains(&selection) {
                selections.push(selection);
            }
        }
    }
    selections.sort_by(|left, right| left.cmp_stable(right));
    selections
}

/// CR 605.3a: Return the source rows a frozen, explicit mana selection may
/// name. Auto-tap rows stay the base because they preserve land fallback and
/// tap-trigger metadata; then append every other currently legal activated
/// mana ability. Unlike the automatic planner, this includes interactive costs
/// such as "Sacrifice an artifact", because the selection is explicit and the
/// normal `PayCost` flow still resolves that cost after activation. The auto-tap rows of
/// nonlands are judged with `planning_gates`, whatever the purpose of `gates`.
fn current_mana_source_options(
    state: &GameState,
    player: PlayerId,
    object_id: ObjectId,
    aura_sources: &[ObjectId],
    gates: &mana_abilities::ManaActivationGates,
    planning_gates: &mana_abilities::ManaActivationGates,
) -> Vec<ManaSourceOption> {
    let Some(object) = state.objects.get(&object_id) else {
        return Vec::new();
    };
    if object.zone != Zone::Battlefield || object.controller != player {
        return Vec::new();
    }

    let mut options = if object.card_types.core_types.contains(&CoreType::Land) {
        activatable_land_mana_options_indexed_gated(state, object_id, player, aura_sources, gates)
    } else {
        auto_tap_mana_options_gated(state, object_id, player, Some(planning_gates))
    };

    for (ability_index, ability) in object.abilities.iter().enumerate() {
        if options
            .iter()
            .any(|option| option.ability_index == Some(ability_index))
            || ability.kind != AbilityKind::Activated
            || !mana_abilities::is_mana_ability(ability)
            || !mana_abilities::can_activate_mana_ability_now_gated(
                state,
                player,
                object_id,
                ability_index,
                ability,
                gates,
            )
            || !activation_condition_satisfied(state, player, object_id, ability_index, ability)
        {
            continue;
        }

        let penalty = object_mana_ability_penalty(state, object_id, ability);
        let source_could_produce_two_or_more_colors =
            source_could_produce_two_or_more_colors(state, object_id);
        let mut rows = emit_source_rows(
            state,
            player,
            object_id,
            ability_index,
            ability,
            ManaPayabilityMode::Current,
        );
        // CR 106.5 + CR 605.2: an undefined type produces no mana, but does
        // not prohibit a ready activation. This Current-only marker carries
        // the existing deferred capability and never enters automatic funding.
        if rows.is_empty() {
            if let Effect::Mana {
                produced,
                restrictions,
                ..
            } = &*ability.effect
            {
                if single_color_production_count(produced).is_some()
                    && mana_options_from_production(state, player, object_id, produced).is_empty()
                {
                    rows.push(SourceRow {
                        mana_type: ManaType::Colorless,
                        atomic_combination: None,
                        restrictions: super::effects::mana::resolve_restrictions(
                            restrictions,
                            state,
                            object_id,
                        ),
                    });
                }
            }
        }
        for row in rows {
            let option = ManaSourceOption {
                object_id,
                ability_index: Some(ability_index),
                mana_type: row.mana_type,
                source_could_produce_two_or_more_colors,
                penalty,
                atomic_combination: row.atomic_combination,
                restrictions: row.restrictions,
                taps_for_mana_overrides: Vec::new(),
            };
            if !options.contains(&option) {
                options.push(option);
            }
        }
    }

    options
}

fn manual_selection_for_option(
    state: &GameState,
    option: &ManaSourceOption,
) -> Option<ManaSourceSelection> {
    let mut selection = option.semantic_selection(state)?;
    let deferred_quantity = option.ability_index.and_then(|ability_index| {
        let produced = state
            .objects
            .get(&option.object_id)
            .and_then(|object| object.abilities.get(ability_index))
            .and_then(|ability| match &*ability.effect {
                Effect::Mana { produced, .. } => Some(produced),
                _ => None,
            })?;
        let count = match produced {
            ManaProduction::AnyOneColor { count, .. }
            | ManaProduction::AnyCombination { count, .. }
            | ManaProduction::AnyOneColorAmongPermanents { count, .. }
            | ManaProduction::AnyProduceableBy { count, .. }
            | ManaProduction::AnyCombinationOfObjectColors { count, .. }
            | ManaProduction::AnyInCommandersColorIdentity { count, .. } => Some(count),
            ManaProduction::ChoiceAmongExiledColors { .. } => {
                return Some(ManaSourceQuantity::Fixed(1));
            }
            ManaProduction::Fixed { .. }
            | ManaProduction::Colorless { .. }
            | ManaProduction::Mixed { .. }
            | ManaProduction::ChosenColor { .. }
            | ManaProduction::NotedType { .. }
            | ManaProduction::ChoiceAmongCombinations { .. }
            | ManaProduction::DistinctColorsAmongPermanents { .. }
            | ManaProduction::TriggerEventManaType => None,
        }?;
        Some(match count {
            QuantityExpr::Fixed { value } => ManaSourceQuantity::Fixed((*value).max(0) as u32),
            QuantityExpr::Ref { .. }
            | QuantityExpr::DivideRounded { .. }
            | QuantityExpr::Offset { .. }
            | QuantityExpr::ClampMin { .. }
            | QuantityExpr::Multiply { .. }
            | QuantityExpr::Sum { .. }
            | QuantityExpr::UpTo { .. }
            | QuantityExpr::Power { .. }
            | QuantityExpr::Difference { .. }
            | QuantityExpr::Max { .. } => ManaSourceQuantity::Variable,
        })
    });
    if let Some(quantity) = deferred_quantity {
        // The planner emits one concrete row per color, but a manual activation
        // must retain the source capability and let the normal mana-choice
        // resolver ask for its color. The colorless marker is intentionally
        // inert while `output` is deferred and canonicalizes all planner rows.
        selection.mana_type = ManaType::Colorless;
        selection.atomic_combination = None;
        selection.output = ManaSourceOutput::DeferredColorChoice { quantity };
    }
    Some(selection)
}

/// Resolve an exact generic semantic source selection from fresh candidates.
/// A deferred flexible output legitimately corresponds to several concrete
/// planner rows; they all name the same object/ability capability and therefore
/// collapse to one canonical manual selection above.
pub(crate) fn live_mana_source_option_for_selection(
    state: &GameState,
    player: PlayerId,
    selection: &ManaSourceSelection,
) -> Result<ManaSourceOption, EngineError> {
    if !mana_source_selections(state, player, ManaActivationPurpose::Explicit).contains(selection) {
        return Err(EngineError::ActionNotAllowed(
            "Mana source selection is stale or no longer legal".to_string(),
        ));
    }

    let aura_sources = taps_for_mana_trigger_sources(state);
    let gates =
        mana_abilities::ManaActivationGates::compute_for(state, ManaActivationPurpose::Explicit);
    let object_id = selection.source.object_id;
    let options = current_mana_source_options(
        state,
        player,
        object_id,
        &aura_sources,
        &gates,
        &mana_abilities::ManaActivationGates::compute(state),
    );
    let mut matches = options
        .into_iter()
        .filter(|option| manual_selection_for_option(state, option).as_ref() == Some(selection));
    let option = matches.next().ok_or_else(|| {
        EngineError::ActionNotAllowed(
            "Mana source selection is stale or no longer legal".to_string(),
        )
    })?;
    if matches.any(|other| other.ability_index != option.ability_index) {
        return Err(EngineError::InvalidAction(
            "Mana source selection ambiguously matches multiple live capabilities".to_string(),
        ));
    }
    Ok(option)
}

/// Re-enumerate the live land-mana rows and resolve one exact semantic
/// selection to its current engine-owned option. Zero matches means the
/// submitted choice is stale or illegal; multiple matches mean the selector
/// omitted a semantic discriminator and must fail closed.
pub(crate) fn live_land_mana_option_for_selection(
    state: &GameState,
    player: PlayerId,
    selection: &ManaSourceSelection,
) -> Result<ManaSourceOption, EngineError> {
    let object_id = selection.source.object_id;
    let aura_sources = taps_for_mana_trigger_sources(state);
    let gates =
        mana_abilities::ManaActivationGates::compute_for(state, ManaActivationPurpose::Explicit);
    let mut matches = activatable_land_mana_options_indexed_gated(
        state,
        object_id,
        player,
        &aura_sources,
        &gates,
    )
    .into_iter()
    .filter(|option| option.semantic_selection(state).as_ref() == Some(selection));
    let option = matches.next().ok_or_else(|| {
        EngineError::ActionNotAllowed(
            "Mana source selection is stale or no longer legal".to_string(),
        )
    })?;
    if matches.next().is_some() {
        return Err(EngineError::InvalidAction(
            "Mana source selection ambiguously matches multiple live options".to_string(),
        ));
    }
    Ok(option)
}

/// Resolve the exact output of an already revalidated land-mana option without
/// mutating game state. This mirrors activation's resolved-ability and
/// `ProductionOverride` path rather than reading planner metadata such as
/// `atomic_combination`.
///
/// CR 605.1b + CR 605.3b: Coupled `TapsForMana` triggered mana abilities are
/// distinct immediate resolutions. Their own live effects and restrictions are
/// appended after the base activated ability's output.
#[derive(Clone)]
pub(crate) struct LiveManaOutputGroups {
    pub base: Vec<LiveManaOutputUnit>,
    pub triggers: Vec<(TriggerDefinitionRef, Vec<LiveManaOutputUnit>)>,
}

pub(crate) fn live_mana_output_groups_for_option(
    state: &GameState,
    player: PlayerId,
    option: &ManaSourceOption,
) -> LiveManaOutputGroups {
    LiveManaOutputGroups {
        base: live_base_mana_output(state, player, option),
        triggers: option
            .taps_for_mana_overrides
            .iter()
            .map(|(trigger_ref, value)| {
                (
                    trigger_ref.clone(),
                    live_taps_for_mana_output(state, trigger_ref, value),
                )
            })
            .collect(),
    }
}

pub(crate) fn live_mana_output_for_option(
    state: &GameState,
    player: PlayerId,
    option: &ManaSourceOption,
) -> Vec<LiveManaOutputUnit> {
    let groups = live_mana_output_groups_for_option(state, player, option);
    groups
        .base
        .into_iter()
        .chain(groups.triggers.into_iter().flat_map(|(_, units)| units))
        .collect()
}

/// How a mana action's own reducer revalidates its frozen selection.
type SelectionResolver =
    fn(&GameState, PlayerId, &ManaSourceSelection) -> Result<ManaSourceOption, EngineError>;

/// CR 106.3 + CR 605.3a: The exact mana a mana action would produce if taken
/// now, read without mutating game state.
///
/// The two public mana actions carry deliberately different selection forms,
/// so each is resolved through the authority its own reducer uses:
///
/// - `TapLandForMana` is minted by `activatable_mana_actions_for_player` from
///   `ManaSourceOption::semantic_selection`, one *concrete* row per producible
///   color, and is executed by `handle_tap_land_for_mana` via
///   `live_land_mana_option_for_selection`.
/// - `ActivateManaSource` is minted from `activatable_mana_source_selections`,
///   whose `manual_selection_for_option` intentionally collapses a flexible
///   source to `Colorless` + `DeferredColorChoice` so the ordinary mana-choice
///   resolver asks for the color, and is executed by
///   `activate_mana_source_selection` via `live_mana_source_option_for_selection`.
///
/// Resolving one through the other's authority can never match a flexible
/// source, which silently produced an unlabelled action (issue #6944: City of
/// Brass), so each action stays paired with its own reducer's resolver.
///
/// `None` for any other action; for a stale or no-longer-legal selection,
/// matching the reducer's own refusal to activate it; and for a deferred color
/// choice, whose output the post-cost mana-choice resolver decides (CR 106.1a +
/// CR 106.1b: no type is selected yet).
pub fn produced_mana_for_action(
    state: &GameState,
    action: &GameAction,
) -> Option<Vec<LiveManaOutputUnit>> {
    resolved_mana_for_action(state, action).map(|(_, units)| units)
}

/// Keep the live option alongside its output so callers can inspect its
/// activation cost without resolving the same selection twice.
pub(crate) fn resolved_mana_for_action(
    state: &GameState,
    action: &GameAction,
) -> Option<(ManaSourceOption, Vec<LiveManaOutputUnit>)> {
    let (selection, resolve) = match action {
        GameAction::TapLandForMana { selection, .. } => (
            selection,
            live_land_mana_option_for_selection as SelectionResolver,
        ),
        GameAction::ActivateManaSource { selection } => (
            selection,
            live_mana_source_option_for_selection as SelectionResolver,
        ),
        _ => return None,
    };
    let player = state.objects.get(&selection.source.object_id)?.controller;
    let option = resolve(state, player, selection).ok()?;
    if matches!(
        selection.output,
        ManaSourceOutput::DeferredColorChoice { .. }
    ) {
        return None;
    }
    let units = live_mana_output_for_option(state, player, &option);
    Some((option, units))
}

fn live_base_mana_output(
    state: &GameState,
    player: PlayerId,
    option: &ManaSourceOption,
) -> Vec<LiveManaOutputUnit> {
    // CR 106.3 + CR 106.7: the activated ability's source is the object,
    // not a canonical row widened with another producer's Aura output.
    let source_could_produce_two_or_more_colors =
        source_could_produce_two_or_more_colors(state, option.object_id);
    let Some(ability_index) = option.ability_index else {
        return vec![LiveManaOutputUnit {
            mana_type: option.mana_type,
            source_color_capability: source_could_produce_two_or_more_colors.into(),
            supertype: source_is_snow(state, option.object_id)
                .then_some(crate::types::mana::ManaSupertype::Snow),
            restrictions: option.restrictions.clone(),
        }];
    };
    let Some(ability_def) = state
        .objects
        .get(&option.object_id)
        .and_then(|object| object.abilities.get(ability_index))
    else {
        return Vec::new();
    };
    let ability =
        resolved_mana_ability_for_live_output(state, option.object_id, player, ability_def);
    let Effect::Mana {
        produced,
        restrictions,
        ..
    } = &ability.effect
    else {
        return Vec::new();
    };
    let production_override =
        super::casting_costs::production_override_for_option(&ability.effect, option);
    live_mana_output_units(
        state,
        &ability,
        produced,
        restrictions,
        production_override.as_ref(),
        option.object_id,
        source_could_produce_two_or_more_colors.into(),
    )
}

fn live_taps_for_mana_output(
    state: &GameState,
    trigger_ref: &TriggerDefinitionRef,
    production_override: &ProductionOverride,
) -> Vec<LiveManaOutputUnit> {
    let Some(source) = state.objects.get(&trigger_ref.source.object_id) else {
        return Vec::new();
    };
    if crate::types::identifiers::ObjectIncarnationRef::from_object(source) != trigger_ref.source {
        return Vec::new();
    }
    let Some(active) = super::functioning_abilities::active_trigger_definitions(state, source)
        .find(|active| active.definition_ref == *trigger_ref)
    else {
        return Vec::new();
    };
    let source_context = trigger_source_context_for_latch(state, source);
    let ability = super::triggers::build_triggered_ability_from_context(
        state,
        active.definition,
        &source_context,
        Some(trigger_ref),
    );
    let ability = mana_abilities::apply_condition_instead_mana_swap(state, &ability);
    let Effect::Mana {
        produced,
        restrictions,
        ..
    } = &ability.effect
    else {
        return Vec::new();
    };
    // CR 106.3 + CR 113.7: the trigger supplies its own producer quality.
    // CR 106.7: inspect its original production before a color choice narrows it.
    let source_could_produce_two_or_more_colors = mana_production_could_produce_two_or_more_colors(
        state,
        ability.controller,
        ability.source_id,
        produced,
    );
    live_mana_output_units(
        state,
        &ability,
        produced,
        restrictions,
        Some(production_override),
        ability.source_id,
        source_could_produce_two_or_more_colors.into(),
    )
}

/// The live label is one list, so a yield read from the paid object shows the
/// largest candidate's yield, the same one the capacity reads.
fn resolved_mana_ability_for_live_output(
    state: &GameState,
    source_id: ObjectId,
    player: PlayerId,
    ability_def: &AbilityDefinition,
) -> ResolvedAbility {
    largest_sizing_resolution(state, ability_def, source_id, player, None)
        .map(|(resolved, _)| resolved)
        .unwrap_or_else(|| {
            let ability =
                super::ability_utils::build_resolved_from_def(ability_def, source_id, player);
            mana_abilities::apply_condition_instead_mana_swap(state, &ability)
        })
}

/// CR 608.2h + CR 118.3: The resolutions a mana ability is sized by before it
/// is activated: one per object its cost could be paid with, each bound as the
/// cost-paid object its yield may read, or the single unbound resolution when
/// the cost chooses no object.
fn sizing_resolutions(
    state: &GameState,
    ability: &AbilityDefinition,
    object_id: ObjectId,
    controller: PlayerId,
) -> Vec<ResolvedAbility> {
    // CR 605.3a + CR 608.2d: The activator can choose themself. Size that
    // production for manual payment without selecting a recipient in play.
    let production = crate::types::ability::chosen_player_mana_production(ability);
    let resolved = super::ability_utils::build_resolved_from_def(
        production.unwrap_or(ability),
        object_id,
        controller,
    );
    let Some(candidates) =
        mana_abilities::cost_paid_object_candidates(state, controller, object_id, ability)
    else {
        return vec![resolved];
    };
    candidates
        .iter()
        .filter_map(|id| state.objects.get(id))
        .map(|obj| {
            let mut bound = resolved.clone();
            // CR 608.2h + CR 106.7: cost-paid candidates (including an untap
            // cost's selected land) carry the produceable mana types the
            // activation will snapshot, so planning and manual activation read
            // the same CR 106.7 option set.
            let lki = snapshot_with_produceable_mana_types(state, obj);
            bound.set_cost_paid_object_recursive(CostPaidObjectSnapshot::capture(obj, lki));
            bound
        })
        .collect()
}

/// CR 601.2g + CR 614.15: Size the whole resolution selected by the
/// mana ability's self-replacement.
/// The sizing resolution that adds the most mana, with that amount. An
/// any-one-color amount that reads the color chosen for it is sized by its
/// best color (`planned_gross_mana`). `announced_x`, when given, is bound as
/// the activation's X (CR 107.3a), so an amount that reads it ("Add X mana")
/// is sized at that X rather than at an unannounced X of 0.
#[expect(clippy::disallowed_methods, reason = "mana capacity search")]
fn largest_sizing_resolution(
    state: &GameState,
    ability: &AbilityDefinition,
    object_id: ObjectId,
    controller: PlayerId,
    announced_x: Option<u32>,
) -> Option<(ResolvedAbility, u32)> {
    sizing_resolutions(state, ability, object_id, controller)
        .into_iter()
        .filter_map(|mut resolved| {
            if let Some(x) = announced_x {
                resolved.set_chosen_x_recursive(x);
            }
            // CR 614.15: a mana ability's own "instead" self-replacement (Urza's
            // Tower with Tron) is applied before the resolution is sized, so the
            // production sized is the one that resolution adds.
            let resolved = mana_abilities::apply_condition_instead_mana_swap(state, &resolved);
            let Effect::Mana { produced, .. } = &resolved.effect else {
                return None;
            };
            let gross = planned_gross_mana(produced, state, &resolved);
            Some((resolved, gross))
        })
        .max_by_key(|(_, gross)| *gross)
}

fn live_mana_output_units(
    state: &GameState,
    ability: &ResolvedAbility,
    produced: &ManaProduction,
    restrictions: &[ManaSpendRestriction],
    production_override: Option<&ProductionOverride>,
    restriction_source_id: ObjectId,
    source_color_capability: SourceColorCapability,
) -> Vec<LiveManaOutputUnit> {
    let mana_types = match production_override {
        Some(ProductionOverride::SingleColor(color))
            if matches!(produced, ManaProduction::TriggerEventManaType) =>
        {
            // CR 106.12a + CR 608.2d: the selected echo repeats exactly one
            // actual base-produced type, independently of the base quantity.
            vec![*color]
        }
        Some(ProductionOverride::SingleColor(color)) => {
            // Match activation's override semantics: resolve the production
            // count through the effect, then replace every produced unit's
            // type with the selected color.
            let mut count_state = state.clone();
            if matches!(produced, ManaProduction::ChosenColor { .. }) {
                let Some(color) = mana_type_to_color(*color) else {
                    return Vec::new();
                };
                count_state.last_named_choice =
                    Some(crate::types::ability::ChoiceValue::Color(color));
            }
            // CR 608.2d: an any-one-color amount reads the selected color.
            let produced = match mana_type_to_color(*color) {
                Some(chosen) => super::effects::mana::bind_any_one_color_choice(produced, chosen),
                None => std::borrow::Cow::Borrowed(produced),
            };
            let count = super::effects::mana::resolve_mana_types_for_ability(
                &produced,
                &count_state,
                ability,
            )
            .len();
            vec![*color; count]
        }
        Some(ProductionOverride::Combination(types)) => types.clone(),
        None => super::effects::mana::resolve_mana_types_for_ability(produced, state, ability),
    };
    let restrictions =
        super::effects::mana::resolve_restrictions(restrictions, state, restriction_source_id);
    mana_types
        .into_iter()
        .map(|mana_type| LiveManaOutputUnit {
            mana_type,
            source_color_capability,
            supertype: source_is_snow(state, restriction_source_id)
                .then_some(crate::types::mana::ManaSupertype::Snow),
            restrictions: restrictions.clone(),
        })
        .collect()
}

/// Pure action-boundary validation for semantic land-mana submissions. It is
/// deliberately called before interaction rebinding or transient-state cleanup
/// so a hostile stale/ambiguous payload leaves the complete game state intact.
/// `authenticated_actor` is the submitting connection, not the seat whose mana
/// sources are being activated: CR 724.5a lets a controller spend only the
/// controlled player's resources, so the seat comes from `state.waiting_for`
/// and only the right to submit for it is checked here.
pub(crate) fn preflight_tap_land_action(
    state: &GameState,
    authenticated_actor: PlayerId,
    action: &GameAction,
) -> Result<(), EngineError> {
    if !matches!(action, GameAction::TapLandForMana { .. }) {
        return Ok(());
    }
    super::engine_payment_choices::refuse_mana_where_none_is_asked(state)?;
    let waiting_player = match &state.waiting_for {
        WaitingFor::Priority { player }
        | WaitingFor::ManaPayment { player, .. }
        | WaitingFor::ManaAbilityManaPayment { player, .. }
        | WaitingFor::UnlessPayment { player, .. } => *player,
        // CR 605.3a + CR 608.2d: mana abilities function while a spell or
        // ability is resolving, so an optional "you may pay {cost}" offer
        // admits them at its prompt — but only when the "may" actually pays
        // mana (`optional_effect_pays_mana` is the single predicate).
        WaitingFor::OptionalEffectChoice { player, .. }
            if super::engine_payment_choices::optional_effect_pays_mana(state) =>
        {
            *player
        }
        _ => {
            return Err(EngineError::ActionNotAllowed(
                "Land mana can only be activated at priority or during a mana payment".to_string(),
            ));
        }
    };
    // CR 724.5 + CR 724.5a: a turn controller makes the waiting player's
    // choices, but activates that player's mana sources and spends only that
    // player's resources.
    if turn_control::authorized_submitter_for_player(state, waiting_player) != authenticated_actor {
        return Err(EngineError::WrongPlayer);
    }
    let GameAction::TapLandForMana { selection, .. } = action else {
        unreachable!("guarded by the TapLandForMana match above");
    };
    let matches = activatable_land_mana_actions_for_object(
        state,
        waiting_player,
        selection.source.object_id,
        &taps_for_mana_trigger_sources(state),
        &mana_abilities::ManaActivationGates::compute_for(state, ManaActivationPurpose::Explicit),
    )
    .into_iter()
    // CR 601.2g via CR 602.2b: the payment mode is the player's declaration of
    // how they will pay, not part of the engine-authored mana-source
    // capability, so the live match compares the selection alone.
    .filter(|candidate| {
        matches!(candidate, GameAction::TapLandForMana { selection: live, .. } if live == selection)
    })
    .count();
    match matches {
        1 => Ok(()),
        0 => Err(EngineError::ActionNotAllowed(
            "Mana source selection is stale or no longer legal".to_string(),
        )),
        _ => Err(EngineError::InvalidAction(
            "Mana source selection ambiguously matches multiple live actions".to_string(),
        )),
    }
}

/// Activate one already-revalidated live land-mana option.
///
/// This is the single manual-activation authority for indexed printed mana
/// abilities and subtype/Aura-derived fallback rows. It owns the exact
/// production override, triggered-mana override provenance, tap/cost payment,
/// mana production, and undo bookkeeping.
pub(crate) fn activate_mana_source_option(
    state: &mut GameState,
    player: PlayerId,
    option: &ManaSourceOption,
    events: &mut Vec<GameEvent>,
    resume: ManaAbilityResume,
    payment_mode: CastPaymentMode,
) -> Result<WaitingFor, EngineError> {
    activate_mana_source_option_with_output(
        state,
        player,
        option,
        ManaSourceOutput::Concrete(option.mana_type),
        events,
        resume,
        payment_mode,
    )
}

/// Activate a live source using the preserved output provenance. Deferred
/// flexible outputs deliberately pass no production override, so the existing
/// ManaChoice flow remains the single authority for the eventual color choice.
pub(crate) fn activate_mana_source_option_with_output(
    state: &mut GameState,
    player: PlayerId,
    option: &ManaSourceOption,
    output: ManaSourceOutput,
    events: &mut Vec<GameEvent>,
    resume: ManaAbilityResume,
    payment_mode: CastPaymentMode,
) -> Result<WaitingFor, EngineError> {
    let start = events.len();
    let waiting_for = if let Some(ability_index) = option.ability_index {
        let ability = state
            .objects
            .get(&option.object_id)
            .and_then(|object| object.abilities.get(ability_index))
            .cloned()
            .ok_or_else(|| {
                EngineError::ActionNotAllowed(
                    "Selected mana ability is no longer available".to_string(),
                )
            })?;
        let production_override = match output {
            ManaSourceOutput::Concrete(_) => {
                let resolved = super::ability_utils::build_resolved_from_def(
                    &ability,
                    option.object_id,
                    player,
                );
                let resolved = mana_abilities::apply_condition_instead_mana_swap(state, &resolved);
                super::casting_costs::production_override_for_option(&resolved.effect, option)
            }
            ManaSourceOutput::DeferredColorChoice { .. } => None,
        };
        mana_abilities::activate_mana_ability_with_selected_taps(
            state,
            option.object_id,
            player,
            ability_index,
            &ability,
            events,
            resume,
            production_override,
            option.selected_taps_for_mana(),
            payment_mode,
        )?
    } else {
        // CR 305.6: a basic land type's intrinsic "{T}: Add [mana symbol]" has
        // no mana in its cost, so the payment mode has nothing to direct.
        state
            .pending_taps_for_mana_overrides
            .extend(option.taps_for_mana_occurrence_selections());
        let tapped = super::object_state::resolve_and_apply_object_edit(
            state,
            option.object_id,
            crate::types::resolved_commands::ResolvedObjectStatus::Tapped,
            true,
        )
        .map_err(|error| EngineError::InvalidAction(error.to_string()))?;
        debug_assert!(tapped, "preflighted land tap must transition status");
        events.push(GameEvent::permanent_tapped(
            state,
            option.object_id,
            Some(player),
            None,
        ));
        // CR 305.6 + CR 605.3: tapping a basic land for mana activates its
        // intrinsic mana ability; observe its triggers at that boundary. Its
        // activation cost is the intrinsic "{T}" (CR 305.6).
        mana_abilities::retire_mana_activation_look(state, player, option.object_id, &resume);
        let activation_event = super::casting_targets::emit_ability_activated(
            state,
            player,
            option.object_id,
            crate::types::events::ActivatedAbilityKind::Mana,
            crate::types::events::BoundActivationCost::basic_land_intrinsic(),
            None,
            crate::types::zones::Zone::Battlefield,
            events,
        );
        super::triggers::collect_activation_event_at_boundary(state, events, activation_event)
            .map_err(|error| EngineError::InvalidAction(error.to_string()))?;
        // The atomic combination is planning metadata: Aura-trigger bonuses are
        // produced by their own TapsForMana abilities after this single source
        // event. Producing the combination here would add those bonuses twice.
        let produced = vec![option.mana_type];
        let deposited = mana_payment::produce_mana_with_attributes(
            state,
            option.object_id,
            option.mana_type,
            player,
            true,
            &option.restrictions,
            &[],
            None,
            events,
        );
        events.push(GameEvent::TappedForMana {
            player_id: player,
            source_id: option.object_id,
            produced,
            tap_state: ManaTapState::FromTap,
        });
        events.push(GameEvent::ManaAbilityProduced {
            player_id: player,
            source_id: option.object_id,
            produced: vec![option.mana_type],
            // CR 614.1a: Use the post-replacement deposit count.
            resolution: crate::types::events::ManaResolutionShare::WholeResolution {
                total: u32::try_from(deposited.len()).unwrap_or(u32::MAX),
            },
            trigger_state: crate::types::events::ManaAbilityTriggerState::Pending,
        });
        mana_abilities::resume_waiting_for(player, resume)
    };

    if option.penalty.is_undoable() {
        record_undoable_mana_tap(state, player, option.object_id, events);
    }
    // CR 605.4a + CR 608.2d: the fallback tap has no mana-ability frame whose
    // completion settles its range, so it is the last owner of the selections
    // it wrote for its own tap. Its coupled triggered mana abilities that only
    // add mana resolve here, using those selections, and what none of them
    // took is released. One that does more (Overabundance's damage) is left
    // to the caller's fixed point; this row produces one type, so that
    // occurrence owes no choice and needs no selection.
    if option.ability_index.is_none() {
        super::triggers::resolve_tap_mana_triggers_inline(state, events, start);
        super::triggers::release_tap_selections(state, &events[start..]);
    }
    Ok(waiting_for)
}

/// CR 605.3b + CR 605.4a: compose actual activation with immediate
/// settlement of only its newly emitted prefix, preserving a real pause.
pub(crate) fn activate_mana_source_option_with_output_and_settle(
    state: &mut GameState,
    player: PlayerId,
    option: &ManaSourceOption,
    output: ManaSourceOutput,
    events: &mut Vec<GameEvent>,
    resume: ManaAbilityResume,
) -> Result<WaitingFor, EngineError> {
    let start = events.len();
    // The automatic planner settles its own activations: there is no player
    // payment to direct.
    let waiting = activate_mana_source_option_with_output(
        state,
        player,
        option,
        output,
        events,
        resume,
        CastPaymentMode::Auto,
    )?;
    super::triggers::resolve_tap_mana_triggers_inline(state, events, start);
    Ok(waiting)
}

/// Whether the engine offers `player` an undo of their recorded manual mana
/// tap of `object_id` right now: the tap is on record
/// ([`record_undoable_mana_tap`]) and some of the mana it produced is still in
/// their pool. This is the engine's undo policy, not a rules requirement.
/// The single check behind both the `UntapLandForMana` reducer
/// (`engine::handle_untap_land_for_mana`) and the published undo affordance
/// ([`undoable_mana_taps`]), so the board never offers an undo the reducer
/// refuses.
pub(crate) fn check_mana_tap_undoable(
    state: &GameState,
    player: PlayerId,
    object_id: ObjectId,
) -> Result<(), EngineError> {
    let tracked = state
        .lands_tapped_for_mana
        .get(&player)
        .is_some_and(|ids| ids.contains(&object_id));
    if !tracked {
        return Err(EngineError::InvalidAction(
            "Land was not manually tapped for mana".to_string(),
        ));
    }
    let unspent = state
        .players
        .iter()
        .find(|candidate| candidate.id == player)
        .is_some_and(|data| {
            data.mana_pool
                .count_where(|shape| shape.source_id == object_id)
                > 0
        });
    if !unspent {
        return Err(EngineError::InvalidAction(
            "Mana from this source was already spent".to_string(),
        ));
    }
    Ok(())
}

/// CR 605.3a + CR 605.3b: the prompts whose reducer arms accept
/// `UntapLandForMana` for the prompt's payer — priority, a spell's or
/// ability's mana payment, an unless payment, and an optional "you may pay
/// {cost}" offer whose "may" pays mana
/// (`engine_payment_choices::optional_effect_pays_mana`). A mana ability paused
/// on its own question (`ChooseManaColor` and the like) accepts no undo.
fn prompt_accepts_mana_tap_undo(state: &GameState) -> bool {
    match &state.waiting_for {
        WaitingFor::Priority { .. }
        | WaitingFor::ManaPayment { .. }
        | WaitingFor::UnlessPayment { .. } => true,
        WaitingFor::OptionalEffectChoice { .. } => {
            super::engine_payment_choices::optional_effect_pays_mana(state)
        }
        _ => false,
    }
}

/// CR 605.3b: the recorded manual mana taps booked to seat `player` that can
/// be undone at the live prompt, in tap order. The engine-published undo
/// affordance (`DerivedViews::undoable_mana_taps`) gives each seat's list to
/// that seat's authorized submitter
/// (`interaction::undoable_mana_taps_for_submitter`, CR 724.5). Each passes
/// [`check_mana_tap_undoable`], the reducer's own check, so a tap whose mana
/// already paid for something (a Plains whose {W} paid Orzhov Signet's {1})
/// is not offered.
pub(crate) fn undoable_mana_taps(state: &GameState, player: PlayerId) -> Vec<ObjectId> {
    if !prompt_accepts_mana_tap_undo(state) {
        return Vec::new();
    }
    let mut seen = std::collections::HashSet::new();
    state
        .lands_tapped_for_mana
        .get(&player)
        .into_iter()
        .flatten()
        .copied()
        .filter(|object_id| seen.insert(*object_id))
        .filter(|object_id| check_mana_tap_undoable(state, player, *object_id).is_ok())
        .collect()
}

/// CR 605.3b: the single authority for offering an undo of a mana tap
/// (`UntapLandForMana`). Undo is an engine convenience, not a rules action, so
/// it is offered only when it can reverse everything the tap did: the mana and
/// the tap itself. It is recorded only for an activation that completed in
/// `events` and whose boundary observation bound nothing
/// (`ActivationObservers::Unbound`). An activation still paused mid-cost (a
/// replacement choice) has not been observed yet, so it is never recorded;
/// observing an activation (CR 603.10) can queue an ability or spend a
/// "triggers only once each turn" limit, which undo cannot reverse.
/// CR 605.4a + CR 608.2p: the same holds for an ordinary trigger that observed
/// the tap's resolution, or the resolution of a triggered mana ability the tap
/// set off (Vorinclex, Caged Sun), whose source is not the land. No tap is
/// recorded while any ordinary observer of mana production is deferred: the
/// record does not attribute such an observer to one tap, so within a payment
/// a tap made after an observed one is not undoable either. A tap whose
/// triggered mana abilities are still suspended on a choice is not recorded:
/// their observers are collected only once the choice is answered.
/// CR 605.4a: nor is a tap recorded when a triggered mana ability it sets off
/// does more than add mana (Overabundance's damage, Winter's Night's "doesn't
/// untap" effect) or is a plane's own (Eloren Wilds, CR 901.7); that ability
/// resolves with the tap, and undo reverses neither ([`tap_sets_off_irreversible_triggered_mana`]).
/// A tap that asks for a color first is recorded before it produces mana; the inline
/// pass withdraws that record once a plane's trigger is set off.
/// CR 602.1a + CR 107.5: nor is a tap recorded whose activation cost has any
/// component other than {T} — mana (CR 118.3a), energy, tapping another
/// permanent, counters, … ([`undo_can_refund_activation_cost`]).
/// CR 106.4 + CR 605.3b: undo untaps the source and removes all of its mana
/// from the pool, and that of the trigger sources coupled to its tap
/// (`aura_taps_for_mana_sources_for_land`). So a tap is recorded only while all
/// of that mana is what this activation added ([`pool_holds_only_mana_from`]):
/// mana another activation of the source made (Skyshroud Elf's "{1}: Add {R}
/// or {W}."), or that a shared trigger source made for another land (Mana
/// Flare), refuses the undo. Later mana from an object this undo drains
/// withdraws the record: a new activation of that object, at its activation
/// boundary ([`revoke_undo_for_new_activation`]), or that object's triggered
/// mana ability firing for another tap ([`revoke_undo_for_triggered_mana`]).
/// Callers decide the penalty axis (`ManaSourcePenalty::is_undoable`) first; the
/// cost axis is decided here from the bound activation cost.
pub(crate) fn record_undoable_mana_tap(
    state: &mut GameState,
    player: PlayerId,
    source_id: ObjectId,
    events: &[GameEvent],
) {
    // The activation being recorded is the last mana activation of this
    // source in `events`; an earlier one in the same action does not stand in
    // for it.
    let Some(activation_index) = events.iter().rposition(|event| {
        matches!(
            event,
            GameEvent::AbilityActivated {
                player_id,
                source_id: activated,
                kind: crate::types::events::ActivatedAbilityKind::Mana,
                ..
            } if *player_id == player && *activated == source_id
        )
    }) else {
        return;
    };
    let completed_refundable_unobserved = matches!(
        &events[activation_index],
        GameEvent::AbilityActivated {
            trigger_state: crate::types::events::ActivationTriggerState::CollectedAtActivation {
                observers: crate::types::events::ActivationObservers::Unbound,
            },
            activation_cost,
            ..
        } if undo_can_refund_activation_cost(activation_cost)
    );
    if !completed_refundable_unobserved
        || !pool_holds_only_mana_from(state, player, source_id, &events[activation_index..])
        || state.pending_triggered_mana_resume.is_some()
        || state
            .deferred_triggers
            .iter()
            .any(|context| context.observes_mana_production())
        || tap_sets_off_irreversible_triggered_mana(state, player, source_id, events)
    {
        return;
    }
    state
        .lands_tapped_for_mana
        .entry(player)
        .or_default()
        .push(source_id);
}

/// CR 106.4 + CR 605.3b + CR 605.1b: the objects whose mana an undo of
/// `player`'s tap of `source_id` removes — the source, and the trigger sources
/// coupled to its tap (`aura_taps_for_mana_sources_for_land`), exactly the set
/// `UntapLandForMana` drains.
fn undo_removed_mana_sources(
    state: &GameState,
    player: PlayerId,
    source_id: ObjectId,
) -> Vec<ObjectId> {
    let mut sources = aura_taps_for_mana_sources_for_land(state, source_id, player);
    sources.push(source_id);
    sources
}

/// CR 106.4 + CR 605.3b: whether every unit in `player`'s pool from the objects
/// an undo of `source_id` drains was added in `since` (the activation being
/// recorded, onward). Each deposited unit emits one `ManaAdded`; mana another
/// activation of the source made, or a shared trigger source made for another
/// land, outnumbers them and refuses the record.
fn pool_holds_only_mana_from(
    state: &GameState,
    player: PlayerId,
    source_id: ObjectId,
    since: &[GameEvent],
) -> bool {
    let sources = undo_removed_mana_sources(state, player, source_id);
    let produced = since
        .iter()
        .filter(|event| {
            matches!(
                event,
                GameEvent::ManaAdded { player_id, source_id: added, .. }
                    if *player_id == player && sources.contains(added)
            )
        })
        .count();
    let floating = state
        .players
        .iter()
        .find(|data| data.id == player)
        .map_or(0, |data| {
            data.mana_pool
                .count_where(|shape| sources.contains(&shape.source_id))
        });
    floating <= produced
}

/// CR 106.4 + CR 605.3b + CR 605.1b: at a new activation of `source_id`,
/// withdraw every undo recorded for `player` whose drained objects
/// ([`undo_removed_mana_sources`]) include `source_id`: the activation adds
/// mana from `source_id`, which that undo would also remove. That is the
/// record of `source_id` itself, and of an object whose tap has `source_id`
/// as its coupled trigger source (Llanowar Elves, when Kinnan, Bonder Prodigy
/// is tapped next). A record that meets the new tap only at one of the tap's
/// coupled trigger sources is withdrawn when that trigger fires for the tap
/// ([`revoke_undo_for_triggered_mana`]).
pub(crate) fn revoke_undo_for_new_activation(
    state: &mut GameState,
    player: PlayerId,
    source_id: ObjectId,
) {
    revoke_undo_draining(state, player, source_id, None);
}

/// CR 605.1b + CR 605.4a + CR 106.4: once a triggered mana ability of
/// `trigger_source` fires for `player`'s tap of `tapped_source`, withdraw
/// every other undo recorded for `player` whose drained objects
/// ([`undo_removed_mana_sources`]) include `trigger_source`: the trigger adds
/// mana from `trigger_source`, which that undo would also remove (Mana Flare
/// for a second Forest; Kinnan, Bonder Prodigy for Llanowar Elves after
/// Kinnan's own tap). The tapped source's own record stays: that mana is its
/// activation's. A coupled trigger source whose trigger doesn't fire for the
/// tap (Forsaken Monument for a Forest's {G}) adds nothing and withdraws
/// nothing. The caller passes only abilities the inline coupling builder
/// (`triggers::inline_tap_mana_trigger_abilities`) says fire.
pub(crate) fn revoke_undo_for_triggered_mana(
    state: &mut GameState,
    player: PlayerId,
    tapped_source: ObjectId,
    trigger_source: ObjectId,
) {
    revoke_undo_draining(state, player, trigger_source, Some(tapped_source));
}

/// Withdraw every undo recorded for `player`, other than `kept`'s, whose
/// drained objects ([`undo_removed_mana_sources`]) include `drained`.
fn revoke_undo_draining(
    state: &mut GameState,
    player: PlayerId,
    drained: ObjectId,
    kept: Option<ObjectId>,
) {
    let Some(recorded) = state.lands_tapped_for_mana.get(&player) else {
        return;
    };
    if recorded.is_empty() {
        return;
    }
    let recorded = recorded.clone();
    let stale: Vec<ObjectId> = recorded
        .into_iter()
        .filter(|recorded_id| {
            Some(*recorded_id) != kept
                && undo_removed_mana_sources(state, player, *recorded_id).contains(&drained)
        })
        .collect();
    if stale.is_empty() {
        return;
    }
    if let Some(tapped) = state.lands_tapped_for_mana.get_mut(&player) {
        tapped.retain(|tapped_id| !stale.contains(tapped_id));
    }
}

/// CR 602.1a + CR 605.3b: whether the engine's mana undo can refund every part
/// of this activation's bound cost. Undo untaps the source and removes its
/// mana; it refunds no other cost, so the activation is undoable only when its cost has no
/// component other than {T} (CR 107.5): mana paid (CR 118.3a; Cabal Coffers'
/// {2}, Sunken Ruins' {U/B}), energy paid (CR 107.14; Aether Hub), another
/// permanent tapped (Survivors' Encampment), counters removed (CR 122.1), and
/// every other cost are not refunded. `Costless` paid nothing; `Unknown` (no
/// binding known) fails closed.
fn undo_can_refund_activation_cost(cost: &BoundActivationCost) -> bool {
    match cost {
        BoundActivationCost::Unknown => false,
        BoundActivationCost::Costless => true,
        BoundActivationCost::Cost(cost) => cost_is_tap_only(cost),
    }
}

/// CR 605.4a + CR 605.3b: whether a triggered mana ability that `player`'s
/// tap of `source_id` sets off can't be undone with the tap: it does more than
/// add mana, or it is a plane's own trigger. It resolves with the
/// tap (CR 605.4a): after this record on the `ability_index: None` fallback
/// route, before it on the printed-ability and `ActivateAbility` routes.
/// Either way an undo never returns a plane's mana or the ability's damage or
/// "doesn't untap" effect. The abilities asked about come from the
/// inline pass's own coupling builder, its condition gate included, so the
/// record and the resolution agree on which abilities fire.
fn tap_sets_off_irreversible_triggered_mana(
    state: &mut GameState,
    player: PlayerId,
    source_id: ObjectId,
    events: &[GameEvent],
) -> bool {
    super::layers::flush_layers(state);
    super::trigger_index::ensure_ready(state);
    let state = &*state;
    events
        .iter()
        .filter(|event| {
            matches!(
                event,
                GameEvent::TappedForMana { player_id, source_id: tapped, .. }
                    | GameEvent::ManaAbilityProduced { player_id, source_id: tapped, .. }
                    if *player_id == player && *tapped == source_id
            )
        })
        .any(|event| {
            let candidates = super::triggers::mana_trigger_candidates(state, event);
            super::triggers::inline_tap_mana_trigger_abilities(state, event, candidates)
                .iter()
                .any(|(definition, ability)| {
                    !mana_abilities::chain_is_all_mana(ability)
                        || state.command_zone.contains(&definition.source.object_id)
                })
        })
}

/// CR 605.3b: withdraw any undo recorded for `player`'s tap of `source_id`
/// once something the undo can't reverse follows the tap (a plane's
/// triggered mana, a new tap of the source for a recipient choice).
pub(crate) fn revoke_undoable_mana_tap(
    state: &mut GameState,
    player: PlayerId,
    source_id: ObjectId,
) {
    if let Some(tapped) = state.lands_tapped_for_mana.get_mut(&player) {
        tapped.retain(|tapped_id| *tapped_id != source_id);
    }
}

/// CR 605.3a-b: Revalidate and activate a generic mana capability. The caller
/// supplies its resume because this entry point is shared by priority and a
/// spell's mana-payment interaction; it never translates back into
/// `ActivateAbility`, preserving the frozen selection identity.
pub(crate) fn activate_mana_source_selection(
    state: &mut GameState,
    player: PlayerId,
    selection: &ManaSourceSelection,
    events: &mut Vec<GameEvent>,
    resume: ManaAbilityResume,
) -> Result<WaitingFor, EngineError> {
    let option = live_mana_source_option_for_selection(state, player, selection)?;
    // `ActivateManaSource` carries no payment mode: the engine-authored
    // selection is activated automatically.
    activate_mana_source_option_with_output(
        state,
        player,
        &option,
        selection.output,
        events,
        resume,
        CastPaymentMode::Auto,
    )
}

/// CR 107.6 + CR 302.6: True when the cost includes the untap symbol ({Q}).
/// Like {T}, a {Q} cost on a creature is gated by summoning sickness (CR 302.6
/// names both symbols) and requires the source to currently be tapped. Matches a
/// bare `Untap` cost and one nested inside a `Composite` (Pili-Pala: `{2}, {Q}`).
pub(crate) fn has_untap_component(cost: &Option<AbilityCost>) -> bool {
    cost_has_component(cost, |c| matches!(c, AbilityCost::Untap))
}

/// CR 605.3a + CR 701.21: True when this whole cost tree pays by sacrificing
/// only the ability's own source (`TargetFilter::SelfRef`, exactly one
/// permanent) with **no** other player choice anywhere in the tree — Gold's
/// bare "Sacrifice this token" and Treasure's `{T}, Sacrifice this artifact`.
/// Such an activation is exactly as deterministic as a `{T}` cost, so auto-tap
/// may select it the same way.
///
/// The predicate validates the **entire** cost, not a single component: it
/// reuses the deny-by-default full-tree authority
/// [`mana_abilities::cost_component_choice_free`] (`Tap` + single-token
/// self-sacrifice + `Composite`s built solely from those) and additionally
/// requires that a self-sacrifice component actually be present. A composite
/// that merely *contains* a self-sacrifice beside a choice-bearing sibling —
/// Lion's Eye Diamond's `Composite[Discard{Chosen}, Sacrifice(SelfRef,1)]` —
/// fails the whole-tree check and is correctly rejected, so its `Discard`
/// prompt is never bypassed. It stays off the auto-tap path and remains
/// reachable only through
/// `has_activatable_player_choice_mana_ability_for_payment`'s manual-payment flow.
///
/// The tree is additionally ARITY-BOUNDED: exactly one self-sacrifice leaf and
/// at most one `{T}` leaf, counted over the FLATTENED tree, with no nested
/// `Composite`. A multi-consuming-leaf tree is choice-free yet unpayable,
/// because the payment path pays leaves one at a time against the already
/// mutated source: a second self-sacrifice leaf finds the source no longer on
/// the battlefield (CR 701.21a) and a second `{T}` leaf finds it already tapped
/// (CR 118.3), so each errors. Without the bound this predicate would answer
/// `true` where the legality simulation answers `false` — an unsafe flip, since
/// callers use it to skip that simulation.
pub(crate) fn has_unambiguous_self_sacrifice_component(cost: &Option<AbilityCost>) -> bool {
    cost.as_ref().is_some_and(|inner| {
        // Whole-tree invariant first (shared authority): rejects any interactive
        // sibling such as LED's `Discard`, so only `Tap` and single-token
        // self-sacrifice leaves survive to be counted below.
        mana_abilities::cost_component_choice_free(inner)
            // Keep the leaf multiset visible to the one-level walkers that gate
            // this activation (see `cost_tree_is_flat`).
            && cost_tree_is_flat(inner)
            // CR 701.21a: sacrificing moves the permanent from the battlefield,
            // so a second self-sacrifice leaf has nothing left to move. Requiring
            // a component to be PRESENT also keeps a pure `{T}` cost from being
            // misclassified as self-sacrifice.
            && count_leaf_components(inner, &|leaf| {
                matches!(
                    leaf,
                    AbilityCost::Sacrifice(SacrificeCost {
                        target: TargetFilter::SelfRef,
                        requirement,
                    }) if requirement.fixed_count() == Some(1)
                )
            }) == 1
            // CR 118.3: a permanent that's already tapped can't be tapped to pay
            // a cost, so a second `{T}` leaf errors the same way.
            && count_leaf_components(inner, &|leaf| matches!(leaf, AbilityCost::Tap)) <= 1
    })
}

/// CR 118.3: True when `cost` is exactly {T} and removing a stated number of one kind of
/// counter from the source itself (Gemstone Mine, Vivid Crag). X, "any number" and "all" are
/// settled while the cost is paid, so they don't count.
pub(crate) fn is_tap_and_own_counter_cost(cost: &Option<AbilityCost>) -> bool {
    let Some(AbilityCost::Composite { costs }) = cost else {
        return false;
    };
    costs.len() == 2
        && costs.contains(&AbilityCost::Tap)
        && costs.iter().any(|component| {
            matches!(
                component,
                AbilityCost::RemoveCounter {
                    count,
                    counter_type: CounterMatch::OfType(_),
                    target: None,
                    ..
                } if !is_variable_remove_counter_cost_count(*count)
            )
        })
}

/// Number of FLATTENED LEAF components of `cost` satisfying `pred`.
///
/// Unlike [`cost_has_component`] — presence, one `Composite` level — this walker
/// recurses to the leaves, so it counts the same multiset the payment path pays:
/// `mana_abilities::append_mana_ability_cost_components` flattens nested
/// `Composite`s identically, then pays one leaf at a time. Every arity bound must
/// use this walker; a one-level count reports `1` for
/// `Composite[Composite[Tap, Sacrifice], Sacrifice]`, where the payer pays two
/// sacrifices. `OneOf` stays opaque — only one of its branches is ever paid, so
/// its contents are not part of the flattened multiset.
fn count_leaf_components(cost: &AbilityCost, pred: &impl Fn(&AbilityCost) -> bool) -> usize {
    match cost {
        AbilityCost::Composite { costs } => costs
            .iter()
            .map(|cost| count_leaf_components(cost, pred))
            .sum(),
        leaf => usize::from(pred(leaf)),
    }
}

/// CR 107.5 + CR 602.1a: true when every flattened leaf of `cost` is `{T}`.
/// Deny-by-default: `OneOf`, `PerCounter` and every other non-`Tap` leaf count
/// as something more than tapping the source, so an unclassified cost is never
/// treated as free.
fn cost_is_tap_only(cost: &AbilityCost) -> bool {
    count_leaf_components(cost, &|leaf| !matches!(leaf, AbilityCost::Tap)) == 0
}

/// True when every leaf of `cost` is visible at the top level: a non-`Composite`
/// cost, or a `Composite` with no `Composite` child.
///
/// The gates that surround an unambiguous self-sacrifice activation read the cost
/// tree with the ONE-LEVEL [`cost_has_component`] walker:
/// `mana_abilities::mana_ability_ready_without_simulation_gated` gates its tapped,
/// `object_cant_tap` and summoning-sickness checks on [`has_tap_component`]
/// (CR 106.12 + CR 302.6), and [`object_has_tapless_self_sacrifice_mana_ability`]
/// reads `!has_tap_component`. A nested
/// `Composite[Composite[Tap, Sacrifice(SelfRef, 1)]]` hides its `{T}` from both,
/// so an already-tapped source would clear readiness while the payment path —
/// which does flatten — still errors on that `Tap` leaf (CR 118.3). Requiring a
/// flat tree keeps this predicate aligned with every walker that gates it, rather
/// than depending on those walkers to be changed in lockstep.
fn cost_tree_is_flat(cost: &AbilityCost) -> bool {
    match cost {
        AbilityCost::Composite { costs } => !costs
            .iter()
            .any(|cost| matches!(cost, AbilityCost::Composite { .. })),
        _ => true,
    }
}

/// CR 605.3a + CR 106.12 + CR 302.6: True when `obj` has an activated mana
/// ability that pays purely by sacrificing its own source with **no** `{T}`
/// component (Gold's "Sacrifice this token: Add one mana of any color."). Such
/// an ability is unaffected by the untapped/summoning-sickness gate, so a
/// *tapped* or summoning-sick source can still pay it. Auto-tap source
/// discovery uses this to decide whether the tapped/summoning-sick object-level
/// prefilter may be skipped for that source.
///
/// A source whose only self-sacrifice mana ability *also* carries `{T}`
/// (Treasure's `{T}, Sacrifice this artifact`) is deliberately excluded: once
/// tapped it genuinely cannot activate, so it must stay behind the object-level
/// tapped prefilter — skipping it would let the tapped source re-enter the
/// per-ability payability scan and break the auto-tap linearity guarantee.
pub(crate) fn object_has_tapless_self_sacrifice_mana_ability(
    obj: &crate::game::game_object::GameObject,
) -> bool {
    obj.abilities.iter().any(|ability| {
        ability.kind == AbilityKind::Activated
            && mana_abilities::is_mana_ability(ability)
            && has_unambiguous_self_sacrifice_component(&ability.cost)
            && !has_tap_component(&ability.cost)
    })
}

/// CR 605.3a + CR 106.12 + CR 107.6: True when paying this mana-ability cost is
/// conclusively decided by the non-simulating cheap gate, so
/// `can_activate_mana_ability_now` may skip the full-state legality clone.
///
/// Sound only for an infallible production+payment path: no cost (`None`), or a
/// cost whose every component is the tap/untap symbol. The
/// `has_tap_component || has_untap_component` anchor documents that the cheap
/// gate's {T}/{Q} state checks make the skip safe, and guards the degenerate
/// empty `Composite { costs: [] }`, whose `all()` would otherwise be vacuously
/// true with no real {T}/{Q} to gate on.
pub(crate) fn cost_conclusively_payable_by_cheap_gate(cost: &Option<AbilityCost>) -> bool {
    match cost {
        None => true,
        Some(inner) => {
            (has_tap_component(cost) || has_untap_component(cost))
                && inner.all_components_cheap_gate_covered()
        }
    }
}

/// CR 701.21: True when paying this ability's cost sacrifices a permanent
/// (the source itself or another). Matches a bare `Sacrifice` cost and a
/// `Sacrifice` nested inside a `Composite`, for any target filter.
fn cost_includes_sacrifice(cost: &Option<AbilityCost>) -> bool {
    cost_has_component(cost, |c| matches!(c, AbilityCost::Sacrifice(_)))
}

/// CR 605.1a + CR 118.3: the most a player's mana abilities do with objects
/// other than their own source, for holding objects for another leg of a cost.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum OtherObjectUse {
    #[default]
    None,
    /// Some cost taps another object (Springleaf Drum).
    Taps,
    /// Some cost sacrifices, exiles or returns another object (Ashnod's Altar,
    /// Krark-Clan Ironworks, Priest of Yawgmoth).
    Consumes,
}

/// CR 106.1: whether some mana ability's amount reads the game state (Gaea's
/// Cradle class).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum ProductionAmount {
    #[default]
    Fixed,
    BoardDependent,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct ManaAbilityReach {
    pub(crate) other_objects: OtherObjectUse,
    pub(crate) production: ProductionAmount,
}

/// CR 601.2g + CR 118.3: zero-clone, zero-static-scan summary of whether
/// `player` controls any manual-window mana producer or life-gaining mana
/// source. Used by standalone cold `activation_block_reasons` read-outs to
/// distinguish a conclusively unaffordable cost from an inconclusive one when
/// no cached verdict settles it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ColdManualWindowPresence {
    /// CR 601.2g: a permanent carrying an activatable (non-tap, non-untap
    /// cost) mana ability could be activated during the payment window.
    pub(crate) has_choice_mana_producer: bool,
    /// CR 601.2g + CR 119.3: the permanents with a ready mana ability that also
    /// gains their controller life.
    pub(crate) life_gain_mana_source: ColdLifeGainManaSources,
}

/// CR 601.2g + CR 119.3: the life-gaining mana sources `player` controls, as far
/// as a cold read-out tells them apart: it excludes the source it is asking
/// about, so one source keeps its id, and two are always one besides it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ColdLifeGainManaSources {
    None,
    Only(ObjectId),
    Several,
}

impl ColdLifeGainManaSources {
    /// CR 601.2g: whether a life-gaining source other than `source_id` exists,
    /// i.e. the window could still pay a life component via a different
    /// permanent even though the source under evaluation cannot.
    pub(crate) fn has_other_than(&self, source_id: ObjectId) -> bool {
        match self {
            ColdLifeGainManaSources::None => false,
            ColdLifeGainManaSources::Only(source) => *source != source_id,
            ColdLifeGainManaSources::Several => true,
        }
    }

    /// These sources with `source_id` among them.
    fn with(self, source_id: ObjectId) -> Self {
        match self {
            ColdLifeGainManaSources::None => ColdLifeGainManaSources::Only(source_id),
            ColdLifeGainManaSources::Only(source) if source == source_id => self,
            ColdLifeGainManaSources::Only(_) | ColdLifeGainManaSources::Several => {
                ColdLifeGainManaSources::Several
            }
        }
    }
}

impl ColdManualWindowPresence {
    /// CR 601.2g + CR 118.3: scan the battlefield once, without cloning state,
    /// for the two presence facts a cold display read-out needs. A mana ability
    /// whose cost has no tap/untap component is activatable during the window
    /// (CR 605.3a); a mana ability that also gains its controller life is a
    /// life source.
    pub(crate) fn compute(state: &GameState, player: PlayerId) -> Self {
        let gates = mana_abilities::ManaActivationGates::compute(state);
        let mut has_choice_mana_producer = false;
        let mut life_gain_mana_source = ColdLifeGainManaSources::None;
        // Choice producers (non-tap / choice-required abilities) are the ones
        // that can be activated during the payment window.
        for (object_id, index) in player_choice_mana_abilities_for_payment(state, player) {
            let Some(ability) = state
                .objects
                .get(&object_id)
                .and_then(|obj| obj.abilities.get(index))
            else {
                continue;
            };
            if !player_choice_mana_ability_passes_screen(
                state, player, object_id, index, ability, &gates,
            ) {
                continue;
            }
            has_choice_mana_producer = true;
        }
        // Life-gaining mana sources include plain tap abilities (Pristine
        // Talisman), so scan every ready mana ability, not only the choice ones.
        for &object_id in &state.battlefield {
            let Some(obj) = state.objects.get(&object_id) else {
                continue;
            };
            if obj.zone != Zone::Battlefield || obj.controller != player {
                continue;
            }
            for ability in obj.abilities.iter() {
                if ability.kind != AbilityKind::Activated
                    || !mana_abilities::is_mana_ability(ability)
                {
                    continue;
                }
                if has_tap_component(&ability.cost) && obj.tapped {
                    continue;
                }
                if !mana_ability_gains_controller_life(ability) {
                    continue;
                }
                life_gain_mana_source = life_gain_mana_source.with(object_id);
            }
        }
        ColdManualWindowPresence {
            has_choice_mana_producer,
            life_gain_mana_source,
        }
    }
}

pub(crate) fn player_mana_ability_reach(state: &GameState, player: PlayerId) -> ManaAbilityReach {
    let mut reach = ManaAbilityReach::default();
    let abilities = state
        .battlefield
        .iter()
        .filter_map(|id| state.objects.get(id))
        .filter(|obj| obj.controller == player)
        .flat_map(|obj| obj.abilities.iter())
        .filter(|ability| {
            ability.kind == AbilityKind::Activated && mana_abilities::is_mana_ability(ability)
        });
    for ability in abilities {
        let other_objects = if cost_consumes_other_object(&ability.cost) {
            OtherObjectUse::Consumes
        } else if cost_has_component(&ability.cost, |c| {
            // CR 701.26b: only a Tap-direction set cost consumes a tapped
            // resource for holding objects; an Untap cost untaps tapped
            // permanents instead.
            matches!(
                c,
                AbilityCost::TapCreatures {
                    direction: TapStateChange::Tap,
                    ..
                }
            )
        }) {
            OtherObjectUse::Taps
        } else {
            OtherObjectUse::None
        };
        reach.other_objects = reach.other_objects.max(other_objects);
        if let Effect::Mana { produced, .. } = &*ability.effect {
            produced.for_each_quantity_expr(&mut |quantity| {
                if !matches!(quantity, QuantityExpr::Fixed { .. }) {
                    reach.production = ProductionAmount::BoardDependent;
                }
            });
        }
    }
    reach
}

/// CR 605.1a + CR 118.3: the hand and graveyard cards the costs of `player`'s
/// battlefield mana abilities could consume (Rubble Rouser's graveyard exile,
/// Skirge Familiar's discard), for holding cards for another leg of a cost.
/// Whether an ability can be activated now isn't asked: a larger set only costs
/// the caller more probes.
pub(crate) fn mana_ability_card_fodder(
    state: &GameState,
    player: PlayerId,
) -> std::collections::HashSet<ObjectId> {
    state
        .battlefield
        .iter()
        .filter_map(|id| state.objects.get(id))
        .filter(|obj| obj.controller == player)
        .flat_map(|obj| {
            obj.abilities
                .iter()
                .filter(|ability| {
                    ability.kind == AbilityKind::Activated
                        && mana_abilities::is_mana_ability(ability)
                })
                .filter_map(|ability| ability.cost.as_ref())
                .flat_map(|cost| {
                    super::cost_payability::object_cost_candidates(state, player, obj.id, cost)
                })
        })
        .filter(|id| {
            state
                .objects
                .get(id)
                .is_some_and(|card| matches!(card.zone, Zone::Hand | Zone::Graveyard))
        })
        .collect()
}

/// CR 118.3: whether paying this cost sacrifices, exiles or returns an object
/// other than the ability's source.
fn cost_consumes_other_object(cost: &Option<AbilityCost>) -> bool {
    cost_has_component(cost, |c| match c {
        AbilityCost::Sacrifice(cost) => cost.target != TargetFilter::SelfRef,
        AbilityCost::Exile { filter, .. } | AbilityCost::ReturnToHand { filter, .. } => {
            !matches!(filter, Some(TargetFilter::SelfRef))
        }
        _ => false,
    })
}

/// Fold an `Option<u16>` sum with saturation and non-fixed poisoning.
/// Threading this as a small private helper keeps the recursive walker and
/// the composite-cost loop in sync: any `None` contribution collapses the
/// accumulator to `None` forever, matching "unknown amount poisons the sum."
fn fold_amount(acc: Option<u16>, rhs: Option<u16>) -> Option<u16> {
    match (acc, rhs) {
        (Some(a), Some(b)) => Some(a.saturating_add(b)),
        _ => None,
    }
}

/// Collapse a `QuantityExpr` to a fixed `u16` amount if possible. Any
/// non-`Fixed` shape (Ref / DivideRounded / Offset / Multiply / …) returns
/// `None` — the caller treats that as "unknown amount, poison the sum."
fn quantity_expr_to_fixed_amount(expr: &QuantityExpr) -> Option<u16> {
    match expr {
        QuantityExpr::Fixed { value } => Some((*value).clamp(0, u16::MAX as i32) as u16),
        _ => None,
    }
}

/// Returns `Some(amount)` iff the cost contains a `PayLife` component.
/// The inner `Option<u16>` is `Some(n)` when the cost's `QuantityExpr`
/// collapses to a fixed value and `None` when it is dynamic. Returns
/// `None` (outer) when no `PayLife` component exists anywhere in the cost.
///
/// If a (hypothetical) `Composite` cost contains multiple `PayLife`
/// components, fixed amounts are summed; any dynamic component poisons
/// the total to `None` — mirroring the chain walker's semantics.
fn cost_life_payment_amount(cost: &Option<AbilityCost>) -> Option<Option<u16>> {
    match cost {
        Some(AbilityCost::PayLife { amount }) => Some(quantity_expr_to_fixed_amount(amount)),
        Some(AbilityCost::Composite { costs }) => {
            let mut found = false;
            let mut total: Option<u16> = Some(0);
            for c in costs {
                if let AbilityCost::PayLife { amount } = c {
                    found = true;
                    total = fold_amount(total, quantity_expr_to_fixed_amount(amount));
                }
            }
            found.then_some(total)
        }
        _ => None,
    }
}

/// Contribution of a single `Effect` to the controller-harm amount.
/// `None` = not a controller-harming effect; `Some(None)` = harming but
/// amount is dynamic (poisons the caller's sum); `Some(Some(n))` = fixed
/// amount `n`.
///
/// CR 605.3b: A mana ability's continuation effects resolve inline as part
/// of the same resolution. A `DealDamage`/`LoseLife` effect scoped to
/// `Controller` therefore hits the activator atomically.
fn effect_controller_harm_amount(effect: &Effect) -> Option<Option<u16>> {
    match effect {
        Effect::DealDamage {
            target: TargetFilter::Controller,
            amount,
            ..
        } => Some(quantity_expr_to_fixed_amount(amount)),
        Effect::LoseLife {
            target: None | Some(TargetFilter::Controller),
            amount,
        } => Some(quantity_expr_to_fixed_amount(amount)),
        _ => None,
    }
}

/// Walk a mana ability's continuation graph summing controller-harm amounts.
///
/// Returns `Some(Some(n))` when one or more controller-harming effects are
/// found and all their amounts are fixed (summed into `n`); `Some(None)`
/// when one is found but any amount is dynamic; `None` when no harming
/// effect exists anywhere in the chain.
///
/// Note: currently only visits `sub_ability` and `else_ability` branches.
/// Modal / `repeat_for` branches are out of scope for this helper — if the
/// parser ever emits them as children of a mana ability, this function must
/// be extended.
fn chain_harms_controller_amount(ability: &AbilityDefinition) -> Option<Option<u16>> {
    fn walk(ability: &AbilityDefinition, acc: &mut (bool, Option<u16>)) {
        if let Some(contribution) = effect_controller_harm_amount(&ability.effect) {
            acc.0 = true;
            acc.1 = fold_amount(acc.1, contribution);
        }
        if let Some(sub) = ability.sub_ability.as_deref() {
            walk(sub, acc);
        }
        if let Some(other) = ability.else_ability.as_deref() {
            walk(other, acc);
        }
    }
    let mut acc = (false, Some(0_u16));
    walk(ability, &mut acc);
    acc.0.then_some(acc.1)
}

/// CR 605.3b + CR 119.3: True iff resolving this ability makes its controller
/// gain life — a controller-scoped `GainLife` anywhere in its effect chain
/// (Pristine Talisman: "{T}: Add {C}. You gain 1 life."). Presence only: the
/// amount is what actually resolving the ability gains. Visits the same
/// `sub_ability` / `else_ability` links as [`chain_harms_controller_amount`].
pub(crate) fn mana_ability_gains_controller_life(ability: &AbilityDefinition) -> bool {
    fn walk(ability: &AbilityDefinition) -> bool {
        matches!(
            *ability.effect,
            Effect::GainLife {
                player: TargetFilter::Controller,
                ..
            }
        ) || ability.sub_ability.as_deref().is_some_and(walk)
            || ability.else_ability.as_deref().is_some_and(walk)
    }
    walk(ability)
}

/// CR 605.3b: Returns `true` iff the continuation chain (sub_ability /
/// else_ability) contains any effect other than `Effect::Mana`.
///
/// Top-level `ability.effect` is the mana production itself and is never
/// inspected here — only the chain links. A non-mana effect anywhere in the
/// transitive sub-graph means the activation commits irreversible state and
/// should not be marked undoable.
fn chain_has_non_mana_effect(ability: &AbilityDefinition) -> bool {
    fn walk(ability: &AbilityDefinition) -> bool {
        if !matches!(*ability.effect, Effect::Mana { .. }) {
            return true;
        }
        if let Some(sub) = ability.sub_ability.as_deref() {
            if walk(sub) {
                return true;
            }
        }
        if let Some(other) = ability.else_ability.as_deref() {
            if walk(other) {
                return true;
            }
        }
        false
    }
    if let Some(sub) = ability.sub_ability.as_deref() {
        if walk(sub) {
            return true;
        }
    }
    if let Some(other) = ability.else_ability.as_deref() {
        if walk(other) {
            return true;
        }
    }
    false
}

/// CR 605.3b: Single classification authority for a mana ability's penalty axis.
///
/// Precedence, when multiple categories apply:
///   Sacrifice > PayLife > Damage/LoseLife > HasIrreversibleContinuation > None
/// This matches the auto-tap tier order: an ability that both sacrifices
/// itself and pays life (no known printed card, but hypothetically allowed)
/// is classified by the worst category that applies. The
/// `HasIrreversibleContinuation` arm is the conservative catch-all for chain
/// shapes whose semantics we don't otherwise classify (depletion-counter
/// lands, self-haste lands, `Effect::Unimplemented` tails, etc.) — assumed
/// to commit irreversible state so they aren't offered as undoable.
pub(crate) fn mana_ability_penalty(ability: &AbilityDefinition) -> ManaSourcePenalty {
    if cost_includes_sacrifice(&ability.cost) {
        return ManaSourcePenalty::Sacrifices;
    }
    if let Some(fixed_amount) = cost_life_payment_amount(&ability.cost) {
        return ManaSourcePenalty::PaysLifeOnActivation { fixed_amount };
    }
    if let Some(fixed_amount) = chain_harms_controller_amount(ability) {
        return ManaSourcePenalty::DealsDamageOnResolution { fixed_amount };
    }
    // CR 106.4: A recipient choice can deposit mana in another player's
    // pool, which the activator's single-pool undo cannot refund.
    if chain_has_non_mana_effect(ability)
        || crate::types::ability::chosen_player_mana_production(ability).is_some()
    {
        return ManaSourcePenalty::HasIrreversibleContinuation;
    }
    ManaSourcePenalty::None
}

/// CR 603.2e + CR 701.26: Controller-harm amount from a self-referential
/// `TriggerMode::Taps` sibling trigger on `object_id` — City of Brass prints
/// its self-damage as a *separate* "Whenever this land becomes tapped, it
/// deals 1 damage to you" triggered ability (fires on ANY tap, not only a mana
/// activation), rather than folding the damage into the mana ability's own
/// resolution chain the way painlands do (Adarkar Wastes: "{T}: Add {W} or
/// {U}. This land deals 1 damage to you." is ONE ability). Tarnished Citadel
/// likewise has a mana penalty, but its colored mana ability embeds the damage
/// in its own chain. `mana_ability_penalty` only walks a mana ability's own
/// chain, so it never sees City of Brass's sibling trigger.
///
/// Returns `Some(amount)` when at least one such trigger is found (summed the
/// same way `chain_harms_controller_amount` sums a single chain), `None` when
/// the object carries no self-referential harmful `Taps` trigger.
fn object_self_tap_harm_amount(state: &GameState, object_id: ObjectId) -> Option<Option<u16>> {
    let obj = state.objects.get(&object_id)?;
    let source_context = trigger_source_context_for_latch(state, obj);
    let mut harm_amounts = obj
        .trigger_definitions
        .iter_all()
        .map(|entry| entry.definition())
        .filter(|trigger| trigger.mode == TriggerMode::Taps)
        .filter(|trigger| {
            trigger.valid_card.as_ref().is_none_or(|filter| {
                super::trigger_matchers::target_filter_matches_object(
                    state,
                    object_id,
                    filter,
                    &source_context,
                )
            })
        })
        .filter_map(|trigger| trigger.execute.as_deref())
        .filter_map(chain_harms_controller_amount)
        .peekable();
    harm_amounts.peek()?;
    Some(harm_amounts.fold(Some(0_u16), fold_amount))
}

/// CR 605.3b: Single classification authority for a mana-source OBJECT's full
/// penalty axis — [`mana_ability_penalty`]'s ability-chain classification
/// merged with any self-referential `Taps` sibling trigger that harms the
/// controller ([`object_self_tap_harm_amount`]). This is the version every
/// real consumer (auto-tap sort, the priority-meaningful gate,
/// `UntapLandForMana` undoability) must call instead of `mana_ability_penalty`
/// directly, so a City-of-Brass-shaped card can never be misclassified as
/// `None` just because its damage lives on a sibling trigger instead of the
/// mana ability's own chain.
///
/// A `Sacrifices`/`PaysLifeOnActivation` classification from the ability's own
/// chain is already worse than or equal to anything a sibling `Taps` trigger
/// could add, so those short-circuit unchanged. Otherwise, a sibling harm
/// amount folds into (or replaces) `DealsDamageOnResolution`.
pub(crate) fn object_mana_ability_penalty(
    state: &GameState,
    object_id: ObjectId,
    ability: &AbilityDefinition,
) -> ManaSourcePenalty {
    let own = mana_ability_penalty(ability);
    if !has_tap_component(&ability.cost) {
        return own;
    }
    if matches!(
        own,
        ManaSourcePenalty::Sacrifices | ManaSourcePenalty::PaysLifeOnActivation { .. }
    ) {
        return own;
    }
    match object_self_tap_harm_amount(state, object_id) {
        Some(sibling_amount) => ManaSourcePenalty::DealsDamageOnResolution {
            fixed_amount: match own {
                ManaSourcePenalty::DealsDamageOnResolution { fixed_amount } => {
                    fold_amount(fixed_amount, sibling_amount)
                }
                _ => sibling_amount,
            },
        },
        None => own,
    }
}

/// CR 118.1 + CR 605.3b: True when activating this mana-source row costs or does
/// more than tapping its source for mana. That is a classified penalty
/// ([`ManaSourcePenalty`]: damage, life, an irreversible rider, a sacrifice), or
/// any cost component other than `{T}`: a mana sub-cost (filter lands),
/// exert (CR 701.43a), sacrifice (CR 701.21a), life, energy, counters, tapping
/// other permanents, and every future cost kind. Deny-by-default: only `{T}`
/// counts as free, so an unclassified cost is a drawback.
///
/// The basic-land intrinsic row (`ability_index: None`, CR 305.6) is free. A row
/// whose ability no longer exists is treated as a drawback, so it can never
/// stand in as a source's drawback-free alternative.
///
/// Auto-pay uses this to prefer a source's drawback-free row when a plan built
/// from such rows pays the whole cost (see `casting_costs::choose_auto_tap_plan`).
pub(crate) fn mana_source_option_has_drawback(
    state: &GameState,
    option: &ManaSourceOption,
) -> bool {
    option.penalty != ManaSourcePenalty::None || !mana_source_option_costs_only_tap(state, option)
}

/// CR 305.6: the intrinsic basic-land ability costs only a tap.
pub(crate) fn mana_source_option_costs_only_tap(
    state: &GameState,
    option: &ManaSourceOption,
) -> bool {
    let Some(ability_index) = option.ability_index else {
        return true;
    };
    state
        .objects
        .get(&option.object_id)
        .and_then(|object| object.abilities.get(ability_index))
        .is_some_and(|ability| ability.cost.as_ref().is_none_or(cost_is_tap_only))
}

/// CR 605.1b + CR 605.3b: True when some `TapsForMana` triggered mana ability on
/// the battlefield does more on resolution than add mana. Such an ability
/// resolves inline whenever a permanent it matches is tapped for mana, so then
/// even a source without a [`mana_source_option_has_drawback`] drawback can
/// change more than the mana pool when tapped.
pub(crate) fn taps_for_mana_trigger_has_non_mana_effect(state: &GameState) -> bool {
    taps_for_mana_trigger_sources(state).iter().any(|id| {
        state.objects.get(id).is_some_and(|obj| {
            obj.trigger_definitions
                .iter_all()
                .map(|entry| entry.definition())
                .filter(|trigger| trigger.mode == TriggerMode::TapsForMana)
                .any(|trigger| {
                    trigger.execute.as_deref().is_some_and(|execute| {
                        !matches!(*execute.effect, Effect::Mana { .. })
                            || mana_ability_penalty(execute) != ManaSourcePenalty::None
                    })
                })
        })
    })
}

/// CR 119.3 (life) / CR 120.3 (damage → life loss): The benefit twin of
/// [`effect_controller_harm_amount`]. Returns `true` iff a single `Effect`
/// favors the player who caused the trigger (the tapper): opponent-scoped
/// damage / life loss, or controller-scoped life gain. Presence-only (no amount)
/// — a mana-tap hold is a hold-on-presence decision, not a value sum.
///
/// Exact AST shapes (verified against `types/ability.rs`): opponent scope is
/// `TargetFilter::Typed(TypedFilter { controller: Some(ControllerRef::Opponent),
/// .. })`; the bare `TargetFilter::Opponent` variant identifies an announcing
/// player for opponent-choice target slots and is intentionally not a damage
/// scope. `DamageEachPlayer { player_filter: Opponent }` is Zhur-Taa Druid's live
/// shape. `GainLife.player` is a `TargetFilter` that serde-defaults to
/// `Controller` (never `None` in the AST). Everything else — self /
/// triggering-player scope, `Unimplemented`, `GenericEffect`, and every unmodeled
/// shape — falls through the documented default arm to `false` (default-pass).
/// Broadening beyond CR 119 / CR 120 is a deliberate follow-up.
fn effect_benefits_trigger_controller(effect: &Effect) -> bool {
    matches!(
        effect,
        Effect::DamageEachPlayer {
            player_filter: PlayerFilter::Opponent,
            ..
        } | Effect::DealDamage {
            target: TargetFilter::Typed(TypedFilter {
                controller: Some(ControllerRef::Opponent),
                ..
            }),
            ..
        } | Effect::LoseLife {
            target: Some(TargetFilter::Typed(TypedFilter {
                controller: Some(ControllerRef::Opponent),
                ..
            })),
            ..
        } | Effect::GainLife {
            player: TargetFilter::Controller,
            ..
        }
    )
}

/// CR 603.2: Walk a trigger's `execute` continuation graph (top effect plus the
/// `sub_ability` / `else_ability` links, mirroring `chain_harms_controller_amount`)
/// and return `true` iff any link's effect benefits the trigger's controller. A
/// trigger with no `execute` chain benefits no one.
pub(crate) fn trigger_chain_benefits_controller(trigger: &TriggerDefinition) -> bool {
    fn walk(ability: &AbilityDefinition) -> bool {
        if effect_benefits_trigger_controller(&ability.effect) {
            return true;
        }
        if let Some(sub) = ability.sub_ability.as_deref() {
            if walk(sub) {
                return true;
            }
        }
        if let Some(other) = ability.else_ability.as_deref() {
            if walk(other) {
                return true;
            }
        }
        false
    }
    trigger.execute.as_deref().is_some_and(walk)
}

/// CR 605.1b (+ CR 603.3): True when `trigger` is a *non-mana* tap-triggered
/// ability — mode `TapsForMana`, `ManaAbilityProduced`, or `ManaAdded` whose `execute` chain contains
/// any effect other than mana production.
///
/// When no link of that chain adds mana, the trigger fails CR 605.1b and goes on
/// the stack, using a priority window (CR 605.5a, CR 603.3); that stack use is why
/// a beneficial one is worth holding for. When the chain also adds mana
/// (Overabundance, Barbflare Gremlin, Winter's Night) it is a triggered mana
/// ability that resolves immediately without the stack (CR 605.1, CR 605.4a), and
/// this predicate over-approximates it; no such printed chain passes
/// [`trigger_chain_benefits_controller`], so no hold decision reads the
/// over-approximation. A whole-`Effect::Mana` chain (the aura mana-fixing case:
/// Utopia Sprawl, Fertile Ground) is excluded — mirrors
/// `chain_has_non_mana_effect`, but here the top-level `execute.effect` is also
/// inspected (it carries the trigger's own effect, not mana production).
pub(crate) fn is_non_mana_tap_trigger(trigger: &TriggerDefinition) -> bool {
    matches!(
        trigger.mode,
        TriggerMode::TapsForMana | TriggerMode::ManaAbilityProduced | TriggerMode::ManaAdded
    ) && trigger.execute.as_deref().is_some_and(|execute| {
        !matches!(*execute.effect, Effect::Mana { .. }) || chain_has_non_mana_effect(execute)
    })
}

/// CR 605.1b: Battlefield permanents controlled by `player` that carry a
/// *beneficial* non-mana tap trigger — one that both [`is_non_mana_tap_trigger`]
/// (uses the stack) and [`trigger_chain_benefits_controller`] (favors the
/// tapper). This is the clone-free stage-1 AST gate for the G1 beneficial
/// mana-tap hold: a linear battlefield walk with early-out, no state clones.
pub(crate) fn beneficial_non_mana_tap_trigger_sources(
    state: &GameState,
    player: PlayerId,
) -> Vec<ObjectId> {
    state
        .battlefield
        .iter()
        .copied()
        .filter(|object_id| {
            state.objects.get(object_id).is_some_and(|obj| {
                obj.controller == player
                    && obj.trigger_definitions.iter_all().any(|entry| {
                        let trigger = entry.definition();
                        is_non_mana_tap_trigger(trigger)
                            && trigger_chain_benefits_controller(trigger)
                    })
            })
        })
        .collect()
}

/// Return all currently activatable tap-mana options for a land.
///
/// This is used by legal action generation and auto-pay. It evaluates supported
/// activation restrictions (currently land-subtype control clauses) and returns
/// one or more candidate colors for the source.
pub fn activatable_land_mana_options(
    state: &GameState,
    object_id: ObjectId,
    controller: PlayerId,
) -> Vec<ManaSourceOption> {
    land_mana_options(
        state,
        object_id,
        controller,
        true,
        ManaPayabilityMode::Current,
        None,
        None,
    )
}

pub(crate) fn activatable_land_mana_options_indexed_gated(
    state: &GameState,
    object_id: ObjectId,
    controller: PlayerId,
    aura_sources: &[ObjectId],
    gates: &mana_abilities::ManaActivationGates,
) -> Vec<ManaSourceOption> {
    land_mana_options(
        state,
        object_id,
        controller,
        true,
        ManaPayabilityMode::Current,
        Some(aura_sources),
        Some(gates),
    )
}

/// Auto-tap land mana options for the board-global cost sweep. The sweep
/// precomputes the TapsForMana trigger-source list once
/// (`taps_for_mana_trigger_sources`) and threads it through each land, avoiding
/// a per-land full-battlefield scan. Byte-identical to a per-land form.
#[cfg(test)]
pub(crate) fn auto_tap_land_mana_options_indexed(
    state: &GameState,
    object_id: ObjectId,
    controller: PlayerId,
    aura_sources: &[ObjectId],
) -> Vec<ManaSourceOption> {
    auto_tap_land_mana_options_indexed_gated(state, object_id, controller, aura_sources, None)
}

pub(crate) fn auto_tap_land_mana_options_indexed_gated(
    state: &GameState,
    object_id: ObjectId,
    controller: PlayerId,
    aura_sources: &[ObjectId],
    gates: Option<&mana_abilities::ManaActivationGates>,
) -> Vec<ManaSourceOption> {
    land_mana_options(
        state,
        object_id,
        controller,
        true,
        ManaPayabilityMode::Planning,
        Some(aura_sources),
        gates,
    )
}

/// Return display pips for a land based on mana abilities that are currently
/// available under game-state conditions.
///
/// Unlike `activatable_land_mana_options`, this ignores tapped state so frame
/// pips remain stable while permanents are tapped. Each pip mirrors a
/// `ManaProduction` variant so colorless and commander-identity producers
/// reach the frontend with full fidelity (a previous `Vec<ManaColor>` shape
/// silently dropped both classes).
pub fn display_land_mana_pips(
    state: &GameState,
    object_id: ObjectId,
    controller: PlayerId,
) -> Vec<ManaPip> {
    let Some(obj) = state.objects.get(&object_id) else {
        return Vec::new();
    };
    if obj.zone != Zone::Battlefield || obj.controller != controller {
        return Vec::new();
    }
    if !obj.card_types.core_types.contains(&CoreType::Land) {
        return Vec::new();
    }

    let mut pips: Vec<ManaPip> = Vec::new();
    let push = |pips: &mut Vec<ManaPip>, pip: ManaPip| {
        if !pips.contains(&pip) {
            pips.push(pip);
        }
    };

    let mut had_explicit_mana_ability = false;
    for (ability_index, ability) in obj.abilities.iter().enumerate() {
        if ability.kind != AbilityKind::Activated || !mana_abilities::is_mana_ability(ability) {
            continue;
        }
        if !has_tap_component(&ability.cost) {
            continue;
        }
        if !activation_condition_satisfied(state, controller, object_id, ability_index, ability) {
            continue;
        }
        let Effect::Mana { produced, .. } = &*ability.effect else {
            continue;
        };
        had_explicit_mana_ability = true;
        // CR 106.1 / CR 106.4 / CR 903.4: Exhaustively project every
        // ManaProduction variant into typed display pips. No wildcard arm —
        // future variants force this match to be updated.
        match produced {
            // CR 106.1a: Each named color becomes its own pip.
            ManaProduction::Fixed { colors, .. } => {
                for color in colors {
                    push(&mut pips, ManaPip::Color(*color));
                }
            }
            // CR 106.1b: Pure colorless producer (e.g., War Room, Wastes).
            ManaProduction::Colorless { .. } => {
                push(&mut pips, ManaPip::Colorless);
            }
            // CR 106.1: Mixed colorless + colored (Ravnica bounce lands).
            ManaProduction::Mixed {
                colorless_count,
                colors,
            } => {
                if *colorless_count > 0 {
                    push(&mut pips, ManaPip::Colorless);
                }
                for color in colors {
                    push(&mut pips, ManaPip::Color(*color));
                }
            }
            // CR 106.4: One color picked from the listed set per activation.
            ManaProduction::AnyOneColor { color_options, .. } => {
                push(&mut pips, ManaPip::OneOfColors(color_options.clone()));
            }
            // CR 106.4: Each unit independently chosen across the listed set.
            ManaProduction::AnyCombination { color_options, .. } => {
                push(
                    &mut pips,
                    ManaPip::CombinationOfColors(color_options.clone()),
                );
            }
            // CR 106.1a: Display the chosen color when available. If the
            // ability also has a fixed alternative ("{G} or one mana of the
            // chosen color"), show both available mana choices.
            ManaProduction::ChosenColor {
                fixed_alternative, ..
            } => match (fixed_alternative, obj.chosen_color()) {
                (None, None) => {
                    push(&mut pips, ManaPip::OneOfColors(ManaColor::ALL.to_vec()));
                }
                _ => {
                    for mana_type in
                        chosen_color_mana_type_options(state, object_id, *fixed_alternative)
                    {
                        if let Some(color) = mana_type_to_color(mana_type) {
                            push(&mut pips, ManaPip::Color(color));
                        }
                    }
                }
            },
            // CR 106.1b + CR 106.5: Engine-set noted type (Jeweled Amulet class).
            // Unreachable in practice today — no printed land has this
            // mechanic — but display the noted type when present, mirroring
            // `ChoiceAmongExiledColors`'s "compute, push if non-empty" shape.
            ManaProduction::NotedType { .. } => {
                if let Some(mana_type) = super::effects::mana::noted_mana_type_for(state, object_id)
                {
                    if let Some(color) = mana_type_to_color(mana_type) {
                        push(&mut pips, ManaPip::Color(color));
                    } else {
                        push(&mut pips, ManaPip::Colorless);
                    }
                }
            }
            // CR 106.7 + CR 106.1b / CR 105.1: surface the clause's option set
            // (Reflecting Pool class: the full type union, Colorless included;
            // Exotic Orchard / Gond Gate class: colors only) as a per-unit
            // choice. The colored options emit one `OneOfColors` pip; a
            // Colorless option emits a separate `Colorless` pip so the frame
            // faithfully shows the full option set. A cost-referent form ("the
            // sacrificed land") has no referent until activation, so it shows
            // no pips.
            ManaProduction::AnyProduceableBy {
                measure,
                land_filter,
                ..
            } => {
                let types = could_produce::options_for_clause(
                    state,
                    *measure,
                    land_filter,
                    controller,
                    object_id,
                    None,
                );
                let colors: Vec<ManaColor> = types
                    .iter()
                    .copied()
                    .filter_map(mana_type_to_color)
                    .collect();
                if !colors.is_empty() {
                    push(&mut pips, ManaPip::OneOfColors(colors));
                }
                if types.contains(&ManaType::Colorless) {
                    push(&mut pips, ManaPip::Colorless);
                }
            }
            // CR 605.1a + CR 406.1: Colors of cards exiled-with this source.
            ManaProduction::ChoiceAmongExiledColors { source } => {
                let colors = super::effects::mana::exiled_color_options(state, *source, object_id);
                let colors: Vec<ManaColor> =
                    colors.into_iter().filter_map(mana_type_to_color).collect();
                if !colors.is_empty() {
                    push(&mut pips, ManaPip::OneOfColors(colors));
                }
            }
            // CR 605.3b + CR 106.1a: Filter lands — emit each combination's
            // colors as the union of its component colors.
            ManaProduction::ChoiceAmongCombinations { options } => {
                let mut union: Vec<ManaColor> = Vec::new();
                for combo in options {
                    for color in combo {
                        if !union.contains(color) {
                            union.push(*color);
                        }
                    }
                }
                if !union.is_empty() {
                    push(&mut pips, ManaPip::OneOfColors(union));
                }
            }
            // CR 903.4 + CR 903.4f: Defer pip color resolution to the
            // frontend, which reads `commander_color_identity` off the
            // controller. Encoding as a typed variant preserves the
            // "commander identity" semantic across the wire.
            ManaProduction::AnyInCommandersColorIdentity { .. } => {
                push(&mut pips, ManaPip::AnyInCommandersIdentity);
            }
            // CR 106.1 + CR 109.1: Faeburrow-style "one of each color among
            // permanents you control".
            ManaProduction::DistinctColorsAmongPermanents { filter } => {
                let colors = super::effects::mana::distinct_colors_among_permanents(
                    state, None, object_id, filter,
                );
                if !colors.is_empty() {
                    push(&mut pips, ManaPip::CombinationOfColors(colors));
                }
            }
            // CR 106.1: Determine distinct colors among matching permanents to display
            // pips.
            ManaProduction::AnyOneColorAmongPermanents { filter, .. } => {
                let colors = super::effects::mana::distinct_colors_among_permanents(
                    state, None, object_id, filter,
                );
                if !colors.is_empty() {
                    push(&mut pips, ManaPip::OneOfColors(colors));
                }
            }
            // CR 106.1 + CR 202.2c: Omnath, Locus of All — colors are read from a
            // target object resolved at trigger-resolution time, not from this
            // permanent's frame, so there is no static pip to display here.
            ManaProduction::AnyCombinationOfObjectColors { .. } => {}
            // CR 603.7c + CR 106.3: Resolves only inside a TapsForMana
            // trigger; outside a trigger context there is no pre-resolution
            // pip to display, so contribute nothing.
            ManaProduction::TriggerEventManaType => {}
        }
    }

    // Legacy fallback for basic-land subtype-only objects with no explicit
    // mana ability (matches the basic-subtype fallback in `land_mana_options`).
    if !had_explicit_mana_ability {
        if let Some(mana_type) = obj
            .card_types
            .subtypes
            .iter()
            .find_map(|s| mana_payment::land_subtype_to_mana_type(s))
        {
            match mana_type_to_color(mana_type) {
                Some(color) => push(&mut pips, ManaPip::Color(color)),
                None => push(&mut pips, ManaPip::Colorless),
            }
        }
    }

    // CR 605.1b + CR 106.12a: include pips from TapsForMana-triggered auras
    // (Wild Growth, Fertile Ground, Utopia Sprawl, etc.) so the land frame
    // reflects its full tapped output.
    //
    // Each aura's choices drive the pip kind:
    // - Fixed (Wild Growth: {G}): one concrete pip, added without dedup so
    //   the frame shows two {G} symbols for Forest + Wild Growth.
    // - AnyOneColor (Fertile Ground: any color): a OneOfColors pip via the
    //   deduplicating `push` helper — same semantics as a City of Brass pip.
    for (_aura_id, aura_choices) in taps_for_mana_aura_bonus(state, object_id, controller) {
        if aura_choices.len() == 1 {
            // Fixed bonus: add a concrete pip for each mana type produced.
            for &mana_type in &aura_choices {
                match mana_type_to_color(mana_type) {
                    Some(color) => pips.push(ManaPip::Color(color)),
                    None => pips.push(ManaPip::Colorless),
                }
            }
        } else {
            // Choice bonus: emit OneOfColors (deduped) so the frame shows one
            // multi-color symbol rather than separate per-color pips.
            let colors: Vec<ManaColor> = aura_choices
                .iter()
                .filter_map(|&mt| mana_type_to_color(mt))
                .collect();
            if !colors.is_empty() {
                push(&mut pips, ManaPip::OneOfColors(colors));
            }
        }
    }

    pips
}

/// CR 605.1b: Return activatable tap-mana options for ANY untapped permanent.
/// CR 302.6: Creatures with summoning sickness cannot activate tap abilities.
///
/// Used by auto-pay affordability checks and AI candidate generation to include
/// non-land mana sources (mana dorks, Treasure tokens, mana artifacts).
pub fn activatable_mana_options(
    state: &GameState,
    object_id: ObjectId,
    controller: PlayerId,
) -> Vec<ManaSourceOption> {
    let Some(obj) = state.objects.get(&object_id) else {
        return Vec::new();
    };
    if obj.zone != Zone::Battlefield || obj.controller != controller || obj.tapped {
        return Vec::new();
    }
    // CR 602.5a + CR 302.6: Creatures with summoning sickness cannot activate tap abilities,
    // unless a CanActivateAbilitiesAsThoughHaste static (Tyvar) lifts the gate.
    if restrictions::summoning_sick_for_tap_ability(state, obj) {
        return Vec::new();
    }
    scan_mana_abilities(
        state,
        obj,
        object_id,
        controller,
        ManaPayabilityMode::Current,
        None,
    )
}

pub(crate) fn auto_tap_mana_options_gated(
    state: &GameState,
    object_id: ObjectId,
    controller: PlayerId,
    gates: Option<&mana_abilities::ManaActivationGates>,
) -> Vec<ManaSourceOption> {
    let Some(obj) = state.objects.get(&object_id) else {
        return Vec::new();
    };
    if obj.zone != Zone::Battlefield || obj.controller != controller {
        return Vec::new();
    }
    // CR 106.12 + CR 302.6: The tapped / summoning-sickness prefilter is only
    // valid for a `{T}` cost. A source whose sole payable mana ability is an
    // unambiguous self-sacrifice (Gold's "Sacrifice this token: Add one mana of
    // any color.") can pay even while tapped or summoning-sick, so we must not
    // discard it at the object level. When such an ability is present we fall
    // through to `scan_mana_abilities`; the per-ability `{T}` gate in
    // `is_active_tap_mana_ability` still rejects any tap-cost ability of a
    // tapped/summoning-sick source, so no `{T}` source leaks through.
    if obj.tapped && !object_has_tapless_self_sacrifice_mana_ability(obj) {
        return Vec::new();
    }
    if restrictions::summoning_sick_for_tap_ability(state, obj)
        && !object_has_tapless_self_sacrifice_mana_ability(obj)
    {
        return Vec::new();
    }
    let options = scan_mana_abilities(
        state,
        obj,
        object_id,
        controller,
        ManaPayabilityMode::Planning,
        gates,
    );
    if options.is_empty() {
        return options;
    }
    // The land sweep already carries its shared source list. Nonland rows
    // reuse the existing post-layer mode index rather than adding a full
    // battlefield scan per ordinary scalar source. Restored/unbuilt states
    // retain the authoritative scan fallback.
    let sources = match state.trigger_index.readiness {
        crate::types::game_state::DerivedIndexReadiness::Built => state
            .trigger_index
            .by_key
            .get(&crate::types::triggers::TriggerEventKey::TapsForMana)
            .map_or_else(Vec::new, |sources| sources.iter().copied().collect()),
        crate::types::game_state::DerivedIndexReadiness::Unbuilt => {
            taps_for_mana_trigger_sources(state)
        }
    };
    with_taps_for_mana_echo_options(state, controller, options, &sources)
}

/// CR 605.1a + CR 605.3 + CR 602.2b + CR 118.3a: Maximum *net* mana a
/// single battlefield object can contribute through one eligible tap-cost
/// (CR 107.5) or unambiguous self-sacrifice mana ability. The estimate
/// subtracts the activation's mana cost from gross production, floors the
/// result at zero, and then adds any aura bonus (CR 605.1b + CR 106.12a).
///
/// Counts multi-mana producers (Sol Ring, Ravnica bounce lands, `{T}: Add {C}
/// for each ~`) at their full output instead of a flat one-mana-per-producer
/// (`effect_payment_mana_capacity` and `phase-llm`'s board renderer read this
/// bound; `max_x_value` now uses `x_ceiling_mana_abilities`). Netting the
/// activation cost keeps cost-bearing sources (filter lands' `{1}, {T}: Add two
/// mana`) from overstating net available mana.
pub fn max_mana_yield(state: &GameState, object_id: ObjectId, controller: PlayerId) -> u32 {
    let Some(obj) = state.objects.get(&object_id) else {
        return 0;
    };
    if obj.zone != Zone::Battlefield || obj.controller != controller || obj.tapped {
        return 0;
    }
    // CR 602.5a + CR 302.6: Summoning-sick mana-creatures cannot tap for mana,
    // unless a CanActivateAbilitiesAsThoughHaste static (Tyvar) lifts the gate.
    if restrictions::summoning_sick_for_tap_ability(state, obj) {
        return 0;
    }

    #[expect(clippy::disallowed_methods, reason = "mana capacity search")]
    let explicit_max = obj
        .abilities
        .iter()
        .enumerate()
        .filter(|(idx, ability)| {
            is_active_tap_mana_ability(
                state,
                object_id,
                controller,
                *idx,
                ability,
                ManaPayabilityMode::Current,
                None,
            )
        })
        .filter_map(|(_, ability)| match &*ability.effect {
            Effect::Mana { .. } => {
                let gross = largest_sizing_resolution(state, ability, object_id, controller, None)
                    .map_or(0, |(_, gross)| gross);
                // Engine net-yield accounting: subtract the mana activation cost
                // paid (CR 602.2b + CR 118.3a) so cost-bearing sources such as
                // filter lands do not overstate net mana added.
                let activation_cost = mana_abilities::mana_sub_cost_of(&ability.cost)
                    .map_or(0, |cost| cost.mana_value());
                Some(gross.saturating_sub(activation_cost))
            }
            _ => None,
        })
        .max();

    let aura_bonus = land_tap_aura_bonus(state, obj, object_id, controller);

    match explicit_max {
        Some(amount) => amount + aura_bonus,
        // Fallback when an explicit mana ability exists in `activatable_mana_options`
        // without a sized `Effect::Mana` upper bound (note: `activatable_mana_options`
        // calls `scan_mana_abilities` and does not synthesize `CR 305.6` subtype-only
        // basic-land mana the way `land_mana_options` does).
        None if !activatable_mana_options(state, object_id, controller).is_empty() => {
            1 + aura_bonus
        }
        None => aura_bonus,
    }
}

/// CR 605.1b + CR 106.12a: add aura TapsForMana bonus to a land's yield
/// so `max_mana_yield` and `effect_payment_mana_capacity` account for Wild Growth etc.
/// Each outer element of `taps_for_mana_aura_bonus` is one aura that adds
/// exactly one mana unit; the inner vec holds the color alternatives (1 for
/// Fixed, N for AnyOneColor) — only the count of auras matters here.
/// Non-lands contribute no bonus.
fn land_tap_aura_bonus(
    state: &GameState,
    obj: &crate::game::game_object::GameObject,
    object_id: ObjectId,
    controller: PlayerId,
) -> u32 {
    if obj.card_types.core_types.contains(&CoreType::Land) {
        taps_for_mana_aura_bonus(state, object_id, controller).len() as u32
    } else {
        0
    }
}

/// Per-permanent upper bound of the mana obtainable for a resolution-time
/// effect payment (CR 118.1) via mana abilities (CR 605.3a), including the
/// TapsForMana aura bonus (CR 605.1b + CR 106.12a).
///
/// Colour-dependent sources (Nyx Lotus) are covered because
/// [`CapacityUse::Castability`] does not exclude them; they are sized at their
/// best colour, unlike [`x_ceiling_mana_abilities`]. Mana-multiplying
/// replacement effects are NOT included, same as the previous X-based bound.
/// This is the floor of `casting::effect_payment_ceiling` (which raises it with
/// the simulated production) and the input that sizes its probe.
/// Over-estimation is safe because the caller gates every offered amount
/// through the exact auto-tap affordability check.
///
/// The result is the larger of the feasible-capacity branch (adds non-tap
/// sources such as Treasure / KCI and colour-dependent sources, with the aura
/// bonus gated on the land's own usable capacity) and [`max_mana_yield`]
/// (includes its `activatable_mana_options` fallback and aura bonus).
pub(crate) fn effect_payment_mana_capacity(
    state: &GameState,
    object_id: ObjectId,
    controller: PlayerId,
) -> u32 {
    let Some(obj) = state.objects.get(&object_id) else {
        return 0;
    };
    let feasible = feasible_mana_capacity(state, object_id, controller, None);
    let aura_bonus = if feasible > 0 {
        land_tap_aura_bonus(state, obj, object_id, controller)
    } else {
        0
    };
    (feasible + aura_bonus).max(max_mana_yield(state, object_id, controller))
}

/// CR 117.1d + CR 601.2g: Maximum net mana this permanent could contribute via
/// **any** mana ability the controller could currently activate, including
/// non-tap-cost mana abilities (Sacrifice — KCI, Phyrexian Altar, Ashnod's
/// Altar; unrestricted discard costs; Pay Life; etc.).
///
/// Unlike [`max_mana_yield`], this is NOT restricted to abilities that include
/// `{T}` in their cost. It exists so the castability gate
/// ([`super::casting::can_feasibly_pay_mana_cost`]) and X-spell maximum
/// ([`super::casting_costs::max_x_value`]) can answer the question
/// "could the player feasibly pay this cost by activating mana abilities
/// **manually** during cost payment?" — not "could auto-tap alone cover this?".
///
/// This is a read-only feasibility scan. Auto-payment must continue to use
/// [`is_active_tap_mana_ability`] because the auto-tap
/// simulator can't auto-sacrifice or auto-discard.
//
// CR 117.1d: A player may activate a mana ability whenever a rule or effect
// asks for a mana payment (including during the spell's cost-payment step).
// CR 601.2g: After total cost is determined, the player has a chance to
// activate mana abilities before paying. Affordability must reflect what the
// player COULD pay manually, not only what the engine could auto-tap.
fn mana_ability_allowed_for_payment(
    ability: &AbilityDefinition,
    restrictions: &[ManaSpendRestriction],
    state: &GameState,
    object_id: ObjectId,
    payment_context: Option<&PaymentContext<'_>>,
) -> bool {
    // CR 304.5 + CR 605.1: Mana classification does not override printed timing limits.
    if ability
        .activation_restrictions
        .contains(&ActivationRestriction::AsInstant)
    {
        return false;
    }
    let Some(ctx) = payment_context else {
        return true;
    };
    super::effects::mana::resolve_restrictions(restrictions, state, object_id)
        .iter()
        .all(|restriction| restriction.allows(ctx))
}

/// Which payment estimate a mana capacity serves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CapacityUse {
    /// Castability: colored shards are assigned first, and a color chosen on
    /// activation is charged for what that color adds. Each permanent is
    /// credited one activation (#1234).
    Castability,
    /// An activation's manual window, which the exact witness
    /// (`casting::mana_ability_window_mana_witness`) then confirms: as
    /// an upper bound, not a plan: a mana ability with no tap is credited
    /// every activation its cost's supply allows (CR 605.3c), and each of a
    /// permanent's mana abilities is credited.
    ActivationWindow,
    /// CR 601.2g-h: an alternative cost's reservation probe. As `Castability`,
    /// except that a repeatable consuming mana ability (Ashnod's Altar) is sized
    /// by its eligible fuel; the probe's held objects can't be sacrificed, so
    /// they aren't fuel.
    ReservedOffer,
    /// The {X} ceiling sums capacities with no per-color accounting, so a
    /// source whose amount depends on the color it is activated for (Nyx Lotus
    /// with unequal devotion) is left out: the ceiling fails closed.
    XCeiling,
}

/// Whether an estimate counts all the mana a player could make. If it may leave
/// some out, its "no" proves nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ManaCoverage {
    Complete,
    MayFallShort,
}

/// CR 107.3 + CR 601.2f: The mana capacity of one permanent, or one card in hand,
/// toward the largest {X} the controller can announce (see [`CapacityUse::XCeiling`]): each
/// mana ability they can activate now, by index, with the mana it nets. The X estimate
/// counts one activation per source, so it uses one of these, never their sum.
pub(crate) fn x_ceiling_mana_abilities(
    state: &GameState,
    object_id: ObjectId,
    controller: PlayerId,
    payment_context: Option<&PaymentContext<'_>>,
    casting_spell: Option<ObjectId>,
) -> Vec<(usize, u32)> {
    mana_ability_capacities(
        state,
        object_id,
        controller,
        payment_context,
        CapacityUse::XCeiling,
        casting_spell,
        |_| true,
    )
}

pub(crate) fn feasible_mana_capacity(
    state: &GameState,
    object_id: ObjectId,
    controller: PlayerId,
    payment_context: Option<&PaymentContext<'_>>,
) -> u32 {
    feasible_mana_capacity_for_cast(state, object_id, controller, payment_context, None)
}

/// [`feasible_mana_capacity`] while `casting_spell` is being cast: a
/// resolution-time reveal choice (Metalworker) is sized without that spell
/// (CR 601.2a, via [`reveal_eligible_hand_cards`]).
pub(crate) fn feasible_mana_capacity_for_cast(
    state: &GameState,
    object_id: ObjectId,
    controller: PlayerId,
    payment_context: Option<&PaymentContext<'_>>,
    casting_spell: Option<ObjectId>,
) -> u32 {
    cast_mana_capacity(
        state,
        object_id,
        controller,
        payment_context,
        casting_spell,
        CapacityUse::Castability,
    )
}

/// [`feasible_mana_capacity_for_cast`] under the estimate `capacity_use` names.
pub(crate) fn cast_mana_capacity(
    state: &GameState,
    object_id: ObjectId,
    controller: PlayerId,
    payment_context: Option<&PaymentContext<'_>>,
    casting_spell: Option<ObjectId>,
    capacity_use: CapacityUse,
) -> u32 {
    mana_capacity(
        state,
        object_id,
        controller,
        payment_context,
        capacity_use,
        casting_spell,
    )
}

/// The most one permanent adds through one of its mana abilities.
/// [`reserved_offer_coverage`] says when that is all it can add.
fn mana_capacity(
    state: &GameState,
    object_id: ObjectId,
    controller: PlayerId,
    payment_context: Option<&PaymentContext<'_>>,
    capacity_use: CapacityUse,
    casting_spell: Option<ObjectId>,
) -> u32 {
    mana_capacity_matching(
        state,
        object_id,
        controller,
        payment_context,
        capacity_use,
        casting_spell,
        |_| true,
    )
}

/// CR 601.2g + CR 605.3c: [`mana_capacity`] for the mana abilities `gate`
/// admits. An activation whose own cost needs its source untapped still leaves
/// that source's tapless mana abilities able to fund it, so a caller that
/// excludes the source must exclude it per ability, not per object (Cryptic
/// Trilobite's "Remove a +1/+1 counter from this creature: Add {C}{C}").
#[expect(clippy::disallowed_methods, reason = "mana capacity search")]
pub(crate) fn mana_capacity_matching(
    state: &GameState,
    object_id: ObjectId,
    controller: PlayerId,
    payment_context: Option<&PaymentContext<'_>>,
    capacity_use: CapacityUse,
    casting_spell: Option<ObjectId>,
    gate: impl Fn(&AbilityDefinition) -> bool,
) -> u32 {
    let mana = mana_ability_capacities(
        state,
        object_id,
        controller,
        payment_context,
        capacity_use,
        casting_spell,
        gate,
    )
    .into_iter()
    .map(|(_, mana)| mana);
    match capacity_use {
        // An upper bound: a permanent may have each of its mana abilities
        // activated in one window (a tap ability, then a sacrifice of itself).
        CapacityUse::ActivationWindow => mana.fold(0, u32::saturating_add),
        CapacityUse::ReservedOffer | CapacityUse::Castability | CapacityUse::XCeiling => {
            mana.max().unwrap_or(0)
        }
    }
}

/// The mana abilities of one source, among those `gate` admits, that can be activated now
/// and pay for this, by index, each with the mana it is good for under `capacity_use`.
fn mana_ability_capacities(
    state: &GameState,
    object_id: ObjectId,
    controller: PlayerId,
    payment_context: Option<&PaymentContext<'_>>,
    capacity_use: CapacityUse,
    casting_spell: Option<ObjectId>,
    gate: impl Fn(&AbilityDefinition) -> bool,
) -> Vec<(usize, u32)> {
    let Some(obj) = state.objects.get(&object_id) else {
        return Vec::new();
    };
    // CR 605.3a: only the {X} ceiling sizes a card in hand (Simian Spirit Guide).
    let sized_zone = match obj.zone {
        Zone::Battlefield => true,
        Zone::Hand => capacity_use == CapacityUse::XCeiling,
        _ => false,
    };
    if !sized_zone || obj.controller_or_owner() != controller {
        return Vec::new();
    }

    let gates = (capacity_use == CapacityUse::ActivationWindow)
        .then(|| mana_abilities::ManaActivationGates::compute(state));
    obj.abilities
        .iter()
        .enumerate()
        .filter(|(idx, ability)| {
            gate(ability)
                && is_payment_mana_ability(ability)
                && match &gates {
                    // CR 601.2g + CR 605.3a: an upper bound on the window can't
                    // judge a producer's own mana cost on the board it opens
                    // on — an earlier activation of the window can pay it
                    // (Calciform Pools' "{1}, Remove X storage counters" after
                    // Ashnod's Altar's {C}{C}). Every other cost is still judged
                    // now, and the producer's net output already charges its
                    // mana cost.
                    Some(gates) => mana_ability_plannable_for_payment(
                        state,
                        controller,
                        object_id,
                        *idx,
                        ability,
                        payment_context,
                        gates,
                    ),
                    None => mana_ability_usable_for_payment(
                        state,
                        controller,
                        object_id,
                        *idx,
                        ability,
                        payment_context,
                    ),
                }
        })
        .filter_map(|(idx, ability)| {
            let net = usable_mana_ability_net(
                state,
                object_id,
                controller,
                ability,
                capacity_use,
                casting_spell,
            )?;
            let mana = match capacity_use {
                // An unbounded ability makes the bound no bound at all.
                CapacityUse::ActivationWindow => net.saturating_mul(
                    repeatable_mana_ability_multiplier(state, object_id, controller, ability)
                        .unwrap_or(u32::MAX),
                ),
                // CR 601.2g-h: an alternative cost's reservation probe sizes a
                // repeatable consuming mana ability (Ashnod's Altar) by its fuel.
                CapacityUse::ReservedOffer => net.saturating_mul(
                    payment_activations(state, object_id, controller, ability).times,
                ),
                CapacityUse::Castability | CapacityUse::XCeiling => net,
            };
            Some((idx, mana))
        })
        .collect()
}

/// CR 605.3c: How many times one mana ability could be activated in the
/// payment window, or `None` when nothing on the board bounds it. A tap cost or
/// an explicit activation restriction limits the permanent to one activation.
/// A non-tap repeatable ability (Ashnod's Altar's creature sacrifice,
/// Krark-Clan Ironworks's artifact sacrifice, discard, or pay-life) can be
/// activated as many times as its resource supply allows. An untap-symbol
/// cost (CR 107.6: Pili-Pala's "{2}, {Q}") is paid again each time another
/// ability taps its source, and a cost whose supply is not counted here (Grand
/// Architect's "Tap an untapped blue creature you control") has no bound.
#[expect(clippy::disallowed_methods, reason = "mana capacity search")]
fn repeatable_mana_ability_multiplier(
    state: &GameState,
    object_id: ObjectId,
    controller: PlayerId,
    ability: &AbilityDefinition,
) -> Option<u32> {
    if cost_has_component(&ability.cost, |c| matches!(c, AbilityCost::Untap)) {
        return None;
    }
    if has_tap_component(&ability.cost)
        || ability
            .activation_restrictions
            .iter()
            .any(|r| matches!(r, ActivationRestriction::OnlyOnceEachTurn))
    {
        return Some(1);
    }

    // Each activation chooses its own objects (CR 118.10), so every supply-
    // limited component bounds how many times the ability can resolve; a
    // composite cost is limited by its scarcest resource.
    let object_limits = [
        mana_abilities::sacrifice_cost_choice(state, controller, object_id, ability),
        mana_abilities::discard_cost_choice(state, controller, object_id, ability),
        mana_abilities::exile_cost_choice(state, controller, object_id, ability)
            .map(|(count, _, cards)| (count, cards)),
    ]
    .into_iter()
    .flatten()
    .filter_map(|(count, objects)| objects.len().checked_div(count));

    // CR 119.4: each activation pays its life from the total that is left.
    let life_limit = ability
        .cost
        .as_ref()
        .and_then(|cost| {
            super::casting::find_pay_life_cost(cost, state, controller, object_id)
                .filter(|&needed| needed > 0)
        })
        .map(|life_needed| {
            let life = state
                .players
                .iter()
                .find(|p| p.id == controller)
                .map_or(0, |p| p.life);
            usize::try_from(life).unwrap_or(0) / usize::try_from(life_needed).unwrap_or(usize::MAX)
        });

    // CR 118.3 + CR 122.1: each activation removes its printed counters from
    // the source itself, so the counters on it bound how many activations are
    // possible (Workhorse's four +1/+1 counters fund four activations, and
    // {C}{C}{C}{C} pays Jayemdae Tome's {4}).
    let counter_limit = ability
        .cost
        .as_ref()
        .and_then(|cost| self_counter_cost_supply(state, object_id, cost));

    object_limits
        .chain(life_limit)
        .chain(counter_limit)
        .min()
        .map(|activations| u32::try_from(activations).unwrap_or(u32::MAX))
}

/// CR 118.3 + CR 122.1: how many activations a self counter-removal cost of
/// `cost` allows from `object_id`'s counters, or `None` when the cost removes
/// none. A chosen-count (`X`) cost is left to the payment authority.
fn self_counter_cost_supply(
    state: &GameState,
    object_id: ObjectId,
    cost: &AbilityCost,
) -> Option<usize> {
    let mut supply: Option<usize> = None;
    cost.for_each_cost_node(&mut |node| {
        let AbilityCost::RemoveCounter {
            count,
            counter_type,
            target: None,
            selection: CounterCostSelection::SingleObject,
        } = node
        else {
            return;
        };
        if *count == 0 || is_variable_remove_counter_cost_count(*count) {
            return;
        }
        let available =
            mana_abilities::removable_counter_count_for_mana_cost(state, object_id, counter_type);
        let activations = (available / *count) as usize;
        supply = Some(supply.map_or(activations, |known| known.min(activations)));
    });
    supply
}

/// CR 601.2g + CR 605.3a: whether [`CapacityUse::ReservedOffer`] counts all the
/// mana `player` could make for `spell`'s `cost` while `held` pays its other costs.
/// Usable now or not, a source it can't count answers no: the payment can make
/// it usable (a sacrificed Blood Pet is a card for Titans' Nest to exile).
pub(super) fn reserved_offer_coverage(
    state: &GameState,
    player: PlayerId,
    spell: ObjectId,
    cost: &ManaCost,
    held: &[(ObjectId, super::casting::ReservedUse)],
) -> ManaCoverage {
    let mut sources = super::casting::witness_mana_ability_candidates(state, player);
    // A tapped permanent's {T} ability adds nothing more: no counted ability
    // untaps anything.
    sources.retain(|(id, _, ability)| {
        *id != spell && !(has_tap_component(&ability.cost) && state.objects[id].tapped)
    });
    if has_uncounted_mana_effect(state, player, &sources) {
        return ManaCoverage::MayFallShort;
    }
    // CR 702.51a + CR 702.126a + CR 702.66a + CR 702.132a: convoke, improvise,
    // delve and assist are counted in full on their own, and for a generic cost
    // beside sources like an Island. Skirk Prospector makes {R} and is then a
    // card for delve to exile.
    let has_help = super::casting::spell_tap_payment_mode(state, player, spell).is_some()
        || super::casting::effective_spell_keywords(state, player, spell)
            .contains(&Keyword::Assist);
    if has_help && !held.is_empty() {
        return ManaCoverage::MayFallShort;
    }
    let symbols = match cost {
        ManaCost::Cost { shards, .. } => shards.len(),
        _ => 0,
    };
    let complete = sources.iter().all(|(id, _, ability)| {
        // `mana_capacity` counts one ability per permanent, and not always the
        // larger one (Crystal Vein). A creature can also tap for mana and then
        // be sacrificed for more. Two basic land types make one mana either way.
        let taps_for_one_mana = matches!(&ability.cost, Some(AbilityCost::Tap))
            && matches!(
                &*ability.effect,
                Effect::Mana { produced: ManaProduction::Fixed { colors, .. }, .. }
                    if colors.len() == 1
            );
        let activations = payment_activations(state, *id, player, ability);
        // It counts no cards in other zones (Simian Spirit Guide).
        state.objects[id].zone == Zone::Battlefield
            && activations.coverage == ManaCoverage::Complete
            // Colored symbols are planned with one activation of each ability, so
            // Phyrexian Altar pays {B} but not {B}{B}.
            && (symbols < 2 || activations.times == 1)
            && (taps_for_one_mana
                || (!has_help && sources.iter().filter(|(other, ..)| other == id).count() == 1))
            && (!has_help || symbols == 0)
            && !can_sacrifice_static_ability(state, player, *id, ability, held)
    });
    if complete {
        ManaCoverage::Complete
    } else {
        ManaCoverage::MayFallShort
    }
}

/// CR 601.2g + CR 605.3a: whether the payment planner counts all the mana `player` could
/// make for `spell`. It may not beside an ability the Auto payer leaves to the player
/// (Ashnod's Altar) or may not use in full ([`auto_tap_may_underuse_mana_ability`]),
/// triggered mana (Badgermole Cub's {G} for a creature whose own mana can't pay for
/// `spell`), a source outside the battlefield (Simian Spirit Guide), a permanent that
/// convoke or improvise can tap instead or whose sacrifice gives delve a card, or abilities
/// that change what another adds or make it usable (Lotus Petal's sacrifice).
pub(super) fn usable_mana_coverage(
    state: &GameState,
    player: PlayerId,
    spell: ObjectId,
) -> ManaCoverage {
    // No payment context: Grand Architect's mana can't pay for a sorcery, but it can for
    // an artifact's mana ability.
    if has_activatable_player_choice_mana_ability_for_payment(state, player, Some(spell), None) {
        return ManaCoverage::MayFallShort;
    }
    let mut abilities = super::casting::witness_mana_ability_candidates(state, player);
    // A tapped permanent's {T} ability adds nothing more.
    abilities.retain(|(id, _, ability)| {
        *id != spell && !(has_tap_component(&ability.cost) && state.objects[id].tapped)
    });
    if has_uncounted_mana_effect(state, player, &abilities) {
        return ManaCoverage::MayFallShort;
    }
    // For Chalice of the Void the Auto payer plans two Islands and Celestial Prism ("{2},
    // {T}: Add one mana of any color."), without the {2}.
    if abilities
        .iter()
        .any(|(_, _, ability)| mana_abilities::mana_sub_cost_of(&ability.cost).is_some())
    {
        return ManaCoverage::MayFallShort;
    }
    // CR 702.66a: a sacrificed Jeweled Lotus is a card for delve to exile, though its mana
    // can't pay for `spell`.
    if super::casting::spell_has_delve_payment_for(state, player, spell, false)
        && abilities
            .iter()
            .any(|(_, _, ability)| cost_includes_sacrifice(&ability.cost))
    {
        return ManaCoverage::MayFallShort;
    }
    let only_taps = |ability: &AbilityDefinition| {
        matches!(ability.cost, Some(AbilityCost::Tap)) && ability.sub_ability.is_none()
    };
    let spell_meta = super::casting::build_spell_meta(state, player, spell);
    let payment_context = spell_meta.as_ref().map(PaymentContext::Spell);
    let (abilities, unusable): (Vec<_>, Vec<_>) =
        abilities.into_iter().partition(|(id, index, ability)| {
            mana_ability_usable_for_payment(
                state,
                player,
                *id,
                *index,
                ability,
                payment_context.as_ref(),
            )
        });
    // A sacrificed Lotus Petal is a card for Molt Tender ("{T}, Exile a card from your
    // graveyard: Add one mana of any color.") to exile.
    if unusable.iter().any(|(id, ..)| {
        abilities
            .iter()
            .chain(&unusable)
            .any(|(other, _, second)| other != id && !only_taps(second))
    }) {
        return ManaCoverage::MayFallShort;
    }
    let tap_payment = super::casting::spell_tap_payment_mode(state, player, spell);
    let planned_for_less = |(id, index, ability): &(ObjectId, usize, AbilityDefinition)| {
        let object = &state.objects[id];
        // The Auto payer can sacrifice Blood Pet before Gaea's Cradle or Leafkin Druid ("If
        // you control four or more creatures, add {G}{G} instead.") counts creatures, or tap
        // Peat Bog for its last counter before Reflecting Pool reads it.
        let amount_can_change = !ability.activation_restrictions.is_empty()
            || ability
                .sub_ability
                .as_ref()
                .is_some_and(|part| part.condition.is_some())
            || matches!(
                &*ability.effect,
                Effect::Mana { produced, .. } if !adds_fixed_amount(produced)
            );
        let is_misplanned_beside_another = amount_can_change
            && abilities
                .iter()
                .any(|(other, _, second)| other != id && !only_taps(second));
        // For Blaze's {R} it can plan Nyx Lotus at a devotion to red of one, whatever the
        // devotion to other colors, and leave Mana Confluence for the rest.
        let amount_reads_color = matches!(
            &*ability.effect,
            Effect::Mana { produced, .. }
                if super::effects::mana::any_one_color_count_reads_choice(produced)
        );
        // Crystal Vein's second ability, or Mage-Ring Network's "Remove any number of storage
        // counters from this land".
        let is_underused = auto_tap_may_underuse_mana_ability(
            state,
            player,
            *id,
            *index,
            ability,
            payment_context.as_ref(),
        );
        // Boreal Druid can add {C} or pay {G} by convoke (CR 702.51a).
        let is_tap_payment = tap_payment
            .is_some_and(|mode| super::casting::tap_payment_eligible(state, object, player, mode));
        object.zone != Zone::Battlefield
            || is_tap_payment
            || is_underused
            || is_misplanned_beside_another
            || amount_reads_color
    };
    if abilities.iter().any(planned_for_less) {
        ManaCoverage::MayFallShort
    } else {
        ManaCoverage::Complete
    }
}

/// Mana that no count of `sources`' own abilities includes, `sources` being the mana
/// abilities of `player`'s permanents and cards: a mana trigger one of them fires (CR 605.4a),
/// or a replacement that applies to what one of them produces (CR 106.12b). An opponent's
/// Badgermole Cub ("Whenever you tap a creature for mana, add an additional {G}.") does
/// neither. An untapped Barbflare Gremlin ("Whenever a player taps a land for mana, if this
/// creature is tapped, [...]") can start adding mana during payment if a mana ability taps
/// it first, including as part of Springleaf Drum's activation cost (CR 605.3a + CR 106.12).
fn has_uncounted_mana_effect(
    state: &GameState,
    player: PlayerId,
    sources: &[(ObjectId, usize, AbilityDefinition)],
) -> bool {
    use crate::types::ability::DelayedTriggerCondition;
    use crate::types::events::{ManaAbilityTriggerState, ManaResolutionShare};
    use crate::types::triggers::trigger_mode_observes_mana_event;

    // CR 901.7: a plane's mana trigger functions in the command zone.
    let observers: Vec<ObjectId> = state
        .battlefield
        .iter()
        .chain(&state.command_zone)
        .copied()
        .filter(|id| {
            state.objects.get(id).is_some_and(|object| {
                object
                    .trigger_definitions
                    .iter_all()
                    .any(|entry| trigger_mode_observes_mana_event(&entry.definition().mode))
            })
        })
        .collect();
    // A trigger's condition can become true during the payment, as sources are tapped.
    let all_tapped = (!observers.is_empty()).then(|| {
        let mut board = state.clone();
        for (id, _, ability) in sources {
            if has_tap_component(&ability.cost) {
                if let Some(object) = board.objects.get_mut(id) {
                    object.tapped = true;
                }
            }
        }
        board
    });
    let delayed_trigger_may_fire = |event: &GameEvent| {
        state.delayed_triggers.iter().any(|delayed| {
            let DelayedTriggerCondition::WheneverEvent { trigger, .. } = &delayed.condition else {
                return false;
            };
            if !trigger_mode_observes_mana_event(&trigger.mode) {
                return false;
            }
            let Some(matcher) = super::trigger_matchers::trigger_matcher(trigger.mode.clone())
            else {
                return true;
            };
            delayed
                .ability
                .trigger_source
                .as_ref()
                .is_none_or(|context| matcher(event, trigger, context, state))
        })
    };
    sources.iter().any(|(id, _, ability)| {
        let produced = match &*ability.effect {
            Effect::Mana { produced, .. }
                if ability.sub_ability.is_none() && adds_fixed_amount(produced) =>
            {
                mana_options_from_production(state, player, *id, produced)
            }
            _ => ManaType::ALL.to_vec(),
        };
        // CR 106.12: only an activation cost with {T} taps a permanent for mana.
        let taps = has_tap_component(&ability.cost);
        let tapped = taps.then(|| GameEvent::TappedForMana {
            player_id: player,
            source_id: *id,
            produced: produced.clone(),
            tap_state: ManaTapState::FromTap,
        });
        let resolved = GameEvent::ManaAbilityProduced {
            player_id: player,
            source_id: *id,
            produced: produced.clone(),
            resolution: ManaResolutionShare::WholeResolution { total: 1 },
            trigger_state: ManaAbilityTriggerState::Pending,
        };
        super::replacement::mana_from_source_may_be_replaced(state, *id, player, &produced, taps)
            || tapped.iter().chain([&resolved]).any(|event| {
                [state].into_iter().chain(&all_tapped).any(|board| {
                    !super::triggers::inline_tap_mana_trigger_abilities(
                        board,
                        event,
                        observers.iter().copied(),
                    )
                    .is_empty()
                }) || delayed_trigger_may_fire(event)
            })
    })
}

/// CR 604.1: sacrificing a permanent can end or start its static ability and so
/// free another source (Anger gives Llanowar Elves haste). CR 118.10: one held
/// for the spell can't also be sacrificed for mana.
fn can_sacrifice_static_ability(
    state: &GameState,
    player: PlayerId,
    source: ObjectId,
    ability: &AbilityDefinition,
    held: &[(ObjectId, super::casting::ReservedUse)],
) -> bool {
    let mut found = false;
    if let Some(cost) = &ability.cost {
        cost.for_each_cost_node(&mut |node| {
            if let AbilityCost::Sacrifice(sacrifice) = node {
                found |= super::casting::find_eligible_sacrifice_targets(
                    state,
                    player,
                    source,
                    None,
                    &sacrifice.target,
                )
                .iter()
                .filter(|&fuel| held.iter().all(|(id, _)| id != fuel))
                .any(|fuel| {
                    state.objects[fuel]
                        .static_definitions
                        .iter_all()
                        .next()
                        .is_some()
                });
            }
        });
    }
    found
}

/// How often one payment activates a mana ability.
struct PaymentActivations {
    times: u32,
    /// Whether those activations are all the mana the ability can add.
    coverage: ManaCoverage,
}

/// CR 601.2g + CR 605.3a: how many times one payment can activate a mana
/// ability. A repeatable consuming one (Ashnod's Altar's "Sacrifice a creature:
/// Add {C}{C}.") counts once for each payment its eligible fuel allows, through
/// the shared sacrifice gate. Every other ability counts once. That is all of
/// them for {T}, alone or with sacrifices, and for Blood Pet's "Sacrifice this
/// creature". For any other cost, an activation restriction, a follow-up effect
/// or an amount that reads the game, it may not be.
fn payment_activations(
    state: &GameState,
    object_id: ObjectId,
    controller: PlayerId,
    ability: &AbilityDefinition,
) -> PaymentActivations {
    let production = match &*ability.effect {
        Effect::Mana { produced, .. } => Some(produced),
        _ => None,
    };
    let adds_only_fixed_mana = ability.sub_ability.is_none()
        && ability.activation_restrictions.is_empty()
        && production.is_some_and(adds_fixed_amount);
    let counted = |times, counted_cost: bool| PaymentActivations {
        times,
        coverage: if counted_cost && adds_only_fixed_mana {
            ManaCoverage::Complete
        } else {
            ManaCoverage::MayFallShort
        },
    };
    let components = match &ability.cost {
        Some(AbilityCost::Composite { costs }) => costs.as_slice(),
        Some(leaf) => std::slice::from_ref(leaf),
        None => return counted(1, false),
    };
    if has_tap_component(&ability.cost)
        || has_untap_component(&ability.cost)
        || !ability.activation_restrictions.is_empty()
    {
        let taps_and_sacrifices = components
            .iter()
            .all(|cost| matches!(cost, AbilityCost::Tap | AbilityCost::Sacrifice(_)));
        return counted(1, taps_and_sacrifices);
    }
    let mut sacrifice = None;
    let mut pays_mana = false;
    for component in components {
        match component {
            AbilityCost::Sacrifice(cost) if sacrifice.is_none() => sacrifice = Some(cost),
            AbilityCost::Mana { .. } => pays_mana = true,
            _ => return counted(1, false),
        }
    }
    let Some((sacrifice, count)) = sacrifice.and_then(|cost| {
        cost.requirement
            .fixed_count()
            .filter(|&count| count > 0)
            .map(|count| (cost, count))
    }) else {
        return counted(1, false);
    };
    if sacrifice.target == TargetFilter::SelfRef {
        return counted(1, !pays_mana);
    }
    let mut fixed = production.is_some();
    if let Some(produced) = production {
        produced.for_each_quantity_expr(&mut |quantity| {
            fixed &= matches!(quantity, QuantityExpr::Fixed { .. });
        });
    }
    if !fixed {
        return counted(1, false);
    }
    let fuel = super::casting::find_eligible_sacrifice_targets(
        state,
        controller,
        object_id,
        None,
        &sacrifice.target,
    )
    .len();
    let times = u32::try_from(fuel)
        .unwrap_or(u32::MAX)
        .div_euclid(count)
        .max(1);
    counted(times, !pays_mana)
}

/// Whether a production adds the same amount whatever the game looks like.
/// Gaea's Cradle, Reflecting Pool and Corrupted Grafstone don't.
fn adds_fixed_amount(produced: &ManaProduction) -> bool {
    matches!(
        produced,
        ManaProduction::Fixed { .. }
            | ManaProduction::Mixed { .. }
            | ManaProduction::ChoiceAmongCombinations { .. }
            | ManaProduction::Colorless {
                count: QuantityExpr::Fixed { .. },
            }
            | ManaProduction::AnyOneColor {
                count: QuantityExpr::Fixed { .. },
                ..
            }
            | ManaProduction::AnyCombination {
                count: QuantityExpr::Fixed { .. },
                ..
            }
            | ManaProduction::ChosenColor {
                count: QuantityExpr::Fixed { .. },
                ..
            }
            | ManaProduction::AnyInCommandersColorIdentity {
                count: QuantityExpr::Fixed { .. },
                ..
            }
    )
}

/// CR 605.1a: An activated mana ability.
fn is_payment_mana_ability(ability: &AbilityDefinition) -> bool {
    ability.kind == AbilityKind::Activated && mana_abilities::is_mana_ability(ability)
}

/// Whether one activated mana ability can be activated now and its mana can
/// pay for this spell. The single readiness authority for capacity and
/// profile planning, so a planner that needs both evaluates it once.
fn mana_ability_usable_for_payment(
    state: &GameState,
    controller: PlayerId,
    object_id: ObjectId,
    idx: usize,
    ability: &AbilityDefinition,
    payment_context: Option<&PaymentContext<'_>>,
) -> bool {
    // CR 605.3a + CR 117.1d: The engine-authoritative "is the cost
    // currently payable?" check covers sacrifice supply
    // (`find_eligible_sacrifice_targets`), discard-hand availability,
    // life total, tap eligibility, and summoning sickness via the
    // shared `is_payable_for_mana_ability` + activation simulation.
    // We delegate to it rather than re-implementing the cost gate.
    if !mana_abilities::can_activate_mana_ability_now(state, controller, object_id, idx, ability) {
        return false;
    }
    // CR 604: Static activation restrictions ("only during your
    // upkeep", etc.) must hold — mirrors `is_active_tap_mana_ability`.
    if !activation_condition_satisfied(state, controller, object_id, idx, ability) {
        return false;
    }
    // CR 106.6: Restricted mana only counts toward this spell when
    // the restriction permits it (issue #2011: Eldrazi Temple).
    payment_production_restrictions(ability).is_some_and(|restrictions| {
        mana_ability_allowed_for_payment(ability, restrictions, state, object_id, payment_context)
    })
}

/// CR 605.1a + CR 106.6: the spend restrictions of the mana an activated mana
/// ability adds, for each shape whose production the payment planners size: a
/// root `Effect::Mana`, a reveal-then-mana chain, or mana following an inline
/// preamble. `None` for any other shape (not sized as payment capacity).
fn payment_production_restrictions(ability: &AbilityDefinition) -> Option<&[ManaSpendRestriction]> {
    let production = match &*ability.effect {
        Effect::Mana { .. } => ability,
        _ => match reveal_then_mana_shape(ability) {
            Some(shape) => return Some(shape.restrictions),
            None => crate::types::ability::inline_mana_preamble(ability)
                .or_else(|| crate::types::ability::chosen_player_mana_production(ability))?,
        },
    };
    match &*production.effect {
        Effect::Mana { restrictions, .. } => Some(restrictions),
        _ => None,
    }
}

/// CR 601.2g + CR 605.3a: [`mana_ability_usable_for_payment`] with the
/// ability's own mana cost deferred to the payment it is activated in
/// ([`ManaPayabilityMode::Planning`]), so a producer another producer funds is
/// counted. Decided without a legality simulation.
///
/// For the activation window (CapacityUse::ActivationWindow), we do NOT check
/// the mana ability's output restrictions (CR 106.6 spend restrictions) here.
/// Those restrictions are evaluated later in the witness search when mana is
/// actually spent (via pool_composition and mana_unit_permits_payment_context),
/// using the correct intermediate payment context for each spend. This allows
/// mana abilities like Grand Architect (restricted to artifact spells/abilities)
/// to fund other mana abilities like Prismite ({2}: Add one mana of any color)
/// even when the final activation is not an artifact ability.
fn mana_ability_plannable_for_payment(
    state: &GameState,
    controller: PlayerId,
    object_id: ObjectId,
    idx: usize,
    ability: &AbilityDefinition,
    _payment_context: Option<&PaymentContext<'_>>,
    gates: &mana_abilities::ManaActivationGates,
) -> bool {
    // CR 304.5 + CR 605.1: Mana classification does not override printed timing limits.
    if ability
        .activation_restrictions
        .contains(&ActivationRestriction::AsInstant)
    {
        return false;
    }
    mana_abilities::mana_ability_ready_without_simulation_gated(
        state,
        controller,
        object_id,
        idx,
        ability,
        ManaPayabilityMode::Planning,
        gates,
    ) && activation_condition_satisfied(state, controller, object_id, idx, ability)
        && payment_production_restrictions(ability).is_some()
}

/// CR 107.1c + CR 701.20a + CR 605.1a: the parts of a mana ability shaped
/// "reveal any number of [filter] cards in your hand. Add [mana] for each card
/// revealed this way" (Metalworker, Sacellum Godspeaker) — a root any-number
/// `RevealHand` whose production is the `Effect::Mana` immediately after it.
/// Mirrors the shape `produces_mana_on_activation` admits.
struct RevealThenManaShape<'a> {
    card_filter: &'a TargetFilter,
    restrictions: &'a [ManaSpendRestriction],
}

fn reveal_then_mana_shape(ability: &AbilityDefinition) -> Option<RevealThenManaShape<'_>> {
    let Effect::RevealHand {
        card_filter,
        cardinality: crate::types::ability::ObjectSelectionCardinality::AnyNumber,
        ..
    } = &*ability.effect
    else {
        return None;
    };
    match &*ability.sub_ability.as_deref()?.effect {
        Effect::Mana { restrictions, .. } => Some(RevealThenManaShape {
            card_filter,
            restrictions,
        }),
        _ => None,
    }
}

/// CR 601.2a: the spell being cast is moved to the stack as it is announced, so
/// while its costs are paid it is not a card in its caster's hand even though the
/// engine has not yet relocated the object. The single authority for that exclusion:
/// planning (`reveal_then_mana_gross`) and the live reveal prompt both call it.
pub(crate) fn reveal_eligible_hand_cards(
    state: &GameState,
    source_id: ObjectId,
    controller: PlayerId,
    card_filter: &TargetFilter,
    casting_spell: Option<ObjectId>,
) -> Vec<ObjectId> {
    use crate::game::filter::{matches_target_filter, FilterContext};
    let ctx = FilterContext::from_source_with_controller(source_id, controller);
    state
        .players
        .iter()
        .find(|p| p.id == controller)
        .map(|p| {
            p.hand
                .iter()
                .copied()
                .filter(|&id| Some(id) != casting_spell)
                .filter(|&id| matches_target_filter(state, id, card_filter, &ctx))
                .collect()
        })
        .unwrap_or_default()
}

/// CR 601.2a: the spell `player` is in the middle of casting, if any.
pub(crate) fn spell_being_cast(state: &GameState, player: PlayerId) -> Option<ObjectId> {
    state
        .pending_cast
        .as_ref()
        .filter(|pending| pending.ability.controller == player)
        .filter(|pending| super::casting::pending_suspend(pending, player).is_none())
        .map(|pending| pending.object_id)
}

/// CR 605.3a + CR 107.1c: the most mana a reveal-then-mana activation can add
/// for its own controller — the production evaluated as if every card in that
/// player's own hand matching the reveal filter were revealed. Planned for the
/// owner's own decisions (their hand is visible to them), never projected to
/// other viewers.
fn reveal_then_mana_gross(
    state: &GameState,
    object_id: ObjectId,
    controller: PlayerId,
    ability: &AbilityDefinition,
    shape: &RevealThenManaShape<'_>,
    casting_spell: Option<ObjectId>,
) -> u32 {
    with_full_reveal_population(
        state,
        object_id,
        controller,
        ability,
        shape,
        casting_spell,
        planned_gross_mana,
    )
    .unwrap_or(0)
}

/// CR 605.3a + CR 107.1c: the shard-coverage profiles of a reveal-then-mana
/// activation — one per distinct production it could make with every eligible
/// card revealed (Metalworker's {C}{C} per card is a run of colourless mana).
/// The reveal itself stays the payer's choice; this only sizes what it could add.
fn reveal_then_mana_profile_kinds(
    state: &GameState,
    object_id: ObjectId,
    controller: PlayerId,
    ability: &AbilityDefinition,
    shape: &RevealThenManaShape<'_>,
    casting_spell: Option<ObjectId>,
) -> Vec<ActivatableManaProfileKind> {
    let mut kinds: Vec<ActivatableManaProfileKind> = Vec::new();
    with_full_reveal_population(
        state,
        object_id,
        controller,
        ability,
        shape,
        casting_spell,
        |produced, scratch, node| {
            if let Some(kind) = profile_kind_from_production(
                scratch, object_id, controller, ability, produced, node,
            ) {
                kinds.push(kind);
            }
        },
    );
    kinds
}

/// Run `read` against a scratch state in which every card eligible for the
/// activation's reveal (announced spell excluded, CR 601.2a) has been revealed,
/// with the activation's `Effect::Mana` node and production. `None` when nothing
/// is eligible or the chain has no production.
fn with_full_reveal_population<R>(
    state: &GameState,
    object_id: ObjectId,
    controller: PlayerId,
    ability: &AbilityDefinition,
    shape: &RevealThenManaShape<'_>,
    casting_spell: Option<ObjectId>,
    read: impl FnOnce(&ManaProduction, &GameState, &ResolvedAbility) -> R,
) -> Option<R> {
    let eligible = reveal_eligible_hand_cards(
        state,
        object_id,
        controller,
        shape.card_filter,
        casting_spell,
    );
    if eligible.is_empty() {
        return None;
    }
    // The activation resolves its "revealed this way" population as the
    // tracked set its reveal publishes; size the production against a scratch
    // state holding exactly that set.
    let mut scratch = state.clone();
    scratch.chain_tracked_set_id = None;
    super::effects::publish_tracked_set(&mut scratch, eligible);
    let resolved = super::ability_utils::build_resolved_from_def(ability, object_id, controller);
    let mana_node = std::iter::successors(Some(&resolved), |node| node.sub_ability.as_deref())
        .find(|node| matches!(node.effect, Effect::Mana { .. }))?;
    let Effect::Mana { produced, .. } = &mana_node.effect else {
        return None;
    };
    Some(read(produced, &scratch, mana_node))
}

/// CR 106.12a: a triggered mana ability that triggers "whenever you tap a
/// permanent for mana" (Kinnan, Bonder Prodigy) triggers only when the mana
/// ability resolves and produces mana, so its `bonus` is credited only to a
/// projected `gross` production above zero.
fn repeated_type_bonus_credit(gross: u32, bonus: u32) -> u32 {
    if gross > 0 {
        bonus
    } else {
        0
    }
}

/// CR 106.12a + CR 605.3b: net capacity of one activation: its gross production
/// plus the repeated-type bonus it earns (none when it produces nothing), less
/// the mana paid to activate it.
fn net_with_repeated_type_bonus(gross: u32, bonus: u32, activation_cost: u32) -> u32 {
    (gross + repeated_type_bonus_credit(gross, bonus)).saturating_sub(activation_cost)
}

/// CR 605.3b: Net mana one usable activation contributes to planned capacity.
fn usable_mana_ability_net(
    state: &GameState,
    object_id: ObjectId,
    controller: PlayerId,
    ability: &AbilityDefinition,
    capacity_use: CapacityUse,
    casting_spell: Option<ObjectId>,
) -> Option<u32> {
    let production = crate::types::ability::chosen_player_mana_production(ability);
    let Effect::Mana { produced, .. } = &*production.unwrap_or(ability).effect else {
        // CR 601.2g + CR 605.3b + CR 608.2c: mana that follows an inline
        // preamble is sized as it will be once the preamble has resolved
        // (Empowered Autogenerator's own counter counts), through the same
        // authority as the ability's live resolution; each reachable outcome
        // (CR 616.1 replacement orderings) is sized as the plain production it
        // leaves, and the best one bounds the capacity.
        if crate::types::ability::inline_mana_preamble(ability).is_some() {
            // The activation cost is netted only after the repeated-type bonus is
            // credited, so the per-outcome production is sized without it.
            let mut production = mana_abilities::ability_from_mana_production(ability);
            production.cost = None;
            let activation_cost =
                mana_abilities::mana_sub_cost_of(&ability.cost).map_or(0, |cost| cost.mana_value());
            let repeated_type_bonus =
                taps_for_mana_repeated_type_bonus(state, object_id, controller);
            #[expect(clippy::disallowed_methods, reason = "mana capacity search")]
            return mana_abilities::inline_preamble_outcomes(state, object_id, controller, ability)
                .iter()
                .filter_map(|after| {
                    usable_mana_ability_net(
                        after,
                        object_id,
                        controller,
                        &production,
                        capacity_use,
                        casting_spell,
                    )
                })
                .max()
                .map(|gross| {
                    net_with_repeated_type_bonus(gross, repeated_type_bonus, activation_cost)
                });
        }
        let shape = reveal_then_mana_shape(ability)?;
        let gross =
            reveal_then_mana_gross(state, object_id, controller, ability, &shape, casting_spell);
        let activation_cost =
            mana_abilities::mana_sub_cost_of(&ability.cost).map_or(0, |cost| cost.mana_value());
        let repeated_type_bonus = taps_for_mana_repeated_type_bonus(state, object_id, controller);
        return Some(net_with_repeated_type_bonus(
            gross,
            repeated_type_bonus,
            activation_cost,
        ));
    };
    // CR 106.7 + CR 608.2k: an unbound cost referent ranges over the
    // cost's legal choices (`could_produce::census` over
    // `CostCandidates`); it yields its count when any choice could
    // produce mana, and nothing otherwise (CR 106.5). The resolver
    // alone would answer zero, because the referent is bound only
    // when the cost is paid.
    let gross = if let ManaProduction::AnyProduceableBy {
        count,
        measure,
        land_filter: TargetFilter::CostPaidObject,
    } = produced
    {
        let options = could_produce::census(
            state,
            could_produce::CouldProducePopulation::CostCandidates {
                controller,
                source: object_id,
                ability,
            },
            *measure,
        );
        if options.is_empty() {
            0
        } else {
            let resolved =
                super::ability_utils::build_resolved_from_def(ability, object_id, controller);
            super::quantity::resolve_quantity_with_targets(state, count, &resolved).max(0) as u32
        }
    } else {
        // CR 107.3a + CR 601.2g: the window's upper bound sizes an "Add X mana"
        // ability at the largest X its cost lets the player announce (Calciform
        // Pools' storage counters, Chicago Loop's speed).
        let announced_x = (capacity_use == CapacityUse::ActivationWindow)
            .then(|| mana_abilities::largest_announceable_x(state, controller, object_id, ability))
            .flatten();
        let sizing = largest_sizing_resolution(state, ability, object_id, controller, announced_x);
        if capacity_use == CapacityUse::XCeiling
            && sizing.as_ref().is_some_and(|(resolved, _)| {
                activation_amount_depends_on_color(state, produced, resolved)
            })
        {
            return None;
        }
        sizing.map_or(0, |(_, gross)| gross)
    };
    // CR 605.3b: Net the mana paid to activate. Non-mana cost
    // components (Sacrifice / Discard / PayLife / Exile) have no
    // mana sub-cost, so `mana_sub_cost_of` returns `None` and the
    // net equals the gross (e.g., KCI activation cost is one
    // sacrificed artifact, no mana — full 2 colorless yield).
    //
    // Caveat: collapsing mana sub-cost to a single `mana_value`
    // assumes the sub-cost is paid from the SAME color domain as
    // the produced mana (filter-land case: pay {1} or any color,
    // produce {U/W}). For exotic abilities whose mana sub-cost is
    // a different color than what they produce — e.g. a
    // hypothetical `{T}, Pay {U}: Add {2}{R}` — this net of 2 is
    // pessimistic-but-safe in one direction (we never claim
    // capacity we can't produce) but over-states feasibility in
    // the other (the {U} sub-cost has to come from another
    // source, which this scan doesn't model). Such cards are
    // vanishingly rare in real Magic; if one is added the
    // sub-cost color domain should be threaded through here
    // rather than collapsed to `mana_value`.
    //
    // For the activation window capacity check (CR 601.2g), we use a
    // conservative upper bound that does NOT subtract mana sub-costs.
    // Conversion abilities like Manaforge Cinder ("{1}: Add {B} or {R}")
    // have a mana sub-cost but can pay it from the pool the window builds
    // (e.g., Ashnod's Altar's {C}{C}). Subtracting the sub-cost here
    // would give zero net capacity and incorrectly refuse the window.
    // The witness search will correctly model the sub-cost payment.
    let activation_cost = if capacity_use == CapacityUse::ActivationWindow {
        0
    } else {
        mana_abilities::mana_sub_cost_of(&ability.cost).map_or(0, |cost| cost.mana_value())
    };
    Some(gross.saturating_sub(activation_cost))
}

/// CR 117.1d + CR 601.2g: True when cost payment can involve a currently
/// activatable mana ability that auto-tap cannot activate for the player: a
/// non-tap ability (Treasure/Spawn/KCI-style sacrifice mana, unrestricted
/// discard mana, pay-life mana abilities, etc.), or a `{T}` ability whose cost
/// asks the player to choose an object (Phyrexian Tower's sacrifice, Holdout
/// Settlement's tapped creature).
pub(crate) fn has_activatable_player_choice_mana_ability_for_payment(
    state: &GameState,
    controller: PlayerId,
    exclude: Option<ObjectId>,
    payment_context: Option<&PaymentContext<'_>>,
) -> bool {
    let gates = mana_abilities::ManaActivationGates::compute(state);
    state.battlefield.iter().any(|&object_id| {
        if Some(object_id) == exclude {
            return false;
        }
        let Some(obj) = state.objects.get(&object_id) else {
            return false;
        };
        if obj.zone != Zone::Battlefield || obj.controller != controller {
            return false;
        }
        obj.abilities.iter().enumerate().any(|(idx, ability)| {
            player_choice_mana_ability_usable_for_payment(
                state,
                controller,
                object_id,
                idx,
                ability,
                payment_context,
                &gates,
            )
        })
    })
}

/// One ability of [`has_activatable_player_choice_mana_ability_for_payment`], from
/// whichever zone it functions in.
pub(super) fn player_choice_mana_ability_usable_for_payment(
    state: &GameState,
    controller: PlayerId,
    object_id: ObjectId,
    idx: usize,
    ability: &AbilityDefinition,
    payment_context: Option<&PaymentContext<'_>>,
    gates: &mana_abilities::ManaActivationGates,
) -> bool {
    if !is_payment_mana_ability(ability) {
        return false;
    }
    // Choice-free tap-cost and unambiguous self-sacrifice abilities
    // (Sol Ring, Gold, Treasure) are already covered by
    // `is_active_tap_mana_ability` on the auto-tap path; a tap cost
    // that chooses an object (CR 605.3a) belongs here with the
    // ambiguous non-tap costs (KCI's "Sacrifice an artifact",
    // discard, pay-life). A reveal-then-mana ability (Metalworker) is
    // never auto-tapped: its reveal is the payer's choice at
    // resolution (CR 107.1c), so it stays here even though its cost
    // is a plain {T}. An inline-preamble ability (Empowered
    // Autogenerator) likewise resolves its counter and colour choice
    // live, which auto-tap does not drive.
    //
    // A source that is here only because it would ask after its mana is tried on
    // a copy last, once everything that needs no copy has let it through.
    let excluded = auto_tap_excludes_shape(state, controller, object_id, ability);
    (excluded || mana_abilities::later_instructions_could_ask(object_id, ability, gates))
        && mana_ability_usable_for_payment(
            state,
            controller,
            object_id,
            idx,
            ability,
            payment_context,
        )
        && (excluded || mana_abilities::asks_on_a_copy(state, controller, object_id, ability))
}

/// CR 605.3a: whether auto-tap leaves this mana ability to the player: by its shape
/// ([`auto_tap_excludes_shape`]), or, CR 608.2d + CR 616.1, because an instruction after its
/// mana would stop for a question on the current board
/// (`mana_abilities::automatic_activation_would_ask`).
fn auto_tap_never_activates(
    state: &GameState,
    controller: PlayerId,
    object_id: ObjectId,
    ability: &AbilityDefinition,
    gates: &mana_abilities::ManaActivationGates,
) -> bool {
    auto_tap_excludes_shape(state, controller, object_id, ability)
        || mana_abilities::automatic_activation_would_ask(
            state, controller, object_id, ability, gates,
        )
}

/// CR 605.3a: a choice at resolution, a cost that chooses an object, or a cost with neither {T}
/// nor an unambiguous self-sacrifice.
fn auto_tap_excludes_shape(
    state: &GameState,
    controller: PlayerId,
    object_id: ObjectId,
    ability: &AbilityDefinition,
) -> bool {
    payer_chooses_at_resolution(ability)
        || !((has_tap_component(&ability.cost)
            && !mana_abilities::cost_requires_object_choice(state, controller, object_id, ability))
            || has_unambiguous_self_sacrifice_component(&ability.cost))
}

/// How paying one node of a cost changes the payer's graveyard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum GraveyardChange {
    /// CR 701.21a + CR 701.9a: a sacrificed permanent or a discarded card goes there.
    Adds,
    /// The cost exiles cards from there.
    Removes,
    Unchanged,
}

pub(super) fn graveyard_change_of_cost_node(node: &AbilityCost) -> GraveyardChange {
    match node {
        AbilityCost::Sacrifice(_) | AbilityCost::Discard { .. } => GraveyardChange::Adds,
        AbilityCost::Exile {
            zone: Some(Zone::Graveyard),
            ..
        }
        | AbilityCost::ExileWithAggregate {
            zone: Zone::Graveyard,
            ..
        }
        | AbilityCost::ExileMaterials { .. }
        | AbilityCost::CollectEvidence { .. } => GraveyardChange::Removes,
        // CR 605.1a: an ability whose cost mills isn't a mana ability. The
        // containers' own nodes change nothing; their contents are visited.
        AbilityCost::Mill { .. }
        | AbilityCost::Composite { .. }
        | AbilityCost::OneOf { .. }
        | AbilityCost::PerCounter { .. }
        | AbilityCost::Exile { .. }
        | AbilityCost::ExileWithAggregate { .. }
        | AbilityCost::Mana { .. }
        | AbilityCost::ManaDynamic { .. }
        | AbilityCost::Tap
        | AbilityCost::Untap
        | AbilityCost::SayPhrase { .. }
        | AbilityCost::Loyalty { .. }
        | AbilityCost::PayLife { .. }
        | AbilityCost::TapCreatures { .. }
        | AbilityCost::RemoveCounter { .. }
        | AbilityCost::PayEnergy { .. }
        | AbilityCost::PaySpeed { .. }
        | AbilityCost::ReturnToHand { .. }
        | AbilityCost::Unattach
        | AbilityCost::UnattachFrom { .. }
        | AbilityCost::Exert
        | AbilityCost::Blight { .. }
        | AbilityCost::Reveal { .. }
        | AbilityCost::Behold { .. }
        | AbilityCost::Waterbend { .. }
        | AbilityCost::NinjutsuFamily { .. }
        | AbilityCost::EffectCost { .. }
        | AbilityCost::KeywordCostOfCastSpell { .. }
        | AbilityCost::GetPlayerCounters { .. }
        | AbilityCost::Unimplemented { .. } => GraveyardChange::Unchanged,
    }
}

/// Whether this mana ability can sacrifice its own source as it resolves: the
/// depletion lands and Gemstone Mine ("If there are no depletion counters on this
/// land, sacrifice it"). They are the only printed mana abilities whose effect,
/// rather than cost, puts a card into a graveyard. The condition isn't judged.
pub(super) fn may_sacrifice_source_on_resolution(ability: &AbilityDefinition) -> bool {
    std::iter::successors(ability.sub_ability.as_deref(), |link| {
        link.sub_ability.as_deref()
    })
    .any(|link| {
        matches!(
            &*link.effect,
            Effect::Sacrifice {
                target: TargetFilter::SelfRef,
                ..
            }
        )
    })
}

fn takes_cards_from_graveyard(ability: &AbilityDefinition) -> bool {
    let mut takes = false;
    if let Some(cost) = &ability.cost {
        cost.for_each_cost_node(&mut |node| {
            takes |= graveyard_change_of_cost_node(node) == GraveyardChange::Removes;
        });
    }
    takes
}

/// Whether an object's mana abilities can be used together or for different
/// amounts, so that the one auto-tap picks may not be the one the player needs
/// (Crystal Vein). Judged from the definitions, without activating anything.
fn has_unequal_mana_abilities(
    state: &GameState,
    controller: PlayerId,
    object_id: ObjectId,
) -> bool {
    let nets: Vec<Option<u32>> = state.objects[&object_id]
        .abilities
        .iter()
        .filter(|ability| is_payment_mana_ability(ability))
        .map(|ability| {
            has_tap_component(&ability.cost)
                .then(|| fixed_mana_net(state, object_id, controller, ability))
                .flatten()
        })
        .collect();
    nets.len() > 1 && (nets[0].is_none() || nets.iter().any(|net| *net != nets[0]))
}

/// The mana one activation adds, less the mana it costs, when the definition fixes both.
fn fixed_mana_net(
    state: &GameState,
    object_id: ObjectId,
    controller: PlayerId,
    ability: &AbilityDefinition,
) -> Option<u32> {
    let Effect::Mana { produced, .. } = &*ability.effect else {
        return None;
    };
    if ability.sub_ability.is_some()
        || !adds_fixed_amount(produced)
        || mana_abilities::mana_ability_cost_amount_is_chosen(&ability.cost)
    {
        return None;
    }
    usable_mana_ability_net(
        state,
        object_id,
        controller,
        ability,
        CapacityUse::Castability,
        None,
    )
}

/// CR 601.2g: how a search over mana windows should treat one mana ability of a
/// player's payment, whose sacrifice may put the source among the cards the
/// payment needs (`source_can_pay`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WindowUse {
    /// Automatic payment uses it whenever that can matter.
    Automatic,
    /// Automatic payment can't make the choice it needs, so the search tries it.
    PlayerChoice,
    /// Automatic payment uses it, but may miss a payment a player could make.
    MayBeUnderused,
}

/// Classifies by shape and never asks whether the ability can be activated now. It copies
/// no state unless a later instruction of the ability could ask a question, by its kind or
/// through a replacement on the board.
pub(super) fn mana_window_use(
    state: &GameState,
    controller: PlayerId,
    object_id: ObjectId,
    ability: &AbilityDefinition,
    source_can_pay: bool,
    gates: &mana_abilities::ManaActivationGates,
) -> WindowUse {
    if auto_tap_never_activates(state, controller, object_id, ability, gates) {
        return WindowUse::PlayerChoice;
    }
    let order_matters = mana_abilities::mana_sub_cost_of(&ability.cost).is_some()
        || mana_abilities::mana_ability_cost_amount_is_chosen(&ability.cost);
    if source_can_pay && cost_sacrifices_own_source(&ability.cost) {
        // CR 118.3: tapping the source for another of its abilities would leave
        // this one unpayable (Crystal Vein).
        let has_another = state.objects[&object_id]
            .abilities
            .iter()
            .filter(|ability| is_payment_mana_ability(ability))
            .nth(1)
            .is_some();
        if order_matters || has_another {
            return WindowUse::PlayerChoice;
        }
    }
    if order_matters || has_unequal_mana_abilities(state, controller, object_id) {
        WindowUse::MayBeUnderused
    } else {
        WindowUse::Automatic
    }
}

/// Whether automatic payment may miss mana that a player could make with one of
/// their permanents, other than those in `window_payers` whose sacrifice the
/// search itself tries ([`mana_window_use`]).
pub(super) fn mana_window_may_be_underused(
    state: &GameState,
    player: PlayerId,
    excluded: &std::collections::HashSet<ObjectId>,
    window_payers: &[ObjectId],
) -> bool {
    let gates = mana_abilities::ManaActivationGates::compute(state);
    state
        .battlefield
        .iter()
        .filter(|id| !excluded.contains(id))
        .filter_map(|id| state.objects.get(id))
        .filter(|object| object.controller == player)
        .any(|object| {
            object.abilities.iter().any(|ability| {
                is_payment_mana_ability(ability)
                    && !(object.tapped && has_tap_component(&ability.cost))
                    && mana_window_use(
                        state,
                        player,
                        object.id,
                        ability,
                        window_payers.contains(&object.id),
                        &gates,
                    ) == WindowUse::MayBeUnderused
            })
        })
}

fn cost_sacrifices_own_source(cost: &Option<AbilityCost>) -> bool {
    cost_has_component(cost, sacrifices_own_source)
}

fn sacrifices_own_source(node: &AbilityCost) -> bool {
    matches!(
        node,
        AbilityCost::Sacrifice(SacrificeCost {
            target: TargetFilter::SelfRef,
            ..
        })
    )
}

/// The most mana a player's sources can make in one payment, without activating
/// any ability that exiles cards from the graveyard.
pub(super) struct ManaCeiling {
    pub(super) without_exilers: u32,
    /// What each source that can exile cards for mana adds on top of that.
    exiler_gains: Vec<u32>,
}

impl ManaCeiling {
    /// The fewest graveyard-exiling activations that bring the total to `needed`;
    /// `None` when all of them together don't.
    pub(super) fn exilers_needed(&self, needed: u32) -> Option<usize> {
        let mut gains = self.exiler_gains.clone();
        gains.sort_unstable_by(|a, b| b.cmp(a));
        let mut total = self.without_exilers;
        for used in 0..=gains.len() {
            if total >= needed {
                return Some(used);
            }
            total = total.saturating_add(*gains.get(used)?);
        }
        None
    }
}

/// Whether anything on the board could add mana beyond what an ability's own definition
/// says: a replacement of produced mana (CR 106.12b) or a mana trigger (CR 605.4a). Wider
/// than [`has_uncounted_mana_effect`], which reads ability definitions, because a basic
/// land type's own mana ability (CR 305.6) may have none.
fn board_may_add_uncounted_mana(state: &GameState) -> bool {
    use crate::types::ability::DelayedTriggerCondition;
    use crate::types::triggers::trigger_mode_observes_mana_event;

    super::replacement::produced_mana_may_be_replaced(state)
        || state
            .battlefield
            .iter()
            .chain(state.command_zone.iter())
            .filter_map(|id| state.objects.get(id))
            .flat_map(|object| object.trigger_definitions.iter_all())
            .any(|entry| trigger_mode_observes_mana_event(&entry.definition().mode))
        || state.delayed_triggers.iter().any(|delayed| {
            matches!(
                &delayed.condition,
                DelayedTriggerCondition::WheneverEvent { trigger, .. }
                    if trigger_mode_observes_mana_event(&trigger.mode)
            )
        })
}

/// CR 118.3 + CR 601.2g: an upper bound on the mana of one payment, read from the
/// ability definitions, so it counts a Signet that still waits for its {1}. `None`,
/// which proves nothing, when an ability can be used more than once, untaps, adds an
/// amount its definition doesn't fix or works outside the battlefield, or when another
/// effect adds mana.
pub(super) fn mana_ceiling(
    state: &GameState,
    player: PlayerId,
    excluded: &std::collections::HashSet<ObjectId>,
) -> Option<ManaCeiling> {
    if state.layers_dirty.is_dirty() || board_may_add_uncounted_mana(state) {
        return None;
    }
    let seat = state.players.get(player.0 as usize)?;
    let mut ceiling = ManaCeiling {
        without_exilers: u32::try_from(seat.mana_pool.total()).unwrap_or(u32::MAX),
        exiler_gains: Vec::new(),
    };
    let elsewhere = seat
        .hand
        .iter()
        .chain(state.graveyard_of(player).iter())
        .chain(state.exile.iter())
        .chain(state.command_zone.iter())
        .filter_map(|id| state.objects.get(id));
    for object in elsewhere {
        if object.controller_or_owner() == player
            && object.abilities.iter().any(|ability| {
                is_payment_mana_ability(ability) && ability.activation_zone == Some(object.zone)
            })
        {
            return None;
        }
    }
    for object in state
        .battlefield
        .iter()
        .filter(|id| !excluded.contains(id))
        .filter_map(|id| state.objects.get(id))
        .filter(|object| object.controller == player)
    {
        let abilities: Vec<&AbilityDefinition> = object
            .abilities
            .iter()
            .filter(|ability| {
                is_payment_mana_ability(ability)
                    && ability.activation_zone.unwrap_or(Zone::Battlefield) == Zone::Battlefield
            })
            .collect();
        // CR 305.6: a basic land type's own ability may have no definition.
        let mut ordinary =
            u32::from(object.card_types.core_types.contains(&CoreType::Land) && !object.tapped);
        let mut exiling = 0;
        for ability in &abilities {
            let taps = has_tap_component(&ability.cost);
            let used_once = taps
                || (abilities.len() == 1
                    && has_unambiguous_self_sacrifice_component(&ability.cost));
            if !used_once || has_untap_component(&ability.cost) {
                return None;
            }
            let net = fixed_mana_net(state, object.id, player, ability)?;
            if taps && object.tapped {
                continue;
            }
            if takes_cards_from_graveyard(ability) {
                exiling = net.max(exiling);
            } else {
                ordinary = net.max(ordinary);
            }
        }
        ceiling.without_exilers = ceiling.without_exilers.saturating_add(ordinary);
        if exiling > ordinary {
            ceiling.exiler_gains.push(exiling - ordinary);
        }
    }
    Some(ceiling)
}

/// CR 605.3a: whether `controller` may get more mana by activating this ability
/// by hand than auto-tap, which can activate it, finds:
/// - its cost asks for mana, so one such ability can pay for the next (two Boros
///   Signets) or be activated after the mana it multiplies (Doubling Cube);
/// - its cost lets the player choose an amount, such as an announced X (CR 107.3a)
///   or Bottomless Vault's "Remove any number of storage counters" (CR 107.1c);
/// - its permanent has another usable mana ability that adds a different amount
///   (Crystal Vein) or doesn't need {T} (Horn of Ramos).
///
/// It doesn't check whether that is more mana, or enough of it.
pub(super) fn auto_tap_may_underuse_mana_ability(
    state: &GameState,
    controller: PlayerId,
    object_id: ObjectId,
    idx: usize,
    ability: &AbilityDefinition,
    payment_context: Option<&PaymentContext<'_>>,
) -> bool {
    if !is_payment_mana_ability(ability) {
        return false;
    }
    if mana_abilities::mana_sub_cost_of(&ability.cost).is_some()
        || mana_abilities::mana_ability_cost_amount_is_chosen(&ability.cost)
    {
        // CR 106.6: a shape whose production isn't sized names no restriction
        // (Doubling Cube).
        return mana_abilities::can_activate_mana_ability_now(
            state, controller, object_id, idx, ability,
        ) && activation_condition_satisfied(state, controller, object_id, idx, ability)
            && payment_production_restrictions(ability).is_none_or(|restrictions| {
                mana_ability_allowed_for_payment(
                    ability,
                    restrictions,
                    state,
                    object_id,
                    payment_context,
                )
            });
    }
    let abilities = &state.objects[&object_id].abilities;
    if abilities
        .iter()
        .filter(|a| is_payment_mana_ability(a))
        .count()
        < 2
    {
        return false;
    }
    let usable = mana_ability_capacities(
        state,
        object_id,
        controller,
        payment_context,
        CapacityUse::Castability,
        None,
        |_| true,
    );
    let Some(&(_, this_adds)) = usable.iter().find(|(index, _)| *index == idx) else {
        return false;
    };
    usable.iter().any(|&(other, adds)| {
        other != idx && (adds != this_adds || !has_tap_component(&abilities[other].cost))
    })
}

/// CR 117.1d + CR 601.2g: every mana ability the player could activate during a
/// payment window's opportunity, whether or not its own cost is payable on
/// `state` itself: an earlier activation of the window can pay for it (Manaforge
/// Cinder's "{1}: Add {B} or {R}" after Ashnod's Altar's {C}{C}). Readiness is
/// decided per board by [`player_choice_mana_ability_passes_screen`].
pub(crate) fn player_choice_mana_abilities_for_payment<'a>(
    state: &'a GameState,
    controller: PlayerId,
) -> impl Iterator<Item = (ObjectId, usize)> + 'a {
    state.battlefield.iter().flat_map(move |&object_id| {
        let obj = state
            .objects
            .get(&object_id)
            .filter(|obj| obj.zone == Zone::Battlefield && obj.controller == controller);
        obj.into_iter().flat_map(move |obj| {
            obj.abilities
                .iter()
                .enumerate()
                .filter(|(_, ability)| player_choice_mana_ability_shape(ability))
                .map(move |(idx, _)| (object_id, idx))
        })
    })
}

/// CR 117.1d + CR 605.3a: the mana abilities a payment window can offer at all.
/// Choice-free tap-cost and unambiguous self-sacrifice abilities (Sol Ring,
/// Wastes, Gold, Treasure) are already covered by the tap path, so they are
/// not window candidates. A tap ability whose cost has no object-choosing
/// component is judged by its shape, so no board the window reaches makes it
/// one, and a battlefield of such producers costs the window's search nothing.
fn player_choice_mana_ability_shape(ability: &AbilityDefinition) -> bool {
    ability.kind == AbilityKind::Activated
        && mana_abilities::is_mana_ability(ability)
        && (payer_chooses_at_resolution(ability)
            || (!has_unambiguous_self_sacrifice_component(&ability.cost)
                && !(has_tap_component(&ability.cost)
                    && !ability
                        .cost
                        .as_ref()
                        .is_some_and(mana_abilities::cost_may_require_object_choice))))
}

/// CR 107.1c + CR 605.3a: a mana ability whose payer makes a choice when it
/// resolves, so the automatic payer never activates it even when its cost is a
/// plain {T}: a reveal-then-mana ability (Metalworker's "Reveal any number of
/// artifact cards in your hand") or mana that follows an inline preamble
/// (Empowered Autogenerator's counter and colour) or that a chosen player adds
/// (Victory Chimes). It is always a player-choice payment candidate.
fn payer_chooses_at_resolution(ability: &AbilityDefinition) -> bool {
    reveal_then_mana_shape(ability).is_some()
        || crate::types::ability::inline_mana_preamble(ability).is_some()
        || crate::types::ability::chosen_player_mana_production(ability).is_some()
}

/// CR 605.3a + CR 117.1d: whether one candidate of
/// [`player_choice_mana_abilities_for_payment`] is ready as far as that shows
/// without a legality simulation — the candidate's shape, its source's readiness (a tapped source
/// can't pay a {T} cost, CR 107.5 + CR 118.3), its activation restrictions and
/// condition, and its cost's non-mana legs. Its own mana cost is left to the
/// activation (CR 601.2g), as no verdict here clones the board or auto-taps. A
/// candidate that fails it is not ready, so a caller that bounds its
/// simulations need not spend one on it; one that passes it may still fail
/// when activated, which a bounded caller pays for as a simulation.
///
/// We do NOT check the mana ability's output restrictions (CR 106.6 spend
/// restrictions) here. Those restrictions are evaluated later in the witness
/// search when mana is actually spent (via pool_composition and
/// mana_unit_permits_payment_context), using the correct intermediate payment
/// context for each spend. This allows mana abilities like Grand Architect
/// (restricted to artifact spells/abilities) to be activated in the window even
/// when the final activation is not an artifact ability.
pub(crate) fn player_choice_mana_ability_passes_screen(
    state: &GameState,
    controller: PlayerId,
    object_id: ObjectId,
    idx: usize,
    ability: &AbilityDefinition,
    gates: &mana_abilities::ManaActivationGates,
) -> bool {
    if !player_choice_mana_ability_shape(ability) {
        return false;
    }
    // A tap cost that chooses an object (CR 605.3a) belongs here with the
    // ambiguous non-tap costs (KCI's "Sacrifice an artifact", discard,
    // pay-life); a choice-free tap ability pays through the tap path, unless
    // its payer chooses at resolution (Metalworker's reveal, CR 107.1c).
    if !payer_chooses_at_resolution(ability)
        && has_tap_component(&ability.cost)
        && !mana_abilities::cost_requires_object_choice(state, controller, object_id, ability)
    {
        return false;
    }
    window_mana_ability_passes_screen(state, controller, object_id, idx, ability, gates)
}

/// CR 605.3a + CR 107.5 + CR 118.3: the readiness checks of
/// [`player_choice_mana_ability_passes_screen`] that hold for any mana ability
/// a payment window activates, whatever its cost's shape: its source's
/// readiness (a tapped source can't pay a {T} cost), its activation
/// restrictions and condition, and its cost's non-mana legs, decided without a
/// legality simulation.
pub(crate) fn window_mana_ability_passes_screen(
    state: &GameState,
    controller: PlayerId,
    object_id: ObjectId,
    idx: usize,
    ability: &AbilityDefinition,
    gates: &mana_abilities::ManaActivationGates,
) -> bool {
    if !is_payment_mana_ability(ability) {
        return false;
    }
    // CR 107.5 + CR 118.3: a tapped source can't pay a {T} cost, so it is
    // refused before any of its cost's choices are gathered.
    if has_tap_component(&ability.cost)
        && state.objects.get(&object_id).is_none_or(|obj| obj.tapped)
    {
        return false;
    }
    if !mana_abilities::mana_ability_ready_without_simulation_gated(
        state,
        controller,
        object_id,
        idx,
        ability,
        ManaPayabilityMode::Planning,
        gates,
    ) {
        return false;
    }
    if !activation_condition_satisfied(state, controller, object_id, idx, ability) {
        return false;
    }
    payment_production_restrictions(ability).is_some()
}

/// CR 601.2g + CR 605.3a + CR 118.10: the choice-free mana abilities — those
/// the automatic payer activates itself, which
/// [`player_choice_mana_abilities_for_payment`] leaves out — whose source the
/// cost of one of `candidates` can take off the battlefield (Ashnod's Altar's
/// "Sacrifice a creature" can take Deathbloom Ritualist). The automatic payer
/// runs after the window, when such a source may be gone, so its mana counts
/// only when the window activates it before its source pays that cost.
pub(crate) fn window_consumable_mana_abilities(
    state: &GameState,
    controller: PlayerId,
    candidates: &[(ObjectId, usize)],
) -> Vec<(ObjectId, usize)> {
    let mut consumable: std::collections::HashSet<ObjectId> = std::collections::HashSet::new();
    for &(object_id, index) in candidates {
        let Some(ability) = state
            .objects
            .get(&object_id)
            .and_then(|obj| obj.abilities.get(index))
        else {
            continue;
        };
        let sacrificed =
            mana_abilities::sacrifice_cost_choice(state, controller, object_id, ability)
                .map(|(_, objects)| objects);
        let exiled = mana_abilities::exile_cost_choice(state, controller, object_id, ability)
            .filter(|(_, zone, _)| *zone == Zone::Battlefield)
            .map(|(_, _, objects)| objects);
        consumable.extend(sacrificed.into_iter().chain(exiled).flatten());
    }
    state
        .battlefield
        .iter()
        .filter(|id| consumable.contains(id))
        .filter_map(|id| Some((*id, state.objects.get(id)?)))
        .filter(|(_, obj)| obj.controller == controller)
        .flat_map(|(object_id, obj)| {
            obj.abilities
                .iter()
                .enumerate()
                .filter(|(_, ability)| {
                    is_payment_mana_ability(ability) && !player_choice_mana_ability_shape(ability)
                })
                .map(move |(idx, _)| (object_id, idx))
        })
        .collect()
}

/// CR 601.2g: how far the board a payment window opens on bounds the mana it
/// could make ([`window_mana_bound`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum WindowManaBound {
    /// The player controls no mana ability only a window could activate.
    NoWindowProducer,
    /// Some mana ability can make more than the opening board shows, so only
    /// activating it tells.
    Unbounded,
    /// The opening board bounds it: the permanents with a mana ability, each to
    /// be sized ([`mana_capacity_matching`]).
    OpeningBoard(Vec<ObjectId>),
}

/// CR 605.3a + CR 106.6 + CR 107.6: whether the board a payment window opens on
/// bounds the mana `controller` could make in it, read in one pass that copies
/// no board. It does unless one of the mana abilities
///
/// * converts mana (Manaforge Cinder's "{1}: Add {B} or {R}." turns floating
///   mana the activation may not spend into mana it may, once per activation);
/// * has an untap-symbol cost (Pili-Pala's "{2}, {Q}"), paid again each time
///   another ability taps its source (Grand Architect);
/// * has a cost that sacrifices, exiles or discards, which can remove a static
///   that blocks another producer (Phyrexian Tower sacrificing Collector Ouphe
///   unlocks Sol Ring in the same window); or
/// * adds an amount that is read as it resolves ([`mana_amount_reads_board`]).
///
/// One whose own cost is not payable yet counts too: the window's earlier
/// activations can pay for it.
pub(crate) fn window_mana_bound(state: &GameState, controller: PlayerId) -> WindowManaBound {
    let mut window_producer = false;
    let mut unbounded = false;
    let mut producers = Vec::new();
    for &object_id in &state.battlefield {
        let Some(obj) = state
            .objects
            .get(&object_id)
            .filter(|obj| obj.zone == Zone::Battlefield && obj.controller == controller)
        else {
            continue;
        };
        let mut produces = false;
        for ability in obj.abilities.iter() {
            if player_choice_mana_ability_shape(ability) {
                window_producer = true;
                unbounded |= mana_abilities::mana_sub_cost_of(&ability.cost).is_some()
                    || cost_has_component(&ability.cost, |component| {
                        matches!(
                            component,
                            AbilityCost::Untap
                                | AbilityCost::Sacrifice(_)
                                | AbilityCost::Exile { .. }
                                | AbilityCost::Discard { .. }
                        )
                    });
            }
            if is_payment_mana_ability(ability) {
                produces = true;
                unbounded |= mana_amount_reads_board(state, controller, object_id, ability);
            }
        }
        if produces {
            producers.push(object_id);
        }
    }
    match (window_producer, unbounded) {
        (false, _) => WindowManaBound::NoWindowProducer,
        (true, true) => WindowManaBound::Unbounded,
        (true, false) => WindowManaBound::OpeningBoard(producers),
    }
}

/// CR 601.2g + CR 605.3a: whether some mana ability only a payment window could
/// activate ([`player_choice_mana_abilities_for_payment`]) is ready on `state`,
/// so a window has a first activation. Judged by the window's own screen, which
/// copies no board; one that is ready here may still fail when activated.
pub(crate) fn has_ready_window_mana_ability(state: &GameState, controller: PlayerId) -> bool {
    let gates = mana_abilities::ManaActivationGates::compute(state);
    player_choice_mana_abilities_for_payment(state, controller).any(|(object_id, idx)| {
        state
            .objects
            .get(&object_id)
            .and_then(|obj| obj.abilities.get(idx))
            .is_some_and(|ability| {
                player_choice_mana_ability_passes_screen(
                    state, controller, object_id, idx, ability, &gates,
                )
            })
    })
}

/// CR 601.2g + CR 605.3b: whether one mana ability adds an amount that is read
/// as it resolves, which the window's own activations can change: Deathbloom
/// Ritualist's "{T}: Add X mana of any one color, where X is the number of
/// creature cards in your graveyard" adds more once Ashnod's Altar has
/// sacrificed a creature. A capacity read now is then no bound on the window. An
/// amount the ability's cost announces (Calciform Pools' "Remove X storage
/// counters") is sized by the largest announceable X.
fn mana_amount_reads_board(
    state: &GameState,
    controller: PlayerId,
    object_id: ObjectId,
    ability: &AbilityDefinition,
) -> bool {
    // CR 608.2c: an instruction before the mana sets its amount (Empowered
    // Autogenerator's charge counter, Metalworker's reveal), so the amount is
    // known only on a board where that instruction has been performed.
    if crate::types::ability::inline_mana_preamble(ability).is_some()
        || reveal_then_mana_shape(ability).is_some()
    {
        return true;
    }
    let Effect::Mana { produced, .. } = &*ability.effect else {
        return false;
    };
    // CR 106.1: one mana of each distinct color among some permanents.
    if matches!(
        produced,
        ManaProduction::DistinctColorsAmongPermanents { .. }
    ) {
        return true;
    }
    let mut counted = false;
    produced.for_each_quantity_expr(&mut |quantity| {
        counted |= !matches!(quantity, QuantityExpr::Fixed { .. });
    });
    counted
        && mana_abilities::largest_announceable_x(state, controller, object_id, ability).is_none()
}

/// CR 601.2g + CR 605.3b: the choice-free mana abilities of `controller`'s
/// permanents whose amount is read from the board. The automatic payer can
/// activate them, but their amount is only provisional until they resolve
/// (CR 605.3b), so the window must schedule them before the board they count
/// changes: Gaea's Cradle's "Add {G} for each creature you control" adds one
/// mana for a creature Ashnod's Altar later sacrifices only if it is tapped
/// first, although the Cradle itself stays on the battlefield.
pub(crate) fn window_board_sized_mana_abilities(
    state: &GameState,
    controller: PlayerId,
) -> Vec<(ObjectId, usize)> {
    state
        .battlefield
        .iter()
        .filter_map(|&object_id| {
            let obj = state
                .objects
                .get(&object_id)
                .filter(|obj| obj.zone == Zone::Battlefield && obj.controller == controller)?;
            Some(
                obj.abilities
                    .iter()
                    .enumerate()
                    .filter(move |(_, ability)| {
                        is_payment_mana_ability(ability)
                            && !player_choice_mana_ability_shape(ability)
                            && mana_amount_reads_board(state, controller, object_id, ability)
                    })
                    .map(move |(idx, _)| (object_id, idx)),
            )
        })
        .flatten()
        .collect()
}

/// CR 117.1d + CR 601.2g: One activation's producible mana shape for the
/// castability gate's colored-shard coverage check (issue #583 / #1234).
#[derive(Debug, Clone, PartialEq, Eq)]
enum ActivatableManaProfileKind {
    Exact(Vec<ManaType>),
    /// CR 106.1: one color is chosen per activation; each option carries the
    /// amount that choice adds (equal for "three mana of any one color",
    /// per color for "equal to your devotion to that color").
    AnyOneColor {
        options: Vec<(ManaType, u32)>,
    },
    AnyCombination {
        count: u32,
        options: Vec<ManaType>,
    },
    CombinationChoices(Vec<Vec<ManaType>>),
}

impl ActivatableManaProfileKind {
    /// CR 605.4a: this kind once `bonus` triggered mana abilities that add "one
    /// mana of any type that permanent produced" (Kinnan, Bonder Prodigy) have
    /// resolved after the tap. Each adds one mana repeating a type the tap made,
    /// so a kind with several producible types becomes one alternative per type
    /// the extra mana could repeat. A kind of combinations is returned as is: its
    /// extra mana is sized by the activation's capacity.
    fn with_repeated_type_bonus(self, bonus: u32) -> Vec<Self> {
        (0..bonus).fold(vec![self], |kinds, _| {
            kinds
                .into_iter()
                .flat_map(|kind| match kind {
                    Self::Exact(types) => {
                        let mut repeated: Vec<ManaType> = Vec::new();
                        for mana_type in &types {
                            if !repeated.contains(mana_type) {
                                repeated.push(*mana_type);
                            }
                        }
                        repeated
                            .into_iter()
                            .map(|mana_type| {
                                let mut extended = types.clone();
                                extended.push(mana_type);
                                Self::Exact(extended)
                            })
                            .collect::<Vec<_>>()
                    }
                    Self::AnyOneColor { options } => vec![Self::AnyOneColor {
                        options: options
                            .into_iter()
                            .map(|(mana_type, count)| {
                                (mana_type, count + repeated_type_bonus_credit(count, 1))
                            })
                            .collect(),
                    }],
                    Self::AnyCombination { count, options } => {
                        vec![Self::AnyCombination {
                            count: count + repeated_type_bonus_credit(count, 1),
                            options,
                        }]
                    }
                    Self::CombinationChoices(options) => vec![Self::CombinationChoices(options)],
                })
                .collect()
        })
    }

    /// `count` mana of any one of `options`.
    fn any_one_color(count: u32, options: Vec<ManaType>) -> Self {
        Self::AnyOneColor {
            options: options
                .into_iter()
                .map(|mana_type| (mana_type, count))
                .collect(),
        }
    }
}

#[derive(Debug, Clone)]
struct ActivatableManaProfile {
    object_id: ObjectId,
    /// The object's planned mana capacity (`feasible_mana_capacity`), which
    /// the generic-mana sum counts for it. A shard assignment that uses an
    /// activation producing less than this is charged the difference.
    capacity: u32,
    kind: ActivatableManaProfileKind,
}

/// One way to spend an activation on colored shards.
struct ProfileApplication {
    /// The shards it leaves for other sources.
    remaining: Vec<Vec<ManaType>>,
    /// Units of its output assigned to shards.
    assigned: u32,
    /// Its total output; units not assigned to shards stay available for generic.
    output: u32,
}

/// CR 106.3 + CR 608.2c: add mana as instructed; for these counted outputs,
/// one chosen type applies to every unit, unlike an "any combination" effect.
/// Keep row sizing and replay on the same class.
pub(crate) fn single_color_production_count(produced: &ManaProduction) -> Option<&QuantityExpr> {
    match produced {
        ManaProduction::AnyOneColor { count, .. }
        | ManaProduction::AnyOneColorAmongPermanents { count, .. }
        | ManaProduction::AnyProduceableBy { count, .. }
        | ManaProduction::AnyInCommandersColorIdentity { count, .. } => Some(count),
        ManaProduction::Fixed { .. }
        | ManaProduction::Colorless { .. }
        | ManaProduction::Mixed { .. }
        | ManaProduction::AnyCombination { .. }
        | ManaProduction::ChosenColor { .. }
        | ManaProduction::NotedType { .. }
        | ManaProduction::AnyCombinationOfObjectColors { .. }
        | ManaProduction::ChoiceAmongExiledColors { .. }
        | ManaProduction::ChoiceAmongCombinations { .. }
        | ManaProduction::DistinctColorsAmongPermanents { .. }
        | ManaProduction::TriggerEventManaType => None,
    }
}

fn resolved_production_count(
    produced: &ManaProduction,
    state: &GameState,
    resolved: &crate::types::ability::ResolvedAbility,
) -> u32 {
    super::effects::mana::resolve_mana_types_for_ability(produced, state, resolved).len() as u32
}

/// CR 106.1 + CR 605.3b + CR 608.2d: Gross mana one activation could add, for
/// capacity planning. An any-one-color amount that reads the color chosen for
/// it is sized by its best color.
fn planned_gross_mana(
    produced: &ManaProduction,
    state: &GameState,
    resolved: &crate::types::ability::ResolvedAbility,
) -> u32 {
    if super::effects::mana::any_one_color_count_reads_choice(produced) {
        return super::effects::mana::any_one_color_outputs(state, produced, resolved)
            .first()
            .map_or(0, |(_, count)| *count as u32);
    }
    resolved_production_count(produced, state, resolved)
}

/// CR 106.1 + CR 608.2d: Whether this ability's amount differs by the color
/// chosen for it (including colors that would add none), i.e. Nyx Lotus with
/// unequal devotion but not Astral Cornucopia.
fn activation_amount_depends_on_color(
    state: &GameState,
    produced: &ManaProduction,
    resolved: &ResolvedAbility,
) -> bool {
    let ManaProduction::AnyOneColor { color_options, .. } = produced else {
        return false;
    };
    if !super::effects::mana::any_one_color_count_reads_choice(produced) {
        return false;
    }
    let outputs = super::effects::mana::any_one_color_outputs(state, produced, resolved);
    let Some(&(_, first)) = outputs.first() else {
        return false;
    };
    outputs.len() != color_options.len() || outputs.iter().any(|(_, amount)| *amount != first)
}

fn profile_kind_from_production(
    state: &GameState,
    object_id: ObjectId,
    controller: PlayerId,
    ability: &AbilityDefinition,
    produced: &ManaProduction,
    resolved: &crate::types::ability::ResolvedAbility,
) -> Option<ActivatableManaProfileKind> {
    match produced {
        ManaProduction::ChoiceAmongCombinations { options } => {
            Some(ActivatableManaProfileKind::CombinationChoices(
                options
                    .iter()
                    .map(|combo| combo.iter().map(mana_color_to_type).collect())
                    .collect(),
            ))
        }
        ManaProduction::AnyOneColor { color_options, .. } => {
            // CR 106.1 + CR 608.2d: an amount that reads the color chosen for
            // it gives each color its own amount (Nykthos's devotion to that
            // color).
            if super::effects::mana::any_one_color_count_reads_choice(produced) {
                let outputs =
                    super::effects::mana::any_one_color_outputs(state, produced, resolved);
                if outputs.is_empty() {
                    return None;
                }
                return Some(ActivatableManaProfileKind::AnyOneColor {
                    options: outputs
                        .into_iter()
                        .map(|(mana_type, count)| (mana_type, count as u32))
                        .collect(),
                });
            }
            Some(ActivatableManaProfileKind::any_one_color(
                resolved_production_count(produced, state, resolved),
                color_options.iter().map(mana_color_to_type).collect(),
            ))
        }
        ManaProduction::AnyCombination { color_options, .. } => {
            Some(ActivatableManaProfileKind::AnyCombination {
                count: resolved_production_count(produced, state, resolved),
                options: color_options.iter().map(mana_color_to_type).collect(),
            })
        }
        ManaProduction::ChosenColor {
            fixed_alternative, ..
        } => {
            let count = resolved_production_count(produced, state, resolved);
            let options = chosen_color_mana_type_options(state, object_id, *fixed_alternative);
            if options.is_empty() {
                return None;
            }
            if count <= 1 && options.len() == 1 {
                Some(ActivatableManaProfileKind::Exact(options))
            } else {
                Some(ActivatableManaProfileKind::any_one_color(count, options))
            }
        }
        // CR 106.7 + CR 608.2k + CR 601.2g: "any type the sacrificed land could
        // produce" has no referent until its cost is paid; credit the union over
        // the cost's legal choices (KCI precedent: the estimator, not the gate,
        // is cost-aware). The count is read from the expression because the
        // resolver yields no types for an unbound referent.
        ManaProduction::AnyProduceableBy {
            count,
            measure,
            land_filter: TargetFilter::CostPaidObject,
        } => {
            let options = could_produce::census(
                state,
                could_produce::CouldProducePopulation::CostCandidates {
                    controller,
                    source: object_id,
                    ability,
                },
                *measure,
            );
            if options.is_empty() {
                return None;
            }
            let count = super::quantity::resolve_quantity_with_targets(state, count, resolved);
            Some(ActivatableManaProfileKind::any_one_color(
                count.max(0) as u32,
                options,
            ))
        }
        ManaProduction::AnyProduceableBy { .. }
        | ManaProduction::ChoiceAmongExiledColors { .. }
        | ManaProduction::AnyInCommandersColorIdentity { .. }
        | ManaProduction::AnyOneColorAmongPermanents { .. } => {
            let options = mana_options_from_production(state, controller, object_id, produced);
            if options.is_empty() {
                return None;
            }
            Some(ActivatableManaProfileKind::any_one_color(
                resolved_production_count(produced, state, resolved),
                options,
            ))
        }
        ManaProduction::DistinctColorsAmongPermanents { .. } => {
            let types =
                super::effects::mana::resolve_mana_types_for_ability(produced, state, resolved);
            if types.is_empty() {
                None
            } else {
                Some(ActivatableManaProfileKind::Exact(types))
            }
        }
        ManaProduction::TriggerEventManaType => None,
        // CR 106.1 + CR 202.2c: Omnath, Locus of All — a one-shot triggered mana
        // effect, never an activatable mana ability tapped during cost payment.
        // No target-bound object exists in this profile context, so it surfaces
        // no activatable profile (CR 106.5).
        ManaProduction::AnyCombinationOfObjectColors { .. } => None,
        _ => {
            let types =
                super::effects::mana::resolve_mana_types_for_ability(produced, state, resolved);
            if types.is_empty() {
                None
            } else {
                Some(ActivatableManaProfileKind::Exact(types))
            }
        }
    }
}

fn activatable_mana_profiles_for_object(
    state: &GameState,
    object_id: ObjectId,
    controller: PlayerId,
    payment_context: Option<&PaymentContext<'_>>,
    casting_spell: Option<ObjectId>,
) -> Vec<ActivatableManaProfile> {
    let Some(obj) = state.objects.get(&object_id) else {
        return Vec::new();
    };
    if obj.zone != Zone::Battlefield || obj.controller != controller {
        return Vec::new();
    }

    // CR 601.2g: A tap mana ability that itself needs mana (such as a filter
    // land) must stay with the exact auto-tap payment probe. A standalone
    // profile cannot represent the mana it consumes to activate, and would let
    // that mana cover the spell as well. Plain tap sources remain here so they
    // can combine with a manual-choice mana ability during the same
    // cost-payment step. Such abilities still count toward the object's
    // capacity (the same total `feasible_mana_capacity` reports).
    let (profiled, capacity_only): (Vec<_>, Vec<_>) = obj
        .abilities
        .iter()
        .enumerate()
        .filter(|(_, ability)| is_payment_mana_ability(ability))
        .partition(|(_, ability)| {
            !(has_tap_component(&ability.cost)
                && mana_abilities::mana_sub_cost_of(&ability.cost).is_some())
        });

    let mut capacity = 0;
    let mut kinds: Vec<ActivatableManaProfileKind> = Vec::new();
    for (idx, ability) in profiled {
        if !mana_ability_usable_for_payment(
            state,
            controller,
            object_id,
            idx,
            ability,
            payment_context,
        ) {
            continue;
        }
        let production = crate::types::ability::chosen_player_mana_production(ability);
        let Effect::Mana { .. } = &*production.unwrap_or(ability).effect else {
            // CR 605.3a + CR 107.1c: a reveal-then-mana ability's production
            // follows its reveal, so it joins the shard profiles through the
            // same sizing as its capacity — else a colourless shard ({C}) is
            // rejected while the scalar capacity would have paid it.
            // CR 605.3b + CR 608.2c: an inline-preamble ability joins the shard
            // profiles with the production its preamble leaves, sized by the
            // same projection as its capacity.
            if crate::types::ability::inline_mana_preamble(ability).is_some() {
                let production = mana_abilities::ability_from_mana_production(ability);
                if let Some(net) = usable_mana_ability_net(
                    state,
                    object_id,
                    controller,
                    ability,
                    CapacityUse::Castability,
                    casting_spell,
                ) {
                    capacity = capacity.max(net);
                }
                let repeated_type_bonus =
                    taps_for_mana_repeated_type_bonus(state, object_id, controller);
                if let Effect::Mana { produced, .. } = &*production.effect {
                    for after in mana_abilities::inline_preamble_outcomes(
                        state, object_id, controller, ability,
                    ) {
                        for kind in sizing_resolutions(&after, &production, object_id, controller)
                            .iter()
                            .filter_map(|resolved| {
                                profile_kind_from_production(
                                    &after,
                                    object_id,
                                    controller,
                                    &production,
                                    produced,
                                    resolved,
                                )
                                .map(|kind| kind.with_repeated_type_bonus(repeated_type_bonus))
                            })
                            .flatten()
                            .filter_map(|kind| {
                                profile_kind_allowed_for_context(kind, payment_context)
                            })
                        {
                            if !kinds.contains(&kind) {
                                kinds.push(kind);
                            }
                        }
                    }
                }
            } else if let Some(shape) = reveal_then_mana_shape(ability) {
                let revealed = reveal_then_mana_profile_kinds(
                    state,
                    object_id,
                    controller,
                    ability,
                    &shape,
                    casting_spell,
                );
                if let Some(net) = usable_mana_ability_net(
                    state,
                    object_id,
                    controller,
                    ability,
                    CapacityUse::Castability,
                    casting_spell,
                ) {
                    capacity = capacity.max(net);
                }
                let repeated_type_bonus =
                    taps_for_mana_repeated_type_bonus(state, object_id, controller);
                kinds.extend(revealed.into_iter().flat_map(|kind| {
                    kind.with_repeated_type_bonus(repeated_type_bonus)
                        .into_iter()
                        .filter_map(|kind| profile_kind_allowed_for_context(kind, payment_context))
                }));
            }
            continue;
        };
        if let Some(net) = usable_mana_ability_net(
            state,
            object_id,
            controller,
            ability,
            CapacityUse::Castability,
            casting_spell,
        ) {
            capacity = capacity.max(net);
        }
        // Candidates whose yields match are one profile, since the shard
        // backtracker branches on every profile.
        let mut ability_kinds: Vec<ActivatableManaProfileKind> = Vec::new();
        for kind in sizing_resolutions(state, ability, object_id, controller)
            .iter()
            .filter_map(|resolved| {
                let resolved = mana_abilities::apply_condition_instead_mana_swap(state, resolved);
                let Effect::Mana { produced, .. } = &resolved.effect else {
                    return None;
                };
                profile_kind_from_production(
                    state, object_id, controller, ability, produced, &resolved,
                )
                .and_then(|kind| profile_kind_allowed_for_context(kind, payment_context))
            })
        {
            if !ability_kinds.contains(&kind) {
                ability_kinds.push(kind);
            }
        }
        kinds.extend(ability_kinds);
    }
    if kinds.is_empty() {
        return Vec::new();
    }
    for (idx, ability) in capacity_only {
        if mana_ability_usable_for_payment(
            state,
            controller,
            object_id,
            idx,
            ability,
            payment_context,
        ) {
            if let Some(net) = usable_mana_ability_net(
                state,
                object_id,
                controller,
                ability,
                CapacityUse::Castability,
                casting_spell,
            ) {
                capacity = capacity.max(net);
            }
        }
    }
    kinds
        .into_iter()
        .map(|kind| ActivatableManaProfile {
            object_id,
            capacity,
            kind,
        })
        .collect()
}

/// CR 106.6: An activation's mana-color rider constrains actual produced mana,
/// not merely each unit's spend restriction. Keep feasibility profiles aligned
/// with auto-tap's concrete source-option gate.
fn profile_kind_allowed_for_context(
    kind: ActivatableManaProfileKind,
    payment_context: Option<&PaymentContext<'_>>,
) -> Option<ActivatableManaProfileKind> {
    let Some(ctx) = payment_context else {
        return Some(kind);
    };
    match kind {
        ActivatableManaProfileKind::Exact(types) => {
            let types: Vec<_> = types
                .into_iter()
                .filter(|mana_type| ctx.permits_actual_mana_type(*mana_type))
                .collect();
            (!types.is_empty()).then_some(ActivatableManaProfileKind::Exact(types))
        }
        ActivatableManaProfileKind::AnyOneColor { options } => {
            let options: Vec<_> = options
                .into_iter()
                .filter(|(mana_type, _)| ctx.permits_actual_mana_type(*mana_type))
                .collect();
            (!options.is_empty()).then_some(ActivatableManaProfileKind::AnyOneColor { options })
        }
        ActivatableManaProfileKind::AnyCombination { count, options } => {
            let options: Vec<_> = options
                .into_iter()
                .filter(|mana_type| ctx.permits_actual_mana_type(*mana_type))
                .collect();
            (!options.is_empty())
                .then_some(ActivatableManaProfileKind::AnyCombination { count, options })
        }
        ActivatableManaProfileKind::CombinationChoices(options) => {
            let options: Vec<_> = options
                .into_iter()
                .map(|combination| {
                    combination
                        .iter()
                        .copied()
                        .filter(|mana_type| ctx.permits_actual_mana_type(*mana_type))
                        .collect::<Vec<_>>()
                })
                .filter(|combination| !combination.is_empty())
                .collect();
            (!options.is_empty()).then_some(ActivatableManaProfileKind::CombinationChoices(options))
        }
    }
}

fn collect_activatable_mana_profiles(
    state: &GameState,
    player: PlayerId,
    exclude: Option<ObjectId>,
    payment_context: Option<&PaymentContext<'_>>,
) -> Vec<ActivatableManaProfile> {
    state
        .battlefield
        .iter()
        .filter(|id| Some(**id) != exclude)
        .flat_map(|&id| {
            // `exclude` is the spell being cast when payment is planned for a cast.
            activatable_mana_profiles_for_object(state, id, player, payment_context, exclude)
        })
        .collect()
}

fn shard_payment_options(shard: ManaCostShard) -> Option<Vec<ManaType>> {
    use super::mana_payment::{shard_to_mana_type, ShardRequirement};
    Some(match shard_to_mana_type(shard) {
        ShardRequirement::Single(mana_type) => vec![mana_type],
        ShardRequirement::Hybrid(a, b) => vec![a, b],
        ShardRequirement::TwoGenericHybrid(mana_type) => vec![mana_type, ManaType::Colorless],
        ShardRequirement::ColorlessHybrid(mana_type) => vec![ManaType::Colorless, mana_type],
        ShardRequirement::Phyrexian(mana_type) => vec![mana_type],
        ShardRequirement::HybridPhyrexian(a, b) => vec![a, b],
        ShardRequirement::TwoGenericHybridPhyrexian(mana_type) => {
            vec![mana_type, ManaType::Colorless]
        }
        ShardRequirement::Snow | ShardRequirement::TwoOrMoreColorSource | ShardRequirement::X => {
            return None;
        }
    })
}

fn group_profiles_by_object(
    profiles: Vec<ActivatableManaProfile>,
) -> Vec<(ObjectId, u32, Vec<ActivatableManaProfileKind>)> {
    // Issue #4878: BTreeMap (not HashMap) so the grouped Vec below is
    // ObjectId-sorted and deterministic across processes, rather than
    // following per-process HashMap iteration order.
    use std::collections::BTreeMap;
    let mut grouped: BTreeMap<ObjectId, (u32, Vec<ActivatableManaProfileKind>)> = BTreeMap::new();
    for profile in profiles {
        let entry = grouped
            .entry(profile.object_id)
            .or_insert_with(|| (profile.capacity, Vec::new()));
        entry.1.push(profile.kind);
    }
    grouped
        .into_iter()
        .map(|(object_id, (capacity, kinds))| (object_id, capacity, kinds))
        .collect()
}

/// CR 106.1 + CR 601.2g: The colored shards one activation can cover, with the
/// units it places there, leaving later sources the remainder; an application
/// placing none is the caller's skip.
fn profile_applications(
    profile: &ActivatableManaProfileKind,
    requirements: &[Vec<ManaType>],
) -> Vec<ProfileApplication> {
    // Interchangeable units beyond the shard count can only be surplus.
    let placeable = |count: &u32| (*count as usize).min(requirements.len());
    // Each unit list is one way to activate, with the mana that activation adds.
    let unit_lists: Vec<(Vec<&[ManaType]>, u32)> = match profile {
        ActivatableManaProfileKind::Exact(types) => {
            vec![(
                types.iter().map(std::slice::from_ref).collect(),
                types.len() as u32,
            )]
        }
        ActivatableManaProfileKind::AnyOneColor { options } => options
            .iter()
            .map(|(color, count)| (vec![std::slice::from_ref(color); placeable(count)], *count))
            .collect(),
        ActivatableManaProfileKind::AnyCombination { count, options } => {
            vec![(vec![options.as_slice(); placeable(count)], *count)]
        }
        ActivatableManaProfileKind::CombinationChoices(choices) => choices
            .iter()
            .map(|choice| {
                (
                    choice.iter().map(std::slice::from_ref).collect(),
                    choice.len() as u32,
                )
            })
            .collect(),
    };
    let mut applications = Vec::new();
    for (units, output) in &unit_lists {
        let mut placements = Vec::new();
        place_units(units, requirements.to_vec(), 0, 0, &mut placements);
        applications.extend(
            placements
                .into_iter()
                .filter(|(_, assigned)| *assigned > 0)
                .map(|(remaining, assigned)| ProfileApplication {
                    remaining,
                    assigned,
                    output: *output,
                }),
        );
    }
    applications
}

/// CR 106.4 + CR 107.4b: Each unit takes a remaining shard one of its types
/// pays; a unit no remaining shard takes is surplus that still pays generic
/// mana, so only placed units are consumed.
fn place_units(
    units: &[&[ManaType]],
    requirements: Vec<Vec<ManaType>>,
    from: usize,
    consumed: u32,
    applications: &mut Vec<(Vec<Vec<ManaType>>, u32)>,
) {
    let Some((unit, rest)) = units.split_first().filter(|_| !requirements.is_empty()) else {
        if !applications
            .iter()
            .any(|(remaining, placed)| *placed == consumed && *remaining == requirements)
        {
            applications.push((requirements, consumed));
        }
        return;
    };
    // An identical next unit takes only later shards, so each placement set is
    // enumerated once rather than once per ordering.
    let next_from = |index: usize| if rest.first() == Some(unit) { index } else { 0 };
    let mut placed = false;
    for (index, payment_options) in requirements.iter().enumerate().skip(from) {
        if payment_options
            .iter()
            .any(|mana_type| unit.contains(mana_type))
        {
            placed = true;
            let mut remaining = requirements.clone();
            remaining.remove(index);
            place_units(
                rest,
                remaining,
                next_from(index),
                consumed + 1,
                applications,
            );
        }
    }
    if !placed {
        place_units(rest, requirements, next_from(from), consumed, applications);
    }
}

/// CR 117.1d + CR 601.2g + CR 106.4: The cheapest way for the objects to
/// cover `requirements`, measured as the generic capacity it uses up. Each
/// covered shard costs one unit; an activation whose output is below the
/// object's planned capacity (blue from Nyx Lotus when green would add more)
/// also forgoes the difference, and its unassigned units stay available for
/// generic.
///
/// Each (object index, residual shards) subproblem has one exact minimum, so
/// it is solved once per invocation: identical profiles reach the same
/// residuals by many paths.
struct ResidualShardSearch<'a> {
    objects: &'a [(ObjectId, u32, Vec<ActivatableManaProfileKind>)],
    memo: std::collections::HashMap<(usize, Vec<Vec<ManaType>>), Option<u32>>,
    /// Subproblems actually solved (memo misses).
    #[cfg(test)]
    steps: u32,
}

impl<'a> ResidualShardSearch<'a> {
    fn new(objects: &'a [(ObjectId, u32, Vec<ActivatableManaProfileKind>)]) -> Self {
        Self {
            objects,
            memo: std::collections::HashMap::new(),
            #[cfg(test)]
            steps: 0,
        }
    }

    fn min_charge(
        &mut self,
        object_index: usize,
        mut requirements: Vec<Vec<ManaType>>,
    ) -> Option<u32> {
        if requirements.is_empty() {
            return Some(0);
        }
        if object_index >= self.objects.len() {
            return None;
        }
        // The minimum does not depend on shard order, so equal residuals share
        // one entry.
        requirements.sort();
        let key = (object_index, requirements);
        if let Some(cached) = self.memo.get(&key) {
            return *cached;
        }
        #[cfg(test)]
        {
            self.steps += 1;
        }
        let best = self.solve(object_index, &key.1);
        self.memo.insert(key, best);
        best
    }

    fn solve(&mut self, object_index: usize, requirements: &[Vec<ManaType>]) -> Option<u32> {
        // Every shard costs at least the unit that pays it.
        let floor = requirements.len() as u32;
        let mut best = self.min_charge(object_index + 1, requirements.to_vec());
        if best == Some(floor) {
            return best;
        }
        let objects = self.objects;
        let (_, capacity, profiles) = &objects[object_index];
        for profile in profiles {
            for application in profile_applications(profile, requirements) {
                let charge = application.assigned + capacity.saturating_sub(application.output);
                let lower_bound = charge + application.remaining.len() as u32;
                if best.is_some_and(|best| lower_bound >= best) {
                    continue;
                }
                if let Some(rest) = self.min_charge(object_index + 1, application.remaining) {
                    let total = charge + rest;
                    if best.is_none_or(|best| total < best) {
                        best = Some(total);
                        if total == floor {
                            return best;
                        }
                    }
                }
            }
        }
        best
    }
}

fn assign_profiles_to_shards(
    profiles: &[ActivatableManaProfile],
    shards: &[ManaCostShard],
) -> Option<u32> {
    let requirements: Vec<Vec<ManaType>> = shards
        .iter()
        .filter_map(|shard| shard_payment_options(*shard))
        .collect();
    if requirements.len() != shards.len() {
        return None;
    }
    let grouped = group_profiles_by_object(profiles.to_vec());
    ResidualShardSearch::new(&grouped).min_charge(0, requirements)
}

/// CR 117.1d + CR 601.2g: Whether residual mana shards could be paid by
/// activating currently legal mana abilities (non-tap sources like Vivi
/// Ornitier's {0} combination mana, unrestricted discard mana, etc.).
///
/// Returns `(covered, capacity_charge)`: the generic capacity the cheapest
/// covering assignment uses up (each covered shard, plus any output an
/// activation forgoes against its object's planned capacity). Callers must
/// subtract it from the summed `feasible_mana_capacity` to avoid counting one
/// activation twice or crediting a color that was not chosen.
pub(crate) fn can_cover_shards_with_activatable_mana(
    state: &GameState,
    player: PlayerId,
    exclude: Option<ObjectId>,
    payment_context: Option<&PaymentContext<'_>>,
    shards: &[ManaCostShard],
) -> (bool, u32) {
    if shards.is_empty() {
        return (true, 0);
    }
    let profiles = collect_activatable_mana_profiles(state, player, exclude, payment_context);
    assign_profiles_to_shards(&profiles, shards)
        .map(|consumed| (true, consumed))
        .unwrap_or((false, 0))
}

fn land_mana_options(
    state: &GameState,
    object_id: ObjectId,
    controller: PlayerId,
    require_untapped: bool,
    payability_mode: ManaPayabilityMode,
    // Precomputed TapsForMana trigger-source list for the board-global sweeps;
    // `None` means compute it for this land (single-land / display / test
    // callers). Byte-identical either way — the indexed and full scans visit the
    // same trigger-bearing permanents.
    aura_sources: Option<&[ObjectId]>,
    gates: Option<&mana_abilities::ManaActivationGates>,
) -> Vec<ManaSourceOption> {
    let Some(obj) = state.objects.get(&object_id) else {
        return Vec::new();
    };
    if obj.zone != Zone::Battlefield || obj.controller != controller {
        return Vec::new();
    }
    if !obj.card_types.core_types.contains(&CoreType::Land) {
        return Vec::new();
    }
    if require_untapped && obj.tapped {
        return Vec::new();
    }
    // CR 602.5a + CR 302.6: Land-creatures (e.g., Dryad Arbor) have summoning sickness and
    // cannot activate tap abilities the turn they enter the battlefield, unless a
    // CanActivateAbilitiesAsThoughHaste static (Tyvar) lifts the gate.
    if require_untapped && restrictions::summoning_sick_for_tap_ability(state, obj) {
        return Vec::new();
    }

    let mut options =
        scan_mana_abilities(state, obj, object_id, controller, payability_mode, gates);

    // CR 305.6 + CR 602.5: Legacy fallback for basic-land subtype-only objects that
    // carry NO EXPLICIT mana ability at all (a nonbasic granted a basic land
    // type by Urborg/Blood Moon-class effects with no accompanying
    // `Effect::Mana` grant). This must NOT fire merely because
    // `scan_mana_abilities` came back empty — it can be empty because a REAL
    // `Effect::Mana` ability exists but was just filtered out by a legality
    // gate (CantBeActivated, CantActivateDuring, an unsatisfied activation
    // condition). Falling back to unconditional subtype-inferred production
    // in that case would silently defeat the gate that filtered it (issue
    // #6469: Karn, the Great Creator's "activated abilities of artifacts your
    // opponents control can't be activated" stopped blocking a Liquimetal-
    // Coating-turned-artifact land's own {T}: Add mana ability, because the
    // ability's legitimate absence from `options` was mistaken for "no
    // ability exists").
    let has_explicit_mana_ability = obj
        .abilities
        .iter()
        .any(|ability| matches!(*ability.effect, Effect::Mana { .. }));
    if options.is_empty() && !has_explicit_mana_ability {
        if let Some(mana_type) = obj
            .card_types
            .subtypes
            .iter()
            .find_map(|s| mana_payment::land_subtype_to_mana_type(s))
        {
            // CR 305.6 + CR 602.5: the intrinsic "{T}: Add [mana symbol]"
            // ability this fallback synthesizes is still an activated (mana)
            // ability — every readiness gate a printed one is checked against
            // (phased-out, detained, tapped/can't-tap, summoning sickness,
            // CantBeActivated/CantActivateDuring, static activation
            // restrictions) must apply to it too, not just the two activation-
            // prohibition statics.
            let blocked = mana_type_to_color(mana_type).is_some_and(|color| {
                mana_abilities::intrinsic_land_mana_ability_blocked(
                    state, controller, object_id, color, gates,
                )
            });
            if !blocked {
                options.push(ManaSourceOption {
                    object_id,
                    ability_index: None,
                    mana_type,
                    source_could_produce_two_or_more_colors:
                        source_could_produce_two_or_more_colors(state, object_id),
                    penalty: ManaSourcePenalty::None,
                    atomic_combination: None,
                    restrictions: Vec::new(),
                    taps_for_mana_overrides: Vec::new(),
                });
            }
        }
    }

    // CR 605.1b + CR 106.12a: fold in bonus mana from TapsForMana-triggered
    // auras (Wild Growth, Fertile Ground, Utopia Sprawl, Verdant Haven, etc.).
    // Each aura fires atomically with the land's tap — so we extend each
    // option's `atomic_combination` rather than adding a second option (which
    // would let the planner double-tap the same land).
    //
    // For Fixed auras (Wild Growth: {G}): one bonus type → no fan-out, same
    // number of options.
    // For AnyOneColor auras (Fertile Ground: any color): N bonus choices →
    // fan-out into N options per base option, one per reachable color, so the
    // planner can pick whichever color satisfies the pending cost.
    //
    // `taps_for_mana_overrides` carries the per-aura choice so the auto-tap
    // resolver can thread the correct `ProductionOverride` into the triggered
    // mana ability at resolution time. `atomic_combination` includes one choice
    // marker per Aura, not its produced quantity; live grouped output supplies
    // the planner's complete units. `production_override_for_option`
    // caps it to the land's own portion when dispatching the land's own ability.
    let local_sources;
    let sources = match aura_sources {
        Some(sources) => sources,
        None => {
            local_sources = taps_for_mana_trigger_sources(state);
            &local_sources
        }
    };
    let aura_bonus = taps_for_mana_aura_bonus_indexed(state, object_id, controller, sources);
    for (trigger_ref, aura_choices) in aura_bonus {
        // aura_choices: [ManaType; N] where N=1 for Fixed, N=5 for any-color.
        // Cross-product: replace each option with N options (one per choice).
        options = options
            .into_iter()
            .flat_map(|opt| {
                let trigger_ref = trigger_ref.clone();
                aura_choices.iter().map(move |&bonus| {
                    let mut combined = opt
                        .atomic_combination
                        .clone()
                        .unwrap_or_else(|| vec![opt.mana_type]);
                    combined.push(bonus);
                    let distinct_color_count = combined
                        .iter()
                        .filter_map(|&mt| mana_type_to_color(mt))
                        .collect::<std::collections::HashSet<_>>()
                        .len();
                    // Carry the existing overrides plus this aura's choice.
                    let mut overrides = opt.taps_for_mana_overrides.clone();
                    overrides.push((trigger_ref.clone(), ProductionOverride::SingleColor(bonus)));
                    ManaSourceOption {
                        object_id: opt.object_id,
                        ability_index: opt.ability_index,
                        mana_type: combined[0],
                        source_could_produce_two_or_more_colors: opt
                            .source_could_produce_two_or_more_colors
                            || distinct_color_count >= 2,
                        penalty: opt.penalty,
                        atomic_combination: Some(combined),
                        restrictions: opt.restrictions.clone(),
                        taps_for_mana_overrides: overrides,
                    }
                })
            })
            .collect();
        // Deduplicate: if two base options already have the same combined
        // output (e.g., a land producing {G} twice), keep one.
        options.dedup();
    }

    with_taps_for_mana_echo_options(state, controller, options, sources)
}

/// CR 106.3 + CR 106.12a + CR 608.2d: each firing echo chooses one of the
/// base ability's actual types. As in the aggregate bonus preview, deduplicate
/// reachable output multisets after each firing, before materializing rows.
/// Each retained row carries an executable first witness for every occurrence.
fn with_taps_for_mana_echo_options(
    state: &GameState,
    controller: PlayerId,
    options: Vec<ManaSourceOption>,
    sources: &[ObjectId],
) -> Vec<ManaSourceOption> {
    let Some(first) = options.first() else {
        return options;
    };
    let tapped_id = first.object_id;
    let echoes: Vec<_> = sources
        .iter()
        .filter_map(|source| state.objects.get(source))
        .filter(|source| source.zone == Zone::Battlefield)
        .flat_map(|source| firing_taps_for_mana_triggers(state, source, tapped_id, controller))
        .filter(|(_, trigger)| is_repeated_type_mana_trigger(trigger))
        .map(|(definition, _)| definition)
        .collect();
    if echoes.is_empty() {
        return options;
    }
    options
        .into_iter()
        .flat_map(|option| {
            // CR 106.12: a tapless sacrifice is not tapping a source for mana.
            if option.ability_index.is_some_and(|index| {
                !has_tap_component(&state.objects[&tapped_id].abilities[index].cost)
            }) {
                return vec![option];
            }
            let mut types: Vec<_> = live_base_mana_output(state, controller, &option)
                .into_iter()
                .map(|unit| unit.mana_type)
                .collect();
            types.sort();
            types.dedup();
            // CR 106.12a: zero output cannot earn a tap-for-mana bonus.
            if types.is_empty() {
                return vec![option];
            }
            // CR 106.3 + CR 106.6 + CR 107.4h: interchangeable outputs must
            // share every live payment property, not merely their mana type.
            // Source identities remain in the witness, including restrictions
            // that resolve relative to a particular producing source.
            let mut classes: Vec<Vec<LiveManaOutputUnit>> = Vec::new();
            let mut rows = vec![(Vec::<(usize, usize)>::new(), option)];
            #[cfg(any(test, feature = "test-support"))]
            let mut work = (0, 0);
            for definition in &echoes {
                let choices: Vec<_> = types
                    .iter()
                    .map(|&mana_type| {
                        let output = live_taps_for_mana_output(
                            state,
                            definition,
                            &ProductionOverride::SingleColor(mana_type),
                        );
                        let ordinal = classes
                            .iter()
                            .position(|class| *class == output)
                            .unwrap_or_else(|| {
                                classes.push(output);
                                classes.len() - 1
                            });
                        (mana_type, ordinal)
                    })
                    .collect();
                let mut seen = std::collections::HashSet::new();
                let mut next = Vec::new();
                for (counts, row) in rows {
                    for &(mana_type, ordinal) in &choices {
                        #[cfg(any(test, feature = "test-support"))]
                        record_echo_option_work(&mut work, EchoOptionWork::Alternative);
                        let mut counts = counts.clone();
                        match counts.binary_search_by_key(&ordinal, |&(class, _)| class) {
                            Ok(index) => counts[index].1 += 1,
                            Err(index) => counts.insert(index, (ordinal, 1)),
                        }
                        if !seen.insert(counts.clone()) {
                            continue;
                        }
                        #[cfg(any(test, feature = "test-support"))]
                        record_echo_option_work(&mut work, EchoOptionWork::Materialization);
                        let mut selected = row.clone();
                        selected
                            .atomic_combination
                            .get_or_insert_with(|| vec![row.mana_type])
                            .push(mana_type);
                        selected.taps_for_mana_overrides.push((
                            definition.clone(),
                            ProductionOverride::SingleColor(mana_type),
                        ));
                        next.push((counts, selected));
                    }
                }
                // `seen` is membership-only: preserve deterministic first
                // witness order, rather than a hash-table iteration preference.
                rows = next;
            }
            rows.into_iter().map(|(_, row)| row).collect()
        })
        .collect()
}

#[cfg(any(test, feature = "test-support"))]
#[derive(Clone, Copy)]
struct EchoOptionWorkState {
    limits: (usize, usize),
    maxima: (usize, usize),
}

#[cfg(any(test, feature = "test-support"))]
std::thread_local! {
    static ECHO_OPTION_WORK: std::cell::Cell<Option<EchoOptionWorkState>> =
        const { std::cell::Cell::new(None) };
}

/// Observe actual alternative visits and row materializations per source
/// expansion, failing before an obsolete Cartesian product can grow large.
#[cfg(any(test, feature = "test-support"))]
pub fn with_echo_option_work_limit<T>(
    limits: (usize, usize),
    action: impl FnOnce() -> T,
) -> (T, (usize, usize)) {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            ECHO_OPTION_WORK.set(None);
        }
    }
    assert!(ECHO_OPTION_WORK
        .replace(Some(EchoOptionWorkState {
            limits,
            maxima: (0, 0),
        }))
        .is_none());
    let _reset = Reset;
    let result = action();
    let observer = ECHO_OPTION_WORK.get().expect("active echo work observer");
    (result, observer.maxima)
}

#[cfg(any(test, feature = "test-support"))]
enum EchoOptionWork {
    Alternative,
    Materialization,
}

#[cfg(any(test, feature = "test-support"))]
fn record_echo_option_work(work: &mut (usize, usize), event: EchoOptionWork) {
    match event {
        EchoOptionWork::Alternative => work.0 += 1,
        EchoOptionWork::Materialization => work.1 += 1,
    }
    if let Some(EchoOptionWorkState { limits, maxima }) = ECHO_OPTION_WORK.get() {
        assert!(
            work.0 <= limits.0 && work.1 <= limits.1,
            "actual echo option expansion exceeded bound: {work:?} > {limits:?}"
        );
        ECHO_OPTION_WORK.set(Some(EchoOptionWorkState {
            limits,
            maxima: (maxima.0.max(work.0), maxima.1.max(work.1)),
        }));
    }
}

/// CR 605.1a + CR 605.3a: Predicate for "this is an activated mana ability
/// with a `{T}` component, or an unambiguous self-sacrifice component, that
/// `controller` could currently activate." Both shapes require no choice
/// among candidates to activate, so auto-tap can select either one exactly
/// as it does a `{T}` cost (Gold's "Sacrifice this token: Add one mana of
/// any color" sits alongside Treasure's `{T}, Sacrifice this artifact`).
/// Single authority shared by `scan_mana_abilities` (which builds per-color
/// `ManaSourceOption` rows) and `max_mana_yield` so the two never diverge on
/// which abilities count as mana sources.
///
/// A cost that collects evidence is not choice-free: CR 701.59a lets the
/// player exile any cards whose mana values reach the total, and which cards
/// go can decide the rest of the payment (CR 118.10: the creature card
/// Molten-Tail Masticore's own cost exiles can't also be the evidence). The
/// automatic payer has no such answer, so Cryptex is activated only through
/// its own prompt, as every other object-choosing mana cost is.
fn is_active_tap_mana_ability(
    state: &GameState,
    object_id: ObjectId,
    controller: PlayerId,
    ability_index: usize,
    ability: &AbilityDefinition,
    payability_mode: ManaPayabilityMode,
    gates: Option<&mana_abilities::ManaActivationGates>,
) -> bool {
    if ability.kind != AbilityKind::Activated
        || !mana_abilities::is_mana_ability(ability)
        || crate::types::ability::chosen_player_mana_production(ability).is_some()
    {
        return false;
    }
    if !has_tap_component(&ability.cost) && !has_unambiguous_self_sacrifice_component(&ability.cost)
    {
        return false;
    }
    if ability
        .cost
        .as_ref()
        .and_then(mana_abilities::collect_evidence_cost_amount)
        .is_some()
    {
        return false;
    }
    // CR 107.3a + CR 605.3a: an announced tap count needs an amount and
    // a disjoint object assignment. Leave it on the explicit activation route.
    if payability_mode == ManaPayabilityMode::Planning
        && ability
            .cost
            .as_ref()
            .is_some_and(super::casting_costs::activation_has_announced_tap_count)
    {
        return false;
    }
    let default_gates;
    let gates = match gates {
        Some(gates) => gates,
        None => {
            default_gates = mana_abilities::ManaActivationGates::compute(state);
            &default_gates
        }
    };
    match payability_mode {
        ManaPayabilityMode::Current => {
            if !mana_abilities::can_activate_mana_ability_now_gated(
                state,
                controller,
                object_id,
                ability_index,
                ability,
                gates,
            ) {
                return false;
            }
        }
        ManaPayabilityMode::Planning => {
            if !mana_abilities::mana_ability_ready_without_simulation_gated(
                state,
                controller,
                object_id,
                ability_index,
                ability,
                ManaPayabilityMode::Planning,
                gates,
            ) {
                return false;
            }
        }
    }
    activation_condition_satisfied(state, controller, object_id, ability_index, ability)
        // CR 605.3b + CR 608.2d: automatic payment asks nothing after the mana. `Current`
        // also answers whether the player can use the source, so it keeps it.
        && (payability_mode == ManaPayabilityMode::Current
            || !mana_abilities::automatic_activation_would_ask(
                state, controller, object_id, ability, gates,
            ))
}

/// Scan an object's abilities for activated mana abilities with a tap cost
/// component or an unambiguous self-sacrifice component. Type-agnostic —
/// works for lands, creatures, artifacts, etc.
fn scan_mana_abilities(
    state: &GameState,
    obj: &crate::game::game_object::GameObject,
    object_id: ObjectId,
    controller: PlayerId,
    payability_mode: ManaPayabilityMode,
    gates: Option<&mana_abilities::ManaActivationGates>,
) -> Vec<ManaSourceOption> {
    let mut options = Vec::new();
    for (ability_index, ability) in obj.abilities.iter().enumerate() {
        if !is_active_tap_mana_ability(
            state,
            object_id,
            controller,
            ability_index,
            ability,
            payability_mode,
            gates,
        ) {
            continue;
        }

        let penalty = object_mana_ability_penalty(state, object_id, ability);
        let source_could_produce_two_or_more_colors =
            source_could_produce_two_or_more_colors(state, object_id);
        for row in emit_source_rows(
            state,
            controller,
            object_id,
            ability_index,
            ability,
            payability_mode,
        ) {
            let option = ManaSourceOption {
                object_id,
                ability_index: Some(ability_index),
                mana_type: row.mana_type,
                source_could_produce_two_or_more_colors,
                penalty,
                atomic_combination: row.atomic_combination,
                restrictions: row.restrictions,
                taps_for_mana_overrides: Vec::new(),
            };
            if !options.contains(&option) {
                options.push(option);
            }
        }
    }
    options
}

/// Per-ability source row: either a plain per-color candidate or a full
/// multi-mana combination. Used by `scan_mana_abilities` to build
/// `ManaSourceOption` rows uniformly across `ManaProduction` variants.
struct SourceRow {
    mana_type: ManaType,
    atomic_combination: Option<Vec<ManaType>>,
    restrictions: Vec<ManaRestriction>,
}

fn emit_source_rows(
    state: &GameState,
    controller: PlayerId,
    object_id: ObjectId,
    _ability_index: usize,
    ability: &AbilityDefinition,
    payability_mode: ManaPayabilityMode,
) -> Vec<SourceRow> {
    let resolved = resolved_mana_ability_for_live_output(state, object_id, controller, ability);
    let Effect::Mana {
        produced,
        restrictions,
        ..
    } = &resolved.effect
    else {
        return Vec::new();
    };
    let concrete_restrictions =
        super::effects::mana::resolve_restrictions(restrictions, state, object_id);
    match produced {
        // CR 605.3b + CR 106.1a: Filter-land combinations. Emit one row per
        // combination so the auto-tap shard assigner can pick whichever
        // combination satisfies the pending cost.
        ManaProduction::ChoiceAmongCombinations { options } => options
            .iter()
            .filter_map(|combo| {
                let types: Vec<ManaType> = combo.iter().map(mana_color_to_type).collect();
                types.first().copied().map(|first| SourceRow {
                    mana_type: first,
                    atomic_combination: Some(types),
                    restrictions: concrete_restrictions.clone(),
                })
            })
            .collect(),
        // CR 605.3b + CR 106.1a/b: Multi-mana from one activation must surface
        // as a single atomic combination so auto-tap does not plan two taps of
        // the same source (issue #2011).
        ManaProduction::Fixed { .. }
        | ManaProduction::Colorless { .. }
        | ManaProduction::Mixed { .. } => {
            let types =
                super::effects::mana::resolve_mana_types_for_ability(produced, state, &resolved);
            if types.is_empty() {
                return Vec::new();
            }
            vec![SourceRow {
                mana_type: types[0],
                atomic_combination: (types.len() > 1).then_some(types),
                restrictions: concrete_restrictions,
            }]
        }
        // CR 106.1 + CR 608.2d: an amount that reads the color chosen for this
        // production (Nykthos's devotion to that color) differs per color.
        // Emit one row per color that would add mana, best first; the
        // auto-tap replay passes the row's color as the choice.
        ManaProduction::AnyOneColor { .. }
            if super::effects::mana::any_one_color_count_reads_choice(produced) =>
        {
            // CR 605.2: zero devotion does not remove the printed activation.
            // Only planning needs a color that would currently produce mana.
            if payability_mode == ManaPayabilityMode::Current {
                return mana_options_from_production(state, controller, object_id, produced)
                    .into_iter()
                    .map(|mana_type| SourceRow {
                        mana_type,
                        atomic_combination: None,
                        restrictions: concrete_restrictions.clone(),
                    })
                    .collect();
            }
            super::effects::mana::any_one_color_outputs(state, produced, &resolved)
                .into_iter()
                .map(|(mana_type, _)| SourceRow {
                    mana_type,
                    atomic_combination: None,
                    restrictions: concrete_restrictions.clone(),
                })
                .collect()
        }
        // CR 106.3 + CR 605.3b: one activation adds the entire same-color
        // bundle. CR 107.3a: unannounced X is not a known zero; preserve its
        // capability rows until the activation's amount choice is made.
        produced
            if single_color_production_count(produced).is_some_and(|count| !count.contains_x()) =>
        {
            let count = resolved_production_count(produced, state, &resolved) as usize;
            // CR 605.2: a legal explicit activation may add zero mana; it
            // still pays its costs, but cannot fund an automatic payment.
            if count == 0 && payability_mode == ManaPayabilityMode::Planning {
                return Vec::new();
            }
            mana_options_from_production(state, controller, object_id, produced)
                .into_iter()
                .map(|mana_type| SourceRow {
                    mana_type,
                    atomic_combination: (count > 1).then(|| vec![mana_type; count]),
                    restrictions: concrete_restrictions.clone(),
                })
                .collect()
        }
        // CR 106.5 + CR 607.2d: a pure chosen-color source whose linked choice
        // was never made cannot produce mana. Display/preview paths may show
        // all five colors, but auto-tap must not plan a payment around an
        // undefined mana type.
        ManaProduction::ChosenColor {
            fixed_alternative: None,
            ..
        } if payability_mode == ManaPayabilityMode::Planning
            && state
                .objects
                .get(&object_id)
                .and_then(|obj| obj.chosen_color())
                .is_none() =>
        {
            Vec::new()
        }
        _ => mana_options_from_production(state, controller, object_id, produced)
            .into_iter()
            .map(|mana_type| SourceRow {
                mana_type,
                atomic_combination: None,
                restrictions: concrete_restrictions.clone(),
            })
            .collect(),
    }
}

/// CR 605.3b — Mana abilities must still satisfy activation conditions.
/// Delegates to the shared restriction checker so that `RequiresCondition`,
/// once-per-turn limits, sorcery-speed, and all other restriction types
/// are enforced uniformly for mana source analysis.
pub(crate) fn activation_condition_satisfied(
    state: &GameState,
    controller: PlayerId,
    object_id: ObjectId,
    ability_index: usize,
    ability: &AbilityDefinition,
) -> bool {
    restrictions::check_activation_restrictions(
        state,
        controller,
        object_id,
        ability_index,
        &ability.activation_restrictions,
    )
    .is_ok()
}

/// CR 106.1: Resolve the mana-type option set for `ChosenColor` production.
///
/// Gate lands ("Add {B} or one mana of the chosen color") carry a
/// `fixed_alternative` alongside the as-enters chosen color — both are legal
/// outputs once the color is chosen. Pure chosen-color producers (Utopia Sprawl)
/// with no color chosen yet fall back to all five colors so preview and
/// mana-source analysis paths surface a non-empty set.
pub(crate) fn chosen_color_mana_type_options(
    state: &GameState,
    object_id: ObjectId,
    fixed_alternative: Option<ManaColor>,
) -> Vec<ManaType> {
    let mut options = Vec::new();
    if let Some(fixed) = fixed_alternative {
        options.push(mana_color_to_type(&fixed));
    }
    if let Some(chosen) = state
        .objects
        .get(&object_id)
        .and_then(|obj| obj.chosen_color())
    {
        let chosen_type = mana_color_to_type(&chosen);
        if !options.contains(&chosen_type) {
            options.push(chosen_type);
        }
    } else if fixed_alternative.is_none() {
        return ManaColor::ALL.iter().map(mana_color_to_type).collect();
    }
    options
}

/// CR 106.1b: The live mana-type option set `produced` offers when `controller`
/// activates `object_id`'s mana ability in `state`, as auto-payment and
/// mana-source enumeration see it, including state-dependent producers (chosen
/// color, "could produce", commander identity).
pub fn mana_options_from_production(
    state: &GameState,
    controller: PlayerId,
    object_id: ObjectId,
    produced: &ManaProduction,
) -> Vec<ManaType> {
    match produced {
        ManaProduction::Fixed { colors, .. } => {
            let mut options = Vec::new();
            for color in colors {
                let mana_type = mana_color_to_type(color);
                if !options.contains(&mana_type) {
                    options.push(mana_type);
                }
            }
            options
        }
        ManaProduction::Colorless { .. } => vec![ManaType::Colorless],
        ManaProduction::AnyOneColor { color_options, .. }
        | ManaProduction::AnyCombination { color_options, .. } => {
            let mut options = Vec::new();
            for color in color_options {
                let mana_type = mana_color_to_type(color);
                if !options.contains(&mana_type) {
                    options.push(mana_type);
                }
            }
            options
        }
        // CR 106.1: Resolve chosen-color production, including the fixed-color
        // alternative on Gate lands ("Add {B} or one mana of the chosen color").
        ManaProduction::ChosenColor {
            fixed_alternative, ..
        } => chosen_color_mana_type_options(state, object_id, *fixed_alternative),
        // CR 106.1b + CR 106.5: Engine-set noted type (Jeweled Amulet class).
        // Unreachable in practice today — no printed land has this mechanic.
        ManaProduction::NotedType { .. } => {
            super::effects::mana::noted_mana_type_for(state, object_id)
                .into_iter()
                .collect()
        }
        // CR 106.7 + CR 106.1b / CR 105.1: what lands matching `land_filter`
        // could produce, projected by the clause's measure — the full type set
        // incl. Colorless (Reflecting Pool class), or the colors only (Exotic
        // Orchard / Gond Gate class). This enumeration has no resolving
        // ability, so a cost-referent form ("the sacrificed land") has no
        // pre-activation option set and contributes nothing, like
        // `AnyCombinationOfObjectColors` below.
        ManaProduction::AnyProduceableBy {
            measure,
            land_filter,
            ..
        } => could_produce::options_for_clause(
            state,
            *measure,
            land_filter,
            controller,
            object_id,
            None,
        ),
        // CR 605.1a + CR 406.1 + CR 610.3: Compute colors dynamically from cards
        // exiled-with this source via `state.exile_links` (Pit of Offerings).
        ManaProduction::ChoiceAmongExiledColors { source } => {
            super::effects::mana::exiled_color_options(state, *source, object_id)
        }
        // CR 605.3b + CR 106.1a: Filter lands — union of all colors appearing
        // across the combination options. Used for UI frame-color display
        // (`display_land_mana_colors`). The shard assigner in `casting_costs`
        // does NOT consume this — it uses `atomic_combination` on each
        // source row so combos are picked atomically.
        ManaProduction::ChoiceAmongCombinations { options } => {
            let mut out = Vec::new();
            for combo in options {
                for color in combo {
                    let mana_type = mana_color_to_type(color);
                    if !out.contains(&mana_type) {
                        out.push(mana_type);
                    }
                }
            }
            out
        }
        // CR 106.1: Mixed colorless + colored (e.g. {C}{W}, {C}{C}{R}).
        ManaProduction::Mixed {
            colorless_count,
            colors,
        } => {
            let mut out = Vec::new();
            if *colorless_count > 0 {
                out.push(ManaType::Colorless);
            }
            for color in colors {
                let mana_type = mana_color_to_type(color);
                if !out.contains(&mana_type) {
                    out.push(mana_type);
                }
            }
            out
        }
        // CR 903.4 + CR 903.4f: Compute colors dynamically from the
        // activator's commander(s)' combined color identity.
        ManaProduction::AnyInCommandersColorIdentity { .. } => {
            super::commander::commander_color_identity(state, controller)
                .iter()
                .map(mana_color_to_type)
                .collect()
        }
        // CR 106.1 + CR 109.1: Faeburrow-style "one of each color among permanents
        // you control". Delegates to the shared resolver so the cost-payment path
        // and direct activation see identical option sets.
        ManaProduction::DistinctColorsAmongPermanents { filter } => {
            super::effects::mana::distinct_colors_among_permanents(state, None, object_id, filter)
                .iter()
                .map(mana_color_to_type)
                .collect()
        }
        // CR 106.1: Determine available mana options from colors among matching permanents.
        ManaProduction::AnyOneColorAmongPermanents { filter, .. } => {
            super::effects::mana::distinct_colors_among_permanents(state, None, object_id, filter)
                .iter()
                .map(mana_color_to_type)
                .collect()
        }
        // CR 106.1 + CR 202.2c: Omnath, Locus of All — colors come from a target
        // object bound at trigger resolution, not available in this mana-source
        // enumeration context (no target / no ability). Contributes no option set
        // (CR 106.5), mirroring TriggerEventManaType.
        ManaProduction::AnyCombinationOfObjectColors { .. } => Vec::new(),
        // CR 603.7c + CR 106.3: "add one mana of any type that land produced"
        // resolves only inside a triggered ability (TapsForMana). For the mana
        // source enumeration path (cost-payment auto-tap, direct activation),
        // there is no trigger context — this variant has no pre-resolution
        // option set and contributes nothing to mana-source analysis.
        ManaProduction::TriggerEventManaType => Vec::new(),
    }
}

/// CR 205.4g / CR 106.3 / CR 107.4h: a permanent with the "snow" supertype is a snow
/// source; mana produced by its abilities is snow mana (spendable for {S}). Reads the
/// LAYERED (post-CR-613) supertype set on the object, so continuously-granted Snow counts
/// and continuously-removed Snow does not (CR 205.4b). A missing object / ObjectId(0)
/// sentinel is not a snow source.
pub(crate) fn source_is_snow(state: &GameState, source_id: ObjectId) -> bool {
    state
        .objects
        .get(&source_id)
        .is_some_and(|obj| obj.card_types.supertypes.contains(&Supertype::Snow))
}

/// CR 106.7: Count distinct colors after applicable replacements, even if
/// the source's abilities cannot currently be activated.
pub(crate) fn source_could_produce_two_or_more_colors(
    state: &GameState,
    object_id: ObjectId,
) -> bool {
    super::could_produce::could_produce(state, object_id)
        .into_iter()
        .filter(|&mana_type| mana_type != ManaType::Colorless)
        .nth(1)
        .is_some()
}

pub(crate) fn mana_production_could_produce_two_or_more_colors(
    state: &GameState,
    controller: PlayerId,
    source_id: ObjectId,
    produced: &ManaProduction,
) -> bool {
    let mut colors = Vec::new();
    collect_production_colors(state, controller, source_id, produced, &mut colors);
    colors.len() >= 2
}

fn collect_production_colors(
    state: &GameState,
    controller: PlayerId,
    source_id: ObjectId,
    produced: &ManaProduction,
    colors: &mut Vec<ManaType>,
) {
    for mana_type in mana_options_from_production(state, controller, source_id, produced) {
        if mana_type == ManaType::Colorless || colors.contains(&mana_type) {
            continue;
        }
        colors.push(mana_type);
    }
}

/// CR 605.1b + CR 106.12a: Enumerate the mana bonus options that
/// `TapsForMana`-triggered auras (Wild Growth, Fertile Ground, Utopia Sprawl,
/// Verdant Haven, etc.) would contribute when `land_id` is tapped by
/// `controller`.
///
/// Returns one inner `Vec<ManaType>` per aura per *color choice*:
/// - `Fixed` auras (Wild Growth): one element `[Green]` — a single concrete
///   bonus added unconditionally.
/// - `AnyOneColor` auras (Fertile Ground): one element per color option
///   (`[White]`, `[Blue]`, … `[Green]`) — the planner must pick exactly one
///   color per activation.
///
/// Callers use this to fan out `land_mana_options` into one
/// `ManaSourceOption` per reachable combination, preserving choice semantics
/// so a Forest + Fertile Ground correctly covers `{W}`, `{U}`, `{B}`, `{R}`,
/// or `{G}` as the bonus color.  `max_mana_yield` just takes `.len()` on the
/// outer vec (one bonus unit per aura regardless of color count).
///
/// Reuses the card and player matching predicates from the trigger resolver so
/// planning and firing cannot drift.
/// Returns `(trigger_definition_ref, color_choices)` per attached TapsForMana trigger.
/// Callers use `trigger_definition_ref` to build `taps_for_mana_overrides` on the
/// resulting `ManaSourceOption` so the resolver can thread the chosen color
/// into the aura's triggered mana ability at inline resolution time.
/// Battlefield objects carrying at least one `TapsForMana` trigger. The hot
/// board-global auto-tap / activatable sweeps compute this list ONCE before
/// their per-land loop and thread it into `taps_for_mana_aura_bonus_indexed`,
/// turning a per-land full-battlefield scan into a per-land walk over only the
/// (usually tiny) set of trigger-bearing permanents.
pub(crate) fn taps_for_mana_trigger_sources(state: &GameState) -> Vec<ObjectId> {
    crate::game::perf_counters::record_mana_aura_trigger_scan();
    state
        .battlefield
        .iter()
        .copied()
        .filter(|object_id| {
            state.objects.get(object_id).is_some_and(|obj| {
                obj.trigger_definitions
                    .iter_all()
                    .any(|entry| entry.definition.mode == TriggerMode::TapsForMana)
            })
        })
        .collect()
}

/// CR 605.1b + CR 603.2: the active `TapsForMana` triggers of `obj` that fire
/// when `tapped_id` is tapped for mana by `controller`, through the card and
/// player matcher authorities the trigger resolver uses, so planning and firing
/// cannot drift.
pub(super) fn firing_taps_for_mana_triggers<'a>(
    state: &'a GameState,
    obj: &'a crate::game::game_object::GameObject,
    tapped_id: ObjectId,
    controller: PlayerId,
) -> impl Iterator<Item = (TriggerDefinitionRef, &'a TriggerDefinition)> {
    let source_context = trigger_source_context_for_latch(state, obj);
    super::functioning_abilities::active_trigger_definitions(state, obj)
        .filter(|active| active.definition.mode == TriggerMode::TapsForMana)
        .filter(move |active| {
            super::trigger_matchers::taps_for_mana_card_matches(
                active.definition,
                state,
                tapped_id,
                &source_context,
            ) && super::trigger_matchers::valid_player_matches(
                active.definition,
                state,
                controller,
                &source_context,
            )
        })
        .map(|active| (active.definition_ref, active.definition))
}

fn is_repeated_type_mana_trigger(trigger: &TriggerDefinition) -> bool {
    trigger.execute.as_deref().is_some_and(|execute| {
        matches!(
            &*execute.effect,
            Effect::Mana {
                produced: ManaProduction::TriggerEventManaType,
                ..
            }
        )
    })
}

/// CR 605.4a + CR 106.12a: mana a triggered mana ability adds, one unit per
/// firing, when `tapped_id` is tapped for mana by `controller` and the added
/// mana repeats the type that tap produced (Kinnan, Bonder Prodigy;
/// `TriggerEventManaType`). It resolves immediately after the mana ability that
/// triggered it, so it is part of what the tap can pay with. Complements
/// `taps_for_mana_aura_bonus`, which sizes the typed (Aura) bonuses.
pub(crate) fn taps_for_mana_repeated_type_bonus(
    state: &GameState,
    tapped_id: ObjectId,
    controller: PlayerId,
) -> u32 {
    taps_for_mana_trigger_sources(state)
        .into_iter()
        .filter_map(|source_id| state.objects.get(&source_id))
        .flat_map(|obj| firing_taps_for_mana_triggers(state, obj, tapped_id, controller))
        .filter(|(_, trigger)| is_repeated_type_mana_trigger(trigger))
        .count() as u32
}

pub(crate) fn taps_for_mana_aura_bonus(
    state: &GameState,
    land_id: ObjectId,
    controller: PlayerId,
) -> Vec<(TriggerDefinitionRef, Vec<ManaType>)> {
    let sources = taps_for_mana_trigger_sources(state);
    taps_for_mana_aura_bonus_indexed(state, land_id, controller, &sources)
}

/// Indexed arity of `taps_for_mana_aura_bonus`: iterates only the precomputed
/// `sources` (trigger-bearing permanents) instead of the whole battlefield.
/// Byte-identical to the full scan — preserves the `land_id` self-skip, the
/// per-source card and player matcher authorities, and the deliberate absence
/// of a trigger-source controller filter (Aura-Theft semantics).
pub(crate) fn taps_for_mana_aura_bonus_indexed(
    state: &GameState,
    land_id: ObjectId,
    controller: PlayerId,
    sources: &[ObjectId],
) -> Vec<(TriggerDefinitionRef, Vec<ManaType>)> {
    let mut per_aura: Vec<(TriggerDefinitionRef, Vec<ManaType>)> = Vec::new();
    for &object_id in sources.iter() {
        // Skip the land itself — we're looking for OTHER permanents whose
        // TapsForMana trigger fires when `land_id` is tapped.
        if object_id == land_id {
            continue;
        }
        let Some(obj) = state.objects.get(&object_id) else {
            continue;
        };
        // Intentionally NOT filtering by obj.controller: an opponent can
        // control an aura attached to your land (e.g., via Aura Theft), and
        // the trigger still fires for the tapping player when the land is
        // tapped. `taps_for_mana_card_matches` handles the attachment check.
        for (definition_ref, trigger) in
            firing_taps_for_mana_triggers(state, obj, land_id, controller)
        {
            let Some(execute) = trigger.execute.as_deref() else {
                continue;
            };
            let Effect::Mana { produced, .. } = &*execute.effect else {
                continue;
            };
            // For Fixed production the choices are collapsed to one concrete
            // option; for AnyOneColor each color is a separate choice.
            // `mana_options_from_production` already does this enumeration.
            let choices = mana_options_from_production(state, controller, object_id, produced);
            if !choices.is_empty() {
                per_aura.push((definition_ref, choices));
            }
        }
    }
    per_aura
}

/// CR 605.1b + CR 605.3b: Enumerate object ids on the battlefield whose
/// `TapsForMana` triggered ability would fire when `land_id` is tapped for
/// mana by `controller`. Returns the trigger-source object ids (the auras /
/// equipment / static permanents whose trigger contributed mana to the pool
/// keyed at `source_id = aura_id`).
///
/// Used by `handle_untap_land_for_mana` to refund coupled bonus mana when the
/// player invokes the manual untap convenience: refunding only the land's
/// mana would strand the aura's contribution and allow an infinite
/// tap-untap-tap exploit (Fertile Ground, Wild Growth, Utopia Sprawl, Trace
/// of Abundance, Verdant Haven, Market Festival, Weirding Wood, Overgrowth).
///
/// Reuses `taps_for_mana_card_matches` — the same single-authority card-identity
/// predicate `match_taps_for_mana` uses at trigger-firing time — so the refund
/// and firing paths cannot drift. No `GameEvent` is synthesized: the predicate
/// is probed directly with the land as the mana source.
pub(crate) fn aura_taps_for_mana_sources_for_land(
    state: &GameState,
    land_id: ObjectId,
    controller: PlayerId,
) -> Vec<ObjectId> {
    let mut sources = Vec::new();
    // CR 731.2: iterate the independent-permanent list (excludes absorbed merge components).
    for &object_id in state.battlefield.iter() {
        let Some(obj) = state.objects.get(&object_id) else {
            continue;
        };
        let source_context = trigger_source_context_for_latch(state, obj);
        if obj.controller != controller {
            continue;
        }
        for entry in obj.trigger_definitions.iter_all() {
            let trigger = entry.definition();
            if trigger.mode != TriggerMode::TapsForMana {
                continue;
            }
            // CR 605.1b: A `TapsForMana` trigger fires when its `valid_card`
            // resolves to the land that produced mana. `AttachedTo` is the
            // canonical aura-on-land shape; `SelfRef` covers the
            // self-tapping land case (already refunded by the land's own
            // `source_id`, but kept here for completeness).
            if super::trigger_matchers::taps_for_mana_card_matches(
                trigger,
                state,
                land_id,
                &source_context,
            ) && object_id != land_id
                && !sources.contains(&object_id)
            {
                sources.push(object_id);
            }
        }
    }
    sources
}

/// CR 608.2h + CR 106.7: Capture `object`'s public characteristics together with
/// the mana types it could produce as it last existed, for a cost-paid referent
/// ("the sacrificed land"). Taken while the permanent is still on the
/// battlefield with layers applied, so a granted ability (Urborg's Swamp
/// intrinsic, CR 305.6) is part of the answer and a removed one is not. "Could
/// produce" is defined for permanents; a card paid from a graveyard, library, or
/// hand has no such set. The reading is `could_produce::could_produce`, the one
/// CR 106.7 authority, anchored to the permanent's own controller — for a
/// sacrifice that is the activator (CR 701.21a).
pub(crate) fn snapshot_with_produceable_mana_types(
    state: &GameState,
    object: &crate::game::game_object::GameObject,
) -> crate::types::game_state::LKISnapshot {
    let mut lki = object.snapshot_for_mana_spent();
    if object.zone == Zone::Battlefield {
        lki.produceable_mana_types = could_produce::could_produce(state, object.id);
    }
    lki
}

/// The colors a mana production's descriptor gives with no game state to read:
/// what a card alone says, for callers such as drafting that have no game.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StaticProductionColors {
    /// CR 106.1a: exactly these colors, in descriptor order without repeats.
    /// Empty for colorless mana, which has no color (CR 105.1 + CR 106.1b).
    Concrete(Vec<ManaColor>),
    /// CR 105.4: a color a player chooses, alone or beside a fixed one. The
    /// card fixes no color set, so each caller decides what the choice is
    /// worth to it.
    Chosen,
    /// The colors come from other objects, a commander's color identity or a
    /// triggering event (CR 106.7 for "could produce"), so the card alone
    /// gives none.
    StateDependent,
}

/// The one reading of a [`ManaProduction`] as colors known from the card alone.
/// Exhaustive with no wildcard arm, so a new variant must be classified here.
/// The state-aware counterpart is [`mana_options_from_production`].
pub fn static_production_colors(produced: &ManaProduction) -> StaticProductionColors {
    fn distinct<'a>(colors: impl IntoIterator<Item = &'a ManaColor>) -> StaticProductionColors {
        let mut unique = Vec::new();
        for &color in colors {
            if !unique.contains(&color) {
                unique.push(color);
            }
        }
        StaticProductionColors::Concrete(unique)
    }
    match produced {
        ManaProduction::Fixed { colors, .. } | ManaProduction::Mixed { colors, .. } => {
            distinct(colors)
        }
        ManaProduction::AnyOneColor { color_options, .. }
        | ManaProduction::AnyCombination { color_options, .. } => distinct(color_options),
        ManaProduction::ChoiceAmongCombinations { options } => distinct(options.iter().flatten()),
        ManaProduction::Colorless { .. } => StaticProductionColors::Concrete(Vec::new()),
        ManaProduction::ChosenColor { .. } => StaticProductionColors::Chosen,
        ManaProduction::NotedType { .. }
        | ManaProduction::AnyCombinationOfObjectColors { .. }
        | ManaProduction::AnyProduceableBy { .. }
        | ManaProduction::ChoiceAmongExiledColors { .. }
        | ManaProduction::AnyInCommandersColorIdentity { .. }
        | ManaProduction::DistinctColorsAmongPermanents { .. }
        | ManaProduction::AnyOneColorAmongPermanents { .. }
        | ManaProduction::TriggerEventManaType => StaticProductionColors::StateDependent,
    }
}

pub fn mana_color_to_type(color: &ManaColor) -> ManaType {
    match color {
        ManaColor::White => ManaType::White,
        ManaColor::Blue => ManaType::Blue,
        ManaColor::Black => ManaType::Black,
        ManaColor::Red => ManaType::Red,
        ManaColor::Green => ManaType::Green,
    }
}

pub fn mana_type_to_color(mana_type: ManaType) -> Option<ManaColor> {
    match mana_type {
        ManaType::White => Some(ManaColor::White),
        ManaType::Blue => Some(ManaColor::Blue),
        ManaType::Black => Some(ManaColor::Black),
        ManaType::Red => Some(ManaColor::Red),
        ManaType::Green => Some(ManaColor::Green),
        ManaType::Colorless => None,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::game::scenario::{GameScenario, P0};
    use crate::game::zones::create_object;
    use crate::types::ability::{
        AbilityCost, AbilityDefinition, AbilityKind, ChosenAttribute, ManaContribution,
        QuantityExpr, SacrificeCost,
    };
    use crate::types::identifiers::CardId;
    use crate::types::mana::CouldProduceMeasure;

    /// The card-alone reading separates colors the descriptor names, a color a
    /// player chooses (CR 105.4) and colors only game state can give (CR 106.7).
    #[test]
    fn static_production_colors_separates_concrete_chosen_and_state_dependent() {
        let one = || QuantityExpr::Fixed { value: 1 };
        // Cascade Bluffs' filter ability: each color once, in order.
        assert_eq!(
            static_production_colors(&ManaProduction::ChoiceAmongCombinations {
                options: vec![
                    vec![ManaColor::Blue, ManaColor::Blue],
                    vec![ManaColor::Blue, ManaColor::Red],
                    vec![ManaColor::Red, ManaColor::Red],
                ],
            }),
            StaticProductionColors::Concrete(vec![ManaColor::Blue, ManaColor::Red])
        );
        assert_eq!(
            static_production_colors(&ManaProduction::Colorless { count: one() }),
            StaticProductionColors::Concrete(Vec::new())
        );
        // Thriving Grove: {G} or the chosen color.
        assert_eq!(
            static_production_colors(&ManaProduction::ChosenColor {
                count: one(),
                contribution: ManaContribution::Base,
                fixed_alternative: Some(ManaColor::Green),
            }),
            StaticProductionColors::Chosen
        );
        // Command Tower.
        assert_eq!(
            static_production_colors(&ManaProduction::AnyInCommandersColorIdentity {
                count: one(),
                contribution: ManaContribution::Base,
            }),
            StaticProductionColors::StateDependent
        );
    }

    /// CR 106.12a + CR 608.2d: fail at the actual expansion site before an
    /// obsolete ordered-choice product can allocate millions of source rows.
    #[test]
    fn echo_option_expansion_bounds_equivalent_firings_before_row_clones() {
        use crate::game::scenario::{GameScenario, P0};
        let mut scenario = GameScenario::new();
        for _ in 0..24 {
            scenario.add_enchantment_from_oracle(P0, "Mirari's Wake",
                "Creatures you control get +1/+1.\nWhenever you tap a land for mana, add one mana of any type that land produced.");
        }
        let chamber = scenario.add_land_from_oracle(P0, "Simic Growth Chamber",
            "This land enters tapped.\nWhen this land enters, return a land you control to its owner's hand.\n{T}: Add {G}{U}.").id();
        let mut runner = scenario.build();
        runner.state_mut().objects.get_mut(&chamber).unwrap().tapped = false;
        let (rows, work) = with_echo_option_work_limit((600, 324), || {
            activatable_land_mana_options(runner.state(), chamber, P0)
        });
        assert_eq!(rows.len(), 25);
        assert!(rows
            .iter()
            .all(|row| row.taps_for_mana_overrides.len() == 24));
        assert_eq!(work, (600, 324), "the observer must visit the real sites");
    }

    /// CR 106.1 + CR 601.2g: Twenty identical Nyx Lotus profiles (G3/U1)
    /// against ten {U} shards reach each (object, residual) subproblem by many
    /// paths. Each is solved once, and the minimum charge is unchanged: every
    /// blue activation costs its unit plus the two green it forgoes.
    #[test]
    fn residual_shard_search_solves_each_subproblem_once() {
        const OBJECTS: usize = 20;
        const SHARDS: usize = 10;
        let lotus = ActivatableManaProfileKind::AnyOneColor {
            options: vec![(ManaType::Green, 3), (ManaType::Blue, 1)],
        };
        let objects: Vec<_> = (0..OBJECTS)
            .map(|index| (ObjectId(index as u64 + 1), 3, vec![lotus.clone()]))
            .collect();
        let mut search = ResidualShardSearch::new(&objects);
        let charge = search.min_charge(0, vec![vec![ManaType::Blue]; SHARDS]);
        assert_eq!(charge, Some(SHARDS as u32 * 3));
        let subproblems = ((OBJECTS + 1) * (SHARDS + 1)) as u32;
        assert!(
            search.steps <= subproblems,
            "solved {} subproblems, at most {subproblems} distinct exist",
            search.steps
        );
    }

    fn verge_ability(color: ManaColor) -> AbilityDefinition {
        AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Mana {
                produced: ManaProduction::Fixed {
                    colors: vec![color],
                    contribution: ManaContribution::Base,
                },
                restrictions: vec![],
                grants: vec![],
                expiry: None,
                target: None,
            },
        )
        .cost(AbilityCost::Tap)
    }

    #[test]
    fn instant_only_land_cannot_supply_payment_capacity() {
        let mut state = GameState::new_two_player(42);
        let controller = PlayerId(0);
        state.waiting_for = WaitingFor::Priority { player: controller };
        let land = create_object(
            &mut state,
            CardId(901),
            controller,
            "Restricted Forest".to_string(),
            Zone::Battlefield,
        );
        let object = state.objects.get_mut(&land).unwrap();
        object.card_types.core_types.push(CoreType::Land);
        Arc::make_mut(&mut object.abilities).push(
            verge_ability(ManaColor::Green)
                .activation_restrictions(vec![ActivationRestriction::AsInstant]),
        );

        assert!(!activatable_mana_options(&state, land, controller).is_empty());
        assert_eq!(feasible_mana_capacity(&state, land, controller, None), 0);

        Arc::make_mut(&mut state.objects.get_mut(&land).unwrap().abilities)
            .push(verge_ability(ManaColor::Blue));
        assert_eq!(feasible_mana_capacity(&state, land, controller, None), 1);
    }

    use crate::game::test_fixtures::brushland_colored_ability;

    fn add_verge_land(
        state: &mut GameState,
        controller: PlayerId,
        name: &str,
        unconditional_color: ManaColor,
        conditional_color: ManaColor,
        condition_text: &str,
    ) -> ObjectId {
        use crate::types::ability::ActivationRestriction;

        let verge = create_object(
            state,
            CardId(100),
            controller,
            name.to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&verge).unwrap();
        obj.card_types.core_types.push(CoreType::Land);
        Arc::make_mut(&mut obj.abilities).push(verge_ability(unconditional_color));
        Arc::make_mut(&mut obj.abilities).push(
            verge_ability(conditional_color).activation_restrictions(vec![
                ActivationRestriction::RequiresCondition {
                    condition: crate::parser::oracle_condition::parse_restriction_condition(
                        condition_text,
                    ),
                },
            ]),
        );
        verge
    }

    /// Build a single-ability land with a given `ManaProduction` and run
    /// `display_land_mana_pips` against it. Used by the parametric pip table
    /// below to verify every variant projects to the expected `Vec<ManaPip>`.
    fn pips_for_production(production: ManaProduction) -> Vec<ManaPip> {
        pips_for_production_with_chosen_color(production, None)
    }

    fn pips_for_production_with_chosen_color(
        production: ManaProduction,
        chosen_color: Option<ManaColor>,
    ) -> Vec<ManaPip> {
        let mut state = GameState::new_two_player(42);
        let id = create_object(
            &mut state,
            CardId(900),
            PlayerId(0),
            "Test Land".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Land);
        if let Some(color) = chosen_color {
            obj.chosen_attributes.push(ChosenAttribute::Color(color));
        }
        let ability = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Mana {
                produced: production,
                restrictions: vec![],
                grants: vec![],
                expiry: None,
                target: None,
            },
        )
        .cost(AbilityCost::Tap);
        Arc::make_mut(&mut obj.abilities).push(ability);
        display_land_mana_pips(&state, id, PlayerId(0))
    }

    /// Build a single-ability `{T}`-cost producer with a given `ManaProduction`
    /// and return its `max_mana_yield`.
    fn yield_for_production(production: ManaProduction) -> u32 {
        let mut state = GameState::new_two_player(42);
        let id = create_object(
            &mut state,
            CardId(900),
            PlayerId(0),
            "Test Producer".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Artifact);
        let ability = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Mana {
                produced: production,
                restrictions: vec![],
                grants: vec![],
                expiry: None,
                target: None,
            },
        )
        .cost(AbilityCost::Tap);
        Arc::make_mut(&mut obj.abilities).push(ability);
        max_mana_yield(&state, id, PlayerId(0))
    }

    /// `max_mana_yield` reports a producer's full mana output, not a flat 1,
    /// so reported capacity reflects multi-mana sources (Sol Ring, bounce
    /// lands) instead of capping at one per permanent.
    #[test]
    fn max_mana_yield_counts_full_output_of_multi_mana_producers() {
        // Basic-land shape: one colored mana.
        assert_eq!(
            yield_for_production(ManaProduction::Fixed {
                colors: vec![ManaColor::Green],
                contribution: ManaContribution::Base,
            }),
            1,
        );
        // Sol Ring shape: one activation yields two colorless.
        assert_eq!(
            yield_for_production(ManaProduction::Colorless {
                count: QuantityExpr::Fixed { value: 2 },
            }),
            2,
        );
        // Multi-color fixed sequence (e.g. a {W}{U} bounce-land output).
        assert_eq!(
            yield_for_production(ManaProduction::Fixed {
                colors: vec![ManaColor::White, ManaColor::Blue],
                contribution: ManaContribution::Base,
            }),
            2,
        );
    }

    /// CR 107.5: A single `{T}` pays for only one mana ability because an
    /// already-tapped permanent cannot be tapped again — an object with several
    /// mana abilities yields the largest, never their sum, and a tapped object
    /// can activate none of them.
    #[test]
    fn max_mana_yield_takes_best_ability_and_respects_tapped() {
        let mut state = GameState::new_two_player(42);
        let id = create_object(
            &mut state,
            CardId(901),
            PlayerId(0),
            "Multi-Mode Rock".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&id).unwrap();
            obj.card_types.core_types.push(CoreType::Artifact);
            for count in [2, 3] {
                Arc::make_mut(&mut obj.abilities).push(
                    AbilityDefinition::new(
                        AbilityKind::Activated,
                        Effect::Mana {
                            produced: ManaProduction::Colorless {
                                count: QuantityExpr::Fixed { value: count },
                            },
                            restrictions: vec![],
                            grants: vec![],
                            expiry: None,
                            target: None,
                        },
                    )
                    .cost(AbilityCost::Tap),
                );
            }
        }
        // Best single ability is the count-3 mode — not 2 + 3 = 5.
        assert_eq!(max_mana_yield(&state, id, PlayerId(0)), 3);

        state.objects.get_mut(&id).unwrap().tapped = true;
        assert_eq!(max_mana_yield(&state, id, PlayerId(0)), 0);
    }

    /// A filter land (`{1}, {T}: Add two mana`) nets one mana after paying its
    /// activation cost (CR 602.2b + CR 118.3a) — its gross output of two must not
    /// overstate net available mana.
    #[test]
    fn max_mana_yield_nets_out_activation_cost() {
        use crate::types::mana::{ManaCost, ManaUnit};

        let mut state = GameState::new_two_player(42);
        // Prime the pool so the `{1}` activation cost is currently payable —
        // otherwise `can_activate_mana_ability_now` rejects the ability.
        state.players[0]
            .mana_pool
            .add(ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![]));

        let id = create_object(
            &mut state,
            CardId(902),
            PlayerId(0),
            "Filter Land".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&id).unwrap();
            obj.card_types.core_types.push(CoreType::Land);
            Arc::make_mut(&mut obj.abilities).push(
                AbilityDefinition::new(
                    AbilityKind::Activated,
                    Effect::Mana {
                        produced: ManaProduction::Colorless {
                            count: QuantityExpr::Fixed { value: 2 },
                        },
                        restrictions: vec![],
                        grants: vec![],
                        expiry: None,
                        target: None,
                    },
                )
                .cost(AbilityCost::Composite {
                    costs: vec![
                        AbilityCost::Mana {
                            cost: ManaCost::Cost {
                                shards: vec![],
                                generic: 1,
                            },
                        },
                        AbilityCost::Tap,
                    ],
                }),
            );
        }
        // Gross output 2, minus the `{1}` activation cost → net 1.
        assert_eq!(max_mana_yield(&state, id, PlayerId(0)), 1);
    }

    /// Parametric coverage of every `ManaProduction` variant — each row asserts
    /// the projection a typical card of that shape produces. War Room
    /// (`Colorless`) and Command Tower (`AnyInCommandersColorIdentity`) are
    /// the bug-class examples; the broader table guarantees the building block
    /// holds for every variant.
    #[test]
    fn display_pips_cover_every_mana_production_variant() {
        // CR 106.1a: Fixed colored producer (Plains-style).
        let plains = pips_for_production(ManaProduction::Fixed {
            colors: vec![ManaColor::White],
            contribution: ManaContribution::Base,
        });
        assert_eq!(plains, vec![ManaPip::Color(ManaColor::White)]);

        // CR 106.1b: Pure colorless producer (War Room, Wastes).
        let war_room = pips_for_production(ManaProduction::Colorless {
            count: QuantityExpr::Fixed { value: 1 },
        });
        assert_eq!(war_room, vec![ManaPip::Colorless]);

        // CR 106.1: Mixed colorless + colored (Karoo bounce land).
        let karoo = pips_for_production(ManaProduction::Mixed {
            colorless_count: 1,
            colors: vec![ManaColor::White],
        });
        assert_eq!(
            karoo,
            vec![ManaPip::Colorless, ManaPip::Color(ManaColor::White)]
        );

        // CR 106.4: AnyOneColor producer (City of Brass).
        let city_of_brass = pips_for_production(ManaProduction::AnyOneColor {
            count: QuantityExpr::Fixed { value: 1 },
            color_options: ManaColor::ALL.to_vec(),
            contribution: ManaContribution::Base,
        });
        assert_eq!(
            city_of_brass,
            vec![ManaPip::OneOfColors(ManaColor::ALL.to_vec())]
        );

        // CR 106.4: AnyCombination producer (Cascading Cataracts pays {5}).
        let cataracts = pips_for_production(ManaProduction::AnyCombination {
            count: QuantityExpr::Fixed { value: 5 },
            color_options: ManaColor::ALL.to_vec(),
        });
        assert_eq!(
            cataracts,
            vec![ManaPip::CombinationOfColors(ManaColor::ALL.to_vec())]
        );

        // CR 106.1a: ChosenColor producer with no chosen color yet falls back
        // to all five colors so the frame still renders something.
        let chosen = pips_for_production(ManaProduction::ChosenColor {
            count: QuantityExpr::Fixed { value: 1 },
            contribution: ManaContribution::Base,
            fixed_alternative: None,
        });
        assert_eq!(chosen, vec![ManaPip::OneOfColors(ManaColor::ALL.to_vec())]);

        // CR 106.1a: Thriving Grove-style producers display both the fixed
        // alternative and the source's chosen color.
        let fixed_or_chosen = pips_for_production_with_chosen_color(
            ManaProduction::ChosenColor {
                count: QuantityExpr::Fixed { value: 1 },
                contribution: ManaContribution::Base,
                fixed_alternative: Some(ManaColor::Green),
            },
            Some(ManaColor::Red),
        );
        assert_eq!(
            fixed_or_chosen,
            vec![
                ManaPip::Color(ManaColor::Green),
                ManaPip::Color(ManaColor::Red)
            ]
        );

        // CR 605.3b + CR 106.1a: Filter-land combinations (Mystic Gate-style)
        // collapse to the union of all colors across combos.
        let filter = pips_for_production(ManaProduction::ChoiceAmongCombinations {
            options: vec![
                vec![ManaColor::White, ManaColor::White],
                vec![ManaColor::White, ManaColor::Blue],
                vec![ManaColor::Blue, ManaColor::Blue],
            ],
        });
        assert_eq!(
            filter,
            vec![ManaPip::OneOfColors(vec![
                ManaColor::White,
                ManaColor::Blue
            ])]
        );

        // CR 903.4: Commander identity producer (Command Tower) — typed pip
        // surfaces the semantic so the frontend can resolve identity from
        // `Player::commander_color_identity`.
        let command_tower = pips_for_production(ManaProduction::AnyInCommandersColorIdentity {
            count: QuantityExpr::Fixed { value: 1 },
            contribution: ManaContribution::Base,
        });
        assert_eq!(command_tower, vec![ManaPip::AnyInCommandersIdentity]);

        // CR 106.7: Exotic Orchard's colors clause with no opponent lands
        // contributes nothing; the variant is covered (no panic) and yields an
        // empty pip list.
        let exotic_orchard = pips_for_production(ManaProduction::AnyProduceableBy {
            count: QuantityExpr::Fixed { value: 1 },
            measure: CouldProduceMeasure::Colors,
            land_filter: TargetFilter::Typed(
                TypedFilter::land().controller(ControllerRef::Opponent),
            ),
        });
        assert!(exotic_orchard.is_empty());

        // CR 603.7c: TapsForMana requires a trigger context and contributes
        // nothing pre-resolution.
        let trigger_only = pips_for_production(ManaProduction::TriggerEventManaType);
        assert!(trigger_only.is_empty());
    }

    /// CR 106.1a + CR 105.1 + CR 106.7: with several opponents the surveyed union
    /// holds colors only. P1's Wastes could produce {C} (an explicit ability) and
    /// P2's Island could produce {U} (its intrinsic ability, CR 305.6, once layers
    /// run); the union is `[Blue]`. P1's Wastes alone leaves no color, so the
    /// result is empty (CR 106.5).
    #[test]
    fn opponent_land_colors_census_excludes_colorless_across_opponents() {
        use crate::game::layers::flush_layers;
        use crate::types::format::FormatConfig;

        let opponent_land_colors = |state: &GameState| {
            could_produce::census(
                state,
                could_produce::CouldProducePopulation::Matching {
                    land_filter: &TargetFilter::Typed(
                        TypedFilter::land().controller(ControllerRef::Opponent),
                    ),
                    controller: PlayerId(0),
                    source: ObjectId(9999),
                },
                CouldProduceMeasure::Colors,
            )
        };

        let mut state = GameState::new(FormatConfig::free_for_all(), 3, 42);
        let wastes = create_object(
            &mut state,
            CardId(910),
            PlayerId(1),
            "Wastes".to_string(),
            Zone::Battlefield,
        );
        let wastes_ability = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Mana {
                produced: ManaProduction::Colorless {
                    count: QuantityExpr::Fixed { value: 1 },
                },
                restrictions: vec![],
                grants: vec![],
                expiry: None,
                target: None,
            },
        )
        .cost(AbilityCost::Tap);
        let obj = state.objects.get_mut(&wastes).unwrap();
        obj.card_types.core_types.push(CoreType::Land);
        obj.base_card_types = obj.card_types.clone();
        Arc::make_mut(&mut obj.abilities).push(wastes_ability.clone());
        Arc::make_mut(&mut obj.base_abilities).push(wastes_ability);

        // Only a colorless land: no color can be defined.
        assert_eq!(
            could_produce::could_produce(&state, wastes),
            vec![ManaType::Colorless],
            "reach guard: the surveyed Wastes really could produce {{C}}"
        );
        assert_eq!(opponent_land_colors(&state), Vec::<ManaType>::new());

        // A second opponent's Island contributes its color.
        let island = create_object(
            &mut state,
            CardId(911),
            PlayerId(2),
            "Island".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&island).unwrap();
        obj.card_types.core_types.push(CoreType::Land);
        obj.card_types.subtypes.push("Island".to_string());
        obj.base_card_types = obj.card_types.clone();
        state.layers_dirty.mark_full();
        flush_layers(&mut state);
        assert_eq!(
            could_produce::could_produce(&state, wastes),
            vec![ManaType::Colorless],
            "reach guard: the Wastes still could produce {{C}} after layers run"
        );
        assert_eq!(opponent_land_colors(&state), vec![ManaType::Blue]);
    }

    #[test]
    fn gate_land_fixed_or_chosen_exposes_both_mana_options() {
        // Issue #2933: Black Dragon Gate — `{T}: Add {B} or one mana of the
        // chosen color` must surface both Black and the as-enters chosen color
        // in activatable land mana options (not just the chosen color).
        use crate::types::ability::ChosenAttribute;

        let mut state = GameState::new_two_player(42);
        let gate = create_object(
            &mut state,
            CardId(347),
            PlayerId(0),
            "Black Dragon Gate".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&gate).unwrap();
            obj.card_types.core_types.push(CoreType::Land);
            obj.chosen_attributes
                .push(ChosenAttribute::Color(ManaColor::Red));
            Arc::make_mut(&mut obj.abilities).push(
                AbilityDefinition::new(
                    AbilityKind::Activated,
                    Effect::Mana {
                        produced: ManaProduction::ChosenColor {
                            count: QuantityExpr::Fixed { value: 1 },
                            contribution: ManaContribution::Base,
                            fixed_alternative: Some(ManaColor::Black),
                        },
                        restrictions: vec![],
                        grants: vec![],
                        expiry: None,
                        target: None,
                    },
                )
                .cost(AbilityCost::Tap),
            );
        }

        let options = activatable_land_mana_options(&state, gate, PlayerId(0));
        let types: Vec<_> = options.iter().map(|o| o.mana_type).collect();
        assert!(
            types.contains(&ManaType::Black),
            "Gate land must offer printed {{B}}, got {types:?}"
        );
        assert!(
            types.contains(&ManaType::Red),
            "Gate land must offer chosen color Red, got {types:?}"
        );
        assert_eq!(types.len(), 2, "expected exactly two distinct options");

        assert_eq!(
            chosen_color_mana_type_options(&state, gate, Some(ManaColor::Black)),
            vec![ManaType::Black, ManaType::Red]
        );
        assert!(source_could_produce_two_or_more_colors(&state, gate));
    }

    #[test]
    fn conditional_mana_blocked_without_supporting_land() {
        let mut state = GameState::new_two_player(42);
        let verge = add_verge_land(
            &mut state,
            PlayerId(0),
            "Gloomlake Verge",
            ManaColor::Blue,
            ManaColor::Black,
            "you control an Island or a Swamp",
        );

        let options = activatable_land_mana_options(&state, verge, PlayerId(0));
        let types: Vec<_> = options.iter().map(|o| o.mana_type).collect();
        assert!(types.contains(&ManaType::Blue));
        assert!(!types.contains(&ManaType::Black));
    }

    #[test]
    fn conditional_mana_allowed_with_supporting_land() {
        let mut state = GameState::new_two_player(42);
        let verge = add_verge_land(
            &mut state,
            PlayerId(0),
            "Gloomlake Verge",
            ManaColor::Blue,
            ManaColor::Black,
            "you control an Island or a Swamp",
        );
        let island = create_object(
            &mut state,
            CardId(101),
            PlayerId(0),
            "Island".to_string(),
            Zone::Battlefield,
        );
        let island_obj = state.objects.get_mut(&island).unwrap();
        island_obj.card_types.core_types.push(CoreType::Land);
        island_obj.card_types.subtypes.push("Island".to_string());

        let options = activatable_land_mana_options(&state, verge, PlayerId(0));
        let types: Vec<_> = options.iter().map(|o| o.mana_type).collect();
        assert!(types.contains(&ManaType::Blue));
        assert!(types.contains(&ManaType::Black));
    }

    #[test]
    fn display_colors_ignore_tapped_state() {
        let mut state = GameState::new_two_player(42);
        let verge = add_verge_land(
            &mut state,
            PlayerId(0),
            "Gloomlake Verge",
            ManaColor::Blue,
            ManaColor::Black,
            "you control an Island or a Swamp",
        );
        let swamp = create_object(
            &mut state,
            CardId(102),
            PlayerId(0),
            "Swamp".to_string(),
            Zone::Battlefield,
        );
        let swamp_obj = state.objects.get_mut(&swamp).unwrap();
        swamp_obj.card_types.core_types.push(CoreType::Land);
        swamp_obj.card_types.subtypes.push("Swamp".to_string());
        state.objects.get_mut(&verge).unwrap().tapped = true;

        let pips = display_land_mana_pips(&state, verge, PlayerId(0));
        assert!(pips.contains(&ManaPip::Color(ManaColor::Blue)));
        assert!(pips.contains(&ManaPip::Color(ManaColor::Black)));
    }

    #[test]
    fn riverpyre_verge_blocks_blue_without_island_or_mountain() {
        let mut state = GameState::new_two_player(42);
        let verge = add_verge_land(
            &mut state,
            PlayerId(0),
            "Riverpyre Verge",
            ManaColor::Red,
            ManaColor::Blue,
            "you control an Island or a Mountain",
        );

        let options = activatable_land_mana_options(&state, verge, PlayerId(0));
        let types: Vec<_> = options.iter().map(|o| o.mana_type).collect();
        assert!(
            types.contains(&ManaType::Red),
            "unconditional red should be available"
        );
        assert!(
            !types.contains(&ManaType::Blue),
            "blue should NOT be available without Island/Mountain"
        );
    }

    #[test]
    fn riverpyre_verge_allows_blue_with_mountain() {
        let mut state = GameState::new_two_player(42);
        let verge = add_verge_land(
            &mut state,
            PlayerId(0),
            "Riverpyre Verge",
            ManaColor::Red,
            ManaColor::Blue,
            "you control an Island or a Mountain",
        );
        let mountain = create_object(
            &mut state,
            CardId(201),
            PlayerId(0),
            "Mountain".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&mountain).unwrap();
        obj.card_types.core_types.push(CoreType::Land);
        obj.card_types.subtypes.push("Mountain".to_string());

        let options = activatable_land_mana_options(&state, verge, PlayerId(0));
        let types: Vec<_> = options.iter().map(|o| o.mana_type).collect();
        assert!(types.contains(&ManaType::Red));
        assert!(
            types.contains(&ManaType::Blue),
            "blue should be available with Mountain in play"
        );
    }

    // ── activatable_mana_options tests ────────────────────────────────

    #[test]
    fn creature_mana_dork_returns_mana_options() {
        let mut state = GameState::new_two_player(42);
        let elf = create_object(
            &mut state,
            CardId(300),
            PlayerId(0),
            "Llanowar Elves".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&elf).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        Arc::make_mut(&mut obj.abilities).push(verge_ability(ManaColor::Green));
        // No summoning sickness: entered on a previous turn
        obj.entered_battlefield_turn = Some(0);
        state.turn_number = 2;

        let options = activatable_mana_options(&state, elf, PlayerId(0));
        assert_eq!(options.len(), 1);
        assert_eq!(options[0].mana_type, ManaType::Green);
        assert_eq!(options[0].penalty, ManaSourcePenalty::None);
    }

    #[test]
    fn creature_with_summoning_sickness_returns_empty() {
        // CR 302.6: Creature that just entered can't activate tap abilities.
        let mut state = GameState::new_two_player(42);
        let elf = create_object(
            &mut state,
            CardId(301),
            PlayerId(0),
            "Llanowar Elves".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&elf).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        Arc::make_mut(&mut obj.abilities).push(verge_ability(ManaColor::Green));
        obj.entered_battlefield_turn = Some(1);
        obj.summoning_sick = true;
        state.turn_number = 1; // Same turn — summoning sickness

        let options = activatable_mana_options(&state, elf, PlayerId(0));
        assert!(
            options.is_empty(),
            "should be empty due to summoning sickness"
        );
    }

    #[test]
    fn treasure_token_returns_sacrifice_option() {
        // CR 111.10a: Treasure — "{T}, Sacrifice this artifact: Add one mana of any color."
        let mut state = GameState::new_two_player(42);
        let treasure = create_object(
            &mut state,
            CardId(302),
            PlayerId(0),
            "Treasure".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&treasure).unwrap();
        obj.card_types.core_types.push(CoreType::Artifact);
        obj.card_types.subtypes.push("Treasure".to_string());

        use crate::types::ability::{ManaContribution, ManaProduction, QuantityExpr, TargetFilter};
        let ability = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Mana {
                produced: ManaProduction::AnyOneColor {
                    count: QuantityExpr::Fixed { value: 1 },
                    color_options: vec![
                        ManaColor::White,
                        ManaColor::Blue,
                        ManaColor::Black,
                        ManaColor::Red,
                        ManaColor::Green,
                    ],
                    contribution: ManaContribution::Base,
                },
                restrictions: vec![],
                grants: vec![],
                expiry: None,
                target: None,
            },
        )
        .cost(AbilityCost::Composite {
            costs: vec![
                AbilityCost::Tap,
                AbilityCost::Sacrifice(SacrificeCost::count(TargetFilter::SelfRef, 1)),
            ],
        });
        let obj = state.objects.get_mut(&treasure).unwrap();
        Arc::make_mut(&mut obj.abilities).push(ability);

        let options = activatable_mana_options(&state, treasure, PlayerId(0));
        assert!(!options.is_empty(), "Treasure should have mana options");
        assert!(
            options.iter().all(|o| o.penalty == ManaSourcePenalty::Sacrifices),
            "all Treasure options should classify as Sacrifices (sacrifice dominates any other penalty axis)"
        );
        assert!(
            options.iter().all(|o| !o.penalty.is_undoable()),
            "Treasure activations are irreversible because they sacrifice the source"
        );
        // Should have 5 color options
        assert_eq!(options.len(), 5);
    }

    /// Regression for #6157/#6230: the auto-tap eligibility predicate must
    /// classify a cost by validating the **whole** cost tree, not by matching a
    /// single component. Lion's Eye Diamond activates with
    /// `Composite[Discard{ selection: Chosen }, Sacrifice(SelfRef, 1)]`
    /// (see `mana_abilities.rs` LED build) and exposes a
    /// `WaitingFor::PayCost { kind: Discard }` prompt; auto-tap must not bypass
    /// that discard choice. Before the fix, `cost_has_component`'s `any` match
    /// on the self-sacrifice component wrongly classified LED as unambiguous
    /// self-sacrifice, letting the auto-tap gate (`mana_sources.rs:1820`) and
    /// the manual-payment exclusion (`mana_sources.rs:1281`) auto-select it.
    /// Reusing `mana_abilities::cost_component_choice_free` (deny-by-default,
    /// full-tree) rejects LED's `Discard` sibling while keeping Gold (bare
    /// self-sacrifice) and Treasure (`{T}` + self-sacrifice) eligible.
    #[test]
    fn led_shaped_discard_sacrifice_stays_off_auto_tap() {
        use crate::types::ability::{CardSelectionMode, DiscardSelfScope, TargetFilter};

        let self_sac = || AbilityCost::Sacrifice(SacrificeCost::count(TargetFilter::SelfRef, 1));

        // Gold: bare "Sacrifice this token" — no player choice → auto-tap eligible.
        let gold = Some(self_sac());
        assert!(
            has_unambiguous_self_sacrifice_component(&gold),
            "Gold's bare self-sacrifice must remain auto-tap eligible"
        );

        // Treasure: "{T}, Sacrifice this artifact" — Tap is choice-free → eligible.
        let treasure = Some(AbilityCost::Composite {
            costs: vec![AbilityCost::Tap, self_sac()],
        });
        assert!(
            has_unambiguous_self_sacrifice_component(&treasure),
            "Treasure's {{T}} + self-sacrifice must remain auto-tap eligible"
        );

        // Lion's Eye Diamond: "Discard your hand, Sacrifice Lion's Eye Diamond".
        // The `Discard` sibling requires a player choice, so the whole cost is
        // NOT unambiguous — it must stay on the manual-payment path and keep its
        // discard prompt. This is the shape that was misclassified before the fix.
        let led = Some(AbilityCost::Composite {
            costs: vec![
                AbilityCost::Discard {
                    count: QuantityExpr::Fixed { value: 2 },
                    filter: None,
                    selection: CardSelectionMode::Chosen,
                    self_scope: DiscardSelfScope::FromHand,
                },
                self_sac(),
            ],
        });
        assert!(
            !has_unambiguous_self_sacrifice_component(&led),
            "LED-shaped composite (Discard + self-sacrifice) must NOT be auto-tap \
             eligible — its discard choice must not be bypassed"
        );

        // The same LED shape with the components reordered is still rejected: the
        // whole-tree check does not depend on component position.
        let led_reordered = Some(AbilityCost::Composite {
            costs: vec![
                self_sac(),
                AbilityCost::Discard {
                    count: QuantityExpr::Fixed { value: 2 },
                    filter: None,
                    selection: CardSelectionMode::Chosen,
                    self_scope: DiscardSelfScope::FromHand,
                },
            ],
        });
        assert!(
            !has_unambiguous_self_sacrifice_component(&led_reordered),
            "component order must not affect the whole-tree choice-free check"
        );
    }

    /// Adjacent-shape hostiles for `has_unambiguous_self_sacrifice_component`,
    /// which is also the classifier the mana-display legality fast path
    /// (`mana_abilities::legality_simulation_is_redundant`) composes. Covers only
    /// what `led_shaped_discard_sacrifice_stays_off_auto_tap` above does not —
    /// that test already pins Gold, Treasure, LED and LED-reordered.
    ///
    /// The point of the negative rows is that **none of them needs a guard**: the
    /// literal `SelfRef` / `Count { count: 1 }` struct pattern excludes every one
    /// of them by construction. In particular `SacrificeRequirement::Aggregate`
    /// (Phyrexian Dreadnought class) cannot match `Count { count: 1 }`, so it can
    /// never reach a fast path — pinned here so a later "simplification" of the
    /// pattern into a wildcard is caught.
    #[test]
    fn self_sacrifice_classifier_excludes_hostile_shapes() {
        use crate::types::ability::{
            Comparator, SacrificeAggregateStat, SacrificeRequirement, TargetFilter, TypedFilter,
        };

        // Positive controls first: without these, every `!` below could pass on a
        // classifier that returns `false` unconditionally.
        assert!(
            has_unambiguous_self_sacrifice_component(&Some(AbilityCost::Composite {
                costs: vec![
                    AbilityCost::Tap,
                    AbilityCost::Sacrifice(SacrificeCost::count(TargetFilter::SelfRef, 1)),
                ],
            })),
            "positive control: Treasure's {{T}} + single self-sacrifice is accepted"
        );
        assert!(
            has_unambiguous_self_sacrifice_component(&Some(AbilityCost::Sacrifice(
                SacrificeCost::count(TargetFilter::SelfRef, 1)
            ))),
            "positive control: Gold's bare single self-sacrifice is accepted"
        );

        // CR 701.21: sacrificing TWO of this permanent is not the deterministic
        // single-self shape — `Count { count: 2 }` does not match `Count { count: 1 }`.
        assert!(
            !has_unambiguous_self_sacrifice_component(&Some(AbilityCost::Sacrifice(
                SacrificeCost::count(TargetFilter::SelfRef, 2)
            ))),
            "Count {{ count: 2 }} is excluded by construction"
        );

        // CR 701.21: an aggregate requirement (Phyrexian Dreadnought class) needs a
        // player-chosen SET of permanents — excluded by construction, no guard.
        assert!(
            !has_unambiguous_self_sacrifice_component(&Some(AbilityCost::Sacrifice(
                SacrificeCost::new(
                    TargetFilter::SelfRef,
                    SacrificeRequirement::Aggregate {
                        stat: SacrificeAggregateStat::TotalPower,
                        comparator: Comparator::GE,
                        value: 12,
                    },
                )
            ))),
            "SacrificeRequirement::Aggregate is excluded by construction"
        );

        // A non-self target (Phyrexian Altar class) may have no legal victim, so
        // its payability is NOT decided by the cost's shape.
        assert!(
            !has_unambiguous_self_sacrifice_component(&Some(AbilityCost::Sacrifice(
                SacrificeCost::count(TargetFilter::Typed(TypedFilter::creature()), 1)
            ))),
            "a non-self Sacrifice target is not an unambiguous self-sacrifice"
        );

        // A pure {T} cost is choice-free but carries NO self-sacrifice component,
        // so this predicate must not claim it.
        assert!(
            !has_unambiguous_self_sacrifice_component(&Some(AbilityCost::Composite {
                costs: vec![AbilityCost::Tap],
            })),
            "a {{T}}-only cost has no self-sacrifice component to classify"
        );

        // The degenerate empty Composite is vacuously choice-free, but requiring a
        // self-sacrifice component to be PRESENT rejects it — which is why this
        // predicate needs no `{T}`/`{Q}` anchor of its own.
        assert!(
            !has_unambiguous_self_sacrifice_component(&Some(AbilityCost::Composite {
                costs: vec![],
            })),
            "the degenerate empty Composite is rejected because a self-sacrifice \
             component is required to be present"
        );
    }

    /// CR 118.3 + CR 701.21a: the classifier's LEAF-ARITY bound. A cost tree can
    /// be choice-free and still unpayable, because the payment path pays leaves
    /// one at a time against the already-mutated source: a second
    /// `Sacrifice(SelfRef, 1)` leaf finds the source no longer on the battlefield
    /// and a second `{T}` leaf finds it already tapped, so `activate_mana_ability`
    /// errors and the legality simulation answers `false`. Unbounded, the
    /// classifier answers `true` for these shapes and
    /// `mana_abilities::legality_simulation_is_redundant` would skip the
    /// simulation and FLIP the answer — the one direction the fast path may never
    /// take.
    ///
    /// The census runs over the FLATTENED tree, but the nested rows below do NOT
    /// prove that: `cost_tree_is_flat` rejects them first, so they would still
    /// pass on a one-level census. The flattening itself is pinned directly on the
    /// walker, in `leaf_component_census_counts_the_flattened_tree`.
    #[test]
    fn self_sacrifice_classifier_bounds_leaf_arity() {
        use crate::types::ability::TargetFilter;

        let self_sac = || AbilityCost::Sacrifice(SacrificeCost::count(TargetFilter::SelfRef, 1));

        // Positive controls first: without them every `!` below would pass on a
        // classifier that returns `false` unconditionally, and these two shapes
        // are precisely what the fast path exists to keep.
        assert!(
            has_unambiguous_self_sacrifice_component(&Some(AbilityCost::Composite {
                costs: vec![AbilityCost::Tap, self_sac()],
            })),
            "positive control: Treasure's single {{T}} + single self-sacrifice stays eligible"
        );
        assert!(
            has_unambiguous_self_sacrifice_component(&Some(self_sac())),
            "positive control: Gold's bare single self-sacrifice stays eligible"
        );

        // CR 701.21a: the second self-sacrifice leaf has nothing left to move from
        // the battlefield, so `sacrifice_permanent` errors and the simulation says
        // `false`.
        assert!(
            !has_unambiguous_self_sacrifice_component(&Some(AbilityCost::Composite {
                costs: vec![self_sac(), self_sac()],
            })),
            "two self-sacrifice leaves are not unambiguously payable"
        );

        // CR 118.3: the second {T} leaf finds the source already tapped, so
        // `tap_source` errors and the simulation says `false`.
        assert!(
            !has_unambiguous_self_sacrifice_component(&Some(AbilityCost::Composite {
                costs: vec![AbilityCost::Tap, AbilityCost::Tap, self_sac()],
            })),
            "two {{T}} leaves are not unambiguously payable"
        );

        // Both hostile axes in one tree.
        assert!(
            !has_unambiguous_self_sacrifice_component(&Some(AbilityCost::Composite {
                costs: vec![AbilityCost::Tap, self_sac(), self_sac()],
            })),
            "a {{T}} beside two self-sacrifice leaves is not unambiguously payable"
        );

        // Two self-sacrifice leaves again, this time split across a nested
        // `Composite`: the payer flattens this to [Tap, Sac, Sac] and pays three
        // leaves. Rejected by `cost_tree_is_flat` before the census runs — the
        // census's own flattening is pinned directly in
        // `leaf_component_census_counts_the_flattened_tree`, since this clause
        // would mask an undercount here.
        assert!(
            !has_unambiguous_self_sacrifice_component(&Some(AbilityCost::Composite {
                costs: vec![
                    AbilityCost::Composite {
                        costs: vec![AbilityCost::Tap, self_sac()],
                    },
                    self_sac(),
                ],
            })),
            "a nested Composite's self-sacrifice leaf must be counted: the arity \
             census walks the flattened tree, not one Composite level"
        );

        // NESTING GUARD: flattened this is the payable [Tap, Sac], but the {T} is
        // invisible to the one-level `has_tap_component` that gates readiness's
        // tapped / summoning-sickness checks (CR 106.12 + CR 302.6), so a TAPPED
        // source would clear readiness while the payment path still errors on the
        // Tap leaf (CR 118.3). Rejected so this predicate never outruns the
        // walkers that gate it.
        assert!(
            !has_unambiguous_self_sacrifice_component(&Some(AbilityCost::Composite {
                costs: vec![AbilityCost::Composite {
                    costs: vec![AbilityCost::Tap, self_sac()],
                }],
            })),
            "a nested cost tree is rejected: its leaves are invisible to the \
             one-level walkers that gate this activation"
        );

        // Order is NOT an axis of this bound, and the arity census did not make it
        // one: sacrificing before tapping still classifies. The payment path
        // tolerates it — after the sacrifice the object stays in `state.objects`
        // with `zone = Graveyard`, and neither `tap_source` (which reads only
        // `tapped`) nor `tap_permanent_for_cost` has a zone guard — so the fast
        // path and the simulation agree. Pinned as a no-regression row, not as an
        // endorsement of the shape.
        assert!(
            has_unambiguous_self_sacrifice_component(&Some(AbilityCost::Composite {
                costs: vec![self_sac(), AbilityCost::Tap],
            })),
            "the leaf-arity bound is order-blind: one leaf of each still classifies"
        );
    }

    /// `count_leaf_components` must report the multiset the PAYMENT path actually
    /// pays: `mana_abilities::append_mana_ability_cost_components` flattens nested
    /// `Composite`s before paying one leaf at a time, so a census that walked a
    /// single level (as [`cost_has_component`] does) reports `1` where the payer
    /// pays `2` — and an arity bound built on it would re-admit the very shapes
    /// `self_sacrifice_classifier_bounds_leaf_arity` rejects.
    ///
    /// Pinned on the building block rather than through the classifier because the
    /// classifier rejects nested trees on a separate clause (`cost_tree_is_flat`),
    /// which would mask an undercount here.
    #[test]
    fn leaf_component_census_counts_the_flattened_tree() {
        use crate::types::ability::{SacrificeRequirement, TargetFilter};

        let self_sac = || AbilityCost::Sacrifice(SacrificeCost::count(TargetFilter::SelfRef, 1));
        let is_self_sac = |cost: &AbilityCost| {
            matches!(
                cost,
                AbilityCost::Sacrifice(SacrificeCost {
                    target: TargetFilter::SelfRef,
                    requirement: SacrificeRequirement::ObjectCount {
                        bounds: crate::types::ability::CostObjectCount::Exactly { count: 1 }
                    },
                    ..
                })
            )
        };
        let is_tap = |cost: &AbilityCost| matches!(cost, AbilityCost::Tap);

        // A bare leaf is its own multiset.
        assert_eq!(
            count_leaf_components(&self_sac(), &is_self_sac),
            1,
            "a bare self-sacrifice cost is one self-sacrifice leaf"
        );

        // Flat control: here a one-level census and a flattened census agree, so
        // the nested rows below are what discriminate between them.
        let flat = AbilityCost::Composite {
            costs: vec![AbilityCost::Tap, self_sac()],
        };
        assert_eq!(
            count_leaf_components(&flat, &is_self_sac),
            1,
            "control: Treasure's flat tree has one self-sacrifice leaf"
        );
        assert_eq!(
            count_leaf_components(&flat, &is_tap),
            1,
            "control: Treasure's flat tree has one {{T}} leaf"
        );

        // The discriminating rows: the payer flattens this to [Tap, Sac, Sac].
        let nested = AbilityCost::Composite {
            costs: vec![
                AbilityCost::Composite {
                    costs: vec![AbilityCost::Tap, self_sac()],
                },
                self_sac(),
            ],
        };
        assert_eq!(
            count_leaf_components(&nested, &is_self_sac),
            2,
            "a nested self-sacrifice leaf must be counted: a one-level census \
             reports 1 here, which is the undercount that re-admits the defect"
        );
        assert_eq!(
            count_leaf_components(&nested, &is_tap),
            1,
            "a nested {{T}} leaf must be counted: a one-level census reports 0 here"
        );
    }

    #[test]
    fn life_payment_mana_source_marks_controller_harm() {
        let mut state = GameState::new_two_player(42);
        let town = create_object(
            &mut state,
            CardId(303),
            PlayerId(0),
            "Starting Town".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&town).unwrap();
        obj.card_types.core_types.push(CoreType::Land);
        Arc::make_mut(&mut obj.abilities).push(
            AbilityDefinition::new(
                AbilityKind::Activated,
                Effect::Mana {
                    produced: ManaProduction::AnyOneColor {
                        count: QuantityExpr::Fixed { value: 1 },
                        color_options: vec![ManaColor::White, ManaColor::Blue],
                        contribution: ManaContribution::Base,
                    },
                    restrictions: vec![],
                    grants: vec![],
                    expiry: None,
                    target: None,
                },
            )
            .cost(AbilityCost::Composite {
                costs: vec![
                    AbilityCost::Tap,
                    AbilityCost::PayLife {
                        amount: crate::types::ability::QuantityExpr::Fixed { value: 1 },
                    },
                ],
            }),
        );

        let options = activatable_land_mana_options(&state, town, PlayerId(0));
        assert!(
            !options.is_empty(),
            "Starting Town should expose mana options"
        );
        assert!(
            options.iter().all(|o| o.penalty
                == ManaSourcePenalty::PaysLifeOnActivation {
                    fixed_amount: Some(1)
                }),
            "pay-life mana sources should classify as PaysLifeOnActivation(1)"
        );
        assert!(
            options.iter().all(|o| !o.penalty.is_undoable()),
            "pay-life mana sources should not be undoable"
        );
    }

    #[test]
    fn pain_land_option_marks_controller_harm_and_non_undoable() {
        let mut state = GameState::new_two_player(42);
        let brushland = create_object(
            &mut state,
            CardId(304),
            PlayerId(0),
            "Brushland".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&brushland).unwrap();
        obj.card_types.core_types.push(CoreType::Land);
        Arc::make_mut(&mut obj.abilities).push(brushland_colored_ability());

        let options = activatable_land_mana_options(&state, brushland, PlayerId(0));
        assert_eq!(
            options.len(),
            2,
            "Brushland should expose green and white rows"
        );
        assert!(
            options.iter().all(|o| o.penalty
                == ManaSourcePenalty::DealsDamageOnResolution {
                    fixed_amount: Some(1)
                }),
            "pain-land colored rows should classify as DealsDamageOnResolution(1)"
        );
        assert!(
            options.iter().all(|o| !o.penalty.is_undoable()),
            "pain-land activations with damage continuations are not pure-mana undoable"
        );
    }

    /// Covers the `LoseLife` arm of `effect_controller_harm_amount`:
    /// a mana ability whose continuation drains the controller's life
    /// (rather than dealing damage) must still classify as
    /// DealsDamageOnResolution (the enum groups damage + life-loss as one
    /// resolution-time harm axis per CR 120.3).
    #[test]
    fn lose_life_mana_source_marks_controller_harm() {
        use crate::types::ability::Effect as AbilityEffect;

        let mut state = GameState::new_two_player(42);
        let land = create_object(
            &mut state,
            CardId(305),
            PlayerId(0),
            "Hypothetical Drain Land".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&land).unwrap();
        obj.card_types.core_types.push(CoreType::Land);
        Arc::make_mut(&mut obj.abilities).push(
            AbilityDefinition::new(
                AbilityKind::Activated,
                AbilityEffect::Mana {
                    produced: ManaProduction::AnyOneColor {
                        count: QuantityExpr::Fixed { value: 1 },
                        color_options: vec![ManaColor::Black, ManaColor::Red],
                        contribution: ManaContribution::Base,
                    },
                    restrictions: vec![],
                    grants: vec![],
                    expiry: None,
                    target: None,
                },
            )
            .cost(AbilityCost::Tap)
            .sub_ability(AbilityDefinition::new(
                AbilityKind::Spell,
                AbilityEffect::LoseLife {
                    amount: QuantityExpr::Fixed { value: 1 },
                    target: Some(crate::types::ability::TargetFilter::Controller),
                },
            )),
        );

        let options = activatable_land_mana_options(&state, land, PlayerId(0));
        assert!(!options.is_empty());
        assert!(
            options.iter().all(|o| o.penalty
                == ManaSourcePenalty::DealsDamageOnResolution {
                    fixed_amount: Some(1)
                }),
            "LoseLife(Controller) sub-effect should classify as DealsDamageOnResolution(1)"
        );
        assert!(
            options.iter().all(|o| !o.penalty.is_undoable()),
            "life-loss continuations are not pure-mana undoable"
        );
    }

    // ── ManaSourcePenalty classification ──────────────────────────────

    fn damage_sub_ability(amount: QuantityExpr) -> AbilityDefinition {
        AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::DealDamage {
                amount,
                target: TargetFilter::Controller,
                damage_source: None,
                excess: None,
            },
        )
    }

    fn mana_ability_with_damage(amount: QuantityExpr) -> AbilityDefinition {
        AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Mana {
                produced: ManaProduction::AnyOneColor {
                    count: QuantityExpr::Fixed { value: 1 },
                    color_options: vec![ManaColor::Red],
                    contribution: ManaContribution::Base,
                },
                restrictions: vec![],
                grants: vec![],
                expiry: None,
                target: None,
            },
        )
        .cost(AbilityCost::Tap)
        .sub_ability(damage_sub_ability(amount))
    }

    #[test]
    fn ancient_tomb_classifies_as_two_damage() {
        let ability = mana_ability_with_damage(QuantityExpr::Fixed { value: 2 });
        let penalty = mana_ability_penalty(&ability);
        assert_eq!(
            penalty,
            ManaSourcePenalty::DealsDamageOnResolution {
                fixed_amount: Some(2)
            },
        );
        assert_eq!(penalty.expected_life_cost(), 2);

        let painland_penalty = ManaSourcePenalty::DealsDamageOnResolution {
            fixed_amount: Some(1),
        };
        assert!(
            penalty.priority_amount() > painland_penalty.priority_amount(),
            "2-damage painland should sort after 1-damage painland within the same tier_byte"
        );
        assert_eq!(penalty.tier_byte(), painland_penalty.tier_byte());
    }

    #[test]
    fn variable_damage_pain_land_uses_none_amount() {
        let ability = mana_ability_with_damage(QuantityExpr::Ref {
            qty: crate::types::ability::QuantityRef::HandSize {
                player: crate::types::ability::PlayerScope::Controller,
            },
        });
        let penalty = mana_ability_penalty(&ability);
        assert_eq!(
            penalty,
            ManaSourcePenalty::DealsDamageOnResolution { fixed_amount: None }
        );
        assert_eq!(penalty.tier_byte(), 0);

        let fixed_max = ManaSourcePenalty::DealsDamageOnResolution {
            fixed_amount: Some(u16::MAX - 1),
        };
        assert!(
            penalty.priority_amount() > fixed_max.priority_amount(),
            "unknown amount (None) must sort strictly worse than any known amount (conservative worst)"
        );
    }

    /// Issue #5912: City of Brass prints its self-damage as a *separate*
    /// "Whenever this land becomes tapped, it deals 1 damage to you" trigger
    /// (`TriggerMode::Taps`, `valid_card: SelfRef`), NOT folded into the
    /// `{T}: Add one mana of any color.` ability's own resolution chain like a
    /// painland. `mana_ability_penalty` only walks the ability's own chain, so
    /// it misclassifies this shape as `None` (byte-identical to a basic land) —
    /// this is the reach-guard proving the gap exists before the fix.
    #[test]
    fn city_of_brass_ability_alone_misclassifies_as_none() {
        let ability = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Mana {
                produced: ManaProduction::AnyOneColor {
                    count: QuantityExpr::Fixed { value: 1 },
                    color_options: ManaColor::ALL.to_vec(),
                    contribution: ManaContribution::Base,
                },
                restrictions: vec![],
                grants: vec![],
                expiry: None,
                target: None,
            },
        )
        .cost(AbilityCost::Tap);

        assert_eq!(
            mana_ability_penalty(&ability),
            ManaSourcePenalty::None,
            "the ability's own chain is pure Effect::Mana with no embedded damage"
        );
    }

    /// Issue #5912: [`object_mana_ability_penalty`] must see past the ability
    /// chain and classify a City-of-Brass-shaped object (mana ability + sibling
    /// self-referential `Taps` damage trigger) as `DealsDamageOnResolution`, so
    /// auto-tap sorts it worse than a truly free source (Island) for the same
    /// generic-mana slot.
    #[test]
    fn object_mana_ability_penalty_sees_city_of_brass_self_tap_damage_trigger() {
        let mut state = GameState::new_two_player(42);
        let city_of_brass = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "City of Brass".to_string(),
            Zone::Battlefield,
        );
        let ability_index;
        {
            let obj = state.objects.get_mut(&city_of_brass).unwrap();
            obj.card_types.core_types.push(CoreType::Land);
            let ability = AbilityDefinition::new(
                AbilityKind::Activated,
                Effect::Mana {
                    produced: ManaProduction::AnyOneColor {
                        count: QuantityExpr::Fixed { value: 1 },
                        color_options: ManaColor::ALL.to_vec(),
                        contribution: ManaContribution::Base,
                    },
                    restrictions: vec![],
                    grants: vec![],
                    expiry: None,
                    target: None,
                },
            )
            .cost(AbilityCost::Tap);
            ability_index = obj.abilities.len();
            Arc::make_mut(&mut obj.abilities).push(ability);
            obj.trigger_definitions.push(
                TriggerDefinition::new(TriggerMode::Taps)
                    .valid_card(TargetFilter::SelfRef)
                    .execute(AbilityDefinition::new(
                        AbilityKind::Database,
                        Effect::DealDamage {
                            amount: QuantityExpr::Fixed { value: 1 },
                            target: TargetFilter::Controller,
                            damage_source: None,
                            excess: None,
                        },
                    )),
            );
        }

        let ability = state.objects.get(&city_of_brass).unwrap().abilities[ability_index].clone();
        let penalty = object_mana_ability_penalty(&state, city_of_brass, &ability);
        assert_eq!(
            penalty,
            ManaSourcePenalty::DealsDamageOnResolution {
                fixed_amount: Some(1)
            },
            "the sibling self-tap damage trigger must be folded into the classification"
        );
        assert!(
            penalty.priority_amount() > ManaSourcePenalty::None.priority_amount(),
            "must sort strictly worse than a truly free source (Island) in the same tier_byte"
        );
    }

    /// A sibling `Taps` trigger fires only when the selected mana ability taps
    /// its source. A no-cost mana ability on the same City-of-Brass-shaped
    /// object must retain its own penalty classification rather than borrowing
    /// damage from an event it cannot cause.
    #[test]
    fn object_mana_ability_penalty_ignores_self_tap_trigger_for_no_tap_ability() {
        let mut state = GameState::new_two_player(42);
        let city_of_brass = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "City of Brass".to_string(),
            Zone::Battlefield,
        );
        let ability_index;
        {
            let obj = state.objects.get_mut(&city_of_brass).unwrap();
            obj.card_types.core_types.push(CoreType::Land);
            let ability = AbilityDefinition::new(
                AbilityKind::Activated,
                Effect::Mana {
                    produced: ManaProduction::AnyOneColor {
                        count: QuantityExpr::Fixed { value: 1 },
                        color_options: ManaColor::ALL.to_vec(),
                        contribution: ManaContribution::Base,
                    },
                    restrictions: vec![],
                    grants: vec![],
                    expiry: None,
                    target: None,
                },
            );
            ability_index = obj.abilities.len();
            Arc::make_mut(&mut obj.abilities).push(ability);
            obj.trigger_definitions.push(
                TriggerDefinition::new(TriggerMode::Taps)
                    .valid_card(TargetFilter::SelfRef)
                    .execute(AbilityDefinition::new(
                        AbilityKind::Database,
                        Effect::DealDamage {
                            amount: QuantityExpr::Fixed { value: 1 },
                            target: TargetFilter::Controller,
                            damage_source: None,
                            excess: None,
                        },
                    )),
            );
        }

        let ability = state.objects.get(&city_of_brass).unwrap().abilities[ability_index].clone();
        assert_eq!(
            object_mana_ability_penalty(&state, city_of_brass, &ability),
            ManaSourcePenalty::None,
            "a no-tap mana ability cannot fire the sibling Taps trigger"
        );
    }

    /// Build a `{T}`-cost tap-mana producer whose cost is `cost`. Used by the
    /// sacrifice-classifier tests to drive the real `mana_ability_penalty`
    /// against the real parsed cost shapes.
    fn mana_ability_with_cost(cost: AbilityCost) -> AbilityDefinition {
        AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Mana {
                produced: ManaProduction::AnyOneColor {
                    count: QuantityExpr::Fixed { value: 1 },
                    color_options: vec![ManaColor::Red],
                    contribution: ManaContribution::Base,
                },
                restrictions: vec![],
                grants: vec![],
                expiry: None,
                target: None,
            },
        )
        .cost(cost)
    }

    /// CR 701.21: Krark-Clan Ironworks — "Sacrifice an artifact: Add {C}{C}."
    /// Its parsed cost is a BARE `Sacrifice` with a `Typed(Artifact)` target
    /// (not `Composite`, not `SelfRef`). Before the classifier was widened this
    /// fell through to `None`, so the priority gate auto-passed it (issue #544).
    #[test]
    fn krark_clan_ironworks_classifies_as_sacrifices() {
        use crate::types::ability::{TargetFilter, TypeFilter, TypedFilter};
        let ability = mana_ability_with_cost(AbilityCost::Sacrifice(SacrificeCost::count(
            TargetFilter::Typed(TypedFilter::new(TypeFilter::Artifact)),
            1,
        )));
        assert_eq!(
            mana_ability_penalty(&ability),
            ManaSourcePenalty::Sacrifices,
            "a bare Sacrifice cost with a Typed target must classify as Sacrifices"
        );
    }

    /// CR 701.21: Phyrexian Tower / Ashnod's Altar shape — `Composite[Tap,
    /// Sacrifice{Typed(Creature)}]`. Sacrifices a permanent other than the
    /// source, nested inside a `Composite`.
    #[test]
    fn phyrexian_tower_shape_classifies_as_sacrifices() {
        use crate::types::ability::{TargetFilter, TypedFilter};
        let ability = mana_ability_with_cost(AbilityCost::Composite {
            costs: vec![
                AbilityCost::Tap,
                AbilityCost::Sacrifice(SacrificeCost::count(
                    TargetFilter::Typed(TypedFilter::creature()),
                    1,
                )),
            ],
        });
        assert_eq!(
            mana_ability_penalty(&ability),
            ManaSourcePenalty::Sacrifices,
            "a Composite cost containing a Sacrifice{{Typed(Creature)}} must classify as Sacrifices"
        );
    }

    /// CR 701.21: self-sac token shape (Treasure / Gold / Lotus Petal) —
    /// `Composite[Tap, Sacrifice{SelfRef}]`. Must still classify as
    /// `Sacrifices` after the classifier was widened (no regression).
    #[test]
    fn self_sac_token_shape_still_classifies_as_sacrifices() {
        use crate::types::ability::TargetFilter;
        let ability = mana_ability_with_cost(AbilityCost::Composite {
            costs: vec![
                AbilityCost::Tap,
                AbilityCost::Sacrifice(SacrificeCost::count(TargetFilter::SelfRef, 1)),
            ],
        });
        assert_eq!(
            mana_ability_penalty(&ability),
            ManaSourcePenalty::Sacrifices,
            "a Composite cost containing a Sacrifice{{SelfRef}} must still classify as Sacrifices"
        );
    }

    #[test]
    fn penalty_total_order() {
        let none = ManaSourcePenalty::None;
        let irreversible = ManaSourcePenalty::HasIrreversibleContinuation;
        let damage_1 = ManaSourcePenalty::DealsDamageOnResolution {
            fixed_amount: Some(1),
        };
        let damage_2 = ManaSourcePenalty::DealsDamageOnResolution {
            fixed_amount: Some(2),
        };
        let damage_none = ManaSourcePenalty::DealsDamageOnResolution { fixed_amount: None };
        let pay_1 = ManaSourcePenalty::PaysLifeOnActivation {
            fixed_amount: Some(1),
        };
        let pay_none = ManaSourcePenalty::PaysLifeOnActivation { fixed_amount: None };
        let sacrifice = ManaSourcePenalty::Sacrifices;

        // Within tier_byte == 0, priority_amount orders
        // None < HasIrreversibleContinuation < damage-1 < damage-2 < damage-None
        // < pay-1 < pay-None.
        let ordered = [
            none,
            irreversible,
            damage_1,
            damage_2,
            damage_none,
            pay_1,
            pay_none,
        ];
        for pair in ordered.windows(2) {
            assert!(
                pair[0].priority_amount() < pair[1].priority_amount(),
                "{:?} should sort before {:?}",
                pair[0],
                pair[1]
            );
            assert_eq!(pair[0].tier_byte(), 0);
            assert_eq!(pair[1].tier_byte(), 0);
        }
        // Sacrifice is always last via tier_byte, regardless of priority_amount.
        assert_eq!(sacrifice.tier_byte(), 1);
        for p in ordered {
            assert!(
                p.tier_byte() < sacrifice.tier_byte(),
                "{p:?} should sort in a lower tier than Sacrifices"
            );
        }

        // Undoability / freeness: only None qualifies.
        for p in [
            irreversible,
            damage_1,
            damage_none,
            pay_1,
            pay_none,
            sacrifice,
        ] {
            assert!(!p.is_undoable(), "{p:?} must not be undoable");
            assert!(!p.is_free(), "{p:?} must not be free");
        }
        assert!(none.is_undoable());
        assert!(none.is_free());

        // Expected life cost: damage + pay-life contribute fixed amounts;
        // None / HasIrreversibleContinuation / Sacrifices are 0; dynamic
        // amounts saturate to 0 per the "don't guess" rule.
        assert_eq!(none.expected_life_cost(), 0);
        assert_eq!(irreversible.expected_life_cost(), 0);
        assert_eq!(damage_1.expected_life_cost(), 1);
        assert_eq!(damage_2.expected_life_cost(), 2);
        assert_eq!(damage_none.expected_life_cost(), 0);
        assert_eq!(pay_1.expected_life_cost(), 1);
        assert_eq!(pay_none.expected_life_cost(), 0);
        assert_eq!(sacrifice.expected_life_cost(), 0);

        // Full fixture sort — simulates the `casting_costs.rs` auto-tap key
        // `(tier_byte, card_tier, priority_amount)` for a representative
        // mix of card types. Pre-refactor behavior: basic land < painland-1
        // < painland-2 < mana dork < animated land < deprioritized < Treasure.
        #[derive(Debug)]
        struct Fixture {
            label: &'static str,
            card_tier: u32,
            penalty: ManaSourcePenalty,
        }
        let mut fixtures = [
            Fixture {
                label: "basic land",
                card_tier: 0,
                penalty: none,
            },
            Fixture {
                label: "depletion land",
                card_tier: 0,
                penalty: irreversible,
            },
            Fixture {
                label: "painland-1",
                card_tier: 0,
                penalty: damage_1,
            },
            Fixture {
                label: "painland-2",
                card_tier: 0,
                penalty: damage_2,
            },
            Fixture {
                label: "mana dork",
                card_tier: 1,
                penalty: none,
            },
            Fixture {
                label: "animated land",
                card_tier: 2,
                penalty: none,
            },
            Fixture {
                label: "deprioritized rock",
                card_tier: 3,
                penalty: none,
            },
            Fixture {
                label: "treasure",
                card_tier: 0,
                penalty: sacrifice,
            },
        ];
        fixtures.sort_by_key(|f| {
            (
                f.penalty.tier_byte() as u32,
                f.card_tier,
                f.penalty.priority_amount(),
            )
        });
        let sorted_labels: Vec<_> = fixtures.iter().map(|f| f.label).collect();
        assert_eq!(
            sorted_labels,
            vec![
                "basic land",
                "depletion land",
                "painland-1",
                "painland-2",
                "mana dork",
                "animated land",
                "deprioritized rock",
                "treasure",
            ],
            "full fixture sort must match the pre-refactor auto-tap behavior, \
             with HasIrreversibleContinuation wedged between basics and painlands"
        );
    }

    /// Regression anchor: synthesize a mana ability whose continuation chain
    /// contains an effect we don't otherwise classify (here `Untap` of self
    /// stands in for the "self-haste / depletion-counter / unimplemented tail"
    /// class). The classifier must route it to `HasIrreversibleContinuation`
    /// — never to `None` — so `is_undoable()` returns `false`.
    #[test]
    fn unrecognized_chain_effect_classifies_as_irreversible() {
        let ability = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Mana {
                produced: ManaProduction::Colorless {
                    count: QuantityExpr::Fixed { value: 1 },
                },
                restrictions: vec![],
                grants: vec![],
                expiry: None,
                target: None,
            },
        )
        .cost(AbilityCost::Tap)
        .sub_ability(AbilityDefinition::new(
            AbilityKind::Spell,
            // Stand-in for an unclassified non-mana side effect; the classifier
            // is structural — any non-`Mana` effect in the chain triggers the
            // irreversible variant.
            Effect::Unimplemented {
                name: "regression fixture".to_string(),
                description: None,
            },
        ));

        let penalty = mana_ability_penalty(&ability);
        assert_eq!(penalty, ManaSourcePenalty::HasIrreversibleContinuation);
        assert!(!penalty.is_undoable());
        assert!(!penalty.is_free());
        assert_eq!(penalty.tier_byte(), 0);
        assert_eq!(penalty.expected_life_cost(), 0);
        assert!(
            penalty.priority_amount() > ManaSourcePenalty::None.priority_amount(),
            "irreversible-continuation must sort strictly worse than None"
        );
        assert!(
            penalty.priority_amount()
                < ManaSourcePenalty::DealsDamageOnResolution {
                    fixed_amount: Some(1),
                }
                .priority_amount(),
            "irreversible-continuation must sort strictly better than any painland"
        );
    }

    #[test]
    fn none_penalty_implies_pure_mana_chain() {
        // CR 605.3b: This sweep is the empirical guarantee that the type
        // system's promise — `ManaSourcePenalty::None` ⇒ pure-mana chain ⇒
        // `is_undoable()` — actually holds across every printed mana ability
        // the parser currently emits. Any chain shape that carries a non-mana
        // continuation must classify into `HasIrreversibleContinuation` (or a
        // more specific damage / pay-life / sacrifice variant); a `None`
        // result with a non-mana continuation in its sub-graph is a
        // classifier bug, not a parser bug.
        use crate::database::CardDatabase;
        use crate::game::mana_abilities::is_mana_ability;
        use std::path::Path;

        // Walk up from the crate root to find the repo's client/public
        // card-data.json. Tests may run from the workspace root or the
        // crate dir depending on the runner; try both.
        // allow-full-card-db: whole-corpus mana-classifier drift guard — must scan every printed card
        let candidates = [
            Path::new("client/public/card-data.json"),
            Path::new("../../client/public/card-data.json"),
        ];
        let Some(path) = candidates.iter().find(|p| p.exists()).copied() else {
            eprintln!(
                "SKIP none_penalty_implies_pure_mana_chain: card-data.json missing \
                 (primary CI lanes regenerate it; local runs without it skip)"
            );
            return;
        };
        let db = match CardDatabase::from_export(path) {
            Ok(db) => db,
            Err(err) => {
                eprintln!("SKIP none_penalty_implies_pure_mana_chain: load error: {err}");
                return;
            }
        };

        fn find_non_mana_side_effect(ability: &AbilityDefinition) -> Option<&Effect> {
            // `ability.effect` is the Mana production itself; only scan the
            // continuation chain.
            if let Some(sub) = ability.sub_ability.as_deref() {
                if let Some(bad) = walk(sub) {
                    return Some(bad);
                }
            }
            if let Some(other) = ability.else_ability.as_deref() {
                if let Some(bad) = walk(other) {
                    return Some(bad);
                }
            }
            return None;

            fn walk(ability: &AbilityDefinition) -> Option<&Effect> {
                if !matches!(*ability.effect, Effect::Mana { .. }) {
                    return Some(&ability.effect);
                }
                if let Some(sub) = ability.sub_ability.as_deref() {
                    if let Some(bad) = walk(sub) {
                        return Some(bad);
                    }
                }
                if let Some(other) = ability.else_ability.as_deref() {
                    if let Some(bad) = walk(other) {
                        return Some(bad);
                    }
                }
                None
            }
        }

        let mut offenders: Vec<(String, String)> = Vec::new();
        for (name, face) in db.face_iter() {
            for ability in &face.abilities {
                if !is_mana_ability(ability) {
                    continue;
                }
                if mana_ability_penalty(ability) != ManaSourcePenalty::None {
                    continue;
                }
                if let Some(bad) = find_non_mana_side_effect(ability) {
                    offenders.push((name.to_string(), format!("{bad:?}")));
                }
            }
        }
        assert!(
            offenders.is_empty(),
            "ManaSourcePenalty::None classification is leaking impure chains \
             — these cards should classify as HasIrreversibleContinuation \
             (or a more specific harm variant): {offenders:#?}"
        );
    }

    // ── Wild Growth / Fertile Ground autotap (#4265) ────────────────────────

    use crate::types::ability::TriggerDefinition;

    /// Build a Wild-Growth–style aura attached to `land_id`: a TapsForMana
    /// trigger on a separate Enchantment object that adds `bonus_color` when
    /// the land is tapped.
    fn attach_taps_for_mana_aura(
        state: &mut GameState,
        land_id: ObjectId,
        controller: PlayerId,
        bonus_color: ManaColor,
    ) -> ObjectId {
        let aura = create_object(
            state,
            CardId(99),
            controller,
            "Wild Growth".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&aura).unwrap();
        obj.card_types.core_types.push(CoreType::Enchantment);
        obj.card_types.subtypes.push("Aura".to_string());
        obj.attached_to = Some(land_id.into());
        obj.entered_battlefield_turn = Some(1);
        obj.push_printed_trigger(
            TriggerDefinition::new(TriggerMode::TapsForMana)
                .execute(AbilityDefinition::new(
                    AbilityKind::Database,
                    Effect::Mana {
                        produced: ManaProduction::Fixed {
                            colors: vec![bonus_color],
                            contribution: ManaContribution::Additional,
                        },
                        restrictions: vec![],
                        grants: vec![],
                        expiry: None,
                        target: None,
                    },
                ))
                .valid_card(TargetFilter::AttachedTo),
        );
        aura
    }

    /// Issue #4265: `taps_for_mana_aura_bonus` returns `[Green]` for a Forest
    /// enchanted by Wild Growth.
    #[test]
    fn aura_bonus_detects_taps_for_mana_trigger_on_attached_aura() {
        let mut state = GameState::new_two_player(42);
        let forest = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Forest".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&forest).unwrap();
            obj.card_types.core_types.push(CoreType::Land);
            obj.card_types.subtypes.push("Forest".to_string());
            obj.entered_battlefield_turn = Some(1);
        }
        attach_taps_for_mana_aura(&mut state, forest, PlayerId(0), ManaColor::Green);

        // Fixed aura: one aura, one color choice.
        let bonus = taps_for_mana_aura_bonus(&state, forest, PlayerId(0));
        assert_eq!(bonus.len(), 1, "one aura");
        assert_eq!(bonus[0].1, vec![ManaType::Green]);
    }

    /// Issue #4265: A bare Forest (no aura) has no TapsForMana bonus.
    #[test]
    fn aura_bonus_empty_for_unenchanted_land() {
        let mut state = GameState::new_two_player(42);
        let forest = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Forest".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&forest).unwrap();
            obj.card_types.core_types.push(CoreType::Land);
            obj.card_types.subtypes.push("Forest".to_string());
            obj.entered_battlefield_turn = Some(1);
        }

        assert!(taps_for_mana_aura_bonus(&state, forest, PlayerId(0)).is_empty());
    }

    /// Item B (revert-failing perf): the board-global auto-tap sweep computes the
    /// TapsForMana trigger-source list ONCE before its per-land loop, not once
    /// per land. With K lands and one Wild-Growth aura, exactly one
    /// battlefield trigger-source scan runs. Pre-fix every land re-scanned the
    /// whole battlefield inside `land_mana_options` (K scans).
    #[test]
    fn auto_tap_sweep_scans_aura_sources_once() {
        const K: u64 = 5;
        let mut state = GameState::new_two_player(42);
        let mut forests = Vec::new();
        for i in 0..K {
            let forest = create_object(
                &mut state,
                CardId(100 + i),
                PlayerId(0),
                "Forest".to_string(),
                Zone::Battlefield,
            );
            let obj = state.objects.get_mut(&forest).unwrap();
            obj.card_types.core_types.push(CoreType::Land);
            obj.card_types.subtypes.push("Forest".to_string());
            obj.entered_battlefield_turn = Some(0);
            forests.push(forest);
        }
        attach_taps_for_mana_aura(&mut state, forests[0], PlayerId(0), ManaColor::Green);

        let cost = crate::types::mana::ManaCost::Cost {
            shards: Vec::new(),
            generic: 2,
        };
        let mut events = Vec::new();
        crate::game::perf_counters::reset();
        crate::game::casting_costs::auto_tap_mana_sources(
            &mut state,
            PlayerId(0),
            &cost,
            &mut events,
            None,
        );
        let snap = crate::game::perf_counters::snapshot();

        assert_eq!(
            snap.mana_aura_trigger_scans, 1,
            "one trigger-source scan for the whole sweep (revert-failing: pre-fix = K)"
        );
    }

    /// Item B byte-identical: the indexed arity over a precomputed source list
    /// detects exactly the same auras as the full wrapper, including the
    /// deliberate no-controller-filter (an opponent-controlled aura still folds
    /// in, Aura-Theft semantics) and two-auras-on-one-land.
    #[test]
    fn taps_for_mana_aura_bonus_indexed_matches_full_scan_with_two_auras() {
        let mut state = GameState::new_two_player(42);
        let forest = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Forest".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&forest).unwrap();
            obj.card_types.core_types.push(CoreType::Land);
            obj.card_types.subtypes.push("Forest".to_string());
            obj.entered_battlefield_turn = Some(1);
        }
        // One opponent-controlled aura (no controller filter) + one own aura.
        attach_taps_for_mana_aura(&mut state, forest, PlayerId(1), ManaColor::Green);
        attach_taps_for_mana_aura(&mut state, forest, PlayerId(0), ManaColor::Blue);

        let full = taps_for_mana_aura_bonus(&state, forest, PlayerId(0));
        let sources = taps_for_mana_trigger_sources(&state);
        let indexed = taps_for_mana_aura_bonus_indexed(&state, forest, PlayerId(0), &sources);

        assert_eq!(
            full.len(),
            2,
            "both auras fold in regardless of controller (no controller filter)"
        );
        assert_eq!(
            full, indexed,
            "indexed arity is byte-identical to the full wrapper"
        );
    }

    /// Issue #4265 regression: `auto_tap_land_mana_options` for a Forest
    /// enchanted by Wild Growth must return a single `atomic_combination`
    /// containing `[Green, Green]` so the autotap planner treats the whole
    /// {G}{G} output as one atomic tap — not two separate taps of the same
    /// land. Before the fix, the bonus {G} was invisible to the planner and
    /// Wild Growth lands were undervalued in mana coverage checks.
    #[test]
    fn land_mana_options_includes_wild_growth_aura_bonus_as_atomic_combination() {
        let mut state = GameState::new_two_player(42);
        let forest = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Forest".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&forest).unwrap();
            obj.card_types.core_types.push(CoreType::Land);
            obj.card_types.subtypes.push("Forest".to_string());
            obj.entered_battlefield_turn = Some(1);
        }
        let wild_growth =
            attach_taps_for_mana_aura(&mut state, forest, PlayerId(0), ManaColor::Green);

        let sources = taps_for_mana_trigger_sources(&state);
        let options = auto_tap_land_mana_options_indexed(&state, forest, PlayerId(0), &sources);
        assert_eq!(options.len(), 1, "one option per tap");
        let opt = &options[0];
        assert_eq!(opt.mana_type, ManaType::Green);
        assert_eq!(
            opt.atomic_combination,
            Some(vec![ManaType::Green, ManaType::Green]),
            "Wild Growth bonus must be folded into the atomic combination"
        );
        // Forest + Wild Growth = {G}{G}: same color, so the two-or-more-colors
        // flag must NOT be set (CR 106.1b counts distinct colors, not quantity).
        assert!(!opt.source_could_produce_two_or_more_colors);
        // Resolver override: Wild Growth's trigger must produce Green.
        assert_eq!(opt.taps_for_mana_overrides.len(), 1);
        assert_eq!(
            opt.taps_for_mana_overrides[0].0.source.object_id,
            wild_growth
        );
        assert_eq!(
            opt.taps_for_mana_overrides[0].1,
            ProductionOverride::SingleColor(ManaType::Green),
        );
    }

    /// Issue #4265: `max_mana_yield` counts the `TapsForMana` aura bonus so capacity
    /// callers know the enchanted land produces 2, not 1.
    ///
    /// `max_mana_yield` uses `activatable_mana_options` for its subtype-only
    /// fallback, which does NOT include the basic-subtype synthesised option
    /// that `land_mana_options` adds. Production Forests always carry an
    /// explicit `{T}: Add {G}` ability from the parser, so the test mirrors
    /// that by adding `verge_ability(Green)` (a plain `{T}: Add {G}`).
    #[test]
    fn max_mana_yield_counts_wild_growth_aura_bonus() {
        let mut state = GameState::new_two_player(42);
        let forest = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Forest".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&forest).unwrap();
            obj.card_types.core_types.push(CoreType::Land);
            obj.card_types.subtypes.push("Forest".to_string());
            obj.entered_battlefield_turn = Some(1);
            // Mirror production: real Forests carry an explicit {T}: Add {G}.
            Arc::make_mut(&mut obj.abilities).push(verge_ability(ManaColor::Green));
        }

        assert_eq!(max_mana_yield(&state, forest, PlayerId(0)), 1, "baseline");
        attach_taps_for_mana_aura(&mut state, forest, PlayerId(0), ManaColor::Green);
        assert_eq!(
            max_mana_yield(&state, forest, PlayerId(0)),
            2,
            "Wild Growth adds 1 more mana"
        );
    }

    /// Issue #4265: `display_land_mana_pips` shows two green pips for a
    /// Forest enchanted by Wild Growth.
    #[test]
    fn display_pips_includes_wild_growth_aura_bonus() {
        let mut state = GameState::new_two_player(42);
        let forest = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Forest".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&forest).unwrap();
            obj.card_types.core_types.push(CoreType::Land);
            obj.card_types.subtypes.push("Forest".to_string());
            obj.entered_battlefield_turn = Some(1);
        }

        let pips_before = display_land_mana_pips(&state, forest, PlayerId(0));
        assert_eq!(pips_before, vec![ManaPip::Color(ManaColor::Green)]);

        attach_taps_for_mana_aura(&mut state, forest, PlayerId(0), ManaColor::Green);
        let pips_after = display_land_mana_pips(&state, forest, PlayerId(0));
        // Aura bonus pips bypass the deduplication closure so the UI frame
        // shows two {G} symbols: one from the land's own activated ability and
        // one from Wild Growth's trigger.
        assert_eq!(
            pips_after,
            vec![
                ManaPip::Color(ManaColor::Green),
                ManaPip::Color(ManaColor::Green)
            ],
            "Forest + Wild Growth must show two green pips: {pips_after:?}"
        );
    }

    // ── Fertile Ground (AnyOneColor bonus) ──────────────────────────────────

    /// Build a Fertile Ground–style aura: `TapsForMana` trigger that adds one
    /// mana of any color (`AnyOneColor` with all five colors as options).
    fn attach_any_color_aura(
        state: &mut GameState,
        land_id: ObjectId,
        controller: PlayerId,
    ) -> ObjectId {
        let aura = create_object(
            state,
            CardId(98),
            controller,
            "Fertile Ground".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&aura).unwrap();
        obj.card_types.core_types.push(CoreType::Enchantment);
        obj.card_types.subtypes.push("Aura".to_string());
        obj.attached_to = Some(land_id.into());
        obj.entered_battlefield_turn = Some(1);
        obj.push_printed_trigger(
            TriggerDefinition::new(TriggerMode::TapsForMana)
                .execute(AbilityDefinition::new(
                    AbilityKind::Database,
                    Effect::Mana {
                        produced: ManaProduction::AnyOneColor {
                            count: QuantityExpr::Fixed { value: 1 },
                            color_options: ManaColor::ALL.to_vec(),
                            contribution: ManaContribution::Additional,
                        },
                        restrictions: vec![],
                        grants: vec![],
                        expiry: None,
                        target: None,
                    },
                ))
                .valid_card(TargetFilter::AttachedTo),
        );
        aura
    }

    fn subtype_forest_with_priority(state: &mut GameState) -> ObjectId {
        let forest = create_object(
            state,
            CardId(1),
            PlayerId(0),
            "Forest".to_string(),
            Zone::Battlefield,
        );
        let object = state.objects.get_mut(&forest).unwrap();
        object.card_types.core_types.push(CoreType::Land);
        object.card_types.subtypes.push("Forest".to_string());
        object.entered_battlefield_turn = Some(1);
        state.priority_player = PlayerId(0);
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };
        forest
    }

    #[test]
    fn priority_mana_route_uses_current_source_characteristics() {
        let mut state = GameState::new_two_player(42);
        let forest = subtype_forest_with_priority(&mut state);
        let artifact = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Mana Rock".to_string(),
            Zone::Battlefield,
        );
        let artifact_object = state.objects.get_mut(&artifact).unwrap();
        artifact_object
            .card_types
            .core_types
            .push(CoreType::Artifact);
        Arc::make_mut(&mut artifact_object.abilities).push(verge_ability(ManaColor::Green));

        let selections = activatable_mana_source_selections(&state, PlayerId(0));
        let forest_selection = selections
            .iter()
            .find(|selection| selection.source.object_id == forest)
            .expect("Forest fallback supplies a mana selection");
        let artifact_selection = selections
            .iter()
            .find(|selection| selection.source.object_id == artifact)
            .expect("mana artifact supplies a mana selection");

        assert_eq!(
            priority_mana_route(&state, forest_selection),
            Some(PriorityManaRoute::LandTap)
        );
        assert_eq!(
            priority_mana_route(&state, artifact_selection),
            Some(PriorityManaRoute::NonlandActivation)
        );

        state
            .objects
            .get_mut(&forest)
            .expect("Forest remains a live object")
            .card_types
            .core_types
            .clear();
        assert_eq!(
            priority_mana_route(&state, forest_selection),
            Some(PriorityManaRoute::NonlandActivation),
            "the route follows current characteristics; the clone reducer later rejects a stale selection"
        );
    }

    #[test]
    fn scoped_mana_actions_preserve_order_and_selections() {
        let mut scenario = GameScenario::new();
        scenario.add_basic_land(P0, ManaColor::Green);
        let reef = scenario
            .add_land_from_oracle(
                P0,
                "Shivan Reef",
                "{T}: Add {C}.\n{T}: Add {U} or {R}. This land deals 1 damage to you.",
            )
            .id();
        scenario.add_basic_land(P0, ManaColor::Blue);
        let runner = scenario.build();
        for purpose in [
            ManaActivationPurpose::Planning,
            ManaActivationPurpose::Explicit,
        ] {
            let full = mana_actions_for_player(runner.state(), P0, purpose);
            assert_eq!(full.len(), 5);
            let expected: Vec<_> = full
                .into_iter()
                .filter(|a| a.source_object() == Some(reef))
                .collect();
            assert_eq!(expected.len(), 3);
            assert_eq!(
                mana_actions_where(runner.state(), P0, purpose, |object| object.id == reef),
                expected
            );
        }
    }

    #[test]
    fn manual_fallback_land_action_produces_wild_growth_bonus_once() {
        let mut state = GameState::new_two_player(42);
        let forest = subtype_forest_with_priority(&mut state);
        attach_taps_for_mana_aura(&mut state, forest, PlayerId(0), ManaColor::Green);
        let action = activatable_mana_actions_for_player(&state, PlayerId(0))
            .into_iter()
            .find(|action| matches!(action, GameAction::TapLandForMana { .. }))
            .expect("the engine exposes the subtype fallback plus Wild Growth selection");

        let result = crate::game::engine::apply(&mut state, PlayerId(0), action)
            .expect("the engine-authored manual mana action resolves");

        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Green), 2);
        let tapped_for_mana: Vec<_> = result
            .events
            .iter()
            .filter_map(|event| match event {
                GameEvent::TappedForMana { produced, .. } => Some(produced),
                _ => None,
            })
            .collect();
        assert_eq!(tapped_for_mana.len(), 1);
        assert_eq!(tapped_for_mana[0].as_slice(), &[ManaType::Green]);
    }

    /// CR 305.6 + CR 602.1a + CR 605.3: tapping a land for its intrinsic
    /// "{T}: Add [mana symbol]" is a mana activation whose activation cost is
    /// `{T}`, published on its `AbilityActivated` event.
    #[test]
    fn manual_intrinsic_land_tap_publishes_its_tap_activation_cost() {
        use crate::types::events::{ActivatedAbilityKind, BoundActivationCost};
        let mut state = GameState::new_two_player(42);
        let forest = subtype_forest_with_priority(&mut state);
        assert!(
            state.objects[&forest].abilities.is_empty(),
            "fixture must rely on the CR 305.6 intrinsic mana ability"
        );
        let action = activatable_mana_actions_for_player(&state, PlayerId(0))
            .into_iter()
            .find(|action| matches!(action, GameAction::TapLandForMana { .. }))
            .expect("the engine exposes the intrinsic land-tap selection");

        let result = crate::game::engine::apply(&mut state, PlayerId(0), action)
            .expect("the engine-authored manual mana action resolves");

        assert!(state.objects[&forest].tapped, "reach: the Forest is tapped");
        let activations: Vec<_> = result
            .events
            .iter()
            .filter_map(|event| match event {
                GameEvent::AbilityActivated {
                    source_id,
                    kind,
                    activation_cost,
                    ..
                } if *source_id == forest => Some((*kind, activation_cost.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(
            activations,
            vec![(
                ActivatedAbilityKind::Mana,
                BoundActivationCost::Cost(Box::new(AbilityCost::Tap))
            )]
        );
    }

    /// CR 605.4a: settle the wrapper's new activation prefix exactly once;
    /// an earlier completed activation's public events remain unchanged.
    #[test]
    fn mana_source_option_wrapper_settles_completed_prefix_once() {
        use crate::game::scenario::{GameScenario, P0};
        use crate::types::mana::parse_mtgjson_mana_cost;
        let mut scenario = GameScenario::new();
        scenario.at_phase(crate::types::phase::Phase::PreCombatMain);
        let first = scenario
            .add_land_from_oracle(P0, "Forest", "({T}: Add {G}.)")
            .with_subtypes(vec!["Forest"])
            .id();
        let second = scenario
            .add_land_from_oracle(P0, "Forest", "({T}: Add {G}.)")
            .with_subtypes(vec!["Forest"])
            .id();
        let auras: Vec<_> = (0..2).map(|_| scenario.add_enchantment_from_oracle(P0, "Fertile Ground",
            "Enchant land\nWhenever enchanted land is tapped for mana, its controller adds an additional one mana of any color.")
            .with_subtypes(vec!["Aura"]).with_mana_cost(parse_mtgjson_mana_cost("{1}{G}")).id()).collect();
        let mut runner = scenario.build();
        crate::game::effects::attach::attach_to(runner.state_mut(), auras[0], first);
        crate::game::effects::attach::attach_to(runner.state_mut(), auras[1], second);
        crate::game::layers::evaluate_layers(runner.state_mut());
        assert_eq!(runner.state().objects[&auras[1]].zone, Zone::Battlefield);
        assert_eq!(
            runner.state().objects[&auras[1]].attached_to,
            Some(crate::game::game_object::AttachTarget::Object(second))
        );
        let action = activatable_mana_actions_for_player(runner.state(), P0).into_iter()
            .find(|action| matches!(action, GameAction::TapLandForMana { selection, .. }
                if selection.source.object_id == first
                && selection.taps_for_mana.iter().any(|selected|
                    selected.production_override == ProductionOverride::SingleColor(ManaType::Green))))
            .expect("the initial real activation offers selected G");
        let mut events = runner.act(action).unwrap().events;
        let mut state = runner.state().clone();
        assert!(state.objects[&first].tapped);
        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Green), 2);
        assert!(state.pending_taps_for_mana_overrides.is_empty());
        let prefix = events.clone();
        let pool = state.players[0].mana_pool.clone();
        assert_eq!(state.objects[&auras[1]].zone, Zone::Battlefield);
        assert_eq!(
            state.objects[&auras[1]].attached_to,
            Some(crate::game::game_object::AttachTarget::Object(second))
        );
        assert!(
            activatable_land_mana_options(&state, second, P0)
                .iter()
                .any(|option| option.ability_index.is_some() && option.mana_type == ManaType::Green),
            "the attachment layer flush materializes an indexed Forest mana ability"
        );
        // Restore the legacy subtype-only helper input after attachment: no
        // indexed ability, and no public-action claim for this helper-domain leg.
        Arc::make_mut(&mut state.objects.get_mut(&second).unwrap().abilities).clear();
        assert!(
            state.objects[&second].abilities.is_empty(),
            "the legacy helper-domain leg has no indexed mana ability"
        );
        let option = activatable_land_mana_options(&state, second, P0)
            .into_iter()
            .find(|option| {
                option.ability_index.is_none()
                    && option
                        .taps_for_mana_overrides
                        .iter()
                        .any(|(reference, value)| {
                            reference.source.object_id == auras[1]
                                && *value == ProductionOverride::SingleColor(ManaType::Blue)
                        })
            })
            .expect("the fresh legacy option carries its own nondefault color");
        let waiting = activate_mana_source_option_with_output_and_settle(
            &mut state,
            P0,
            &option,
            ManaSourceOutput::Concrete(ManaType::Green),
            &mut events,
            ManaAbilityResume::Priority,
        )
        .unwrap();
        assert!(matches!(waiting, WaitingFor::Priority { player: P0 }));
        assert!(state.objects[&second].tapped);
        assert_eq!(&events[..prefix.len()], prefix.as_slice());
        assert_eq!(pool.total(), 2);
        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Green), 3);
        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Blue), 1);
        for (source, color) in [(second, ManaType::Green), (auras[1], ManaType::Blue)] {
            assert_eq!(
                events[prefix.len()..]
                    .iter()
                    .filter(|event| matches!(event,
                GameEvent::ManaAdded { source_id, mana_type, .. }
                    if *source_id == source && *mana_type == color))
                    .count(),
                1
            );
        }
        assert!(state.pending_taps_for_mana_overrides.is_empty());
        let completed_pool = state.players[0].mana_pool.clone();
        let completed_events = events.clone();
        for _ in 0..2 {
            super::super::triggers::resolve_tap_mana_triggers_inline(&mut state, &mut events, 0);
            assert_eq!(state.players[0].mana_pool, completed_pool);
            assert_eq!(events, completed_events);
            assert!(state.pending_taps_for_mana_overrides.is_empty());
            assert!(state.stack.is_empty());
        }
    }

    #[test]
    fn manual_fallback_land_action_uses_selected_fertile_ground_color_once() {
        let mut state = GameState::new_two_player(42);
        let forest = subtype_forest_with_priority(&mut state);
        attach_any_color_aura(&mut state, forest, PlayerId(0));
        let action = activatable_mana_actions_for_player(&state, PlayerId(0))
            .into_iter()
            .find(|action| {
                matches!(
                    action,
                    GameAction::TapLandForMana { selection, .. }
                        if selection.taps_for_mana.iter().any(|trigger| {
                            trigger.production_override
                                == ProductionOverride::SingleColor(ManaType::Red)
                        })
                )
            })
            .expect("the engine exposes the selected red Fertile Ground override");

        let result = crate::game::engine::apply(&mut state, PlayerId(0), action)
            .expect("the engine-authored any-color manual mana action resolves");

        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Green), 1);
        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Red), 1);
        assert_eq!(state.players[0].mana_pool.total(), 2);
        assert_eq!(
            result
                .events
                .iter()
                .filter(|event| matches!(event, GameEvent::TappedForMana { .. }))
                .count(),
            1
        );
    }

    /// Issue #4265 / Fertile Ground regression: `taps_for_mana_aura_bonus`
    /// returns five choices (one per color) for an `AnyOneColor` aura so the
    /// planner can pick whichever color satisfies the pending cost.
    #[test]
    fn aura_bonus_any_color_returns_five_choices() {
        let mut state = GameState::new_two_player(42);
        let forest = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Forest".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&forest).unwrap();
            obj.card_types.core_types.push(CoreType::Land);
            obj.card_types.subtypes.push("Forest".to_string());
            obj.entered_battlefield_turn = Some(1);
        }
        attach_any_color_aura(&mut state, forest, PlayerId(0));

        let bonus = taps_for_mana_aura_bonus(&state, forest, PlayerId(0));
        assert_eq!(bonus.len(), 1, "one aura");
        // Each color option is a separate entry in the inner vec.
        assert_eq!(
            bonus[0].1.len(),
            5,
            "AnyOneColor aura must surface all five color choices"
        );
        for color in [
            ManaType::White,
            ManaType::Blue,
            ManaType::Black,
            ManaType::Red,
            ManaType::Green,
        ] {
            assert!(
                bonus[0].1.contains(&color),
                "missing {color:?} in aura bonus choices"
            );
        }
    }

    /// Issue #4265 / Fertile Ground regression: `land_mana_options` fans out
    /// into five options for Forest + Fertile Ground (one per bonus color) so
    /// the autotap planner can use the bonus to pay costs in any color.
    #[test]
    fn land_mana_options_fans_out_any_color_aura_bonus() {
        let mut state = GameState::new_two_player(42);
        let forest = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Forest".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&forest).unwrap();
            obj.card_types.core_types.push(CoreType::Land);
            obj.card_types.subtypes.push("Forest".to_string());
            obj.entered_battlefield_turn = Some(1);
        }
        let fertile_ground = attach_any_color_aura(&mut state, forest, PlayerId(0));

        let sources = taps_for_mana_trigger_sources(&state);
        let options = auto_tap_land_mana_options_indexed(&state, forest, PlayerId(0), &sources);
        // Forest subtype fallback = one base option {G}.
        // Fertile Ground fans out × 5 → five options.
        assert_eq!(options.len(), 5, "Forest + Fertile Ground = 5 options");
        // Every option starts with Green (the land's own output).
        for opt in &options {
            assert_eq!(opt.mana_type, ManaType::Green);
            let combo = opt
                .atomic_combination
                .as_ref()
                .expect("must have combination");
            assert_eq!(
                combo[0],
                ManaType::Green,
                "first type must be land's own {{G}}"
            );
            assert_eq!(combo.len(), 2, "two-element combination: land + aura");
            // Resolver override: one entry pointing to Fertile Ground.
            assert_eq!(opt.taps_for_mana_overrides.len(), 1);
            assert_eq!(
                opt.taps_for_mana_overrides[0].0.source.object_id,
                fertile_ground
            );
            // Override matches the bonus color for this option.
            assert_eq!(
                opt.taps_for_mana_overrides[0].1,
                ProductionOverride::SingleColor(combo[1]),
            );
        }
        // All five colors must appear as the second element across the options.
        let bonus_colors: Vec<ManaType> = options
            .iter()
            .map(|o| o.atomic_combination.as_ref().unwrap()[1])
            .collect();
        for color in [
            ManaType::White,
            ManaType::Blue,
            ManaType::Black,
            ManaType::Red,
            ManaType::Green,
        ] {
            assert!(
                bonus_colors.contains(&color),
                "bonus color {color:?} missing from options: {bonus_colors:?}"
            );
        }
        // Forest + Fertile Ground should flag as multi-color source because
        // the combined types can span two distinct colors (e.g., G + W).
        assert!(
            options
                .iter()
                .any(|o| o.source_could_produce_two_or_more_colors),
            "at least one option must flag two-or-more-colors"
        );
        // The {G}+{G} option must NOT flag two-or-more-colors (same color).
        let gg_opt = options
            .iter()
            .find(|o| o.atomic_combination.as_ref().unwrap()[1] == ManaType::Green);
        assert!(
            gg_opt.is_some_and(|o| !o.source_could_produce_two_or_more_colors),
            "{{G}}+{{G}} option must not flag two-or-more-colors"
        );
    }

    /// Issue #4265 / Fertile Ground regression: `display_land_mana_pips` emits
    /// a `OneOfColors` pip for an AnyOneColor aura bonus (like City of Brass),
    /// not five separate concrete pips.
    #[test]
    fn display_pips_any_color_aura_emits_one_of_colors_pip() {
        let mut state = GameState::new_two_player(42);
        let forest = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Forest".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&forest).unwrap();
            obj.card_types.core_types.push(CoreType::Land);
            obj.card_types.subtypes.push("Forest".to_string());
            obj.entered_battlefield_turn = Some(1);
        }
        attach_any_color_aura(&mut state, forest, PlayerId(0));

        let pips = display_land_mana_pips(&state, forest, PlayerId(0));
        // First pip: {G} from subtype fallback. Second: OneOfColors from Fertile Ground.
        assert_eq!(pips.len(), 2, "two pips: {{G}} plus OneOfColors");
        assert_eq!(pips[0], ManaPip::Color(ManaColor::Green));
        assert!(
            matches!(&pips[1], ManaPip::OneOfColors(colors) if colors.len() == 5),
            "second pip must be OneOfColors with 5 options, got: {pips:?}"
        );
    }

    // ── G1: beneficial mana-tap trigger classifier ──────────────────────────

    fn fixed(value: i32) -> QuantityExpr {
        QuantityExpr::Fixed { value }
    }

    fn opponent_scope() -> TargetFilter {
        TargetFilter::Typed(TypedFilter {
            type_filters: vec![],
            controller: Some(ControllerRef::Opponent),
            properties: vec![],
        })
    }

    #[test]
    fn effect_benefits_classifier_covers_every_arm() {
        // Zhur-Taa Druid's live shape: opponent-scoped each-player damage → benefit.
        assert!(effect_benefits_trigger_controller(
            &Effect::DamageEachPlayer {
                amount: fixed(1),
                player_filter: PlayerFilter::Opponent,
                damage_source: None,
            }
        ));
        // Self-scoped each-player damage (would hit the tapper) → pass.
        assert!(!effect_benefits_trigger_controller(
            &Effect::DamageEachPlayer {
                amount: fixed(1),
                player_filter: PlayerFilter::Controller,
                damage_source: None,
            }
        ));
        // "Deals damage to target opponent" (opponent player scope) → benefit.
        assert!(effect_benefits_trigger_controller(&Effect::DealDamage {
            amount: fixed(1),
            target: opponent_scope(),
            damage_source: None,
            excess: None,
        }));
        // Manabarbs: damage to the TRIGGERING player (the tapper) → pass.
        assert!(!effect_benefits_trigger_controller(&Effect::DealDamage {
            amount: fixed(1),
            target: TargetFilter::TriggeringPlayer,
            damage_source: None,
            excess: None,
        }));
        // Controller-scoped damage (the tapper harms themselves) → pass.
        assert!(!effect_benefits_trigger_controller(&Effect::DealDamage {
            amount: fixed(1),
            target: TargetFilter::Controller,
            damage_source: None,
            excess: None,
        }));
        // Opponent-scoped life loss → benefit.
        assert!(effect_benefits_trigger_controller(&Effect::LoseLife {
            amount: fixed(1),
            target: Some(opponent_scope()),
        }));
        // Untargeted life loss (defaults to the resolving player) → pass.
        assert!(!effect_benefits_trigger_controller(&Effect::LoseLife {
            amount: fixed(1),
            target: None,
        }));
        // Controller life gain → benefit.
        assert!(effect_benefits_trigger_controller(&Effect::GainLife {
            amount: fixed(1),
            player: TargetFilter::Controller,
        }));
        // Opponent life gain → pass (helps the opponent, not the tapper).
        assert!(!effect_benefits_trigger_controller(&Effect::GainLife {
            amount: fixed(1),
            player: opponent_scope(),
        }));
        // Unknown / unmodeled shapes default-pass (documented catch-all).
        assert!(!effect_benefits_trigger_controller(
            &Effect::Unimplemented {
                name: "runaway growth".to_string(),
                description: None,
            }
        ));
        assert!(!effect_benefits_trigger_controller(
            &Effect::GenericEffect {
                static_abilities: vec![],
                duration: None,
                target: None,
                end_cost: None,
            }
        ));
    }

    fn taps_for_mana_trigger_with(effect: Effect) -> TriggerDefinition {
        TriggerDefinition::new(TriggerMode::TapsForMana)
            .execute(AbilityDefinition::new(AbilityKind::Database, effect))
            .valid_card(TargetFilter::SelfRef)
    }

    #[test]
    fn trigger_chain_benefits_walks_sub_ability_and_requires_execute() {
        // No execute chain → benefits no one.
        assert!(!trigger_chain_benefits_controller(&TriggerDefinition::new(
            TriggerMode::TapsForMana
        )));
        // Top-level beneficial effect.
        assert!(trigger_chain_benefits_controller(
            &taps_for_mana_trigger_with(Effect::DamageEachPlayer {
                amount: fixed(1),
                player_filter: PlayerFilter::Opponent,
                damage_source: None,
            })
        ));
        // Beneficial effect nested in a sub_ability link is still found.
        let mut nested = AbilityDefinition::new(
            AbilityKind::Database,
            Effect::Unimplemented {
                name: "noop".to_string(),
                description: None,
            },
        );
        nested.sub_ability = Some(Box::new(AbilityDefinition::new(
            AbilityKind::Database,
            Effect::GainLife {
                amount: fixed(2),
                player: TargetFilter::Controller,
            },
        )));
        assert!(trigger_chain_benefits_controller(
            &TriggerDefinition::new(TriggerMode::TapsForMana).execute(nested)
        ));
    }

    #[test]
    fn is_non_mana_tap_trigger_excludes_pure_mana_and_wrong_mode() {
        // Non-mana TapsForMana (Zhur-Taa) → true.
        assert!(is_non_mana_tap_trigger(&taps_for_mana_trigger_with(
            Effect::DamageEachPlayer {
                amount: fixed(1),
                player_filter: PlayerFilter::Opponent,
                damage_source: None,
            }
        )));
        // Pure-mana TapsForMana (Wild Growth aura) → false (it IS a mana ability).
        let pure_mana =
            TriggerDefinition::new(TriggerMode::TapsForMana).execute(AbilityDefinition::new(
                AbilityKind::Database,
                Effect::Mana {
                    produced: ManaProduction::Fixed {
                        colors: vec![ManaColor::Green],
                        contribution: ManaContribution::Additional,
                    },
                    restrictions: vec![],
                    grants: vec![],
                    expiry: None,
                    target: None,
                },
            ));
        assert!(!is_non_mana_tap_trigger(&pure_mana));
        // ManaAdded with a non-mana effect → true.
        let mana_added =
            TriggerDefinition::new(TriggerMode::ManaAdded).execute(AbilityDefinition::new(
                AbilityKind::Database,
                Effect::GainLife {
                    amount: fixed(1),
                    player: TargetFilter::Controller,
                },
            ));
        assert!(is_non_mana_tap_trigger(&mana_added));
        // Wrong mode (a beneficial effect on a non-tap trigger) → false.
        let wrong_mode =
            TriggerDefinition::new(TriggerMode::ChangesZone).execute(AbilityDefinition::new(
                AbilityKind::Database,
                Effect::DamageEachPlayer {
                    amount: fixed(1),
                    player_filter: PlayerFilter::Opponent,
                    damage_source: None,
                },
            ));
        assert!(!is_non_mana_tap_trigger(&wrong_mode));
    }

    #[test]
    fn beneficial_sources_scan_scopes_to_controller() {
        let mut state = GameState::new_two_player(42);
        // P0's Zhur-Taa-shaped dork.
        let dork = create_object(
            &mut state,
            CardId(800),
            PlayerId(0),
            "Beneficial Dork".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&dork)
            .unwrap()
            .trigger_definitions
            .push(taps_for_mana_trigger_with(Effect::DamageEachPlayer {
                amount: fixed(1),
                player_filter: PlayerFilter::Opponent,
                damage_source: None,
            }));
        // An opponent-controlled copy of the same shape must NOT appear for P0.
        let opp_dork = create_object(
            &mut state,
            CardId(801),
            PlayerId(1),
            "Opponent Dork".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&opp_dork)
            .unwrap()
            .trigger_definitions
            .push(taps_for_mana_trigger_with(Effect::DamageEachPlayer {
                amount: fixed(1),
                player_filter: PlayerFilter::Opponent,
                damage_source: None,
            }));

        let sources = beneficial_non_mana_tap_trigger_sources(&state, PlayerId(0));
        assert_eq!(sources, vec![dork], "only P0's controlled source is listed");
    }

    /// CR 205.4b + CR 205.4g: `source_is_snow` reads the LAYERED (post-CR-613)
    /// supertype set, not the printed base set. A permanent whose Snow supertype
    /// was continuously granted (base lacks it, layered set contains it) is a
    /// snow source. This is the discriminating fixture for "reads layered, not
    /// base": a `base_card_types`-reading implementation would return `false`.
    #[test]
    fn source_is_snow_reads_layered_not_base_supertypes() {
        let mut state = GameState::new_two_player(42);
        let id = create_object(
            &mut state,
            CardId(910),
            PlayerId(0),
            "Continuously-Snowed Land".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Land);
        // Printed (base) supertypes deliberately LACK Snow ...
        obj.base_card_types = obj.card_types.clone();
        // ... while the layered result (post-CR-613 continuous grant) HAS Snow.
        obj.card_types.supertypes.push(Supertype::Snow);

        // Non-vacuity guard: the base set must genuinely lack Snow, so a
        // base-reading implementation would fail this test.
        assert!(
            !obj.base_card_types.supertypes.contains(&Supertype::Snow),
            "fixture invalid: base supertypes must NOT contain Snow for this to \
             discriminate layered vs. base reads",
        );
        assert!(
            source_is_snow(&state, id),
            "a permanent continuously granted the Snow supertype is a snow source \
             (CR 205.4g); source_is_snow must read the layered supertype set",
        );
    }

    /// A missing object / `ObjectId(0)` sentinel is not a snow source.
    #[test]
    fn source_is_snow_false_for_missing_object() {
        let state = GameState::new_two_player(42);
        assert!(
            !source_is_snow(&state, ObjectId(0)),
            "the ObjectId(0) sentinel (and any absent object) is not a snow source",
        );
    }

    /// CR 107.5 + CR 602.1a: the engine's mana undo reverses only the source's
    /// tap and the mana it produced, so an activation is undoable only when every
    /// flattened leaf of its bound cost is `{T}` (or it paid nothing). Every other
    /// leaf, `OneOf` included, is deny-by-default; an unknown binding fails closed.
    #[test]
    fn undo_refunds_only_activation_costs_whose_every_leaf_is_tap() {
        use crate::parser::oracle_cost::parse_oracle_cost;

        let bound = |cost: AbilityCost| BoundActivationCost::Cost(Box::new(cost));
        let composite = |costs: Vec<AbilityCost>| AbilityCost::Composite { costs };
        // Reach guard for the parsed rows: each parses to a `Composite` holding
        // `{T}` beside the expected non-`{T}` leaf, so a refusal is the cost axis,
        // not a parse failure.
        let parsed_with = |text: &str, leaf: fn(&AbilityCost) -> bool| {
            let cost = parse_oracle_cost(text);
            let AbilityCost::Composite { costs } = &cost else {
                panic!("{text:?} should parse to a Composite, got {cost:?}");
            };
            assert!(
                costs.iter().any(|c| matches!(c, AbilityCost::Tap)) && costs.iter().any(leaf),
                "{text:?} should hold {{T}} and the expected leaf, got {cost:?}"
            );
            bound(cost)
        };

        // CR 107.5: `{T}` alone is reversed by untapping the source (positive guard).
        assert!(undo_can_refund_activation_cost(&bound(AbilityCost::Tap)));
        assert!(undo_can_refund_activation_cost(
            &BoundActivationCost::basic_land_intrinsic()
        ));
        // An engine-built costless activation paid nothing.
        assert!(undo_can_refund_activation_cost(
            &BoundActivationCost::Costless
        ));
        // Nested `Composite[Composite[Tap]]` flattens the way the payment path
        // does: every leaf is `{T}`. No printed card parses this way; the nearest
        // is Llanowar Elves "{T}: Add {G}.", parsed as a bare `Tap`. The row pins
        // `count_leaf_components`'s flattening.
        assert!(undo_can_refund_activation_cost(&bound(composite(vec![
            composite(vec![AbilityCost::Tap])
        ]))));

        // No binding known: fail closed.
        assert!(!undo_can_refund_activation_cost(
            &BoundActivationCost::Unknown
        ));

        let refused = [
            // CR 118.3a: Cabal Coffers' {2} is mana paid from the pool.
            (
                "Coffers {2}, {T}",
                bound(composite(vec![
                    AbilityCost::Mana {
                        cost: ManaCost::generic(2),
                    },
                    AbilityCost::Tap,
                ])),
            ),
            (
                "Coffers parsed",
                parsed_with("{2}, {T}", |c| matches!(c, AbilityCost::Mana { .. })),
            ),
            // CR 118.3a: Sunken Ruins' hybrid {U/B} is a mana payment on either half.
            (
                "Ruins {U/B}, {T}",
                bound(composite(vec![
                    AbilityCost::Mana {
                        cost: ManaCost::Cost {
                            shards: vec![ManaCostShard::BlueBlack],
                            generic: 0,
                        },
                    },
                    AbilityCost::Tap,
                ])),
            ),
            (
                "Ruins parsed",
                parsed_with("{U/B}, {T}", |c| matches!(c, AbilityCost::Mana { .. })),
            ),
            // No printed mana ability's cost parses to `ManaDynamic`; the nearest is
            // Cabal Coffers "{2}, {T}: Add {B} for each Swamp you control.", whose
            // fixed {2} the rows above refuse. The row pins that a dynamic mana cost
            // is refused the same way.
            (
                "dynamic mana, {T}",
                bound(composite(vec![
                    AbilityCost::ManaDynamic {
                        quantity: QuantityExpr::Fixed { value: 1 },
                        printed: None,
                    },
                    AbilityCost::Tap,
                ])),
            ),
            // CR 701.21a: Lotus Petal "{T}, Sacrifice this artifact: Add one mana of
            // any color." Production refuses it first on the penalty axis
            // (`ManaSourcePenalty::Sacrifices`).
            (
                "{T}, Sacrifice",
                bound(composite(vec![
                    AbilityCost::Tap,
                    AbilityCost::Sacrifice(SacrificeCost::new(
                        TargetFilter::SelfRef,
                        crate::types::ability::SacrificeRequirement::count(1),
                    )),
                ])),
            ),
            // CR 107.14: paying {E} removes an energy counter (Aether Hub).
            (
                "{T}, Pay {E}",
                parsed_with("{T}, Pay {E}", |c| {
                    matches!(c, AbilityCost::PayEnergy { .. })
                }),
            ),
            // Tapping another creature is not {T} (Survivors' Encampment).
            (
                "{T}, Tap an untapped creature",
                parsed_with("{T}, Tap an untapped creature you control", |c| {
                    matches!(c, AbilityCost::TapCreatures { .. })
                }),
            ),
            // CR 122.1: counters removed (Vivid Creek).
            (
                "{T}, Remove a charge counter",
                parsed_with("{T}, Remove a charge counter from this land", |c| {
                    matches!(c, AbilityCost::RemoveCounter { .. })
                }),
            ),
            // CR 107.6: {Q} untaps; undo cannot reverse an untap. No printed mana
            // ability costs {Q} alone; the nearest is Pili-Pala "{2}, {Q}: Add one
            // mana of any color.", which the {2} refuses as well.
            ("{Q}", bound(AbilityCost::Untap)),
            // CR 602.1a: `OneOf` stays opaque even when a branch is `{T}`. No printed
            // mana ability has a `OneOf` branch that is all {T}; the nearest is
            // Thornvault Forager "{T}, Forage: Add two mana in any combination of
            // colors. (To forage, exile three cards from your graveyard or
            // sacrifice a Food.)", parsed `Composite[Tap, OneOf[..]]` and refused on
            // its own leaves.
            (
                "OneOf[Tap, Sacrifice]",
                bound(AbilityCost::OneOf {
                    costs: vec![
                        AbilityCost::Tap,
                        AbilityCost::Sacrifice(SacrificeCost::new(
                            TargetFilter::SelfRef,
                            crate::types::ability::SacrificeRequirement::count(1),
                        )),
                    ],
                }),
            ),
        ];
        for (label, cost) in refused {
            assert!(
                !undo_can_refund_activation_cost(&cost),
                "{label}: {cost:?} must not be undoable"
            );
        }
    }
}

#[cfg(test)]
mod paid_object_label_tests {
    use super::*;
    use crate::game::scenario::{GameRunner, GameScenario, P0, P1};
    use crate::game::scenario_db::GameScenarioDbExt;
    use crate::types::ability::ChosenAttribute;
    use crate::types::mana::ManaCost;

    /// `member` on P0's battlefield with `others` placed there before it.
    fn board(member: &str, others: &[&str]) -> (GameRunner, ObjectId) {
        let db = crate::test_support::shared_card_db();
        let mut scenario = GameScenario::new();
        for name in others {
            scenario.add_real_card(P0, name, Zone::Battlefield, db);
        }
        let id = scenario.add_real_card(P0, member, Zone::Battlefield, db);
        (scenario.build(), id)
    }

    /// The produced-mana label of each of `member`'s mana actions, with
    /// `others` placed on the battlefield before it.
    fn labels(member: &str, others: &[&str]) -> Vec<Vec<ManaType>> {
        let (runner, id) = board(member, others);
        option_labels(&runner, id)
    }

    fn option_labels(runner: &GameRunner, id: ObjectId) -> Vec<Vec<ManaType>> {
        let state = runner.state();
        let gates = mana_abilities::ManaActivationGates::compute(state);
        let auras = taps_for_mana_trigger_sources(state);
        current_mana_source_options(state, P0, id, &auras, &gates, &gates)
            .iter()
            .map(|option| {
                live_mana_output_for_option(state, P0, option)
                    .into_iter()
                    .map(|unit| unit.mana_type)
                    .collect()
            })
            .collect()
    }

    /// Reviewer probe B, selected output (#8443 m1, M1-02): Nyx Lotus beside
    /// devotion G3 / U1 offers a green row labelled GGG and a blue row labelled
    /// U. Each label reads devotion to its own row's color (CR 700.5 +
    /// CR 608.2d), not an unrelated blue stored on the Lotus, which is left
    /// unchanged.
    #[test]
    fn color_dependent_amount_labels_each_row_with_its_own_color() {
        for stored in [None, Some(ManaColor::Blue)] {
            let mut scenario = GameScenario::new();
            let lotus = scenario
                .add_artifact_from_oracle(
                    P0,
                    "Nyx Lotus",
                    "{T}: Choose a color. Add an amount of mana of that color equal to your devotion to that color.",
                )
                .id();
            scenario
                .add_creature(P0, "Leatherback Baloth", 4, 5)
                .with_mana_cost(ManaCost::Cost {
                    shards: vec![ManaCostShard::Green; 3],
                    generic: 0,
                });
            scenario
                .add_creature(P0, "Merfolk of the Pearl Trident", 1, 1)
                .with_mana_cost(ManaCost::Cost {
                    shards: vec![ManaCostShard::Blue],
                    generic: 0,
                });
            let mut runner = scenario.build();
            if let Some(color) = stored {
                runner
                    .state_mut()
                    .objects
                    .get_mut(&lotus)
                    .unwrap()
                    .chosen_attributes
                    .push(ChosenAttribute::Color(color));
            }
            assert!(matches!(
                &*runner.state().objects[&lotus].abilities[0].effect,
                Effect::Mana {
                    produced: ManaProduction::AnyOneColor { .. },
                    ..
                }
            ));
            assert_eq!(
                option_labels(&runner, lotus),
                vec![vec![ManaType::Green; 3], vec![ManaType::Blue]],
                "{stored:?}"
            );
            assert_eq!(runner.state().objects[&lotus].chosen_color(), stored);
        }
    }

    /// CR 608.2h: Priest of Yawgmoth ("{T}, Sacrifice an artifact: Add an
    /// amount of {B} equal to the sacrificed artifact's mana value.") labels its
    /// action with the largest yield its sacrifice could pay for: Ashnod's
    /// Altar's {B}{B}{B}, not the earlier Memnite's nothing.
    #[test]
    fn paid_object_yield_labels_the_largest_candidate() {
        assert_eq!(
            labels("Priest of Yawgmoth", &["Ashnod's Altar"]),
            vec![vec![ManaType::Black; 3]]
        );
        assert_eq!(
            labels("Priest of Yawgmoth", &["Memnite", "Ashnod's Altar"]),
            vec![vec![ManaType::Black; 3]]
        );
    }

    /// CR 608.2h: Priest of Yawgmoth's yield is the mana value of the artifact
    /// its cost sacrifices: 3 beside Ashnod's Altar (mana cost {3}), 0 beside
    /// only a Memnite (mana cost {0}).
    #[test]
    fn max_mana_yield_reads_the_sacrificed_artifacts_mana_value() {
        let yielded = |others: &[&str]| {
            let (runner, priest) = board("Priest of Yawgmoth", others);
            max_mana_yield(runner.state(), priest, P0)
        };
        assert_eq!(yielded(&["Ashnod's Altar"]), 3);
        assert_eq!(yielded(&["Memnite"]), 0);
    }

    /// The castability profiles of `member`, with `others` placed on the
    /// battlefield before it.
    fn profiles(member: &str, others: &[&str]) -> Vec<ActivatableManaProfileKind> {
        let (runner, id) = board(member, others);
        activatable_mana_profiles_for_object(runner.state(), id, P0, None, None)
            .into_iter()
            .map(|profile| profile.kind)
            .collect()
    }

    /// Phyrexian Altar ("Sacrifice a creature: Add one mana of any color.")
    /// yields the same mana whichever creature it sacrifices, so twenty
    /// victims are one profile for the shard backtracker.
    #[test]
    fn paid_object_independent_yield_is_one_profile() {
        assert_eq!(profiles("Phyrexian Altar", &["Grizzly Bears"; 20]).len(), 1);
    }

    /// CR 608.2h: Food Chain's yield reads the exiled creature's mana value, so
    /// Grizzly Bears (a yield of 3) and Hill Giant (a yield of 5) stay distinct profiles.
    #[test]
    fn paid_object_dependent_yields_stay_distinct_profiles() {
        let kinds = profiles("Food Chain", &["Grizzly Bears", "Hill Giant"]);
        assert_eq!(kinds.len(), 2, "{kinds:?}");
        let counts: Vec<u32> = kinds
            .iter()
            .map(|kind| match kind {
                ActivatableManaProfileKind::AnyOneColor { options } => options[0].1,
                other => panic!("unexpected profile {other:?}"),
            })
            .collect();
        assert_eq!(counts, vec![3, 5]);
    }

    /// CR 608.2h: Food Chain ("Exile a creature you control: Add X mana of any
    /// one color, where X is 1 plus the exiled creature's mana value.") labels
    /// each color with 1 plus Grizzly Bears' mana value.
    #[test]
    fn exiled_creature_yield_labels_each_color() {
        let labels = labels("Food Chain", &["Grizzly Bears"]);
        assert_eq!(labels.len(), 5, "{labels:?}");
        assert!(labels.iter().all(|label| label.len() == 3), "{labels:?}");
    }

    const BENTHIC_ORACLE: &str =
        "{T}, Untap a tapped land an opponent controls: Add one mana of any type that land could produce.";
    const SPRINGLEAF_DRUM_ORACLE: &str =
        "{T}, Tap an untapped creature you control: Add one mana of any color.";

    fn benthic_board(opponent_tapped: bool) -> (GameRunner, ObjectId) {
        let mut scenario = GameScenario::new();
        scenario.at_phase(crate::types::phase::Phase::PreCombatMain);
        let benthic = scenario
            .add_creature_from_oracle(P0, "Benthic Explorers", 2, 4, BENTHIC_ORACLE)
            .id();
        let opp_land = scenario.add_basic_land(P1, ManaColor::Green);
        let mut runner = scenario.build();
        if opponent_tapped {
            runner
                .state_mut()
                .objects
                .get_mut(&opp_land)
                .unwrap()
                .tapped = true;
        }
        (runner, benthic)
    }

    /// CR 701.26b: an untap-direction TapCreatures mana cost does not consume a
    /// tapped resource for holding; a Tap-direction cost (Springleaf Drum)
    /// still reports `OtherObjectUse::Taps`.
    #[test]
    fn player_mana_ability_reach_ignores_untap_direction() {
        let (runner, _benthic) = benthic_board(true);
        let reach = player_mana_ability_reach(runner.state(), P0);
        assert_eq!(
            reach.other_objects,
            OtherObjectUse::None,
            "Benthic's Untap cost is not tap-resource consumption"
        );

        let mut scenario = GameScenario::new();
        scenario.at_phase(crate::types::phase::Phase::PreCombatMain);
        scenario.add_artifact_from_oracle(P0, "Springleaf Drum", SPRINGLEAF_DRUM_ORACLE);
        let runner = scenario.build();
        let reach = player_mana_ability_reach(runner.state(), P0);
        assert_eq!(
            reach.other_objects,
            OtherObjectUse::Taps,
            "paired positive: Springleaf Drum's Tap-direction cost taps another object"
        );
    }

    /// CR 608.2h + CR 106.7: `sizing_resolutions` captures produceable mana
    /// types for untap-cost candidates, so capacity and gross-mana planning see
    /// Benthic's one mana only when an eligible opponent tapped land exists.
    #[test]
    fn sizing_resolutions_capture_produceable_types_for_untap_candidates() {
        let (runner, benthic) = benthic_board(true);
        let ability = runner.state().objects[&benthic].abilities[0].clone();
        let resolutions = sizing_resolutions(runner.state(), &ability, benthic, P0);
        assert_eq!(resolutions.len(), 1);
        let snapshot = resolutions[0]
            .cost_paid_object
            .as_ref()
            .expect("untap candidate binds a cost-paid snapshot");
        assert_eq!(
            snapshot.lki.produceable_mana_types,
            vec![ManaType::Green],
            "CR 106.7: sizing snapshot carries the selected land's types"
        );
        assert_eq!(
            largest_sizing_resolution(runner.state(), &ability, benthic, P0, None)
                .map(|(_, gross)| gross),
            Some(1)
        );
        assert_eq!(feasible_mana_capacity(runner.state(), benthic, P0, None), 1);

        let (runner, benthic) = benthic_board(false);
        let ability = runner.state().objects[&benthic].abilities[0].clone();
        assert!(
            sizing_resolutions(runner.state(), &ability, benthic, P0).is_empty(),
            "no eligible opponent tapped land => no bound candidate resolution"
        );
        assert!(largest_sizing_resolution(runner.state(), &ability, benthic, P0, None).is_none());
        assert_eq!(feasible_mana_capacity(runner.state(), benthic, P0, None), 0);
    }

    /// CR 106.7 + CR 106.5 + CR 608.2k: `could_produce` discovers Benthic's
    /// could-produce union through the shared cost-candidate authority, and
    /// capacity/cover estimators credit one green mana only with an eligible
    /// opponent tapped land.
    #[test]
    fn untap_referent_could_produce_and_capacity() {
        let (runner, benthic) = benthic_board(true);
        let state = runner.state();
        assert_eq!(
            crate::game::could_produce::could_produce(state, benthic),
            vec![ManaType::Green]
        );
        assert_eq!(feasible_mana_capacity(state, benthic, P0, None), 1);
        assert_eq!(
            can_cover_shards_with_activatable_mana(state, P0, None, None, &[ManaCostShard::Green]),
            (true, 1)
        );

        let (runner, benthic) = benthic_board(false);
        let state = runner.state();
        assert!(crate::game::could_produce::could_produce(state, benthic).is_empty());
        assert_eq!(feasible_mana_capacity(state, benthic, P0, None), 0);
        assert_eq!(
            can_cover_shards_with_activatable_mana(state, P0, None, None, &[ManaCostShard::Green]),
            (false, 0)
        );
    }
}
