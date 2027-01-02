use std::collections::HashMap;

use super::activation_patience::ActivationPatiencePolicy;
use super::aggro_pressure::AggroPressurePolicy;
use super::anthem_priority::AnthemPriorityPolicy;
use super::anti_self_harm::AntiSelfHarmPolicy;
use super::blight_value::BlightValuePolicy;
use super::board_development::BoardDevelopmentPolicy;
use super::board_wipe_telegraph::BoardWipeTelegraphPolicy;
use super::card_advantage::CardAdvantagePolicy;
use super::chalice_avoidance::ChaliceAvoidancePolicy;
use super::combat_withdrawal::CombatWithdrawalPolicy;
use super::commander_zone_return::CommanderZoneReturnPolicy;
pub use super::context::PolicySweep;
use super::context::{PolicyContext, PriorsEnv};
use super::copy_value::CopyValuePolicy;
use super::creature_type_choice::CreatureTypeChoicePolicy;
use super::crew_timing::CrewTimingPolicy;
use super::cycling_discipline::CyclingDisciplinePolicy;
use super::devotion::DevotionPolicy;
use super::effect_timing::EffectTimingPolicy;
use super::etb_value::EtbValuePolicy;
use super::evasion_removal_priority::EvasionRemovalPriorityPolicy;
use super::fetch_land_patience::FetchLandPatiencePolicy;
use super::free_outlet_activation::FreeOutletActivationPolicy;
use super::graveyard_authority::GraveyardAuthorityPolicy;
use super::graveyard_types::GraveyardTypesPolicy;
use super::hand_disruption::HandDisruptionPolicy;
use super::hold_mana_up::HoldManaUpForInteractionPolicy;
use super::interaction_reservation::InteractionReservationPolicy;
use super::landfall_timing::LandfallTimingPolicy;
use super::lethality_awareness::LethalityAwarenessPolicy;
use super::life_total_resource::LifeTotalResourcePolicy;
use super::loop_shortcut::LoopShortcutPolicy;
use super::momir_curve::MomirCurvePolicy;
use super::payment_selection::PaymentSelectionPolicy;
use super::payoff::{
    PayoffPolicy, ARTIFACT_SYNERGY, BLINK_PAYOFF, ENCHANTMENTS_PAYOFF, ENERGY_PAYOFF,
    EQUIPMENT_PAYOFF, LIFEGAIN_PAYOFF, MILL_PAYOFF, REANIMATOR_PAYOFF,
};
use super::plus_one_counters::PlusOneCountersPolicy;
use super::poison::PoisonClockPolicy;
use super::ramp_timing::RampTimingPolicy;
use super::reactive_self_protection::ReactiveSelfProtectionPolicy;
use super::recursion_awareness::RecursionAwarenessPolicy;
use super::redundancy_avoidance::RedundancyAvoidancePolicy;
use super::sacrifice_cost_mana_gate::SacrificeCostManaGatePolicy;
use super::sacrifice_land_protection::SacrificeLandProtectionPolicy;
use super::sacrifice_value::SacrificeValuePolicy;
use super::self_cost_value::SelfCostValuePolicy;
use super::separate_piles_timing::SeparatePilesTimingPolicy;
use super::spellslinger_casting::SpellslingerCastingPolicy;
use super::sweeper_timing::SweeperTimingPolicy;
use super::tokens_wide::TokensWidePolicy;
use super::tribal_lord_priority::TribalLordPriorityPolicy;
use super::tutor::TutorPolicy;
use super::x_cast_gate::XCastGatePolicy;
use super::x_value::XValuePolicy;
use crate::cast_facts::cast_facts_for_action;
use crate::decision_kind::classify as classify_decision;
use crate::features::DeckFeatures;
use crate::planner::PolicyPrior;
use engine::ai_support::CandidateAction;
use engine::types::game_state::GameState;
use engine::types::player::PlayerId;

