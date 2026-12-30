use serde::{Deserialize, Serialize};

use engine::game::bracket_estimate::CommanderBracketTier;

use crate::deck_profile::ArchetypeMultipliers;
use crate::eval::{EvalWeightSet, KeywordBonuses};
use crate::strategy_profile::StrategyProfile;

/// Wall-clock budget for AI search across ALL difficulties and platforms.
///
/// When `Some(ms)`, search terminates at the deadline even if `max_depth` /
/// `max_nodes` hasn't been reached, capping user-visible AI latency at the
/// cost of search quality on slow hardware. The same deadline gates expensive
/// tactical projections so optional lookahead cannot dominate a move.
///
/// Search runs iterative deepening (rung `0 -> max_depth-1`): this budget now
/// bounds the *rungs* — the deepest fully-completed rung's scores are returned
/// on expiry (rather than a single fixed-depth pass collapsing to a
/// tactical-only score). Measurement mode pins the iteration ceiling and never
/// consults the wall clock, preserving byte-determinism.
///
/// Measurement test and duel-suite runs call [`AiConfig::into_measurement`]
/// to disable this wall-clock cap and remain bounded solely by node/depth
/// budgets.
///
/// **Single source of truth** — every `SearchConfig::time_budget_ms` in this
/// crate references this constant.
pub const AI_SEARCH_TIME_BUDGET_MS: Option<u32> = Some(1500);

/// How much the AI reasons about what the opponent might hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThreatAwareness {
    /// VeryEasy, Easy: no threat reasoning.
    #[default]
    None,
    /// Medium: fixed probabilities from opponent archetype.
    ArchetypeOnly,
    /// Hard, VeryHard: per-card hypergeometric analysis.
    Full,
}

/// AI difficulty level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum AiDifficulty {
    VeryEasy,
    Easy,
    Medium,
    Hard,
    VeryHard,
    /// Bracket-5 competitive Commander. Bypasses 4-player paranoid scaling via
    /// [`PodScaling::PodCalibrated`]; combo-recognition policies activate on the
    /// reconciled tier in `DeckFeatures::effective_bracket_tier`.
    CEDH,
}

/// How a preset's search budget responds to seat count. Private to this module and
/// never serialized — `AiConfig` carries `player_count` and the resulting
/// `SearchConfig`, not this verdict.
///
/// This exists so a rung's pod behaviour is STATED per rung. `difficulty !=
/// AiDifficulty::CEDH` silently enrolled every future rung in seat scaling; a bracket→rung
/// table (P10) makes that default load-bearing, because the separation a mapping buys at
/// 1v1 is not the separation it delivers at four seats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PodScaling {
    /// The preset's budget assumes a 2-player game; cap it as seats grow.
    ScaleWithSeats,
    /// The preset is already authored for a 4-player Commander table.
    PodCalibrated,
}

impl AiDifficulty {
    fn pod_scaling(self) -> PodScaling {
        match self {
            Self::VeryEasy | Self::Easy | Self::Medium | Self::Hard | Self::VeryHard => {
                PodScaling::ScaleWithSeats
            }
            // The CEDH doc says "Bypasses 4-player paranoid scaling"; the preset's
            // depth 3 / 96 nodes was authored against a four-seat table.
            Self::CEDH => PodScaling::PodCalibrated,
        }
    }

    /// Default brain rung for a table at `tier`. A default the per-seat choice
    /// beats under advisory enforcement, never a cap and never a multiplier:
    /// shipped presets keep `determinization_samples == 0` because product's
    /// 2026-07-18 monotonicity decision forbids multiplying another strength
    /// factor into the same scoring path.
    ///
    /// This match is exhaustive so a new Commander bracket cannot silently
    /// inherit a difficulty. Exhibition maps to `Easy`, not `VeryEasy`, because
    /// the latter's intentionally poor choices read as bugs; it remains an
    /// explicit per-seat option.
    ///
    /// Bracket policy is not part of the Comprehensive Rules.
    pub fn for_bracket(tier: CommanderBracketTier) -> Self {
        match tier {
            CommanderBracketTier::Exhibition => AiDifficulty::Easy,
            CommanderBracketTier::Core => AiDifficulty::Medium,
            CommanderBracketTier::Upgraded => AiDifficulty::Hard,
            CommanderBracketTier::Optimized => AiDifficulty::VeryHard,
            CommanderBracketTier::Cedh => AiDifficulty::CEDH,
        }
    }

    /// Parse a difficulty label supplied by a transport boundary (WASM bridge,
    /// Tauri IPC, CLI). Case-insensitive; unknown labels fall back to `Medium`.
    ///
    /// This is the single authority for the label → enum mapping. The frontend
    /// sends one label per AI seat and uses `"CEDH"` for competitive Commander
    /// games, so this MUST include the `cedh` arm — every transport that maps a
    /// difficulty string routes through here precisely so a missing arm can't
    /// silently downgrade a preset (cEDH previously fell through to `Medium`).
    pub fn from_label(label: &str) -> AiDifficulty {
        // Trim first: transport boundaries (config files, CLI args via ai_duel)
        // may carry surrounding whitespace.
        match label.trim().to_lowercase().as_str() {
            "veryeasy" => AiDifficulty::VeryEasy,
            "easy" => AiDifficulty::Easy,
            "medium" => AiDifficulty::Medium,
            "hard" => AiDifficulty::Hard,
            "veryhard" => AiDifficulty::VeryHard,
            "cedh" => AiDifficulty::CEDH,
            _ => AiDifficulty::Medium,
        }
    }
}

/// Every label [`AiDifficulty::from_label`] maps to a real difficulty rather
/// than falling back to its unknown-label default (`Medium`).
///
/// **Single source of truth** — transports that must *validate* a label before
/// accepting it (rather than silently downgrading it) reference this constant
/// instead of restating the list. Kept as an explicit list rather than derived
/// from the enum so a hard-error message can name every accepted spelling.
///
/// Two tests keep this list and the enum from drifting apart in either
/// direction: `accepted_difficulty_labels_round_trip_through_from_label` asserts
/// every entry here round-trips through `from_label` (list → enum → list), and
/// `every_difficulty_variant_appears_in_accepted_labels` walks a wildcard-free
/// match over all `AiDifficulty` variants — which fails to compile if a variant
/// is added — asserting each variant's name appears here and round-trips
/// (enum → list → enum).
pub const ACCEPTED_DIFFICULTY_LABELS: &[&str] =
    &["VeryEasy", "Easy", "Medium", "Hard", "VeryHard", "CEDH"];

/// Platform the AI runs on (affects budget constraints).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    Native,
    Wasm,
}

/// Runtime mode for AI execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecutionMode {
    /// Production and interactive callers use latency-bounded search and
    /// caller-supplied entropy.
    Interactive,
    /// Regression measurement is a pure function of `(binary, config, seed)`.
    Measurement { seed: u64 },
}

impl ExecutionMode {
    pub fn is_measurement(self) -> bool {
        matches!(self, ExecutionMode::Measurement { .. })
    }
}

/// Search algorithm configuration.
#[derive(Debug, Clone)]
pub struct SearchConfig {
    pub enabled: bool,
    pub max_depth: u32,
    pub max_nodes: u32,
    pub max_branching: u32,
    pub planner_mode: PlannerMode,
    pub rollout_depth: u32,
    pub rollout_samples: u32,
    pub opponent_model: OpponentModel,
    /// Optional time budget in milliseconds. When set, search terminates
    /// after this duration regardless of node count. See
    /// `AI_SEARCH_TIME_BUDGET_MS` (top of module) for the single source of
    /// truth — every call-site should reference that constant rather than
    /// writing a literal.
    pub time_budget_ms: Option<u32>,
    /// How much the AI reasons about opponent hand threats.
    pub threat_awareness: ThreatAwareness,
    /// Minimum remaining wall-clock budget (ms) required before running an
    /// uncached multi-turn projection (e.g., `velocity_score`'s opponent-turn
    /// simulation). When `time_budget_ms.remaining < this`, policies fall back
    /// to cache-only lookups and a heuristic score — preserves the tactical
    /// signal without blowing the user-visible turn-time budget.
    ///
    /// Production configs set this above the move budget so uncached projections
    /// are skipped unless a prior node already populated the cache. Deterministic
    /// runs still allow projections because they have no wall-clock deadline.
    /// Set to 0 to always run projections.
    pub projection_min_budget_ms: u128,
    /// Number of determinized opponent-hidden-zone samples to average the
    /// `score_candidates` ensemble over. `0` disables determinization entirely
    /// (perfect-information search, byte-identical to the pre-feature path) — the
    /// disabled sentinel, matching the `max_nodes`/`rollout_samples` numeric-knob
    /// convention rather than a bool flag. `K > 0` replaces the opponent's real
    /// hidden hand/library with K resampled plausible worlds and means the
    /// per-action scores across them (§7 of the determinization plan). Every
    /// shipped preset sets `0` (perfect-information search) as of the 2026-07-18
    /// product decision — determinized sampling costs the difficulty ladder its
    /// monotonicity when shipped. `K > 0` remains an experiment/measurement knob:
    /// set it directly on `SearchConfig` after construction (as the `search.rs`
    /// ensemble tests do) to exercise the retained machinery.
    pub determinization_samples: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlannerMode {
    BeamOnly,
    BeamPlusRollout,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpponentModel {
    DeterministicBestReply,
    ThreatWeightedReply,
    SampledReply,
}

/// How the heuristic combat AI gates a marginal attacker (see
/// [`crate::combat_ai`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CombatEvModel {
    /// The historical 3-way boolean gate (`free_damage` / `favorable_trade` /
    /// `lifelink_bonus` per objective). Un-animated man-lands are invisible and
    /// there is no numeric downside weighting. Used by VeryEasy / Easy.
    Basic,
    /// Numeric `expected_damage - P(bad_block) * value_lost` gate that also
    /// treats an animatable man-land as a latent blocker (CR 509.1a), folds in
    /// the defender's open-mana combat-trick risk, and raises the bar for
    /// marginal attacks while ahead and off-clock. Used by Medium and up.
    DownsideWeighted,
}

#[derive(Debug, Clone)]
pub struct AiProfile {
    pub risk_tolerance: f64,
    pub interaction_patience: f64,
    pub stabilize_bias: f64,
    /// Combat marginal-attacker gate. See [`CombatEvModel`].
    pub combat_ev_model: CombatEvModel,
    /// `DownsideWeighted` only: credence that a detected animatable man-land the
    /// defender has open mana for actually blocks (it costs them mana + the
    /// land). Scales that block's contribution to `P(bad_block)`. ~0.6.
    pub latent_blocker_credence: f64,
    /// `DownsideWeighted` only: multiplier applied to an attacker's value-at-risk
    /// when the AI has zero untapped mana and therefore cannot protect it after
    /// blocks. ~1.3.
    pub no_follow_up_downside_mult: f64,
    /// `DownsideWeighted` only: EV a `PreserveAdvantage` attack must clear when
    /// the AI is ahead and under no clock — marginal "because I can" attacks are
    /// held back below this bar. In creature-value units (~0.75).
    pub offclock_attack_ev_floor: f64,
    /// `DownsideWeighted` only: scale on the defender's open-mana combat-trick /
    /// burn probability before it feeds `P(bad_block)`. 1.0 = as-modeled.
    pub trick_risk_scale: f64,
}

impl AiProfile {
    /// Apply archetype strategy modulation to this difficulty-based profile.
    /// Clamps results to valid ranges to prevent extreme combinations.
    ///
    /// Key principle: archetype modulates what the AI values, difficulty modulates
    /// how well it executes.
    pub fn with_strategy(&self, strategy: &StrategyProfile) -> AiProfile {
        AiProfile {
            risk_tolerance: (self.risk_tolerance * strategy.risk_tolerance_mult).clamp(0.2, 1.0),
            interaction_patience: (self.interaction_patience * strategy.interaction_patience_mult)
                .clamp(0.1, 1.0),
            stabilize_bias: (self.stabilize_bias * strategy.stabilize_bias_mult).clamp(0.5, 2.0),
            // Combat-EV knobs are difficulty-scoped, not archetype-modulated —
            // carry them through unchanged.
            ..self.clone()
        }
    }
}

impl Default for AiProfile {
    fn default() -> Self {
        Self {
            risk_tolerance: 0.6,
            interaction_patience: 0.75,
            stabilize_bias: 1.0,
            // Preserve the historical gate for the raw wrapper and tests;
            // difficulty presets opt Medium+ into `DownsideWeighted`.
            combat_ev_model: CombatEvModel::Basic,
            latent_blocker_credence: 0.6,
            no_follow_up_downside_mult: 1.3,
            offclock_attack_ev_floor: 0.75,
            trick_risk_scale: 1.0,
        }
    }
}

impl Default for SearchConfig {
    fn default() -> Self {
        SearchConfig {
            enabled: false,
            max_depth: 0,
            max_nodes: 0,
            max_branching: 5,
            planner_mode: PlannerMode::BeamOnly,
            rollout_depth: 0,
            rollout_samples: 0,
            opponent_model: OpponentModel::DeterministicBestReply,
            time_budget_ms: AI_SEARCH_TIME_BUDGET_MS,
            threat_awareness: ThreatAwareness::None,
            projection_min_budget_ms: 2000,
            determinization_samples: 0,
        }
    }
}

/// Tunable penalty values for AI tactical policies.
/// All values are `f64` for compatibility with the CMA-ES training pipeline.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PolicyPenalties {
    /// Reward for activating a random-creature mana sink (the Momir's Madness
    /// emblem) on a turn its schedule opens. Without a positive score here the
    /// activation loses to `PassPriority` outright: the effect's polarity is
    /// `Contextual`, so no other policy has an opinion on it.
    pub momir_curve_activation: f64,
    /// Reward for choosing the scheduled X at the sink's `{X}` prompt, so the
    /// AI spends its turn's mana rather than taking the search's default.
    pub momir_curve_x_on_schedule: f64,
    /// Penalty for targeting a creature already doomed by pending stack effects.
    pub redundant_removal_penalty: f64,
    /// Penalty for targeting a creature with pending (but non-lethal) damage.
    pub redundant_damage_penalty: f64,