/// Stable identity for a `TacticalPolicy` implementation. One variant per
/// implementation — no `Legacy` catch-all, no string IDs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PolicyId {
    AntiSelfHarm,
    MomirCurve,
    ArtifactSynergyTactical,
    BoardDevelopment,
    EtbValue,
    EnchantmentsPayoff,
    EquipmentPayoff,
    BlinkPayoff,
    CopyValue,
    Tutor,
    HandDisruption,
    InteractionReservation,
    EffectTiming,
    ManaEfficiency,
    StackAwareness,
    DownsideAwareness,
    TempoCurve,
    SynergyCasting,
    LethalityAwareness,
    SacrificeValue,
    BlightValue,
    EvasionRemovalPriority,
    RecursionAwareness,
    ReanimatorPayoff,
    BoardWipeTelegraph,
    LifeTotalResource,
    LifegainPayoff,
    CardAdvantage,
    LandfallTiming,
    RampTiming,
    RedundancyAvoidance,
    KeepablesByLandCount,
    LandfallKeepablesMulligan,
    RampKeepablesMulligan,
    TribalLordPriority,
    TribalDensityMulligan,
    HoldManaUpForInteraction,
    SweeperTiming,
    FreeOutletActivation,
    FetchLandPatience,
    ActivationPatience,
    AristocratsKeepablesMulligan,
    AggroPressure,
    AggroKeepablesMulligan,
    TokensWide,
    AnthemPriority,
    TokensWideMulligan,
    PlusOneCountersTactical,
    PlusOneCountersMulligan,
    SpellslingerCasting,
    SpellslingerKeepablesMulligan,
    ReactiveSelfProtection,
    /// CR 601.2f + CR 702.34a: a cast whose mandatory sacrifice cost — an
    /// additional cost, or a flashback alternative cost — could only be paid by
    /// spending mana sources the plan still needs.
    SacrificeCostManaGate,
    SacrificeLandProtection,
    SelfCostValue,
    /// CR 605.3a + CR 106.4: activating "{N}: Untap this" on an already-untapped
    /// mana rock (Basalt Monolith class) — a self-funded, net-zero loop.
    SelfUntapLoop,
    ComboLineProgress,
    BracketKeepablesMulligan,
    FixedDeckKeepMulligan,
    /// Universal mulligan card-count floor — see `policies::mulligan::card_floor`.
    MulliganCardFloor,
    PlaneswalkerLoyalty,
    EquipmentPriority,
    SpellskitePriority,
    LandSequencing,
    ConditionGatedActivation,
    ControlChangeAwareness,
    CyclingDiscipline,
    XValue,
    LandAnimation,
    MillTargeting,
    MillPayoff,
    EnergyPayoff,
    ChaliceAvoidance,
    PaymentSelection,
    SeparatePilesTiming,
    XCastGate,
    LoopShortcut,
    /// CR 700.5: mono-color devotion pip density.
    Devotion,
    /// CR 104.3d: the alternate poison win clock.
    PoisonClock,
    /// CR 207.2c + CR 205.2a: delirium / descend graveyard type-diversity.
    GraveyardTypes,
    CrewTiming,
    CombatWithdrawal,
    CommanderZoneReturn,
    /// CR 608.2c: "return a land you control" self-bounce target choice.
    SelfBounceTarget,
    /// CR 601.2f: deploy a "spells you cast cost less" engine before the spells
    /// it discounts.
    CostReduction,
    /// CR 121.1: reward drawing into an on-battlefield "whenever you draw" engine.
    DrawPayoff,
    /// CR 701.9: reward discarding into an on-battlefield "whenever you discard"
    /// engine — disjoint from `HandDisruption`, which scores OPPONENT discard.
    DiscardPayoff,
    /// CR 702.122a: cast a Vehicle when the board can actually crew it.
    VehicleDeployment,
    /// CR 205.3m: pick a creature type the AI actually has members of, instead
    /// of the alphabetically first option the engine offers.
    CreatureTypeChoice,
    /// CR 601.2a + CR 601.2b: announce the graveyard permission whose
    /// commitments (slot, extra cost, counter) give up least.
    GraveyardAuthority,
    /// CR 700.3a: every eligible object goes in exactly one pile; split them
    /// into two piles of equal value, since the adversary chooses which pile
    /// the AI ends up with.
    PilePartition,
    /// CR 106.4: a ritual's mana empties at end of step/phase — don't cast one
    /// when nothing in reach can spend it in this window.
    RitualSink,
    RevealUntilNameChoice,
}

/// Coarse routing kind for a candidate decision. Each policy declares which
/// kinds it fires for; the registry pre-builds a `HashMap<DecisionKind,
/// Vec<usize>>` and only invokes the relevant policies per candidate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DecisionKind {
    Mulligan,
    PlayLand,
    CastSpell,
    ActivateAbility,
    ActivateManaAbility,
    SelectTarget,
    DeclareAttackers,
    DeclareBlockers,
    ManaPayment,
    ChooseX,
}

/// Structured reason emitted alongside every policy verdict — no freeform
/// strings. `kind` is a stable category identifier owned by each policy;
/// `facts` carries typed numeric context for observability.
#[derive(Debug, Clone)]
pub struct PolicyReason {
    pub kind: &'static str,
    pub facts: Vec<(&'static str, i64)>,
}

impl PolicyReason {
    pub fn new(kind: &'static str) -> Self {
        Self {
            kind,
            facts: Vec::new(),
        }
    }

    pub fn with_fact(mut self, key: &'static str, value: i64) -> Self {
        self.facts.push((key, value));
        self
    }
}

/// A policy's verdict on a single candidate.
#[derive(Debug, Clone)]
pub enum PolicyVerdict {
    /// Hard veto — propagated to `tactical_gate::GateDecision::Reject`.
    Reject { reason: PolicyReason },
    /// Additive scalar contribution to the candidate's prior.
    Score { delta: f64, reason: PolicyReason },
}

/// Score unit contract: `delta = 1.0` is one card of expected value.
/// Policy helpers expose the declared band at each call site; Phase 3 lints
/// direct `Score` literals so new policies route through this contract.
pub const NUDGE_MAX: f64 = 0.3;
pub const PREFERENCE_MAX: f64 = 1.5;
pub const STRONG_MAX: f64 = 5.0;
pub const CRITICAL_MAX: f64 = 15.0;

impl PolicyVerdict {
    pub fn score(delta: f64, reason: PolicyReason) -> Self {
        let magnitude = delta.abs();
        if magnitude == 0.0 {
            Self::neutral(reason)
        } else if magnitude <= NUDGE_MAX {
            Self::nudge(delta, reason)
        } else if magnitude <= PREFERENCE_MAX {
            Self::preference(delta, reason)
        } else if magnitude <= STRONG_MAX {
            Self::strong(delta, reason)
        } else {
            Self::critical(delta.signum() * magnitude.min(CRITICAL_MAX), reason)
        }
    }

    pub fn neutral(reason: PolicyReason) -> Self {
        Self::Score { delta: 0.0, reason }
    }

    pub fn reject(reason: PolicyReason) -> Self {
        Self::Reject { reason }
    }

    pub fn nudge(delta: f64, reason: PolicyReason) -> Self {
        Self::score_in_band(delta, 0.0, NUDGE_MAX, reason)
    }

    pub fn preference(delta: f64, reason: PolicyReason) -> Self {
        Self::score_in_band(delta, NUDGE_MAX, PREFERENCE_MAX, reason)
    }

    pub fn strong(delta: f64, reason: PolicyReason) -> Self {
        Self::score_in_band(delta, PREFERENCE_MAX, STRONG_MAX, reason)
    }