    /// Penalty for casting a spell that gifts the opponent a card draw.
    pub gift_card_penalty: f64,
    /// Penalty for gifting opponent a Treasure token.
    pub gift_treasure_penalty: f64,
    /// Penalty for gifting opponent a Food token.
    pub gift_food_penalty: f64,
    /// Penalty for gifting opponent a tapped 1/1 Fish token.
    pub gift_fish_penalty: f64,
    /// CR 702.174i: penalty for gifting an opponent an 8/8 Octopus token.
    /// Untuned — see `UNTUNED_POLICY_PENALTY_FIELDS`.
    #[serde(default = "default_gift_octopus_penalty")]
    pub gift_octopus_penalty: f64,
    /// CR 702.174g: penalty for gifting an opponent an extra turn. Untuned — see
    /// `UNTUNED_POLICY_PENALTY_FIELDS`.
    #[serde(default = "default_gift_extra_turn_penalty")]
    pub gift_extra_turn_penalty: f64,
    /// Minimum creature value (from evaluate_creature) to justify gift removal.
    pub worthy_target_threshold: f64,

    /// Base penalty for massive overkill (damage > 2x remaining toughness).
    pub overkill_base_penalty: f64,
    /// Penalty for using premium removal on cheap targets.
    pub removal_quality_mismatch: f64,

    /// Bonus for bouncing a token (ceases to exist) or tucking to library.
    pub bounce_token_bonus: f64,
    /// Discount for bouncing a cheap permanent (easily replayed).
    pub bounce_cheap_discount: f64,
    /// Per-mana-value bonus for bouncing expensive permanents.
    pub bounce_expensive_bonus_per_mv: f64,

    /// Base penalty for targeting a creature with ward (scaled by cost severity).
    pub ward_cost_penalty_base: f64,

    /// Bonus for removal targeting a creature being pumped by opponent on the stack.
    pub pump_response_bonus: f64,
    /// Bonus for burn that would be lethal to opponent.
    pub lethal_burn_bonus: f64,
    /// Multiplier for protect-own-spell counter incentive (× threatened spell value).
    pub protect_spell_bonus_mult: f64,

    /// Penalty for tapping out when opponent has lethal damage on board.
    #[serde(default = "default_lethality_tapout_penalty")]
    pub lethality_tapout_penalty: f64,
    /// Value of a land when scoring sacrifice candidates (higher = worse to sacrifice).
    #[serde(default = "default_sacrifice_land_penalty")]
    pub sacrifice_land_penalty: f64,
    /// Value of a token when scoring sacrifice candidates (lower = cheaper to sacrifice).
    #[serde(default = "default_sacrifice_token_cost")]
    pub sacrifice_token_cost: f64,
    /// Multiplier for evasion removal bonus (× target power).
    #[serde(default = "default_evasion_removal_bonus_mult")]
    pub evasion_removal_bonus_mult: f64,
    /// Penalty for using destroy/damage removal on a recursive creature.
    #[serde(default = "default_recursion_destroy_penalty")]
    pub recursion_destroy_penalty: f64,
    /// Bonus for using exile on a recursive creature.
    #[serde(default = "default_recursion_exile_bonus")]
    pub recursion_exile_bonus: f64,
    /// Penalty for destroying a creature with death triggers (value on death).
    #[serde(default = "default_death_trigger_destroy_penalty")]
    pub death_trigger_destroy_penalty: f64,
    /// Per-creature penalty when overextending into probable board wipe.
    #[serde(default = "default_wrath_overextend_penalty")]
    pub wrath_overextend_penalty: f64,
    /// Bonus for casting defensive creatures when AI life is critical.
    #[serde(default = "default_low_life_defensive_bonus")]
    pub low_life_defensive_bonus: f64,
    /// Penalty for casting pure aggro creatures when AI life is critical.
    #[serde(default = "default_low_life_aggro_penalty")]
    pub low_life_aggro_penalty: f64,
    /// Bonus for card-generating plays when behind on card advantage.
    #[serde(default = "default_card_advantage_behind_extra")]
    pub card_advantage_behind_extra: f64,
    /// Penalty for spending the last counterspell on a low-impact target.
    #[serde(default = "default_counter_last_reservation_penalty")]
    pub counter_last_reservation_penalty: f64,
    /// Bonus for casting spells on-curve (mana value matches available mana),
    /// weighted toward early game turns.
    #[serde(default = "default_tempo_curve_bonus")]
    pub tempo_curve_bonus: f64,
    /// Bonus for casting spells that synergize with existing board presence
    /// (tribal overlap, deck synergy graph).
    #[serde(default = "default_synergy_casting_bonus")]
    pub synergy_casting_bonus: f64,
    /// Penalty multiplier for tapping out when opponent likely has countermagic.
    #[serde(default = "default_threat_counter_tapout_penalty")]
    pub threat_counter_tapout_penalty: f64,
    /// Penalty multiplier for overextending when opponent likely has board wipe.
    #[serde(default = "default_threat_wipe_overextend_penalty")]
    pub threat_wipe_overextend_penalty: f64,
    /// Bonus prior when a candidate action progresses a combo line that is
    /// reachable this turn. Consumed by `ComboLinePolicy`.
    #[serde(default = "default_combo_progress_this_turn_bonus")]
    pub combo_progress_this_turn_bonus: f64,
    /// Bonus prior when a candidate action (tutor / draw / ramp) progresses a
    /// combo line that is reachable next turn. Consumed by `ComboLinePolicy`.
    #[serde(default = "default_combo_progress_next_turn_bonus")]
    pub combo_progress_next_turn_bonus: f64,
    /// CR 701.6a: Penalty for casting a spell that a Chalice-class cast trap
    /// the AI controls would counter — mana value equal to the charge-counter
    /// count (Chalice of the Void) or no mana spent (Vexing Bauble). The spell
    /// is countered for free, pure tempo and card loss. Consumed by
    /// `ChaliceAvoidancePolicy`.
    #[serde(default = "default_own_chalice_counter_penalty")]
    pub own_chalice_counter_penalty: f64,
    /// CR 701.6a: Penalty for casting a spell that an opponent's Chalice-class
    /// cast trap (counter-count or no-mana-spent gate) would counter. Lighter than the own-Chalice penalty: the AI
    /// may still want the spell on the stack (e.g. to bait, or when the spell's
    /// value clears the loss), so this demotes rather than vetoes.
    #[serde(default = "default_opponent_chalice_counter_penalty")]
    pub opponent_chalice_counter_penalty: f64,
    /// CR 702.41a / CR 702.126a: Bonus for casting an affinity-for-artifacts or
    /// improvise spell in an artifacts-matter deck — the cost payoff gets
    /// cheaper/easier the wider the artifact board. Consumed by
    /// `ArtifactSynergyPolicy`.
    #[serde(default = "default_artifact_cost_payoff_bonus")]
    pub artifact_cost_payoff_bonus: f64,
    /// CR 301.1: Nudge for deploying an artifact in an artifacts-matter deck,
    /// growing the count that affinity/improvise/metalcraft payoffs scale on.
    /// Consumed by `ArtifactSynergyPolicy`.
    #[serde(default = "default_deploy_artifact_bonus")]
    pub deploy_artifact_bonus: f64,
    /// CR 119.3 / CR 702.15a: Bonus for casting a lifegain *source* (lifelink or
    /// "you gain N life") in a deck that has lifegain payoffs — each life-gain
    /// event feeds those payoffs. Consumed by `LifegainPayoffPolicy`, which is
    /// payoff-gated so this never applies to incidental lifegain in non-lifegain
    /// decks.
    #[serde(default = "default_lifegain_source_bonus")]
    pub lifegain_source_bonus: f64,
    /// CR 601.2i / CR 603.6a: Bonus for casting an enchantment in a deck that has
    /// enchantment payoffs (enchantress / constellation) — each enchantment feeds
    /// those payoffs. Consumed by `EnchantmentsPayoffPolicy`, which is
    /// payoff-gated so this never applies to decks with no enchantment payoff.
    #[serde(default = "default_enchantment_cast_bonus")]
    pub enchantment_cast_bonus: f64,
    /// CR 404.1 + CR 110.1: Bonus for casting a reanimation spell (graveyard →
    /// battlefield) in a reanimator deck that has a worthwhile target — cheating
    /// a fat body into play ahead of curve. Consumed by `ReanimatorPayoffPolicy`,
    /// which is payoff-gated so this never applies to non-reanimator decks.
    #[serde(default = "default_reanimation_cast_bonus")]
    pub reanimation_cast_bonus: f64,
    /// CR 701.17a / CR 701.9a: Bonus for casting a graveyard enabler (self-mill /
    /// discard outlet) in a reanimator deck — loading the graveyard so a
    /// reanimation has fuel. Consumed by `ReanimatorPayoffPolicy`; smaller than
    /// the reanimation bonus because it is setup, not the payoff.
    #[serde(default = "default_graveyard_enabler_bonus")]
    pub graveyard_enabler_bonus: f64,
    /// CR 301.5: Bonus for deploying an Equipment in an equipment-committed deck
    /// (one with both Equipment density and payoffs) — growing the voltron
    /// package. Consumed by `EquipmentPayoffPolicy`, which is payoff-gated so
    /// this never applies to decks running incidental Equipment.
    #[serde(default = "default_deploy_equipment_bonus")]
    pub deploy_equipment_bonus: f64,
    /// CR 701.23 / CR 702.6: Bonus for casting an equipment-matters support card
    /// (tutor / auto-attacher / equip-cost grant / equipment-cast payoff) in an
    /// equipment-committed deck. Consumed by `EquipmentPayoffPolicy`.
    #[serde(default = "default_equipment_payoff_cast_bonus")]
    pub equipment_payoff_cast_bonus: f64,
    /// CR 603.7: Bonus for deploying a flicker enabler in a blink-committed deck
    /// (one with both flicker density and ETB payoffs) — the engine that
    /// re-triggers ETBs. Consumed by `BlinkPayoffPolicy`, which is payoff-gated so
    /// this never applies to decks running incidental flicker.
    #[serde(default = "default_deploy_flicker_engine_bonus")]
    pub deploy_flicker_engine_bonus: f64,
    /// CR 603.6a: Bonus for casting a value-ETB creature in a blink-committed
    /// deck — a re-triggerable payoff, worth a premium on top of its one-shot ETB
    /// value because the deck can flicker it. Consumed by `BlinkPayoffPolicy`.
    #[serde(default = "default_etb_payoff_cast_bonus")]
    pub etb_payoff_cast_bonus: f64,
    /// Bonus for casting an opponent-mill spell in a mill-committed deck.
    /// Scales with library-size urgency (×2 below 15 cards, ×3 below 5 cards).
    /// Consumed by `MillPayoffPolicy`.
    #[serde(default = "default_mill_cast_bonus")]
    pub mill_cast_bonus: f64,
    /// Bonus for casting an energy-relevant spell (producer or sink body) in an
    /// energy-committed deck. Scales with the casting player's reserve momentum
    /// (×2 at 2–4 {E}, ×3 at ≥5 {E}).
    /// Consumed by `EnergyPayoffPolicy`.
    #[serde(default = "default_energy_cast_bonus")]
    pub energy_cast_bonus: f64,
    /// Penalty for a "wasted cast" the AI should avoid — a spell that whiffs or
    /// backfires: a legendary duplicate the legend rule will immediately kill, an
    /// ETB whose only target is illegal, or a creature-targeting spell with no
    /// legal creature target (beneficial with no own creature, harmful
    /// creature-only with no opponent creature, or bounce with no opponent
    /// permanent). Consumed by `AntiSelfHarmPolicy`.
    #[serde(default = "default_wasted_cast_penalty")]
    pub wasted_cast_penalty: f64,
    /// Bonus for untapping the AI's own tapped creature (frees a blocker /
    /// re-enables a tapped attacker). Consumed by `AntiSelfHarmPolicy`.
    #[serde(default = "default_untap_own_tapped_bonus")]
    pub untap_own_tapped_bonus: f64,
    /// Penalty for an untap effect that would untap an opponent's tapped creature
    /// (hands them back a blocker/attacker). Consumed by `AntiSelfHarmPolicy`.
    #[serde(default = "default_untap_opponent_tapped_penalty")]
    pub untap_opponent_tapped_penalty: f64,
    /// Penalty for targeting an already-untapped creature with an untap effect —
    /// no state change, so the effect is wasted. Consumed by `AntiSelfHarmPolicy`.
    #[serde(default = "default_untap_untapped_penalty")]
    pub untap_untapped_penalty: f64,
    /// Penalty for non-lethal removal aimed at a tapped opponent creature during
    /// the pre-combat main phase — unless a static lets it block while tapped, it
    /// can't block, so there is no urgency advantage over waiting. Consumed by `AntiSelfHarmPolicy`.
    #[serde(default = "default_tapped_removal_no_urgency_penalty")]
    pub tapped_removal_no_urgency_penalty: f64,
    /// CR 119.4: Per-point cost of a self-inflicted pay-life activation cost,
    /// before runtime life-pressure scaling. Mirrors the `player_impact`
    /// GainLife/LoseLife weight (0.15). Consumed by `SelfCostValuePolicy`.
    #[serde(default = "default_self_cost_pay_life_per_point")]
    pub self_cost_pay_life_per_point: f64,
    /// CR 701.9a: Per-card cost of a self-inflicted discard activation cost (one
    /// card ≈ one unit of expected value). Consumed by `SelfCostValuePolicy`.
    #[serde(default = "default_self_cost_discard_per_card")]
    pub self_cost_discard_per_card: f64,
    /// CR 701.13a: Per-card cost of exiling a card from the AI's own graveyard
    /// as an activation cost — cheap unless the deck is graveyard-committed.
    /// Consumed by `SelfCostValuePolicy`.
    #[serde(default = "default_self_cost_exile_graveyard_per_card")]
    pub self_cost_exile_graveyard_per_card: f64,
    /// One card-equivalent of patience that cancels Cycling's generic activation
    /// edge while leaving tactical payoffs free to justify cycling.
    /// Consumed by `CyclingDisciplinePolicy`.
    #[serde(default = "default_cycling_patience_penalty")]
    pub cycling_patience_penalty: f64,
    /// Stronger finite penalty for cycling away the sole land still needed by
    /// the current deck plan. Consumed by `CyclingDisciplinePolicy`.
    #[serde(default = "default_cycling_needed_land_penalty")]
    pub cycling_needed_land_penalty: f64,
    /// Penalty for a `PayCost` discard selection that spends every land in hand
    /// while a land drop remains available. Consumed by `PaymentSelectionPolicy`.
    #[serde(default = "default_payment_selection_needed_land_penalty")]
    pub payment_selection_needed_land_penalty: f64,
    /// Finite penalty per land in a *sacrifice* selection. Consumed by
    /// `SacrificeValuePolicy`, the sibling of the two `*_needed_land_penalty`
    /// knobs above at the battlefield give-up seam.
    ///
    /// **Why this exists rather than a tier.** `strategy_helpers::SacrificeTier`
    /// gives sort-based consumers a lexicographic "lands last" order that no
    /// scalar can encode. `SacrificeValuePolicy` is score-based, and its verdict
    /// is clamped to `registry::CRITICAL_MAX`, so a dominating band is not
    /// expressible there — see the policy's own docstring. This knob is the
    /// bounded equivalent: it must strictly exceed
    /// `strategy_helpers::NONCREATURE_SACRIFICE_CAP` in magnitude, which is
    /// exactly enough to restore correct ordering against every *non-creature*
    /// alternative even when `sacrifice_land_penalty` is trained to zero. It
    /// deliberately does NOT dominate a large creature — giving up a 6/6 to save
    /// a Swamp is bad play, and a tier would force it.
    /// `sacrifice_needed_land_penalty_outranks_the_noncreature_cap` pins the
    /// magnitude invariant.
    ///
    /// **The magnitude is load-bearing in a second, less obvious way, so read
    /// this before re-tuning it.** The guard is an *additive* term in a score
    /// that is summed over the whole selection and then banded, so raising it
    /// pushes selections toward `registry::CRITICAL_MAX` — where the band
    /// mapping, not this constant, decides whether the guard survives at all.
    /// `SacrificeValuePolicy::verdict` rescales rather than clamps for exactly
    /// that reason, and `policies::sacrifice_value::SACRIFICE_VALUE_RAW_CEILING`
    /// is derived from *this* default. Change this and the ceiling must be
    /// re-derived with it; `sacrifice_value_ceiling_pins_the_compression_it_costs`
    /// reddens if it is not.
    #[serde(default = "default_sacrifice_needed_land_penalty")]
    pub sacrifice_needed_land_penalty: f64,
    /// Strong finite penalty for crewing outside an immediate attack or block
    /// window. Consumed by `CrewTimingPolicy`.
    #[serde(default = "default_crew_no_immediate_use_penalty")]
    pub crew_no_immediate_use_penalty: f64,
    /// Strong finite penalty for activating a combat-withdrawal ability when no
    /// exact legal target rescues one of the controller's creatures from combat.
    /// Consumed by `CombatWithdrawalPolicy`.
    #[serde(default = "default_combat_withdrawal_futile_penalty")]
    pub combat_withdrawal_futile_penalty: f64,
    /// Penalty when an exact self-counter replenishment ability has its
    /// replacement-aware counter addition prevented. Consumed by
    /// `SelfCostValuePolicy`.
    #[serde(default = "default_self_cost_counter_replacement_prevented_penalty")]
    pub self_cost_counter_replacement_prevented_penalty: f64,
    /// CR 733.2a: bonus for declaring a count within a bounded offer's `deliverable_capacity`,
    /// committed board progress whose eliminations the cascade predicted.
    /// Game-deciding ⇒ the default lands in the `critical` band (5.0, 15.0]. Consumed by
    /// `LoopShortcutPolicy`; fed through `PolicyVerdict::score`, which auto-bands and clamps to
    /// `CRITICAL_MAX`. (The losing / no-crown cases are `PolicyVerdict::reject`s and take no
    /// scalar.)
    #[serde(default = "default_loop_shortcut_winning_declare_bonus")]
    pub loop_shortcut_winning_declare_bonus: f64,
    /// CR 104.3d: card-equivalent weight for advancing the poison clock.
    /// Critical band when the action reaches ten poison (a win), scaled by
    /// clock progress below that.
    #[serde(default = "default_poison_clock_pressure")]
    pub poison_clock_pressure: f64,
    /// CR 205.2a: card-equivalent weight for advancing graveyard card-type
    /// diversity toward a delirium/descend threshold. Strong band when the
    /// action supplies the last missing type.
    #[serde(default = "default_graveyard_types_progress")]
    pub graveyard_types_progress: f64,
    /// CR 700.5: card-equivalent value of one primary-color pip a cast adds
    /// toward the deck's devotion payoffs (preference band, per pip).
    #[serde(default = "default_devotion_pip_progress")]
    pub devotion_pip_progress: f64,
    /// CR 700.5: extra value when a cast crosses a god's `DevotionGE`
    /// threshold, turning a non-creature enchantment into a body.
    #[serde(default = "default_devotion_god_activation")]
    pub devotion_god_activation: f64,
    /// CR 121.1: card-equivalent value of drawing into one active "whenever you
    /// draw" engine (preference band, per engine).
    #[serde(default = "default_draw_payoff_bonus")]
    pub draw_payoff_bonus: f64,
    /// CR 702.122a: card-equivalent value of casting a Vehicle the board can
    /// already crew, scaled by surplus crew power.
    #[serde(default = "default_vehicle_deployment_bonus")]
    pub vehicle_deployment_bonus: f64,
    /// CR 601.2f: card-equivalent value of ONE generic mana saved by deploying a
    /// cost reducer, multiplied by the capped saved-mana total.
    #[serde(default = "default_cost_reduction_deploy_bonus")]
    pub cost_reduction_deploy_bonus: f64,
    /// CR 601.2f: nudge-band penalty for casting past an unplayed, cheaper cost
    /// reducer — the discount should be deployed first.
    #[serde(default = "default_cost_reduction_defer_penalty")]
    pub cost_reduction_defer_penalty: f64,
    /// CR 701.9: card-equivalent value of discarding into one active "whenever
    /// you discard" engine (preference band, per engine).
    #[serde(default = "default_discard_payoff_bonus")]
    pub discard_payoff_bonus: f64,
    /// CR 205.3m: card-equivalent value of ONE creature-type member the AI
    /// already has on its battlefield, in its command zone, or in hand when the
    /// engine asks it to choose a creature type. Half a card per member — a
    /// lord/anthem creature-type choice pays off once per body it applies to.
    /// Consumed by `CreatureTypeChoicePolicy`, which caps the counted members.
    #[serde(default = "default_creature_type_presence_unit")]
    pub creature_type_presence_unit: f64,
    /// CR 601.2a + CR 601.2b: card-equivalent cost of a finality counter the announced permission puts on the permanent (Leonardo, Sewer Samurai). Consumed by
    /// `GraveyardAuthorityPolicy`, which compares announcements of one method.
    #[serde(default = "default_graveyard_authority_finality_cost")]
    pub graveyard_authority_finality_cost: f64,
    /// CR 601.2a + CR 601.2b: card-equivalent cost of each other graveyard card the announced permission's per-turn slot could still admit this turn. Consumed by
    /// `GraveyardAuthorityPolicy`, which compares announcements of one method.
    #[serde(default = "default_graveyard_authority_slot_per_demand")]
    pub graveyard_authority_slot_per_demand: f64,
    /// CR 601.2a + CR 601.2b: card-equivalent cost of the most a spent per-turn slot costs, however many cards it could admit. Consumed by
    /// `GraveyardAuthorityPolicy`, which compares announcements of one method.
    #[serde(default = "default_graveyard_authority_slot_cap")]
    pub graveyard_authority_slot_cap: f64,
    /// CR 601.2a + CR 601.2b: card-equivalent cost of a spent per-turn slot that could admit no other graveyard card this turn. Consumed by
    /// `GraveyardAuthorityPolicy`, which compares announcements of one method.
    #[serde(default = "default_graveyard_authority_idle_slot")]
    pub graveyard_authority_idle_slot: f64,
    /// CR 601.2a + CR 601.2b: card-equivalent cost of a destination rider the announced permission adds (the card goes elsewhere than the graveyard). Consumed by
    /// `GraveyardAuthorityPolicy`, which compares announcements of one method.
    #[serde(default = "default_graveyard_authority_destination")]
    pub graveyard_authority_destination: f64,
    /// CR 205.3m: tiebreak toward the deck's detected dominant tribe when a
    /// creature type is chosen. Deliberately STRICTLY less than
    /// `creature_type_presence_unit`, so a type with one live member always
    /// outranks the deck's nominal tribe — the dominant tribe only separates
    /// options with equal presence. Consumed by `CreatureTypeChoicePolicy`.
    #[serde(default = "default_creature_type_tribe_bonus")]
    pub creature_type_tribe_bonus: f64,
    /// Score swing between a card name certain to do what the AI needs at a
    /// "choose a card name, then reveal your library until that name" prompt
    /// (Demonic Consultation) and one certain not to. A wrong answer exiles the
    /// whole library, and the next draw loses the game (CR 121.4), or fails to
    /// win, so it sits in the strong band.
    /// Consumed by `RevealUntilNameChoicePolicy`.
    #[serde(default = "default_reveal_until_name_choice_weight")]
    pub reveal_until_name_choice_weight: f64,
    /// Card-equivalent value of ONE colored pip the AI's near-term
    /// hand demands, that its battlefield lands cannot yet produce, and that the
    /// land being played does produce. Counted per unmet color and capped by the
    /// policy, so a dual covering two open colors is worth twice a basic that
    /// covers one. Consumed by `LandSequencingPolicy`.
    #[serde(default = "default_land_color_demand_unit")]
    pub land_color_demand_unit: f64,
    /// Card-equivalent cost of ONE tempo rider on the
    /// land being played — an unconditional "enters tapped" replacement, or an
    /// ETB "sacrifice it unless you pay" trigger — charged only while an
    /// alternative land with neither rider is also playable this turn. A land
    /// carrying both riders (Gateway Plaza) is charged twice. A land ranked by
    /// the root's land preference is charged once instead, when it is below the
    /// best. Consumed by `LandSequencingPolicy`, which subtracts this magnitude.
    #[serde(default = "default_land_tempo_rider_penalty")]
    pub land_tempo_rider_penalty: f64,
    /// Pay-life COUNT at or above which a self-cost activation whose payoff is
    /// certified trivial is vetoed outright, whatever the priced cost works out
    /// to. Consumed by `SelfCostValuePolicy`.
    ///
    /// A count, not a rate, and deliberately not expressed in the same units as
    /// `self_cost_pay_life_per_point`: that scalar prices life for the
    /// *comparison* against a payoff, while this one bounds a branch that has no
    /// payoff to compare against. See `self_cost_value.rs`'s module docs for why
    /// the bound has to be stated in the resource the player actually spends.
    #[serde(default = "default_self_cost_material_life")]
    pub self_cost_material_life: i32,
}

impl Default for PolicyPenalties {
    fn default() -> Self {
        Self {
            // Strong band: the sink is the format's only source of board
            // presence, so on a scheduled turn it is the play. Sized to clear
            // `PassPriority` decisively without eclipsing a lethal attack.
            momir_curve_activation: 3.0,
            // Strong band: picking the scheduled X is the whole decision — a
            // smaller creature is a strictly worse use of the same card.
            momir_curve_x_on_schedule: 2.5,
            redundant_removal_penalty: -6.0,
            redundant_damage_penalty: -4.0,
            gift_card_penalty: -3.0,
            gift_treasure_penalty: -1.5,
            gift_food_penalty: -1.0,
            gift_fish_penalty: -0.5,
            gift_octopus_penalty: default_gift_octopus_penalty(),
            gift_extra_turn_penalty: default_gift_extra_turn_penalty(),
            worthy_target_threshold: 3.0,
            overkill_base_penalty: -2.0,
            removal_quality_mismatch: -1.5,
            bounce_token_bonus: 3.0,
            bounce_cheap_discount: -2.0,
            bounce_expensive_bonus_per_mv: 0.3,
            ward_cost_penalty_base: -2.0,
            pump_response_bonus: 2.5,
            lethal_burn_bonus: 15.0,
            protect_spell_bonus_mult: 0.75,
            lethality_tapout_penalty: default_lethality_tapout_penalty(),
            sacrifice_land_penalty: default_sacrifice_land_penalty(),
            sacrifice_token_cost: default_sacrifice_token_cost(),
            evasion_removal_bonus_mult: default_evasion_removal_bonus_mult(),
            recursion_destroy_penalty: default_recursion_destroy_penalty(),
            recursion_exile_bonus: default_recursion_exile_bonus(),
            death_trigger_destroy_penalty: default_death_trigger_destroy_penalty(),
            wrath_overextend_penalty: default_wrath_overextend_penalty(),
            low_life_defensive_bonus: default_low_life_defensive_bonus(),
            low_life_aggro_penalty: default_low_life_aggro_penalty(),
            card_advantage_behind_extra: default_card_advantage_behind_extra(),
            counter_last_reservation_penalty: default_counter_last_reservation_penalty(),
            tempo_curve_bonus: default_tempo_curve_bonus(),
            synergy_casting_bonus: default_synergy_casting_bonus(),
            threat_counter_tapout_penalty: default_threat_counter_tapout_penalty(),
            threat_wipe_overextend_penalty: default_threat_wipe_overextend_penalty(),
            combo_progress_this_turn_bonus: default_combo_progress_this_turn_bonus(),
            combo_progress_next_turn_bonus: default_combo_progress_next_turn_bonus(),
            own_chalice_counter_penalty: default_own_chalice_counter_penalty(),
            opponent_chalice_counter_penalty: default_opponent_chalice_counter_penalty(),
            artifact_cost_payoff_bonus: default_artifact_cost_payoff_bonus(),
            deploy_artifact_bonus: default_deploy_artifact_bonus(),
            lifegain_source_bonus: default_lifegain_source_bonus(),
            enchantment_cast_bonus: default_enchantment_cast_bonus(),
            reanimation_cast_bonus: default_reanimation_cast_bonus(),
            graveyard_enabler_bonus: default_graveyard_enabler_bonus(),
            deploy_equipment_bonus: default_deploy_equipment_bonus(),
            equipment_payoff_cast_bonus: default_equipment_payoff_cast_bonus(),
            deploy_flicker_engine_bonus: default_deploy_flicker_engine_bonus(),
            etb_payoff_cast_bonus: default_etb_payoff_cast_bonus(),
            mill_cast_bonus: default_mill_cast_bonus(),
            energy_cast_bonus: default_energy_cast_bonus(),
            wasted_cast_penalty: default_wasted_cast_penalty(),
            untap_own_tapped_bonus: default_untap_own_tapped_bonus(),
            untap_opponent_tapped_penalty: default_untap_opponent_tapped_penalty(),
            untap_untapped_penalty: default_untap_untapped_penalty(),
            tapped_removal_no_urgency_penalty: default_tapped_removal_no_urgency_penalty(),
            self_cost_pay_life_per_point: default_self_cost_pay_life_per_point(),
            self_cost_discard_per_card: default_self_cost_discard_per_card(),
            self_cost_exile_graveyard_per_card: default_self_cost_exile_graveyard_per_card(),
            cycling_patience_penalty: default_cycling_patience_penalty(),
            cycling_needed_land_penalty: default_cycling_needed_land_penalty(),
            payment_selection_needed_land_penalty: default_payment_selection_needed_land_penalty(),
            sacrifice_needed_land_penalty: default_sacrifice_needed_land_penalty(),
            crew_no_immediate_use_penalty: default_crew_no_immediate_use_penalty(),
            combat_withdrawal_futile_penalty: default_combat_withdrawal_futile_penalty(),
            self_cost_counter_replacement_prevented_penalty:
                default_self_cost_counter_replacement_prevented_penalty(),
            loop_shortcut_winning_declare_bonus: default_loop_shortcut_winning_declare_bonus(),
            poison_clock_pressure: default_poison_clock_pressure(),
            graveyard_types_progress: default_graveyard_types_progress(),
            devotion_pip_progress: default_devotion_pip_progress(),
            devotion_god_activation: default_devotion_god_activation(),
            draw_payoff_bonus: default_draw_payoff_bonus(),
            vehicle_deployment_bonus: default_vehicle_deployment_bonus(),
            cost_reduction_deploy_bonus: default_cost_reduction_deploy_bonus(),
            cost_reduction_defer_penalty: default_cost_reduction_defer_penalty(),
            discard_payoff_bonus: default_discard_payoff_bonus(),
            creature_type_presence_unit: default_creature_type_presence_unit(),
            graveyard_authority_finality_cost: default_graveyard_authority_finality_cost(),
            graveyard_authority_slot_per_demand: default_graveyard_authority_slot_per_demand(),
            graveyard_authority_slot_cap: default_graveyard_authority_slot_cap(),
            graveyard_authority_idle_slot: default_graveyard_authority_idle_slot(),
            graveyard_authority_destination: default_graveyard_authority_destination(),
            creature_type_tribe_bonus: default_creature_type_tribe_bonus(),
            reveal_until_name_choice_weight: default_reveal_until_name_choice_weight(),
            land_color_demand_unit: default_land_color_demand_unit(),
            land_tempo_rider_penalty: default_land_tempo_rider_penalty(),
            self_cost_material_life: default_self_cost_material_life(),
        }
    }
}