    pub fn critical(delta: f64, reason: PolicyReason) -> Self {
        Self::score_in_band(delta, STRONG_MAX, CRITICAL_MAX, reason)
    }

    fn score_in_band(
        delta: f64,
        min_exclusive: f64,
        max_inclusive: f64,
        reason: PolicyReason,
    ) -> Self {
        let magnitude = delta.abs();
        debug_assert!(
            magnitude > min_exclusive && magnitude <= max_inclusive,
            "policy delta {delta} outside declared band ({min_exclusive}, {max_inclusive}]"
        );
        let clamped = if magnitude == 0.0 {
            0.0
        } else {
            delta.signum() * magnitude.clamp(min_exclusive.min(f64::EPSILON), max_inclusive)
        };
        Self::Score {
            delta: clamped,
            reason,
        }
    }
}

/// Map a policy's wide analog signal into the critical band while **preserving
/// order**, for policies whose natural range exceeds `CRITICAL_MAX` (e.g.
/// `copy_value`, whose `+100` preferred-X anchor and copy-target penalty sums
/// reach ~±125). Unlike routing a raw ±125 value straight through
/// `PolicyVerdict::score` — which *saturates*, collapsing every magnitude past
/// `STRONG_MAX` to a single `CRITICAL_MAX` and flattening the top of the
/// distribution — this rescales:
///   * magnitudes within `STRONG_MAX` pass through unchanged (below-band
///     ordering stays exact), and
///   * magnitudes in `(STRONG_MAX, raw_ceiling]` map linearly into
///     `(STRONG_MAX, CRITICAL_MAX]`, so two distinct large signals stay
///     distinguishable in the softmax prior instead of colliding at the ceiling.
///
/// `raw_ceiling` is the policy's own max expected magnitude; magnitudes beyond
/// it saturate at `CRITICAL_MAX` (only the extreme tail, where ordering no
/// longer matters). The result is always in `[-CRITICAL_MAX, CRITICAL_MAX]`, so
/// it still routes through `PolicyVerdict::score` as identity to keep the single
/// clamp authority. This is the `anti_self_harm` self-ceiling idea generalized
/// to a policy whose range is too wide for a bare clamp to preserve.
pub fn rescale_into_critical_band(raw: f64, raw_ceiling: f64) -> f64 {
    let magnitude = raw.abs();
    if magnitude <= STRONG_MAX {
        return raw;
    }
    let ceiling = raw_ceiling.max(STRONG_MAX + f64::EPSILON);
    let over = ((magnitude - STRONG_MAX) / (ceiling - STRONG_MAX)).clamp(0.0, 1.0);
    raw.signum() * (STRONG_MAX + over * (CRITICAL_MAX - STRONG_MAX))
}

/// The clean `TacticalPolicy` trait — four required methods, zero defaults.
///
/// Scaling discipline (CR-equivalent invariant for the AI layer):
/// 1. `decision_kinds()` filters which candidates this policy ever sees.
/// 2. `activation()` returns the single multiplicative knob.
///    `None` = opt out; `Some(x)` multiplies the verdict's `delta` by `x`.
/// 3. `verdict()` returns the policy's judgment on the current candidate.
///
/// The registry multiplies `delta * activation` exactly once. There is no
/// `score()` and no `archetype_scale()` — policies that need archetype- or
/// turn-sensitive weight compute it inside `activation()` from the inputs.
pub trait TacticalPolicy: Send + Sync {
    fn id(&self) -> PolicyId;

    fn decision_kinds(&self) -> &'static [DecisionKind];

    fn activation(
        &self,
        features: &DeckFeatures,
        state: &GameState,
        player: PlayerId,
    ) -> Option<f32>;