/// CR 205.2a. Shared by `Default` and `#[serde(default)]` so a tuning artifact
/// written before this field existed still deserializes (`ai_tune` reads the
/// `policy_penalties` section directly into this struct).
fn default_graveyard_types_progress() -> f64 {
    2.5
}

/// CR 601.2a + CR 601.2b. Shared by `Default` and `#[serde(default)]` so a
/// tuning artifact written before this field existed still deserializes.
fn default_graveyard_authority_finality_cost() -> f64 {
    0.6
}

/// CR 601.2a + CR 601.2b. Shared by `Default` and `#[serde(default)]` so a
/// tuning artifact written before this field existed still deserializes.
fn default_graveyard_authority_slot_per_demand() -> f64 {
    0.4
}

/// CR 601.2a + CR 601.2b. Shared by `Default` and `#[serde(default)]` so a
/// tuning artifact written before this field existed still deserializes.
fn default_graveyard_authority_slot_cap() -> f64 {
    1.5
}

/// CR 601.2a + CR 601.2b. Shared by `Default` and `#[serde(default)]` so a
/// tuning artifact written before this field existed still deserializes.
fn default_graveyard_authority_idle_slot() -> f64 {
    0.05
}

/// CR 601.2a + CR 601.2b. Shared by `Default` and `#[serde(default)]` so a
/// tuning artifact written before this field existed still deserializes.
fn default_graveyard_authority_destination() -> f64 {
    0.3
}

/// CR 205.3m. Half a card per creature-type member. Shared by `Default` and
/// `#[serde(default)]` so a tuning artifact written before this field existed
/// still deserializes (`ai_tune` reads `policy_penalties` directly into this
/// struct).
fn default_creature_type_presence_unit() -> f64 {
    0.5
}

/// CR 205.3m. Strictly below `default_creature_type_presence_unit`, which is
/// what makes the dominant tribe a tiebreak rather than an override. Shared by
/// `Default` and `#[serde(default)]` for the same artifact-compatibility reason.
fn default_creature_type_tribe_bonus() -> f64 {
    0.25
}

/// Three cards of swing each way: strong band, because naming a card that
/// misses exiles the library. Shared by `Default` and `#[serde(default)]`
/// so a tuning artifact written before this field existed still deserializes.
fn default_reveal_until_name_choice_weight() -> f64 {
    3.0
}

/// Half a card per unmet color the land covers, so the capped
/// two-color maximum (1.0) stays inside the preference band and never outranks
/// the tempo riders it competes with. Shared by `Default` and
/// `#[serde(default)]` so a tuning artifact written before this field existed
/// still deserializes (`ai_tune` reads `policy_penalties` directly into this
/// struct).
fn default_land_color_demand_unit() -> f64 {
    0.5
}

/// A positive MAGNITUDE the policy subtracts, matching
/// the module's `BOUNCE_DEPRIORITIZE` convention. Seeded at one card: entering
/// tapped costs a whole turn of that land's mana, which is worth at least the
/// capped color-fixing bonus above (so a tapped dual never out-scores an
/// untapped basic on fixing alone — at the two-color cap the two cancel and the
/// other terms decide) and strictly less than the bounce-land deprioritization
/// (1.5), whose downside is a whole land drop. The ordering is pinned by
/// `land_sequencing::tests::land_play_magnitudes_keep_their_documented_ordering`.
/// Shared by `Default` and `#[serde(default)]` for the same
/// artifact-compatibility reason.
fn default_land_tempo_rider_penalty() -> f64 {
    1.0
}

/// Two life. One life is inside the noise a repeatable ability may legitimately
/// be worth exploring — `cheap_pay_life_trivial_is_marginal` keeps that on the
/// graduated branch — while two life for a payoff this module has certified
/// trivial is never right, and Adanto Vanguard's 4 is well clear of it. Shared
/// by `Default` and `#[serde(default)]` so a tuning artifact written before this
/// field existed still deserializes (`ai_tune` reads `policy_penalties` directly
/// into this struct).
fn default_self_cost_material_life() -> i32 {
    2
}

fn default_wasted_cast_penalty() -> f64 {
    -8.0
}
/// Between a card (-3.0) and an extra turn (-7.0). Doubled to -10.0 by the
/// pure-downside branch, inside the policy's band. Shared by `Default` and
/// `#[serde(default)]` so older `ai_tune` artifacts keep loading.
fn default_gift_octopus_penalty() -> f64 {
    -5.0
}
/// The worst gift in the family — a whole untapping, draw and attack step for
/// the opponent — but bounded by the policy's own score band. The pure-downside
/// branch doubles this to -14.0; a seed past 7.5 would saturate its -15.0 clamp
/// and erase that distinction. Shared by `Default` and `#[serde(default)]` so
/// older `ai_tune` artifacts keep loading.
fn default_gift_extra_turn_penalty() -> f64 {
    -7.0
}
/// CR 104.3d. Shared by `Default` and `#[serde(default)]` so a tuning artifact
/// written before this field existed still deserializes (`ai_tune` reads the
/// `policy_penalties` section directly into this struct).
fn default_poison_clock_pressure() -> f64 {
    6.0
}
fn default_untap_own_tapped_bonus() -> f64 {
    8.0
}
fn default_untap_opponent_tapped_penalty() -> f64 {
    -20.0
}
fn default_untap_untapped_penalty() -> f64 {
    -6.0
}
fn default_tapped_removal_no_urgency_penalty() -> f64 {
    -5.0
}
fn default_self_cost_pay_life_per_point() -> f64 {
    0.15
}
fn default_self_cost_discard_per_card() -> f64 {
    1.0
}
fn default_self_cost_exile_graveyard_per_card() -> f64 {
    0.15
}

fn default_cycling_patience_penalty() -> f64 {
    -1.0
}
fn default_cycling_needed_land_penalty() -> f64 {
    -2.0
}
fn default_payment_selection_needed_land_penalty() -> f64 {
    -2.0
}
/// Magnitude 4.5 is strictly above `NONCREATURE_SACRIFICE_CAP` (4.0), the
/// ceiling on every non-creature sacrifice scalar, so a land outranks the most
/// expensive artifact even when `sacrifice_land_penalty` is trained to zero.
/// Mirrors `sacrifice_land_penalty`'s own default for legibility.
fn default_sacrifice_needed_land_penalty() -> f64 {
    -4.5
}
fn default_crew_no_immediate_use_penalty() -> f64 {
    5.0
}
fn default_combat_withdrawal_futile_penalty() -> f64 {
    5.0
}
fn default_self_cost_counter_replacement_prevented_penalty() -> f64 {
    3.0
}

/// 8.0 = mid-`critical` band. A proposer answers its own offer by the best admitted score on
/// every difficulty (`search.rs`'s `proposer_loop_answer`), so any positive bonus makes a
/// winning declare outrank the neutral decline there; the magnitude matters only where the
/// scorer folds the policy into a wider score (beam interior nodes, rollout priors).
///
/// The symmetric losing case is a `Reject` (`-inf`), which is temperature- AND weight-IMMUNE
/// (`-inf * 0.1 == -inf * 0.35 == -inf`; `exp(-inf / T) == 0` for every T > 0) — no difficulty
/// ever throws the game away.
fn default_loop_shortcut_winning_declare_bonus() -> f64 {
    8.0
}

fn default_lethality_tapout_penalty() -> f64 {
    -2.5
}
/// CR 305.2 + CR 701.21a: a land is the costliest ordinary permanent to give
/// up, because the land drop that replaces it is rate-limited to one per turn.
///
/// Strictly above `strategy_helpers::NONCREATURE_SACRIFICE_CAP` (4.0) — at the
/// former value of 4.0 a land merely TIED any permanent of mana value 4 or
/// more, and every consumer sorts stably, so the tie was broken by enumeration
/// order and the land was sacrificed whenever it happened to be listed first.
/// The land-vs-nonland ORDER is now carried by `strategy_helpers::SacrificeTier`
/// rather than by this gap, which a CMA-ES run could close at any time; this
/// number is a within-class weight.
///
/// **CR 305.4 — the rate-limit rationale above is FALSE on one of this penalty's
/// call sites, and that is a known mispricing, not an oversight.** CR 305.4:
/// "Effects may also allow players to 'put' lands onto the battlefield. This isn't
/// the same as 'playing a land' and doesn't count as a land played during the
/// current turn." A fetchland *puts* its replacement onto the battlefield, so
/// sacrificing it consumes no land drop and the CR 305.2 rationale does not apply.
/// `self_cost::sacrifice_leaf_cost` short-circuits on `TargetFilter::SelfRef` and
/// charges this full penalty to a land that sacrifices itself, so the AI
/// under-activates fetchland-shaped abilities. Discounting that path is an
/// unmeasured behaviour change and is deferred, NOT blocked on missing
/// infrastructure: `policies::fetch_land_patience` (which cites CR 305.4 for the
/// same reason) already carries the predicates — see the note at
/// `self_cost::sacrifice_leaf_cost`.
fn default_sacrifice_land_penalty() -> f64 {
    4.5
}

fn default_devotion_pip_progress() -> f64 {
    0.35
}