    fn verdict(&self, ctx: &PolicyContext<'_>) -> PolicyVerdict;

    /// Policies with board-local work can reuse it across candidate verdicts.
    fn verdict_in_sweep(
        &self,
        ctx: &PolicyContext<'_>,
        _sweep: &mut PolicySweep<'_>,
    ) -> PolicyVerdict {
        self.verdict(ctx)
    }
}

pub struct PolicyRegistry {
    policies: Vec<Box<dyn TacticalPolicy>>,
    /// Per-`DecisionKind` index list — pre-built so candidate scoring iterates
    /// only the relevant policies.
    by_kind: HashMap<DecisionKind, Vec<usize>>,
}

impl Default for PolicyRegistry {
    fn default() -> Self {
        let policies: Vec<Box<dyn TacticalPolicy>> = vec![
            Box::new(AntiSelfHarmPolicy),
            Box::new(PayoffPolicy::new(&ARTIFACT_SYNERGY)),
            Box::new(BoardDevelopmentPolicy),
            Box::new(EtbValuePolicy),
            Box::new(DevotionPolicy),
            Box::new(PoisonClockPolicy),
            Box::new(GraveyardTypesPolicy),
            Box::new(PayoffPolicy::new(&ENCHANTMENTS_PAYOFF)),
            Box::new(PayoffPolicy::new(&EQUIPMENT_PAYOFF)),
            Box::new(CopyValuePolicy),
            Box::new(TutorPolicy),
            Box::new(HandDisruptionPolicy),
            Box::new(InteractionReservationPolicy),
            Box::new(EffectTimingPolicy),
            Box::new(super::mana_efficiency::ManaEfficiencyPolicy),
            Box::new(super::stack_awareness::StackAwarenessPolicy),
            Box::new(super::downside_awareness::DownsideAwarenessPolicy),
            Box::new(super::tempo_curve::TempoCurvePolicy),
            Box::new(super::synergy_casting::SynergyCastingPolicy),
            Box::new(LethalityAwarenessPolicy),
            Box::new(SacrificeValuePolicy),
            Box::new(BlightValuePolicy),
            Box::new(EvasionRemovalPriorityPolicy),
            Box::new(RecursionAwarenessPolicy),
            Box::new(BoardWipeTelegraphPolicy),
            Box::new(LifeTotalResourcePolicy),
            Box::new(PayoffPolicy::new(&LIFEGAIN_PAYOFF)),
            Box::new(CardAdvantagePolicy),
            Box::new(LandfallTimingPolicy),
            Box::new(RampTimingPolicy),
            Box::new(RedundancyAvoidancePolicy),
            Box::new(TribalLordPriorityPolicy),
            Box::new(HoldManaUpForInteractionPolicy),
            Box::new(SweeperTimingPolicy),
            Box::new(FreeOutletActivationPolicy),
            Box::new(MomirCurvePolicy),
            Box::new(FetchLandPatiencePolicy),
            Box::new(ActivationPatiencePolicy),
            Box::new(AggroPressurePolicy),
            Box::new(TokensWidePolicy),
            Box::new(AnthemPriorityPolicy),
            Box::new(PlusOneCountersPolicy),
            Box::new(SpellslingerCastingPolicy),
            Box::new(CommanderZoneReturnPolicy),
            Box::new(ReactiveSelfProtectionPolicy),
            Box::new(SacrificeCostManaGatePolicy),
            Box::new(SacrificeLandProtectionPolicy),
            Box::new(SelfCostValuePolicy),
            Box::new(super::self_untap_loop::SelfUntapLoopPolicy),
            Box::new(super::combo_line::ComboLinePolicy::new()),
            Box::new(super::planeswalker_loyalty::PlaneswalkerLoyaltyPolicy),
            Box::new(super::equipment_priority::EquipmentPriorityPolicy),
            Box::new(super::spellskite_priority::SpellskitePriorityPolicy),
            Box::new(super::land_sequencing::LandSequencingPolicy),
            Box::new(super::condition_gated_activation::ConditionGatedActivationPolicy),
            Box::new(CyclingDisciplinePolicy),
            Box::new(XValuePolicy),
            Box::new(XCastGatePolicy),
            Box::new(super::control_change_awareness::ControlChangeAwarenessPolicy),
            Box::new(super::land_animation::LandAnimationPolicy),
            Box::new(super::mill_targeting::MillTargetingPolicy),
            Box::new(PayoffPolicy::new(&MILL_PAYOFF)),
            Box::new(PayoffPolicy::new(&ENERGY_PAYOFF)),
            Box::new(ChaliceAvoidancePolicy),
            Box::new(PaymentSelectionPolicy),
            Box::new(CrewTimingPolicy),
            Box::new(CombatWithdrawalPolicy),
            Box::new(SeparatePilesTimingPolicy),
            Box::new(PayoffPolicy::new(&REANIMATOR_PAYOFF)),
            Box::new(PayoffPolicy::new(&BLINK_PAYOFF)),
            Box::new(LoopShortcutPolicy),
            Box::new(super::self_bounce_target::SelfBounceTargetPolicy),
            Box::new(super::cost_reduction::CostReductionPolicy),
            Box::new(super::draw_payoff::DrawPayoffPolicy),
            Box::new(super::discard_payoff::DiscardPayoffPolicy),
            Box::new(super::vehicle_deployment::VehicleDeploymentPolicy),
            Box::new(CreatureTypeChoicePolicy),
            Box::new(GraveyardAuthorityPolicy),
            Box::new(super::pile_partition::PilePartitionPolicy),
            Box::new(super::ritual_sink::RitualSinkPolicy),
            Box::new(super::reveal_until_name_choice::RevealUntilNameChoicePolicy),
        ];
        Self::from_policies(policies)
    }
}

/// A registry total split around one held-out policy ([`PolicyRegistry::fold_scores`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct PolicyScore {
    /// Every other policy's summed delta, or `NEG_INFINITY` when any policy rejects.
    pub rest: f64,
    /// The held-out policy's delta.
    pub held: f64,
}

impl PolicyRegistry {
    fn from_policies(policies: Vec<Box<dyn TacticalPolicy>>) -> Self {
        let mut by_kind: HashMap<DecisionKind, Vec<usize>> = HashMap::new();
        for (idx, policy) in policies.iter().enumerate() {
            for kind in policy.decision_kinds() {
                by_kind.entry(*kind).or_default().push(idx);
            }
        }
        Self { policies, by_kind }
    }

    #[cfg(test)]
    #[allow(dead_code)]
    pub(crate) fn for_tests(policies: Vec<Box<dyn TacticalPolicy>>) -> Self {
        Self::from_policies(policies)
    }

    /// The default registry's policies whose id is in `ids`, in default order: a test registry
    /// holding real policies that modules private to `policies` define.
    #[cfg(test)]
    pub(crate) fn default_subset_for_tests(ids: &[PolicyId]) -> Self {
        Self::from_policies(
            Self::default()
                .policies
                .into_iter()
                .filter(|policy| ids.contains(&policy.id()))
                .collect(),
        )
    }

    /// Every default policy plus `extra`: a production registry with one
    /// test-only policy added.
    #[cfg(test)]
    pub(crate) fn default_with_for_tests(extra: Box<dyn TacticalPolicy>) -> Self {
        let mut policies = Self::default().policies;
        policies.push(extra);
        Self::from_policies(policies)
    }

    /// Return a process-wide shared `PolicyRegistry`, constructed once on first
    /// access. Policies are stateless (`TacticalPolicy: Send + Sync`, no
    /// interior mutability by construction), so a single instance safely
    /// serves every thread and every decision without cross-game bleed.
    ///
    /// Prefer this over `PolicyRegistry::default()` in hot paths: `default()`
    /// allocates ~20 `Box<dyn TacticalPolicy>` per call, which the scorer and
    /// decision tracer previously ran on every candidate evaluation.
    pub fn shared() -> &'static Self {
        static REGISTRY: std::sync::OnceLock<PolicyRegistry> = std::sync::OnceLock::new();
        REGISTRY.get_or_init(PolicyRegistry::default)
    }

    /// Run every policy whose `decision_kinds()` matches the classified kind
    /// for `ctx.candidate`, returning each policy's structured verdict.
    /// Used by `priors()` and (when tracing is enabled) for trace aggregation.
    pub fn verdicts(&self, ctx: &PolicyContext<'_>) -> Vec<(PolicyId, PolicyVerdict)> {
        self.verdicts_in_sweep(ctx, &mut PolicySweep::new(ctx.state, ctx.decision))
    }

    pub(crate) fn verdicts_in_sweep(
        &self,
        ctx: &PolicyContext<'_>,
        sweep: &mut PolicySweep<'_>,
    ) -> Vec<(PolicyId, PolicyVerdict)> {
        let kind = classify_decision(&ctx.decision.waiting_for, &ctx.candidate.action);
        let Some(indices) = self.by_kind.get(&kind) else {
            return Vec::new();
        };
        // Borrow the cached DeckFeatures instead of cloning. Cloning a
        // DeckFeatures (9 Feature sub-structs, most carrying Vec<CardId>)
        // per candidate is a ~hundred-microsecond hit × hundreds of
        // `verdicts()` calls per decision — a measurable fraction of the
        // pre-search tactical pass on large states. `AiSession::features`
        // stays `cached-per-decision` so the borrow is safe for the scope.
        let default_features;
        let session_features: &crate::features::DeckFeatures =
            match ctx.context.session.features.get(&ctx.ai_player) {
                Some(f) => f,
                None => {
                    default_features = crate::features::DeckFeatures::default();
                    &default_features
                }
            };
        let mut out = Vec::with_capacity(indices.len());
        for &idx in indices {
            let policy = &self.policies[idx];
            let policy_id = policy.id();
            let Some(activation) = policy.activation(session_features, ctx.state, ctx.ai_player)
            else {
                continue;
            };
            let verdict = policy.verdict_in_sweep(ctx, sweep);
            let scaled = match verdict {
                PolicyVerdict::Reject { reason } => PolicyVerdict::Reject { reason },
                PolicyVerdict::Score { delta, reason } => {
                    // Scaling invariant (issue #5473). A policy's RAW verdict is
                    // bounded to the critical band (|delta| <= CRITICAL_MAX) by
                    // the band helpers (`score`/`nudge`/`preference`/`strong`/
                    // `critical`). The `activation` knob then amplifies it, and
                    // activation LEGITIMATELY exceeds 1.0 — `arch_times_turn`
                    // reaches ~2.6 (archetype_scale 2.0 x late_game_mult 1.3) —
                    // so the *product* is not obligated to stay within the band
                    // on its own. The debug_assert therefore guards the invariant
                    // the policy actually controls: the PRE-scale delta. That
                    // turns it into a true "routed through the band helpers?"
                    // tripwire — a policy that hand-builds an out-of-band `Score`
                    // literal (the old LandAnimation / ControlChangeAwareness /
                    // CopyValue -100/+100 sentinels) trips it, while a legitimate
                    // critical delta amplified past 15 by activation does not.
                    debug_assert!(
                        delta.abs() <= CRITICAL_MAX,
                        "policy {:?} raw delta {} exceeds critical band ceiling {} — route through PolicyVerdict band helpers",
                        policy_id,
                        delta,
                        CRITICAL_MAX
                    );
                    if delta.abs() > CRITICAL_MAX {
                        tracing::warn!(
                            target: "phase_ai::decision_trace",
                            ?policy_id,
                            delta,
                            "policy raw delta exceeds critical band ceiling — route through band helpers"
                        );
                    }
                    // Single authority for the POST-scale magnitude: re-band the
                    // amplified product through `PolicyVerdict::score`, which
                    // dispatches and clamps to CRITICAL_MAX using the exact helper
                    // every policy already uses (no second clamp constant to
                    // drift). This is identity for in-band contributions and
                    // stops any out-of-band value from leaking into the softmax
                    // priors in release builds, where the debug_assert is absent.
                    PolicyVerdict::score(delta * activation as f64, reason)
                }
            };
            out.push((policy_id, scaled));
        }
        out
    }

    /// Aggregate scaled verdicts into a single scalar — sum of all
    /// `Score { delta }` contributions. `Reject` verdicts surface as
    /// `f64::NEG_INFINITY` so the candidate is excluded by downstream
    /// softmax/argmax.
    pub fn score(&self, ctx: &PolicyContext<'_>) -> f64 {
        self.fold_scores(ctx, None, &mut PolicySweep::new(ctx.state, ctx.decision))
            .rest
    }

    /// [`Self::score`] split in two: `held` is the `Score` delta policy `held` contributed
    /// (0.0 when it is absent or abstains), `rest` the sum of every other policy's, in the same
    /// order. A `Reject` from any policy, the held one included, gives
    /// `{ rest: NEG_INFINITY, held: 0.0 }`, so `rest + held` is always `score()`.
    #[cfg(test)]
    pub(crate) fn score_holding_out(&self, ctx: &PolicyContext<'_>, held: PolicyId) -> PolicyScore {
        self.fold_scores(
            ctx,
            Some(held),
            &mut PolicySweep::new(ctx.state, ctx.decision),
        )
    }