fn default_devotion_god_activation() -> f64 {
    2.5
}
fn default_draw_payoff_bonus() -> f64 {
    0.6
}
fn default_vehicle_deployment_bonus() -> f64 {
    0.5
}
fn default_cost_reduction_deploy_bonus() -> f64 {
    0.2
}
fn default_cost_reduction_defer_penalty() -> f64 {
    -0.25
}
fn default_discard_payoff_bonus() -> f64 {
    0.6
}
fn default_sacrifice_token_cost() -> f64 {
    0.5
}
fn default_evasion_removal_bonus_mult() -> f64 {
    0.4
}
fn default_recursion_destroy_penalty() -> f64 {
    -1.5
}
fn default_death_trigger_destroy_penalty() -> f64 {
    -0.5
}
fn default_recursion_exile_bonus() -> f64 {
    1.0
}
fn default_wrath_overextend_penalty() -> f64 {
    -0.4
}
fn default_low_life_defensive_bonus() -> f64 {
    0.3
}
fn default_low_life_aggro_penalty() -> f64 {
    -0.3
}
fn default_card_advantage_behind_extra() -> f64 {
    0.15
}
fn default_counter_last_reservation_penalty() -> f64 {
    -1.5
}
fn default_tempo_curve_bonus() -> f64 {
    0.3
}
fn default_synergy_casting_bonus() -> f64 {
    0.25
}
fn default_threat_counter_tapout_penalty() -> f64 {
    -1.5
}
fn default_threat_wipe_overextend_penalty() -> f64 {
    -0.6
}
fn default_combo_progress_this_turn_bonus() -> f64 {
    15.0
}
fn default_combo_progress_next_turn_bonus() -> f64 {
    5.0
}
fn default_own_chalice_counter_penalty() -> f64 {
    -12.0
}
fn default_opponent_chalice_counter_penalty() -> f64 {
    -4.0
}
fn default_artifact_cost_payoff_bonus() -> f64 {
    0.5
}
fn default_deploy_artifact_bonus() -> f64 {
    0.2
}
fn default_lifegain_source_bonus() -> f64 {
    0.4
}
fn default_enchantment_cast_bonus() -> f64 {
    0.4
}
fn default_reanimation_cast_bonus() -> f64 {
    0.5
}
fn default_graveyard_enabler_bonus() -> f64 {
    0.3
}
fn default_deploy_equipment_bonus() -> f64 {
    0.3
}
fn default_equipment_payoff_cast_bonus() -> f64 {
    0.4
}
fn default_deploy_flicker_engine_bonus() -> f64 {
    0.4
}
fn default_etb_payoff_cast_bonus() -> f64 {
    0.3
}
fn default_mill_cast_bonus() -> f64 {
    0.5
}
fn default_energy_cast_bonus() -> f64 {
    0.5
}

/// Policy penalty fields present in the active CMA-ES `--group penalties`
/// vector. Adding a `PolicyPenalties` field requires listing it here or in
/// `UNTUNED_POLICY_PENALTY_FIELDS` with a reason.
pub const ACTIVE_POLICY_PENALTY_FIELDS: &[&str] = &[
    "redundant_removal_penalty",
    "redundant_damage_penalty",
    "gift_card_penalty",
    "gift_treasure_penalty",
    "gift_food_penalty",
    "gift_fish_penalty",
    "worthy_target_threshold",
    "overkill_base_penalty",
    "removal_quality_mismatch",
    "bounce_token_bonus",
    "bounce_cheap_discount",
    "bounce_expensive_bonus_per_mv",
    "ward_cost_penalty_base",
    "pump_response_bonus",
    "lethal_burn_bonus",
    "protect_spell_bonus_mult",
    "lethality_tapout_penalty",
    "sacrifice_land_penalty",
    "sacrifice_token_cost",
    "evasion_removal_bonus_mult",
    "recursion_destroy_penalty",
    "recursion_exile_bonus",
    "death_trigger_destroy_penalty",
    "wrath_overextend_penalty",
    "low_life_defensive_bonus",
    "low_life_aggro_penalty",
    "card_advantage_behind_extra",
    "counter_last_reservation_penalty",
    "tempo_curve_bonus",
    "synergy_casting_bonus",
    "threat_counter_tapout_penalty",
    "threat_wipe_overextend_penalty",
    "combo_progress_this_turn_bonus",
    "combo_progress_next_turn_bonus",
    "own_chalice_counter_penalty",
    "opponent_chalice_counter_penalty",
];

/// Policy penalties intentionally not present in an active CMA-ES parameter
/// vector yet.
pub const UNTUNED_POLICY_PENALTY_FIELDS: &[(&str, &str)] = &[
    (
        "momir_curve_activation",
        "Momir's Madness schedule — the format has no ai-gate matchup coverage \
         (ai-duel is Commander-only), so the value is set from the format's own \
         logic rather than measured play and must not be handed to CMA-ES until \
         a Momir matchup exists to calibrate against.",
    ),
    (
        "momir_curve_x_on_schedule",
        "Momir's Madness schedule — same reason as momir_curve_activation: no \
         Momir matchup exists in the ai-gate suite to calibrate against.",
    ),
    (
        "gift_octopus_penalty",
        "CR 702.174i Octopus gift downside — one shipped card (Octomancer), a permanent \
         whose gift the downside policy does not see at cast; seeded between the card and \
         extra-turn penalties, and awaiting a paired-seed ai-gate calibration.",
    ),
    (
        "gift_extra_turn_penalty",
        "CR 702.174g extra-turn gift downside — one shipped card (Perch Protection); \
         seeded at the largest value the downside policy's band admits without its \
         pure-downside doubling saturating, and awaiting a paired-seed ai-gate \
         calibration.",
    ),
    (
        "devotion_pip_progress",
        "CR 700.5 per-pip devotion progress weight — awaiting a paired-seed ai-gate calibration.",
    ),
    (
        "devotion_god_activation",
        "CR 700.5 god-threshold-crossing swing weight — awaiting a paired-seed ai-gate calibration.",
    ),
    (
        "draw_payoff_bonus",
        "CR 121.1 per-engine draw-payoff weight — awaiting a paired-seed ai-gate calibration.",
    ),
    (
        "vehicle_deployment_bonus",
        "CR 702.122a crewable-Vehicle deployment weight — awaiting a paired-seed \
         ai-gate calibration.",
    ),
    (
        "cost_reduction_deploy_bonus",
        "CR 601.2f per-saved-mana deployment weight — awaiting a paired-seed ai-gate calibration.",
    ),
    (
        "cost_reduction_defer_penalty",
        "CR 601.2f sequencing nudge for casting past a cheaper unplayed reducer — \
         awaiting a paired-seed ai-gate calibration.",
    ),
    (
        "discard_payoff_bonus",
        "CR 701.9 per-engine discard-payoff weight — awaiting a paired-seed ai-gate calibration.",
    ),
    (
        "poison_clock_pressure",
        "CR 104.3d win-detector weight — a critical-band term whose magnitude is \
         load-bearing for correctness, not taste. Promote to ACTIVE only with a \
         paired-seed ai-gate calibration.",
    ),
    (
        "graveyard_types_progress",
        "CR 205.2a delirium-threshold progress weight — awaiting a paired-seed \
         ai-gate calibration before promotion to ACTIVE.",
    ),
    (
        "artifact_cost_payoff_bonus",
        "new ArtifactSynergyPolicy knob; awaiting a paired-seed ai-gate calibration before joining the CMA-ES vector",
    ),
    (
        "deploy_artifact_bonus",
        "new ArtifactSynergyPolicy knob; awaiting a paired-seed ai-gate calibration before joining the CMA-ES vector",
    ),
    (
        "enchantment_cast_bonus",
        "new EnchantmentsPayoffPolicy knob; awaiting a paired-seed ai-gate calibration before joining the CMA-ES vector",
    ),
    (
        "lifegain_source_bonus",
        "new LifegainPayoffPolicy knob; awaiting a paired-seed ai-gate calibration before joining the CMA-ES vector",
    ),
    (
        "reanimation_cast_bonus",
        "new ReanimatorPayoffPolicy knob; awaiting a paired-seed ai-gate calibration before joining the CMA-ES vector",
    ),
    (
        "graveyard_enabler_bonus",
        "new ReanimatorPayoffPolicy knob; awaiting a paired-seed ai-gate calibration before joining the CMA-ES vector",
    ),
    (
        "deploy_equipment_bonus",
        "new EquipmentPayoffPolicy knob; awaiting a paired-seed ai-gate calibration before joining the CMA-ES vector",
    ),
    (
        "equipment_payoff_cast_bonus",
        "new EquipmentPayoffPolicy knob; awaiting a paired-seed ai-gate calibration before joining the CMA-ES vector",
    ),
    (
        "deploy_flicker_engine_bonus",
        "new BlinkPayoffPolicy knob; awaiting a paired-seed ai-gate calibration before joining the CMA-ES vector",
    ),
    (
        "etb_payoff_cast_bonus",
        "new BlinkPayoffPolicy knob; awaiting a paired-seed ai-gate calibration before joining the CMA-ES vector",
    ),
    (
        "mill_cast_bonus",
        "new MillPayoffPolicy knob; awaiting a paired-seed ai-gate calibration before joining the CMA-ES vector",
    ),
    (
        "energy_cast_bonus",
        "new EnergyPayoffPolicy knob; awaiting a paired-seed ai-gate calibration before joining the CMA-ES vector",
    ),
    (
        "wasted_cast_penalty",
        "AntiSelfHarmPolicy magnitude lifted from a raw literal (value-preserving); awaiting a paired-seed ai-gate calibration before joining the CMA-ES vector",
    ),
    (
        "untap_own_tapped_bonus",
        "AntiSelfHarmPolicy magnitude lifted from a raw literal (value-preserving); awaiting a paired-seed ai-gate calibration before joining the CMA-ES vector",
    ),
    (
        "untap_opponent_tapped_penalty",
        "AntiSelfHarmPolicy magnitude lifted from a raw literal (value-preserving); awaiting a paired-seed ai-gate calibration before joining the CMA-ES vector",
    ),
    (
        "untap_untapped_penalty",
        "AntiSelfHarmPolicy magnitude lifted from a raw literal (value-preserving); awaiting a paired-seed ai-gate calibration before joining the CMA-ES vector",
    ),
    (
        "tapped_removal_no_urgency_penalty",
        "AntiSelfHarmPolicy magnitude lifted from a raw literal (value-preserving); awaiting a paired-seed ai-gate calibration before joining the CMA-ES vector",
    ),
    (
        "self_cost_pay_life_per_point",
        "new SelfCostValuePolicy knob; awaiting a paired-seed ai-gate calibration before joining the CMA-ES vector",
    ),
    (
        "self_cost_discard_per_card",
        "new SelfCostValuePolicy knob; awaiting a paired-seed ai-gate calibration before joining the CMA-ES vector",
    ),
    (
        "self_cost_exile_graveyard_per_card",
        "new SelfCostValuePolicy knob; awaiting a paired-seed ai-gate calibration before joining the CMA-ES vector",
    ),
    (
        "cycling_patience_penalty",
        "CyclingDisciplinePolicy one-card-equivalent value cancels the generic +1 activation prior; explicitly untuned pending broader paired-seed calibration",
    ),
    (
        "cycling_needed_land_penalty",
        "CyclingDisciplinePolicy sole-needed-land value occupies the finite strong band; explicitly untuned pending broader paired-seed calibration",
    ),
    (
        "payment_selection_needed_land_penalty",
        "PaymentSelectionPolicy retains the final playable hand land at the authoritative PayCost selection boundary; awaiting paired-seed ai-gate calibration before joining the CMA-ES vector",
    ),
    (
        "sacrifice_needed_land_penalty",
        "SacrificeValuePolicy land guard at PayCost{Sacrifice}/WardSacrificeChoice; its magnitude is pinned strictly above NONCREATURE_SACRIFICE_CAP by invariant test, so CMA-ES must not be free to train it under that floor — the exposure this knob exists to close",
    ),
    (
        "crew_no_immediate_use_penalty",
        "CrewTimingPolicy timing guard; awaiting paired-seed ai-gate calibration before joining the CMA-ES vector",
    ),
    (
        "combat_withdrawal_futile_penalty",
        "CombatWithdrawalPolicy exact-combat rescue guard; awaiting paired-seed ai-gate calibration before joining the CMA-ES vector",
    ),
    (
        "self_cost_counter_replacement_prevented_penalty",
        "SelfCostValuePolicy replacement-aware counter-replenishment guard; awaiting paired-seed ai-gate calibration before joining the CMA-ES vector",
    ),
    (
        "loop_shortcut_winning_declare_bonus",
        "LoopShortcutPolicy band selector for a game-deciding CR 104.2a crown; deliberately kept OUT of the CMA-ES penalties vector — win-rate gradients from games that never reach a WaitingFor::LoopShortcut node would tune a win-detector into noise",
    ),
    (
        "graveyard_authority_finality_cost",
        "GraveyardAuthorityPolicy announcement weight; no paired-seed calibration yet: the duel suite rarely raises a multi-permission graveyard menu, so ai-gate carries little gradient for it",
    ),
    (
        "graveyard_authority_slot_per_demand",
        "GraveyardAuthorityPolicy announcement weight; no paired-seed calibration yet: the duel suite rarely raises a multi-permission graveyard menu, so ai-gate carries little gradient for it",
    ),
    (
        "graveyard_authority_slot_cap",
        "GraveyardAuthorityPolicy announcement weight; no paired-seed calibration yet: the duel suite rarely raises a multi-permission graveyard menu, so ai-gate carries little gradient for it",
    ),
    (
        "graveyard_authority_idle_slot",
        "GraveyardAuthorityPolicy announcement weight; no paired-seed calibration yet: the duel suite rarely raises a multi-permission graveyard menu, so ai-gate carries little gradient for it",
    ),
    (
        "graveyard_authority_destination",
        "GraveyardAuthorityPolicy announcement weight; no paired-seed calibration yet: the duel suite rarely raises a multi-permission graveyard menu, so ai-gate carries little gradient for it",
    ),
    (
        "creature_type_presence_unit",
        "CreatureTypeChoicePolicy per-member census weight; no paired-seed calibration — the duel suite never raises a creature-type prompt, so ai-gate carries no gradient for it",
    ),
    (
        "creature_type_tribe_bonus",
        "CreatureTypeChoicePolicy dominant-tribe tiebreak; must stay strictly below creature_type_presence_unit, and no paired-seed calibration exists — the duel suite never raises a creature-type prompt",
    ),
    (
        "reveal_until_name_choice_weight",
        "RevealUntilNameChoicePolicy name weight; load-bearing for correctness (a wrong name exiles the library and loses the game), and the duel suite never raises a Demonic Consultation name prompt, so ai-gate carries no gradient for it",
    ),
    (
        "land_color_demand_unit",
        "LandSequencingPolicy per-unmet-color fixing weight; land sequencing moves duel trajectories, so promotion needs a paired-seed ai-gate run read for land-count curves rather than a win-rate delta alone",
    ),
    (
        "land_tempo_rider_penalty",
        "LandSequencingPolicy enters-tapped / unless-pay rider cost; must stay strictly above land_color_demand_unit's capped maximum and strictly below the module's BOUNCE_DEPRIORITIZE, and no paired-seed ai-gate calibration exists for it yet",
    ),
    (
        "self_cost_material_life",
        "veto threshold, not a rate — SelfCostValuePolicy's trivial-payoff materiality bound is a life COUNT in i32, so the continuous [-15.0, 15.0] penalties vector CMA-ES optimizes cannot carry it at all; promotion would need a discrete search, not a paired-seed rerun",
    ),
];