    pub(crate) fn fold_scores(
        &self,
        ctx: &PolicyContext<'_>,
        held: Option<PolicyId>,
        sweep: &mut PolicySweep<'_>,
    ) -> PolicyScore {
        let verdicts = self.verdicts_in_sweep(ctx, sweep);
        let mut score = PolicyScore {
            rest: 0.0,
            held: 0.0,
        };
        for (id, verdict) in verdicts {
            match verdict {
                PolicyVerdict::Reject { .. } => {
                    return PolicyScore {
                        rest: f64::NEG_INFINITY,
                        held: 0.0,
                    }
                }
                PolicyVerdict::Score { delta, .. } if Some(id) == held => score.held += delta,
                PolicyVerdict::Score { delta, .. } => score.rest += delta,
            }
        }
        score
    }

    /// Returns `true` if any registered policy has the given `PolicyId`.
    /// Intended for integration tests and diagnostics — not for hot paths.
    pub fn has_policy(&self, id: PolicyId) -> bool {
        self.policies.iter().any(|p| p.id() == id)
    }

    pub fn priors(&self, env: &PriorsEnv<'_>, candidates: &[CandidateAction]) -> Vec<PolicyPrior> {
        if candidates.is_empty() {
            return Vec::new();
        }

        let mut sweep = PolicySweep::new(env.state, env.decision);
        let raw_scores: Vec<f64> = candidates
            .iter()
            .map(|candidate| {
                let cast_facts = cast_facts_for_action(env.state, &candidate.action, env.ai_player);
                self.fold_scores(
                    &PolicyContext {
                        state: env.state,
                        decision: env.decision,
                        candidate,
                        ai_player: env.ai_player,
                        config: env.config,
                        context: env.context,
                        cast_facts,
                        search_depth: env.search_depth,
                    },
                    None,
                    &mut sweep,
                )
                .rest
            })
            .collect();
        let min_score = raw_scores
            .iter()
            .copied()
            .filter(|score| score.is_finite())
            .fold(f64::INFINITY, f64::min);
        if !min_score.is_finite() {
            tracing::warn!(
                target: "phase_ai::decision_trace",
                candidate_count = candidates.len(),
                "all policy candidates were rejected; using uniform forced-action priors"
            );
            let prior = 1.0 / candidates.len() as f64;
            return candidates
                .iter()
                .cloned()
                .map(|candidate| PolicyPrior {
                    candidate,
                    prior,
                    payment_successor: None,
                })
                .collect();
        }
        let shifted: Vec<f64> = raw_scores
            .iter()
            .map(|score| {
                if score.is_finite() {
                    ((score - min_score) + 0.01).max(0.01)
                } else {
                    0.0
                }
            })
            .collect();
        let total = shifted.iter().sum::<f64>();
        if total <= 0.0 {
            tracing::warn!(
                target: "phase_ai::decision_trace",
                candidate_count = candidates.len(),
                "policy priors summed to zero; using uniform forced-action priors"
            );
            let prior = 1.0 / candidates.len() as f64;
            return candidates
                .iter()
                .cloned()
                .map(|candidate| PolicyPrior {
                    candidate,
                    prior,
                    payment_successor: None,
                })
                .collect();
        }

        candidates
            .iter()
            .cloned()
            .zip(shifted)
            .map(|(candidate, prior)| PolicyPrior {
                candidate,
                prior: prior / total,
                payment_successor: None,
            })
            .collect()
    }
}

#[cfg(test)]
mod shared_invariant_tests {
    use super::*;
    use crate::config::AiConfig;
    use crate::policies::context::SearchDepth;
    use engine::ai_support::{ActionMetadata, AiDecisionContext, CandidateAction, TacticalClass};
    use engine::types::actions::GameAction;
    use engine::types::game_state::{GameState, WaitingFor};
    use engine::types::identifiers::{CardId, ObjectId};

    #[test]
    fn default_registry_contains_combo_line_progress() {
        let reg = PolicyRegistry::default();
        let has = reg
            .policies
            .iter()
            .any(|p| p.id() == PolicyId::ComboLineProgress);
        assert!(
            has,
            "PolicyRegistry::default() must register ComboLinePolicy"
        );
    }

    /// `PolicyRegistry::shared()` returns a stable process-wide instance.
    /// Two calls must hand back the same pointer and the same policy count —
    /// if a future `TacticalPolicy` impl adds interior mutability, the shape
    /// may still match but cross-game bleed becomes possible. This test is
    /// the minimum check that the sharing contract is wired correctly.
    #[test]
    fn shared_returns_same_instance() {
        let a = PolicyRegistry::shared();
        let b = PolicyRegistry::shared();
        assert!(
            std::ptr::eq(a, b),
            "PolicyRegistry::shared() must return the same OnceLock-backed \
             instance across calls — interior mutability in any policy \
             would then bleed state across games"
        );
        assert_eq!(
            a.policies.len(),
            PolicyRegistry::default().policies.len(),
            "shared instance must contain the same policy set as a fresh default()"
        );
    }

    struct PriorTestPolicy;

    impl TacticalPolicy for PriorTestPolicy {
        fn id(&self) -> PolicyId {
            PolicyId::AntiSelfHarm
        }

        fn decision_kinds(&self) -> &'static [DecisionKind] {
            &[DecisionKind::ActivateAbility, DecisionKind::PlayLand]
        }

        fn activation(
            &self,
            _features: &DeckFeatures,
            _state: &GameState,
            _player: PlayerId,
        ) -> Option<f32> {
            Some(1.0)
        }