/// Full AI configuration combining difficulty, search, and evaluation settings.
#[derive(Debug, Clone)]
pub struct AiConfig {
    pub difficulty: AiDifficulty,
    pub temperature: f64,
    pub profile: AiProfile,
    /// Whether the AI plans multi-action plays within a turn before scoring
    /// single candidates — today, the certified lethal burn-line search
    /// (`crate::reach`). Off only for the near-random `VeryEasy` preset.
    pub play_lookahead: bool,
    pub combat_lookahead: bool,
    pub search: SearchConfig,
    pub weights: EvalWeightSet,
    pub keyword_bonuses: KeywordBonuses,
    pub archetype_multipliers: ArchetypeMultipliers,
    pub policy_penalties: PolicyPenalties,
    pub execution_mode: ExecutionMode,
    /// Number of players in the game (used for search budget scaling).
    pub player_count: u8,
}

impl Default for AiConfig {
    fn default() -> Self {
        create_config(AiDifficulty::Medium, Platform::Native)
    }
}

/// Create an AI configuration for the given difficulty and platform.
///
/// Six presets scale from random play (VeryEasy) to competitive Commander (CEDH).
/// WASM platform reduces search budgets to fit within browser constraints.
pub fn create_config(difficulty: AiDifficulty, platform: Platform) -> AiConfig {
    let (temperature, profile, play_lookahead, combat_lookahead, search) = match difficulty {
        AiDifficulty::VeryEasy => (
            4.0,
            AiProfile {
                risk_tolerance: 0.9,
                interaction_patience: 0.2,
                stabilize_bias: 0.8,
                ..AiProfile::default()
            },
            false,
            false,
            SearchConfig {
                enabled: false,
                max_depth: 0,
                max_nodes: 0,
                max_branching: 5,
                planner_mode: PlannerMode::BeamOnly,
                rollout_depth: 0,
                rollout_samples: 0,
                opponent_model: OpponentModel::DeterministicBestReply,
                time_budget_ms: AI_SEARCH_TIME_BUDGET_MS,
                threat_awareness: ThreatAwareness::None,
                projection_min_budget_ms: 0,
                determinization_samples: 0,
            },
        ),
        AiDifficulty::Easy => (
            2.0,
            AiProfile {
                risk_tolerance: 0.8,
                interaction_patience: 0.4,
                stabilize_bias: 0.9,
                ..AiProfile::default()
            },
            true,
            false,
            SearchConfig {
                enabled: false,
                max_depth: 0,
                max_nodes: 0,
                max_branching: 5,
                planner_mode: PlannerMode::BeamOnly,
                rollout_depth: 0,
                rollout_samples: 0,
                opponent_model: OpponentModel::DeterministicBestReply,
                time_budget_ms: AI_SEARCH_TIME_BUDGET_MS,
                threat_awareness: ThreatAwareness::None,
                projection_min_budget_ms: 0,
                determinization_samples: 0,
            },
        ),
        AiDifficulty::Medium => (
            1.0,
            AiProfile {
                risk_tolerance: 0.65,
                interaction_patience: 0.7,
                stabilize_bias: 1.0,
                combat_ev_model: CombatEvModel::DownsideWeighted,
                ..AiProfile::default()
            },
            true,
            false,
            SearchConfig {
                enabled: true,
                max_depth: 2,
                max_nodes: 24,
                max_branching: 5,
                planner_mode: PlannerMode::BeamPlusRollout,
                rollout_depth: 1,
                rollout_samples: 1,
                opponent_model: OpponentModel::DeterministicBestReply,
                time_budget_ms: AI_SEARCH_TIME_BUDGET_MS,
                threat_awareness: ThreatAwareness::ArchetypeOnly,
                projection_min_budget_ms: 2000,
                // K=0: perfect-information search. Product decision 2026-07-18 —
                // all search tiers ship the strength floor; determinized sampling
                // (K>0) remains config-reachable for experiments/measurement but
                // cost the ladder its monotonicity when shipped (see
                // .agents/ai-strength/u1-all-tiers-cheat/PLAN.md).
                determinization_samples: 0,
            },
        ),
        AiDifficulty::Hard => (
            0.5,
            AiProfile {
                risk_tolerance: 0.55,
                interaction_patience: 0.9,
                stabilize_bias: 1.1,
                combat_ev_model: CombatEvModel::DownsideWeighted,
                ..AiProfile::default()
            },
            true,
            false,
            SearchConfig {
                enabled: true,
                max_depth: 3,
                max_nodes: 48,
                max_branching: 5,
                planner_mode: PlannerMode::BeamPlusRollout,
                rollout_depth: 2,
                rollout_samples: 1,
                opponent_model: OpponentModel::ThreatWeightedReply,
                time_budget_ms: AI_SEARCH_TIME_BUDGET_MS,
                threat_awareness: ThreatAwareness::Full,
                projection_min_budget_ms: 2000,
                // K=0: perfect-information search. Product decision 2026-07-18 —
                // all search tiers ship the strength floor; determinized sampling
                // (K>0) remains config-reachable for experiments/measurement but
                // cost the ladder its monotonicity when shipped (see
                // .agents/ai-strength/u1-all-tiers-cheat/PLAN.md).
                determinization_samples: 0,
            },
        ),
        AiDifficulty::VeryHard => (
            0.3,
            AiProfile {
                risk_tolerance: 0.45,
                // NOT 1.0, and the difference is load-bearing: the wasted-mana
                // penalty in `policies/mana_efficiency.rs` scales with
                // `1.0 - interaction_patience`, so a preset that ships exactly
                // 1.0 switches that policy off for itself. See
                // `no_preset_disables_the_wasted_mana_penalty`.
                interaction_patience: 0.7,
                stabilize_bias: 1.2,
                combat_ev_model: CombatEvModel::DownsideWeighted,
                ..AiProfile::default()
            },
            true,
            false,
            SearchConfig {
                enabled: true,
                max_depth: 3,
                max_nodes: 64,
                max_branching: 5,
                planner_mode: PlannerMode::BeamPlusRollout,
                rollout_depth: 2,
                rollout_samples: 2,
                opponent_model: OpponentModel::ThreatWeightedReply,
                time_budget_ms: AI_SEARCH_TIME_BUDGET_MS,
                threat_awareness: ThreatAwareness::Full,
                projection_min_budget_ms: 2000,
                // K=0: perfect-information search. Product decision 2026-07-18 —
                // all search tiers ship the strength floor; determinized sampling
                // (K>0) remains config-reachable for experiments/measurement but
                // cost the ladder its monotonicity when shipped (see
                // .agents/ai-strength/u1-all-tiers-cheat/PLAN.md).
                determinization_samples: 0,
            },
        ),
        AiDifficulty::CEDH => (
            0.2,
            AiProfile {
                risk_tolerance: 0.4,
                // See the note on VeryHard: 1.0 zeroes the wasted-mana penalty.
                interaction_patience: 0.7,
                stabilize_bias: 1.2,
                combat_ev_model: CombatEvModel::DownsideWeighted,
                ..AiProfile::default()
            },
            true, // play_lookahead
            true, // combat_lookahead — cEDH is the first tier to enable this
            SearchConfig {
                enabled: true,
                max_depth: 3,
                max_nodes: 96,
                max_branching: 5,
                planner_mode: PlannerMode::BeamPlusRollout,
                rollout_depth: 2,
                rollout_samples: 2,
                opponent_model: OpponentModel::ThreatWeightedReply,
                time_budget_ms: AI_SEARCH_TIME_BUDGET_MS,
                threat_awareness: ThreatAwareness::Full,
                // == AI_SEARCH_TIME_BUDGET_MS: projections only at turn start,
                // before nodes consume the budget
                projection_min_budget_ms: 1500,
                // K=0: perfect-information search. Product decision 2026-07-18 —
                // all search tiers ship the strength floor; determinized sampling
                // (K>0) remains config-reachable for experiments/measurement but
                // cost the ladder its monotonicity when shipped (see
                // .agents/ai-strength/u1-all-tiers-cheat/PLAN.md).
                determinization_samples: 0,
            },
        ),
    };

    let mut config = AiConfig {
        difficulty,
        temperature,
        profile,
        play_lookahead,
        combat_lookahead,
        search,
        weights: EvalWeightSet::learned(),
        keyword_bonuses: KeywordBonuses::default(),
        archetype_multipliers: ArchetypeMultipliers::default(),
        policy_penalties: PolicyPenalties::default(),
        execution_mode: ExecutionMode::Interactive,
        player_count: 2,
    };

    // WASM platform constraints: reduce search budgets. AI computation runs in
    // a Web Worker so it does not block the UI thread. Budgets are reduced via
    // `max_depth` / `max_nodes` / `rollout_depth`. The wall-clock deadline
    // remains live on WASM per `AI_SEARCH_TIME_BUDGET_MS` (the single source of
    // truth, applied across all difficulties and platforms): it caps
    // user-visible latency on slow browser hardware and is load-bearing for
    // `can_afford_projection`'s projection throttle (`policies/context.rs`),
    // which treats a missing deadline as "always affordable" and would otherwise
    // run uncached ~1.5s multi-turn projections on every decision.
    if platform == Platform::Wasm {
        config.search.max_depth = config.search.max_depth.min(2);
        config.search.max_nodes = config.search.max_nodes * 2 / 3;
        config.search.rollout_depth = config.search.rollout_depth.min(2);
    }

    config
}

impl AiConfig {
    /// Return a copy of this config with measurement mode enabled: wall-clock
    /// deadlines are disabled and search is bounded solely by `max_nodes` /
    /// `max_depth`. Used by integration tests and `ai-duel` regression runs to
    /// eliminate wall-clock flake. Production and benchmarks leave this off.
    pub fn into_measurement(mut self, seed: u64) -> Self {
        self.execution_mode = ExecutionMode::Measurement { seed };
        self
    }
}

/// Create an AI configuration scaled for the given player count.
/// Reduces search depth and budget as player count grows:
/// - 2 players: unchanged
/// - 3-4 players: max depth 2, reduced node budget (paranoid search)
/// - 5-6 players: max depth 1, heuristic-heavy (or search disabled)
pub fn create_config_for_players(
    difficulty: AiDifficulty,
    platform: Platform,
    player_count: u8,
) -> AiConfig {
    let mut config = create_config(difficulty, platform);
    config.player_count = player_count;

    match player_count {
        0..=2 => {} // No scaling needed
        3..=4 => match difficulty.pod_scaling() {
            PodScaling::PodCalibrated => {}
            PodScaling::ScaleWithSeats => {
                // Paranoid search: cap depth at 2, reduce budget
                config.search.max_depth = config.search.max_depth.min(2);
                config.search.max_nodes = config.search.max_nodes * 2 / 3;
                config.search.max_branching = config.search.max_branching.min(4);
                config.search.rollout_depth = config.search.rollout_depth.min(1);
            }
        },
        _ => {
            // 5-6+ players: heuristic-only or minimal search
            if config.difficulty <= AiDifficulty::Medium {
                config.search.enabled = false;
            } else {
                config.search.max_depth = 1;
                config.search.max_nodes /= 3;
                config.search.max_branching = config.search.max_branching.min(3);
                config.search.rollout_depth = config.search.rollout_depth.min(1);
            }
        }
    }

    config
}

#[cfg(test)]
mod tests {
    /// No shipped preset may set `interaction_patience` to 1.0.
    ///
    /// The wasted-mana penalty in `policies::mana_efficiency` scales with
    /// `1.0 - interaction_patience`. That contract is deliberate — a caller that
    /// asks for maximum patience is asking for the penalty to go away, and
    /// `high_patience_reduces_penalty` pins it. The problem is a *preset* taking
    /// that exit: with the factor at zero, passing the turn with every land
    /// untapped scores exactly the same as passing with none, so nothing in the
    /// score opposes holding up mana forever. `VeryHard` and `CEDH` shipped 1.0
    /// and never committed a threat against a removal-dense opponent.
    ///
    /// Measured (v0.88.0, `Platform::Wasm`, blue control mirror, 30 paired games
    /// per cell, `Medium` on the other seat), varying only this field on
    /// `VeryHard`:
    ///
    /// | `interaction_patience` | creatures on board | record |
    /// |---|---|---|
    /// | 1.0 (old preset) | 0.3 | 7–23 |
    /// | 0.7 | 0.6 | 10–20 |
    /// | 0.4 | 0.6 | 10–20 |
    /// | 0.2 | 0.6 | 10–20 |
    ///
    /// A step, not a curve: the penalty does not need to be large, it needs to
    /// exist — it only breaks the tie between "cast the threat" and "pass". 0.7
    /// is therefore the smallest departure that clears zero among the values
    /// measured. For scale, in that same mirror `Easy` beat the old `VeryHard`
    /// 25–5.
    #[test]
    fn no_preset_disables_the_wasted_mana_penalty() {
        for difficulty in ACCEPTED_DIFFICULTY_LABELS
            .iter()
            .copied()
            .map(AiDifficulty::from_label)
        {
            let config = create_config(difficulty, Platform::Native);
            assert!(
                config.profile.interaction_patience < 1.0,
                "{difficulty:?} ships interaction_patience = {}, which zeroes the wasted-mana penalty",
                config.profile.interaction_patience
            );
        }
    }

    use super::*;

    #[test]
    fn for_bracket_is_total_and_exact() {
        assert_eq!(
            AiDifficulty::for_bracket(CommanderBracketTier::Exhibition),
            AiDifficulty::Easy
        );
        assert_eq!(
            AiDifficulty::for_bracket(CommanderBracketTier::Core),
            AiDifficulty::Medium
        );
        assert_eq!(
            AiDifficulty::for_bracket(CommanderBracketTier::Upgraded),
            AiDifficulty::Hard
        );
        assert_eq!(
            AiDifficulty::for_bracket(CommanderBracketTier::Optimized),
            AiDifficulty::VeryHard
        );
        assert_eq!(
            AiDifficulty::for_bracket(CommanderBracketTier::Cedh),
            AiDifficulty::CEDH
        );
    }

    #[test]
    fn cedh_mode_still_yields_cedh_difficulty() {
        assert_eq!(
            AiDifficulty::for_bracket(CommanderBracketTier::Cedh),
            AiDifficulty::CEDH
        );
    }

    #[test]
    fn very_easy_has_high_temperature() {
        let config = create_config(AiDifficulty::VeryEasy, Platform::Native);
        assert_eq!(config.temperature, 4.0);
        assert!(config.profile.risk_tolerance > 0.8);
        assert!(!config.search.enabled);
        assert!(!config.play_lookahead);
    }

    #[test]
    fn easy_has_play_lookahead() {
        let config = create_config(AiDifficulty::Easy, Platform::Native);
        assert_eq!(config.temperature, 2.0);
        assert!(config.profile.interaction_patience < 0.5);
        assert!(config.play_lookahead);
        assert!(!config.search.enabled);
    }

    #[test]
    fn medium_enables_search() {
        let config = create_config(AiDifficulty::Medium, Platform::Native);
        assert_eq!(config.temperature, 1.0);
        assert!(config.search.enabled);
        assert_eq!(config.search.planner_mode, PlannerMode::BeamPlusRollout);
        assert!(config.profile.interaction_patience >= 0.7);
        assert_eq!(config.search.max_depth, 2);
        assert_eq!(config.search.max_nodes, 24);
        assert_eq!(config.search.rollout_depth, 1);
        // Every shipped preset is perfect-information search (K=0); Medium is no
        // longer a special "floor" but the universal setting (product decision
        // 2026-07-18).
        assert_eq!(config.search.determinization_samples, 0);
    }

    #[test]
    fn hard_increases_depth() {
        let config = create_config(AiDifficulty::Hard, Platform::Native);
        assert_eq!(config.temperature, 0.5);
        assert!(config.profile.stabilize_bias > 1.0);
        assert_eq!(config.search.max_depth, 3);
        assert_eq!(config.search.max_nodes, 48);
        assert_eq!(config.search.rollout_depth, 2);
        // Hard ships perfect-information search (K=0) like every tier.
        assert_eq!(config.search.determinization_samples, 0);
    }

    #[test]
    fn very_hard_is_deeper_and_more_deterministic() {
        let config = create_config(AiDifficulty::VeryHard, Platform::Native);
        assert!(config.temperature < 0.5);
        assert_eq!(config.search.planner_mode, PlannerMode::BeamPlusRollout);
        assert_eq!(config.search.max_depth, 3);
        assert_eq!(config.search.max_nodes, 64);
        assert_eq!(config.search.max_branching, 5);
        assert_eq!(config.search.rollout_samples, 2);
        assert_eq!(config.search.determinization_samples, 0);
    }

    #[test]
    fn wasm_reduces_budgets() {
        let native = create_config(AiDifficulty::Hard, Platform::Native);
        let wasm = create_config(AiDifficulty::Hard, Platform::Wasm);

        assert!(wasm.search.max_depth <= 2);
        assert!(wasm.search.max_nodes < native.search.max_nodes);
        assert!(wasm.search.rollout_depth <= native.search.rollout_depth);
        assert_eq!(wasm.search.determinization_samples, 0);
    }

    #[test]
    fn all_search_tiers_ship_perfect_information() {
        // Product decision 2026-07-18: every shipped preset is K=0 (perfect-info
        // "strength floor") on every platform and player count. K>0 is an
        // experiment/measurement knob only — the ensemble machinery is covered by
        // search.rs ensemble tests, which set K manually.
        for diff in [
            AiDifficulty::VeryEasy,
            AiDifficulty::Easy,
            AiDifficulty::Medium,
            AiDifficulty::Hard,
            AiDifficulty::VeryHard,
            AiDifficulty::CEDH,
        ] {
            for platform in [Platform::Native, Platform::Wasm] {
                for players in [2u8, 4, 6] {
                    let c = create_config_for_players(diff, platform, players);
                    assert_eq!(
                        c.search.determinization_samples, 0,
                        "{diff:?}/{platform:?}/{players}p"
                    );
                }
            }
        }
    }

    #[test]
    fn wasm_very_hard_reduces_depth() {
        let config = create_config(AiDifficulty::VeryHard, Platform::Wasm);
        assert_eq!(config.search.max_depth, 2);
        assert_eq!(config.search.planner_mode, PlannerMode::BeamPlusRollout);
    }

    #[test]
    fn all_difficulties_have_valid_configs() {
        let difficulties = [
            AiDifficulty::VeryEasy,
            AiDifficulty::Easy,
            AiDifficulty::Medium,
            AiDifficulty::Hard,
            AiDifficulty::VeryHard,
            AiDifficulty::CEDH,
        ];
        for diff in &difficulties {
            let config = create_config(*diff, Platform::Native);
            assert!(config.temperature > 0.0);
            assert_eq!(config.difficulty, *diff);
        }
    }

    #[test]
    fn default_config_is_medium_native() {
        let config = AiConfig::default();
        assert_eq!(config.difficulty, AiDifficulty::Medium);
    }

    #[test]
    fn four_player_caps_depth_at_two() {
        let config = create_config_for_players(AiDifficulty::Hard, Platform::Native, 4);
        assert!(config.search.max_depth <= 2);
        assert!(config.search.enabled);
        assert_eq!(config.search.planner_mode, PlannerMode::BeamPlusRollout);
    }

    #[test]
    fn four_player_reduces_budget() {
        let base = create_config(AiDifficulty::Hard, Platform::Native);
        let scaled = create_config_for_players(AiDifficulty::Hard, Platform::Native, 4);
        assert!(scaled.search.max_nodes < base.search.max_nodes);
    }

    #[test]
    fn six_player_medium_disables_search() {
        let config = create_config_for_players(AiDifficulty::Medium, Platform::Native, 6);
        assert!(!config.search.enabled);
    }

    #[test]
    fn six_player_hard_uses_depth_one() {
        let config = create_config_for_players(AiDifficulty::Hard, Platform::Native, 6);
        assert!(config.search.enabled);
        assert_eq!(config.search.max_depth, 1);
    }

    #[test]
    fn four_player_very_hard_reduces_budget() {
        let base = create_config(AiDifficulty::VeryHard, Platform::Native);
        let config = create_config_for_players(AiDifficulty::VeryHard, Platform::Native, 4);
        assert_eq!(config.search.planner_mode, PlannerMode::BeamPlusRollout);
        assert!(config.search.max_nodes < base.search.max_nodes);
    }

    #[test]
    fn two_player_unchanged() {
        let base = create_config(AiDifficulty::Medium, Platform::Native);
        let scaled = create_config_for_players(AiDifficulty::Medium, Platform::Native, 2);
        assert_eq!(base.search.max_depth, scaled.search.max_depth);
        assert_eq!(base.search.max_nodes, scaled.search.max_nodes);
    }

    #[test]
    fn wasm_and_player_scaling_compound() {
        let config = create_config_for_players(AiDifficulty::Hard, Platform::Wasm, 4);
        // WASM caps at depth 2, then 4-player also caps at 2
        assert!(config.search.max_depth <= 2);
        // Both WASM and 4-player reduce nodes
        let native_2p = create_config(AiDifficulty::Hard, Platform::Native);
        assert!(config.search.max_nodes < native_2p.search.max_nodes);
    }

    #[test]
    fn player_count_stored_in_config() {
        let config = create_config_for_players(AiDifficulty::Medium, Platform::Native, 4);
        assert_eq!(config.player_count, 4);
    }

    #[test]
    fn ai_difficulty_serde_roundtrips() {
        for diff in [
            AiDifficulty::VeryEasy,
            AiDifficulty::Easy,
            AiDifficulty::Medium,
            AiDifficulty::Hard,
            AiDifficulty::VeryHard,
            AiDifficulty::CEDH,
        ] {
            let json = serde_json::to_string(&diff).unwrap();
            let parsed: AiDifficulty = serde_json::from_str(&json).unwrap();
            assert_eq!(diff, parsed);
        }
    }

    #[test]
    fn from_label_maps_every_difficulty_including_cedh() {
        // The transport layers (WASM, Tauri, CLI) all route difficulty strings
        // through this one mapping; a missing arm silently downgrades a preset.
        assert_eq!(AiDifficulty::from_label("VeryEasy"), AiDifficulty::VeryEasy);
        assert_eq!(AiDifficulty::from_label("Easy"), AiDifficulty::Easy);
        assert_eq!(AiDifficulty::from_label("Medium"), AiDifficulty::Medium);
        assert_eq!(AiDifficulty::from_label("Hard"), AiDifficulty::Hard);
        assert_eq!(AiDifficulty::from_label("VeryHard"), AiDifficulty::VeryHard);
        // The cEDH bug: "CEDH" must not fall through to Medium.
        assert_eq!(AiDifficulty::from_label("CEDH"), AiDifficulty::CEDH);
        // Case-insensitive (matches the lobby's case-insensitive "cedh" checks).
        assert_eq!(AiDifficulty::from_label("cedh"), AiDifficulty::CEDH);
        assert_eq!(AiDifficulty::from_label("cEDH"), AiDifficulty::CEDH);
        // Surrounding whitespace from transport/config boundaries is trimmed.
        assert_eq!(AiDifficulty::from_label("  CEDH  "), AiDifficulty::CEDH);
        // The CEDH preset actually engages, not the Medium fallback.
        assert_eq!(
            create_config(AiDifficulty::from_label("CEDH"), Platform::Native)
                .search
                .max_nodes,
            96
        );
        // Unknown labels fall back to Medium.
        assert_eq!(AiDifficulty::from_label("nonsense"), AiDifficulty::Medium);
    }

    #[test]
    fn accepted_difficulty_labels_round_trip_through_from_label() {
        for label in ACCEPTED_DIFFICULTY_LABELS {
            assert_eq!(
                &format!("{:?}", AiDifficulty::from_label(label)),
                label,
                "{label} does not round-trip through from_label"
            );
        }
    }