        fn verdict(&self, ctx: &PolicyContext<'_>) -> PolicyVerdict {
            match ctx.candidate.action {
                GameAction::PassPriority => PolicyVerdict::reject(PolicyReason::new("test_reject")),
                _ => PolicyVerdict::nudge(0.1, PolicyReason::new("test_score")),
            }
        }
    }

    fn prior_test_registry() -> PolicyRegistry {
        let policies: Vec<Box<dyn TacticalPolicy>> = vec![Box::new(PriorTestPolicy)];
        let mut by_kind: HashMap<DecisionKind, Vec<usize>> = HashMap::new();
        by_kind.insert(DecisionKind::ActivateAbility, vec![0]);
        by_kind.insert(DecisionKind::PlayLand, vec![0]);
        PolicyRegistry { policies, by_kind }
    }

    fn candidate(action: GameAction, tactical_class: TacticalClass) -> CandidateAction {
        CandidateAction {
            action,
            metadata: ActionMetadata::for_actor(Some(PlayerId(0)), tactical_class),
        }
    }

    fn priority_decision(candidates: Vec<CandidateAction>) -> AiDecisionContext {
        AiDecisionContext {
            waiting_for: WaitingFor::Priority {
                player: PlayerId(0),
            },
            candidates,
        }
    }

    #[test]
    fn rejected_candidate_gets_zero_prior_when_any_candidate_is_allowed() {
        let rejected = candidate(GameAction::PassPriority, TacticalClass::Pass);
        let allowed = candidate(
            GameAction::PlayLand {
                object_id: ObjectId(1),
                card_id: CardId(1),
            },
            TacticalClass::Land,
        );
        let candidates = vec![rejected.clone(), allowed.clone()];
        let decision = priority_decision(candidates.clone());
        let state = GameState::new_two_player(7);
        let config = AiConfig::default();
        let context = crate::context::AiContext::empty(&config.weights);

        let env = PriorsEnv {
            state: &state,
            decision: &decision,
            ai_player: PlayerId(0),
            config: &config,
            context: &context,
            search_depth: SearchDepth::Lookahead,
        };
        let priors = prior_test_registry().priors(&env, &candidates);

        assert_eq!(priors.len(), 2);
        assert_eq!(priors[0].prior, 0.0);
        assert!(priors[1].prior > 0.99);
    }

    #[test]
    fn all_rejected_candidates_fall_back_to_uniform_priors() {
        let candidates = vec![
            candidate(GameAction::PassPriority, TacticalClass::Pass),
            candidate(GameAction::PassPriority, TacticalClass::Pass),
        ];
        let decision = priority_decision(candidates.clone());
        let state = GameState::new_two_player(7);
        let config = AiConfig::default();
        let context = crate::context::AiContext::empty(&config.weights);

        let env = PriorsEnv {
            state: &state,
            decision: &decision,
            ai_player: PlayerId(0),
            config: &config,
            context: &context,
            search_depth: SearchDepth::Lookahead,
        };
        let priors = prior_test_registry().priors(&env, &candidates);

        assert_eq!(priors.len(), 2);
        assert!(priors
            .iter()
            .all(|prior| (prior.prior - 0.5).abs() < f64::EPSILON));
    }

    /// Emits a critical-band verdict (`-CRITICAL_MAX`) with an activation knob
    /// above 1.0 — mirroring `arch_times_turn`'s ~2.6 worst case (archetype_scale
    /// 2.0 x late_game_mult 1.3). The seam must clamp the scaled product back to
    /// the critical band rather than leak the amplified value.
    struct HighActivationCriticalPolicy;

    impl TacticalPolicy for HighActivationCriticalPolicy {
        fn id(&self) -> PolicyId {
            PolicyId::CopyValue
        }

        fn decision_kinds(&self) -> &'static [DecisionKind] {
            &[DecisionKind::ActivateAbility]
        }

        fn activation(
            &self,
            _features: &DeckFeatures,
            _state: &GameState,
            _player: PlayerId,
        ) -> Option<f32> {
            Some(2.6)
        }

        fn verdict(&self, _ctx: &PolicyContext<'_>) -> PolicyVerdict {
            PolicyVerdict::critical(-CRITICAL_MAX, PolicyReason::new("scaled_clamp"))
        }
    }

    fn scaled_clamp_registry() -> PolicyRegistry {
        let policies: Vec<Box<dyn TacticalPolicy>> = vec![Box::new(HighActivationCriticalPolicy)];
        let mut by_kind: HashMap<DecisionKind, Vec<usize>> = HashMap::new();
        by_kind.insert(DecisionKind::ActivateAbility, vec![0]);
        PolicyRegistry { policies, by_kind }
    }

    /// Regression for issue #5473: a band-compliant critical verdict scaled by an
    /// activation > 1.0 must clamp to `CRITICAL_MAX` at the seam — never leak the
    /// amplified `-CRITICAL_MAX * 2.6 = -39` into the softmax priors (nor trip the
    /// registry's critical-band `debug_assert`, which now guards the pre-scale
    /// delta rather than the amplified product).
    #[test]
    fn scaled_delta_is_clamped_to_critical_band_when_activation_exceeds_one() {
        let action = GameAction::ActivateAbility {
            source_id: ObjectId(1),
            ability_index: 0,
            payment_mode: engine::types::game_state::CastPaymentMode::Auto,
        };
        let cand = candidate(action, TacticalClass::Ability);
        let decision = priority_decision(vec![cand.clone()]);
        let state = GameState::new_two_player(7);
        let config = AiConfig::default();
        let context = crate::context::AiContext::empty(&config.weights);
        let ctx = PolicyContext {
            state: &state,
            decision: &decision,
            candidate: &cand,
            ai_player: PlayerId(0),
            config: &config,
            context: &context,
            cast_facts: None,
            search_depth: SearchDepth::Root,
        };

        let verdicts = scaled_clamp_registry().verdicts(&ctx);
        assert_eq!(verdicts.len(), 1, "the single activated policy must fire");
        let PolicyVerdict::Score { delta, .. } = &verdicts[0].1 else {
            panic!("expected a Score verdict, got {:?}", verdicts[0].1);
        };
        assert!(
            (delta + CRITICAL_MAX).abs() < 1e-9,
            "critical delta x activation 2.6 must clamp to -CRITICAL_MAX ({}), got {delta}",
            -CRITICAL_MAX
        );
    }

    /// A policy with a fixed verdict on activations: `Some(delta)` scores, `None` rejects.
    struct FixedVerdictPolicy {
        id: PolicyId,
        delta: Option<f64>,
    }

    impl TacticalPolicy for FixedVerdictPolicy {
        fn id(&self) -> PolicyId {
            self.id
        }

        fn decision_kinds(&self) -> &'static [DecisionKind] {
            &[DecisionKind::ActivateAbility]
        }

        fn activation(
            &self,
            _features: &DeckFeatures,
            _state: &GameState,
            _player: PlayerId,
        ) -> Option<f32> {
            Some(1.0)
        }

        fn verdict(&self, _ctx: &PolicyContext<'_>) -> PolicyVerdict {
            match self.delta {
                Some(delta) => PolicyVerdict::score(delta, PolicyReason::new("fixed_score")),
                None => PolicyVerdict::reject(PolicyReason::new("fixed_reject")),
            }
        }
    }

    fn fixed_registry(verdicts: &[(PolicyId, Option<f64>)]) -> PolicyRegistry {
        PolicyRegistry::for_tests(
            verdicts
                .iter()
                .map(|&(id, delta)| {
                    Box::new(FixedVerdictPolicy { id, delta }) as Box<dyn TacticalPolicy>
                })
                .collect(),
        )
    }

    /// `score_holding_out` splits `score()` around one policy: the held policy's delta in
    /// `held`, every other policy's in `rest`, summing back to `score()`. An absent id leaves
    /// `rest` bit-equal to `score()`, and a `Reject` from any policy, the held one included,
    /// is `{ NEG_INFINITY, 0.0 }`.
    #[test]
    fn score_holding_out_partitions_the_registry_total() {
        let action = GameAction::ActivateAbility {
            source_id: ObjectId(1),
            ability_index: 0,
            payment_mode: engine::types::game_state::CastPaymentMode::Auto,
        };
        let cand = candidate(action, TacticalClass::Ability);
        let decision = priority_decision(vec![cand.clone()]);
        let state = GameState::new_two_player(7);
        let config = AiConfig::default();
        let context = crate::context::AiContext::empty(&config.weights);
        let ctx = PolicyContext {
            state: &state,
            decision: &decision,
            candidate: &cand,
            ai_player: PlayerId(0),
            config: &config,
            context: &context,
            cast_facts: None,
            search_depth: SearchDepth::Root,
        };
        let held = PolicyId::ActivationPatience;

        let registry = fixed_registry(&[
            (PolicyId::AntiSelfHarm, Some(0.3)),
            (held, Some(-0.8)),
            (PolicyId::CopyValue, Some(0.2)),
        ]);
        let total = registry.score(&ctx);
        let split = registry.score_holding_out(&ctx, held);
        assert!(
            (split.rest + split.held - total).abs() < 1e-12,
            "rest + held must be score(): {split:?} vs {total}"
        );
        assert!((split.held + 0.8).abs() < 1e-12, "held: {split:?}");
        assert!((split.rest - 0.5).abs() < 1e-12, "rest: {split:?}");

        let absent = registry.score_holding_out(&ctx, PolicyId::EffectTiming);
        assert_eq!(
            absent,
            PolicyScore {
                rest: total,
                held: 0.0,
            },
            "an absent id holds nothing out"
        );

        let rejected = PolicyScore {
            rest: f64::NEG_INFINITY,
            held: 0.0,
        };
        let other_rejects = fixed_registry(&[(PolicyId::AntiSelfHarm, None), (held, Some(-0.8))]);
        assert_eq!(other_rejects.score(&ctx), f64::NEG_INFINITY);
        assert_eq!(other_rejects.score_holding_out(&ctx, held), rejected);
        let held_rejects = fixed_registry(&[(PolicyId::AntiSelfHarm, Some(0.3)), (held, None)]);
        assert_eq!(held_rejects.score(&ctx), f64::NEG_INFINITY);
        assert_eq!(held_rejects.score_holding_out(&ctx, held), rejected);
    }

    /// Regression for the #5478 review (copy_value saturation): rescaling a wide
    /// analog range must keep two distinct large signals distinguishable and
    /// order-preserving, where a bare `score()` saturation collapses them both to
    /// the ceiling.
    #[test]
    fn rescale_into_critical_band_preserves_order_where_saturation_collapses() {
        let ceiling = 130.0;

        // Below STRONG_MAX: exact identity, sign-preserving.
        assert_eq!(rescale_into_critical_band(3.0, ceiling), 3.0);
        assert_eq!(rescale_into_critical_band(-4.5, ceiling), -4.5);
        assert_eq!(rescale_into_critical_band(0.0, ceiling), 0.0);

        // The maintainer's case: -110 and -30 both saturate to -CRITICAL_MAX under
        // a bare clamp; rescaling keeps them distinct and correctly ordered.
        let a = rescale_into_critical_band(-110.0, ceiling);
        let b = rescale_into_critical_band(-30.0, ceiling);
        let c = rescale_into_critical_band(-8.0, ceiling);
        assert!(a < b && b < c, "ordering must survive: {a} < {b} < {c}");
        assert!(
            (a - b).abs() > 1.0,
            "distinct large signals must stay distinguishable, got {a} vs {b}"
        );

        // Everything stays within the critical band, and beyond the ceiling it
        // saturates (only the extreme tail, where ordering no longer matters).
        for raw in [-500.0, -130.0, -15.0, 15.0, 130.0, 500.0] {
            let out = rescale_into_critical_band(raw, ceiling);
            assert!(
                out.abs() <= CRITICAL_MAX + 1e-9,
                "{raw} -> {out} exceeds band"
            );
        }
        assert!((rescale_into_critical_band(-500.0, ceiling) + CRITICAL_MAX).abs() < 1e-9);
    }
}