    #[test]
    fn every_difficulty_variant_appears_in_accepted_labels() {
        // The reverse direction of the round-trip test above: every enum variant
        // must be a listed accepted label (and round-trip back). Two layers keep
        // this honest: the wildcard-free `label_of` match fails to compile when a
        // variant is added until it is given a label, and the `all.len()` vs
        // label-count assertion at the end catches an `all` array (or label list)
        // that drifts out of step. `all` itself is hand-maintained — nothing
        // forces a new variant into it except that final length check failing.
        fn label_of(d: AiDifficulty) -> &'static str {
            match d {
                AiDifficulty::VeryEasy => "VeryEasy",
                AiDifficulty::Easy => "Easy",
                AiDifficulty::Medium => "Medium",
                AiDifficulty::Hard => "Hard",
                AiDifficulty::VeryHard => "VeryHard",
                AiDifficulty::CEDH => "CEDH",
            }
        }
        let all = [
            AiDifficulty::VeryEasy,
            AiDifficulty::Easy,
            AiDifficulty::Medium,
            AiDifficulty::Hard,
            AiDifficulty::VeryHard,
            AiDifficulty::CEDH,
        ];
        for d in all {
            let label = label_of(d);
            assert!(
                ACCEPTED_DIFFICULTY_LABELS.contains(&label),
                "{label} missing from ACCEPTED_DIFFICULTY_LABELS"
            );
            assert_eq!(
                AiDifficulty::from_label(label),
                d,
                "{label} does not round-trip back to its variant"
            );
        }
        // Catches an entry added to the label list without a matching variant
        // (the direction the per-variant loop above cannot see).
        assert_eq!(
            all.len(),
            ACCEPTED_DIFFICULTY_LABELS.len(),
            "variant count and accepted-label count diverged"
        );
    }

    #[test]
    fn cedh_preset_values() {
        let config = create_config(AiDifficulty::CEDH, Platform::Native);
        assert_eq!(config.difficulty, AiDifficulty::CEDH);
        assert_eq!(config.temperature, 0.2);
        assert_eq!(config.profile.risk_tolerance, 0.4);
        // 0.7, not 1.0: see `no_preset_disables_the_wasted_mana_penalty`.
        assert_eq!(config.profile.interaction_patience, 0.7);
        assert_eq!(config.profile.stabilize_bias, 1.2);
        assert!(config.play_lookahead);
        assert!(config.combat_lookahead);
        assert!(config.search.enabled);
        assert_eq!(config.search.max_depth, 3);
        assert_eq!(config.search.max_nodes, 96);
        assert_eq!(config.search.max_branching, 5);
        assert_eq!(config.search.rollout_depth, 2);
        assert_eq!(config.search.rollout_samples, 2);
        assert!(matches!(
            config.search.opponent_model,
            OpponentModel::ThreatWeightedReply
        ));
        assert!(matches!(
            config.search.threat_awareness,
            ThreatAwareness::Full
        ));
        assert_eq!(config.search.projection_min_budget_ms, 1500);
        assert_eq!(config.search.time_budget_ms, AI_SEARCH_TIME_BUDGET_MS);
        assert_eq!(config.search.determinization_samples, 0);
    }

    #[test]
    fn cedh_preset_wasm_caps_apply() {
        let config = create_config(AiDifficulty::CEDH, Platform::Wasm);
        assert_eq!(config.search.max_depth, 2); // capped from 3
        assert_eq!(config.search.max_nodes, 64); // 96 * 2/3
        assert_eq!(config.search.rollout_depth, 2);
    }

    #[test]
    fn cedh_skips_paranoid_scaling_at_4p() {
        let cfg = create_config_for_players(AiDifficulty::CEDH, Platform::Native, 4);
        assert_eq!(
            cfg.search.max_depth, 3,
            "cEDH must not be downgraded to depth 2 by paranoid scaling at 4p"
        );
        assert_eq!(
            cfg.search.max_nodes, 96,
            "cEDH must keep its native node budget at 4p"
        );
        assert_eq!(cfg.search.max_branching, 5);
        assert_eq!(cfg.search.rollout_depth, 2);
    }

    #[test]
    fn cedh_skips_paranoid_scaling_at_3p() {
        let cfg = create_config_for_players(AiDifficulty::CEDH, Platform::Native, 3);
        assert_eq!(
            cfg.search.max_depth, 3,
            "cEDH must not be downgraded at 3p any more than at 4p"
        );
        assert_eq!(cfg.search.max_nodes, 96);
        assert_eq!(cfg.search.max_branching, 5);
        assert_eq!(cfg.search.rollout_depth, 2);
    }

    #[test]
    fn veryhard_still_gets_paranoid_scaling_at_4p() {
        // Sanity: the scaling skip is cEDH-specific and doesn't affect VeryHard.
        let cfg = create_config_for_players(AiDifficulty::VeryHard, Platform::Native, 4);
        assert_eq!(
            cfg.search.max_depth, 2,
            "VeryHard should still be capped at 4p"
        );
    }

    /// Pod separation is NOT the 1v1 separation. At 4 seats VeryEasy and Easy remain
    /// search-disabled, so their caps are moot; the three search-enabled ScaleWithSeats
    /// rungs collapse to one depth/branching/rollout-depth shape distinguished only by
    /// node budget, while PodCalibrated CEDH keeps a full extra ply and 2.3x the nodes.
    /// A bracket→rung mapping measured 1v1 must be re-measured in a pod (P9's instrument)
    /// before it is believed.
    #[test]
    fn pod_scaling_collapses_every_scaled_rung_to_one_shape() {
        let expected = [
            (AiDifficulty::VeryEasy, (0, 0, 4, 0)),
            (AiDifficulty::Easy, (0, 0, 4, 0)),
            (AiDifficulty::Medium, (2, 16, 4, 1)),
            (AiDifficulty::Hard, (2, 32, 4, 1)),
            (AiDifficulty::VeryHard, (2, 42, 4, 1)),
            (AiDifficulty::CEDH, (3, 96, 5, 2)),
        ];
        let mut disabled_scaled = Vec::new();
        let mut enabled_scaled_nodes = Vec::new();
        let mut enabled_scaled_shape = None;

        for (difficulty, expected_budget) in expected {
            let config = create_config_for_players(difficulty, Platform::Native, 4);
            let budget = (
                config.search.max_depth,
                config.search.max_nodes,
                config.search.max_branching,
                config.search.rollout_depth,
            );
            assert_eq!(budget, expected_budget, "{difficulty:?}");

            if difficulty.pod_scaling() == PodScaling::ScaleWithSeats {
                if config.search.enabled {
                    let shape = (
                        config.search.max_depth,
                        config.search.max_branching,
                        config.search.rollout_depth,
                    );
                    assert_eq!(*enabled_scaled_shape.get_or_insert(shape), shape);
                    enabled_scaled_nodes.push(config.search.max_nodes);
                } else {
                    disabled_scaled.push((difficulty, budget));
                }
            }
        }

        assert_eq!(
            disabled_scaled,
            [
                (AiDifficulty::VeryEasy, (0, 0, 4, 0)),
                (AiDifficulty::Easy, (0, 0, 4, 0)),
            ]
        );
        assert_eq!(enabled_scaled_shape, Some((2, 4, 1)));
        assert_eq!(enabled_scaled_nodes, [16, 32, 42]);
    }

    #[test]
    fn policy_penalties_default_combo_progress_bonuses() {
        let p = PolicyPenalties::default();
        assert_eq!(p.combo_progress_this_turn_bonus, 15.0);
        assert_eq!(p.combo_progress_next_turn_bonus, 5.0);
    }

    /// Value-identity guard for the `AntiSelfHarmPolicy` magnitudes migrated from
    /// raw literals into config. Each default MUST equal the exact literal the
    /// bespoke code used before the lift, so a mistyped port is caught here.
    #[test]
    fn policy_penalties_default_anti_self_harm_migrated_magnitudes() {
        let p = PolicyPenalties::default();
        assert_eq!(p.wasted_cast_penalty, -8.0);
        assert_eq!(p.untap_own_tapped_bonus, 8.0);
        assert_eq!(p.untap_opponent_tapped_penalty, -20.0);
        assert_eq!(p.untap_untapped_penalty, -6.0);
        assert_eq!(p.tapped_removal_no_urgency_penalty, -5.0);
    }

    #[test]
    fn policy_penalties_default_cycling_discipline_magnitudes() {
        let p = PolicyPenalties::default();
        assert_eq!(p.cycling_patience_penalty, -1.0);
        assert_eq!(p.cycling_needed_land_penalty, -2.0);
    }

    /// Artifact compatibility: `ai_tune` deserializes a persisted
    /// `policy_penalties` section straight into `PolicyPenalties`
    /// (`bin/ai_tune.rs`, `TuneGroup::Penalties`), so an artifact written
    /// before `poison_clock_pressure` existed must still load — with its own
    /// tuned values intact and the new field filled from the shared default.
    #[test]
    fn policy_penalties_load_pre_poison_clock_artifact() {
        let mut artifact = serde_json::to_value(PolicyPenalties::default()).unwrap();
        let object = artifact.as_object_mut().expect("serializes as object");
        object
            .remove("poison_clock_pressure")
            .expect("field must be present before removal");
        // A value CMA-ES could plausibly have tuned, to prove the round-trip
        // reads the artifact rather than silently falling back to Default.
        object.insert("wasted_cast_penalty".into(), serde_json::json!(-3.5));

        let loaded: PolicyPenalties = serde_json::from_value(artifact)
            .expect("a pre-poison_clock_pressure artifact must still deserialize");
        assert_eq!(loaded.wasted_cast_penalty, -3.5, "tuned value preserved");
        assert_eq!(
            loaded.poison_clock_pressure,
            default_poison_clock_pressure(),
            "absent field must fall back to the shared default"
        );
        assert_eq!(
            PolicyPenalties::default().poison_clock_pressure,
            default_poison_clock_pressure(),
            "Default and serde must share one source of truth"
        );
    }

    #[test]
    fn policy_penalties_load_pre_gift_octopus_artifact() {
        let mut artifact = serde_json::to_value(PolicyPenalties::default()).unwrap();
        let object = artifact.as_object_mut().expect("serializes as object");
        object
            .remove("gift_octopus_penalty")
            .expect("field must be present before removal");
        object.insert("wasted_cast_penalty".into(), serde_json::json!(-3.5));

        let loaded: PolicyPenalties = serde_json::from_value(artifact)
            .expect("a pre-gift-octopus artifact must still deserialize");
        assert_eq!(loaded.wasted_cast_penalty, -3.5, "tuned value preserved");
        assert_eq!(
            loaded.gift_octopus_penalty,
            default_gift_octopus_penalty(),
            "absent field must fall back to the shared default"
        );
        assert_eq!(
            PolicyPenalties::default().gift_octopus_penalty,
            default_gift_octopus_penalty(),
            "Default and serde must share one source of truth"
        );
    }

    #[test]
    fn policy_penalties_load_pre_gift_extra_turn_artifact() {
        let mut artifact = serde_json::to_value(PolicyPenalties::default()).unwrap();
        let object = artifact.as_object_mut().expect("serializes as object");
        object
            .remove("gift_extra_turn_penalty")
            .expect("field must be present before removal");
        object.insert("wasted_cast_penalty".into(), serde_json::json!(-3.5));

        let loaded: PolicyPenalties = serde_json::from_value(artifact)
            .expect("a pre-gift-extra-turn artifact must still deserialize");
        assert_eq!(loaded.wasted_cast_penalty, -3.5, "tuned value preserved");
        assert_eq!(
            loaded.gift_extra_turn_penalty,
            default_gift_extra_turn_penalty(),
            "absent field must fall back to the shared default"
        );
        assert_eq!(
            PolicyPenalties::default().gift_extra_turn_penalty,
            default_gift_extra_turn_penalty(),
            "Default and serde must share one source of truth"
        );
    }

    /// Artifact compatibility: `ai_tune` deserializes a persisted
    /// `policy_penalties` section straight into `PolicyPenalties`
    /// (`bin/ai_tune.rs`, `TuneGroup::Penalties`), so an artifact written
    /// before `graveyard_types_progress` existed must still load — with its own
    /// tuned values intact and the new field filled from the shared default.
    #[test]
    fn policy_penalties_load_pre_graveyard_types_artifact() {
        let mut artifact = serde_json::to_value(PolicyPenalties::default()).unwrap();
        let object = artifact.as_object_mut().expect("serializes as object");
        object
            .remove("graveyard_types_progress")
            .expect("field must be present before removal");
        // A value CMA-ES could plausibly have tuned, to prove the round-trip
        // reads the artifact rather than silently falling back to Default.
        object.insert("wasted_cast_penalty".into(), serde_json::json!(-3.5));

        let loaded: PolicyPenalties = serde_json::from_value(artifact)
            .expect("a pre-graveyard_types_progress artifact must still deserialize");
        assert_eq!(loaded.wasted_cast_penalty, -3.5, "tuned value preserved");
        assert_eq!(
            loaded.graveyard_types_progress,
            default_graveyard_types_progress(),
            "absent field must fall back to the shared default"
        );
        assert_eq!(
            PolicyPenalties::default().graveyard_types_progress,
            default_graveyard_types_progress(),
            "Default and serde must share one source of truth"
        );
    }

    #[test]
    fn policy_penalties_load_pre_devotion_artifact() {
        let mut artifact = serde_json::to_value(PolicyPenalties::default()).unwrap();
        let object = artifact.as_object_mut().expect("serializes as object");
        object
            .remove("devotion_pip_progress")
            .expect("field must be present before removal");
        object
            .remove("devotion_god_activation")
            .expect("field must be present before removal");
        // A value CMA-ES could plausibly have tuned, to prove the round-trip
        // reads the artifact rather than silently falling back to Default.
        object.insert("wasted_cast_penalty".into(), serde_json::json!(-3.5));

        let loaded: PolicyPenalties = serde_json::from_value(artifact)
            .expect("a pre-devotion artifact must still deserialize");
        assert_eq!(loaded.wasted_cast_penalty, -3.5, "tuned value preserved");
        assert_eq!(
            loaded.devotion_pip_progress,
            default_devotion_pip_progress(),
            "absent pip field must fall back to the shared default"
        );
        assert_eq!(
            loaded.devotion_god_activation,
            default_devotion_god_activation(),
            "absent god-activation field must fall back to the shared default"
        );
        assert_eq!(
            PolicyPenalties::default().devotion_pip_progress,
            default_devotion_pip_progress(),
            "Default and serde must share one source of truth"
        );
    }

    #[test]
    fn policy_penalties_load_pre_self_cost_material_life_artifact() {
        let mut artifact = serde_json::to_value(PolicyPenalties::default()).unwrap();
        let object = artifact.as_object_mut().expect("serializes as object");
        object
            .remove("self_cost_material_life")
            .expect("field must be present before removal");
        // A value CMA-ES could plausibly have tuned, to prove the round-trip
        // reads the artifact rather than silently falling back to Default.
        object.insert("wasted_cast_penalty".into(), serde_json::json!(-3.5));

        let loaded: PolicyPenalties = serde_json::from_value(artifact)
            .expect("a pre-self_cost_material_life artifact must still deserialize");
        assert_eq!(loaded.wasted_cast_penalty, -3.5, "tuned value preserved");
        assert_eq!(
            loaded.self_cost_material_life,
            default_self_cost_material_life(),
            "absent field must fall back to the shared default"
        );
        assert_eq!(
            PolicyPenalties::default().self_cost_material_life,
            default_self_cost_material_life(),
            "Default and serde must share one source of truth"
        );
    }

    #[test]
    fn every_policy_penalty_is_tuning_registered_or_explicitly_untuned() {
        let value = serde_json::to_value(PolicyPenalties::default()).unwrap();
        let fields: std::collections::BTreeSet<_> = value
            .as_object()
            .expect("PolicyPenalties serializes as object")
            .keys()
            .map(String::as_str)
            .collect();
        let untuned: std::collections::BTreeSet<_> = UNTUNED_POLICY_PENALTY_FIELDS
            .iter()
            .map(|(field, _reason)| *field)
            .collect();
        let active: std::collections::BTreeSet<_> =
            ACTIVE_POLICY_PENALTY_FIELDS.iter().copied().collect();
        let registered: std::collections::BTreeSet<_> = active.union(&untuned).copied().collect();

        assert_eq!(
            fields, registered,
            "PolicyPenalties fields must be present in an active CMA-ES group or UNTUNED_POLICY_PENALTY_FIELDS"
        );
        assert!(
            UNTUNED_POLICY_PENALTY_FIELDS
                .iter()
                .all(|(_field, reason)| !reason.trim().is_empty()),
            "every untuned policy penalty entry needs a reason"
        );
    }
}
