//! Net-value gate for self-cost ability activations.
//!
//! An activated ability whose *cost* spends the AI's own resources — it
//! sacrifices a permanent, pays life, discards, or exiles cards from the AI's
//! own hand/graveyard (or puts them into its library) — should only be activated when its *effect* buys
//! something worth the loss. The free-outlet policy only prices creature
//! sacrifice for aristocrats outlets; land-sacrifice lifegain (Zuran Orb),
//! pay-life pingers, discard-to-grant loops, and self-exile-from-graveyard
//! grants all slip past it, so the AI cracks them every turn for nothing.
//!
//! This module is the single authority that (1) recognizes those four cost
//! shapes on the `AbilityCost` tree, (2) prices the self-inflicted cost, and
//! (3) decides whether the ability's immediate payoff is trivial, and prices
//! the payoffs it can price confidently (draws, out-of-pressure lifegain) for
//! the net-value comparison — a draw the policy can classify as **AI-only**
//! is priced only when the engine can complete an exact present-state
//! draw-delivery preview. An exact partial or zero delivery is priced exactly;
//! a replacement order, optional replacement, or continuation-owned choice is
//! `Unpriced` and therefore leaves the comparison neutral. Only AI-only
//! recipients are previewed — mixed-recipient draws are `Unpriced`, while
//! opponent-only draws are trivial churn.
//!
//! It is deliberately conservative: anything whose
//! payoff scales or is ambiguous — mana production, land search, large or
//! power-derived damage, beneficial counters — is treated as non-trivial, so
//! ramp, fixing, burn finishers, and counter payoffs are never suppressed.
//! That conservatism is typed as [`BenefitAppraisal::Unpriced`], which covers
//! both a non-trivial effect with no confident price and an unmodeled rider
//! sitting beside a priced effect — in either case no directional conclusion
//! about the trade is sound, so the comparison stands down. Off-ability
//! synergy for a resource that is actually spent (a lifegain/reanimator shell)
//! stands the gate down entirely. A sacrifice is never a generic discount:
//! death-trigger value must be represented by the activated ability's real
//! payoff before it can outweigh that cost.
//!
//! Cost-vs-benefit for a self-cost activation is answered **here and only
//! here**: `FreeOutletActivationPolicy` scores aristocrats death-trigger
//! payoff presence for free outlets and holds no cost authority.
//!
//! Only the *scoring* half lives here; the thin `SelfCostValuePolicy` adapter
//! (`self_cost_value.rs`) fetches the activated ability and turns these
//! predicates into a `PolicyVerdict`.

use super::stack_awareness::StackForecast;
use engine::game::ability_utils::{build_resolved_from_def, build_target_slots};
use engine::game::effects::counters::{preview_counter_addition, CounterAdditionPreview};
use engine::game::effects::draw::{preview_draw_delivery, DrawDeliveryPreview};
use engine::game::filter::{matches_target_filter, FilterContext};
use engine::game::functioning_abilities::battlefield_active_triggers;
use engine::game::game_object::GameObject;
use engine::game::game_object::ObjectIncarnationRefExt;
use engine::game::players;
use engine::game::quantity::resolve_quantity;
use engine::types::ability::{
    effect_parent_ref_slots, filter_grammar_any, mass_population_target, AbilityCondition,
    AbilityCost, AbilityDefinition, CostCategory, DestinationConstraint, Effect, FilterGrammarNode,
    FilterProp, QuantityExpr, TargetFilter, TargetRef, TriggerDefinition, EXILE_COST_ANY_NUMBER,
    EXILE_COST_X,
};
use engine::types::card_type::CoreType;
use engine::types::counter::{CounterMatch, CounterType};
use engine::types::game_state::GameState;
use engine::types::identifiers::{ObjectId, ObjectIncarnationRef};
use engine::types::player::PlayerId;
use engine::types::triggers::TriggerMode;
use engine::types::zones::{ExileCostSourceZone, Zone};

use crate::ability_chain::{collect_chain_effects, collect_scoped_nodes, AbilityScope};
use crate::config::PolicyPenalties;
use crate::eval::board_stats;
use crate::features::blink::effects_include_flicker;
use crate::features::landfall::ability_searches_library_for_land;
use crate::features::mana_ramp::target_filter_references_land;
use crate::features::DeckFeatures;
use crate::plan::{controlled_lands, controlled_mana_sources};

use super::effect_classify::{
    aggregate_player_impact_in, extract_target_filter, filter_admits_player, lethal_to_creature,
    targeted_player_impact_in_with_bound_parent_target, PLAYER_IMPACT_PREFERENCE_BAND,
};
use super::sacrifice_land_protection::LOW_LAND_COUNT_FLOOR;
use super::self_protection_classify::{
    any_immediate_threat, is_self_protection_effect, self_protection_effect_payoff,
    target_filter_self_scoped,
};
use super::strategy_helpers::{
    removal_takes_effect, removal_target_is_worthwhile, sacrifice_cost, targetable_threat_value,
    SINGLE_CARD_VALUE,
};

/// A fixed face-damage payoff at or below this value is trivial — a 1- or
/// 2-point ping for no board effect is not worth spending a real resource on.
const FACE_DAMAGE_TRIVIAL_CEILING: i32 = 2;
/// Gaining this much life or less, with the AI not under life pressure, is not
/// worth a real self-cost (Zuran Orb's 2 is the flagship case).
const TRIVIAL_LIFEGAIN_CEILING: i32 = 3;
/// The most the AI gives up, priced by [`real_self_cost`], to remove a permanent
/// that isn't a creature worth removing. 5.0 is the price of a plain 2/2: a
/// token, a 1/1, a land or Qasali Pridemage may pay, a 3/3 or a 5/5 may not.
const NONCREATURE_REMOVAL_COST_CEILING: f64 = 5.0;
/// Multiplier applied to the per-point pay-life cost when the AI's life is a
/// pressured resource (mirrors `LifeTotalResourcePolicy`'s criticality test).
const PAY_LIFE_CRITICALITY_MULT: f64 = 4.0;
/// Deck-commitment floor above which an off-ability synergy payoff (lifegain,
/// reanimator) justifies paying the corresponding self-cost. Mirrors
/// `FreeOutletActivationPolicy::COMMITMENT_FLOOR`.
const SYNERGY_COMMITMENT_FLOOR: f32 = 0.1;

/// True when the ability's cost spends one of the four self-resources this gate
/// prices. Recurses `Composite`/`OneOf`.
/// `Exile` is in scope only from the AI's own hand or graveyard, and
/// `EffectCost` only when it puts chosen cards from there into the library
/// (Penance, Battlefield Scrounger); the `ExileMaterials` / `CollectEvidence` /
/// `ExileWithAggregate` / `Behold` cost siblings (and every other cost variant)
/// deliberately do not fire the gate — they are structurally different payment
/// shapes, so the catch-all is fail-open (a new cost variant simply gets no
/// gate rather than a spurious veto).
pub(crate) fn self_cost_in_scope(cost: &AbilityCost) -> bool {
    match cost {
        AbilityCost::Sacrifice(_) | AbilityCost::PayLife { .. } | AbilityCost::Discard { .. } => {
            true
        }
        // Exile-as-cost: only the AI's own hand (a discard by another name) or
        // graveyard is a self-resource loss. Library/other zones and a bare
        // `None` zone are out of scope.
        AbilityCost::Exile { zone, .. } => {
            matches!(zone, Some(Zone::Graveyard) | Some(Zone::Hand))
        }
        AbilityCost::Composite { costs } | AbilityCost::OneOf { costs } => {
            costs.iter().any(self_cost_in_scope)
        }
        // Chosen cards put from hand or graveyard into the library.
        AbilityCost::EffectCost { .. } => cost.chosen_cards_to_library_cost().is_some(),
        _ => false,
    }
}

/// Replacement-aware fact for the narrow "remove N typed counters from this,
/// then put exactly N of that type on this" activated-ability shape.
///
/// This is intentionally not a general counter-value model. It only protects a
/// self-cost that claims to replenish its own exact counter payment, where a
/// replacement preventing the add would turn the activation into a pure loss.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SelfCounterCostPreview {
    Applied,
    Prevented,
    ChoiceRequired,
    Transformed,
    Unsupported,
}

pub(crate) fn self_counter_cost_preview(
    state: &GameState,
    actor: PlayerId,
    source_id: ObjectId,
    ability: &AbilityDefinition,
) -> Option<SelfCounterCostPreview> {
    let (count, counter_type) = self_counter_removal_cost(ability.cost.as_ref()?)?;
    let Effect::PutCounter {
        counter_type: replenished_type,
        count: QuantityExpr::Fixed { value },
        target: TargetFilter::SelfRef,
    } = &*ability.effect
    else {
        return None;
    };
    if ability.sub_ability.is_some()
        || ability.else_ability.is_some()
        || counter_type != replenished_type
        || *value != i32::try_from(count).ok()?
    {
        return None;
    }

    let source = state.objects.get(&source_id)?;
    if source.controller != actor {
        return None;
    }
    match preview_counter_addition(
        state,
        actor,
        ObjectIncarnationRef::from_object(source),
        counter_type.clone(),
        count,
        // CR 614.16: this preview projects a cost payment — fail closed.
        engine::types::proposed_event::CounterCause::Other,
    )? {
        CounterAdditionPreview::Applied { .. } => Some(SelfCounterCostPreview::Applied),
        CounterAdditionPreview::Prevented => Some(SelfCounterCostPreview::Prevented),
        CounterAdditionPreview::ChoiceRequired { .. } => {
            Some(SelfCounterCostPreview::ChoiceRequired)
        }
        CounterAdditionPreview::Transformed { .. } => Some(SelfCounterCostPreview::Transformed),
        CounterAdditionPreview::Unsupported => Some(SelfCounterCostPreview::Unsupported),
    }
}

/// Extract the narrow self-counter payment this preview understands. Parser
/// output may wrap one cost in `Composite`; multi-cost composites are outside
/// this exact replenishment check because the preview does not value their
/// additional payment components.
fn self_counter_removal_cost(cost: &AbilityCost) -> Option<(u32, &CounterType)> {
    match cost {
        AbilityCost::RemoveCounter {
            count,
            counter_type: CounterMatch::OfType(counter_type),
            target: None,
            ..
        } => Some((*count, counter_type)),
        AbilityCost::Composite { costs } if costs.len() == 1 => {
            self_counter_removal_cost(&costs[0])
        }
        _ => None,
    }
}

/// Price the self-inflicted portion of `cost` in card-equivalent units.
/// `Composite` sums its sub-costs (you pay them all); `OneOf` takes the minimum
/// (the payer chooses the cheapest). Out-of-scope sub-costs (mana, tap) price 0.
pub(crate) fn real_self_cost(
    state: &GameState,
    ai_player: PlayerId,
    source_id: ObjectId,
    cost: &AbilityCost,
    penalties: &PolicyPenalties,
) -> f64 {
    match cost {
        AbilityCost::Sacrifice(sacrifice) => {
            sacrifice_leaf_cost(state, ai_player, source_id, &sacrifice.target, penalties)
        }
        // `amount` is a QuantityExpr — resolve it, then weight by the per-point
        // life cost and by runtime life pressure.
        AbilityCost::PayLife { amount } => {
            let points = resolve_quantity(state, amount, ai_player, source_id).max(0) as f64;
            points
                * penalties.self_cost_pay_life_per_point
                * pay_life_criticality_mult(state, ai_player)
        }
        // Discard `count` is a QuantityExpr (unlike `Exile.count`).
        AbilityCost::Discard { count, .. } => {
            let cards = resolve_quantity(state, count, ai_player, source_id).max(0) as f64;
            cards * penalties.self_cost_discard_per_card
        }
        // `Exile.count` is a plain `u32` here, so multiply directly —
        // `resolve_quantity` takes a `&QuantityExpr` and does not apply. Hand
        // exile is priced as a discard; graveyard exile is cheap.
        AbilityCost::Exile { count, zone, .. } => {
            // CR 601.2b + CR 602.2b: the any-number sentinel (March cycle,
            // Gorex) chooses its count at payment time, and the X sentinel
            // (Necropolis Fiend) is announced after the ability is, so neither
            // compact value is a literal count — price the marginal unit (one card),
            // mirroring `sacrifice_leaf_cost`'s cheapest-single pricing for
            // count-open sacrifice costs.
            let cards = if *count == EXILE_COST_ANY_NUMBER || *count == EXILE_COST_X {
                1.0
            } else {
                *count as f64
            };
            match zone {
                Some(Zone::Graveyard) => cards * penalties.self_cost_exile_graveyard_per_card,
                Some(Zone::Hand) => cards * penalties.self_cost_discard_per_card,
                _ => 0.0,
            }
        }
        AbilityCost::Composite { costs } => costs
            .iter()
            .map(|c| real_self_cost(state, ai_player, source_id, c, penalties))
            .sum(),
        AbilityCost::OneOf { costs } => {
            let min = costs
                .iter()
                .map(|c| real_self_cost(state, ai_player, source_id, c, penalties))
                .fold(f64::INFINITY, f64::min);
            if min.is_finite() {
                min
            } else {
                0.0
            }
        }
        // A hand card put into the library is a card less in hand, priced as a
        // discard even on top: the next draw returns it instead of a new card.
        AbilityCost::EffectCost { .. } => cost.chosen_cards_to_library_cost().map_or(0.0, |leg| {
            let per_card = match leg.zone {
                ExileCostSourceZone::Hand => penalties.self_cost_discard_per_card,
                ExileCostSourceZone::Graveyard => penalties.self_cost_exile_graveyard_per_card,
            };
            f64::from(leg.count) * per_card
        }),
        _ => 0.0,
    }
}

/// True when the cost spends an amount of life that is material on its own,
/// independent of what [`real_self_cost`] prices it at.
///
/// This exists because the two functions answer different questions. Pricing
/// feeds a *comparison* against a payoff; this feeds a *bound* on a branch where
/// the payoff has already been certified trivial and there is nothing to compare
/// against. `self_cost_value.rs`'s module docs carry the full argument for why
/// the bound is stated as a life count rather than as a price.
///
/// The folds mirror [`real_self_cost`]'s exactly, because they walk the same
/// tree with the same payment semantics: `Composite` charges every leg, so ANY
/// material leg makes the whole cost material; `OneOf` lets the payer choose, so
/// the cost is material only when EVERY alternative is (an empty `OneOf` charges
/// nothing and is not material, matching the `0.0` `real_self_cost` folds it
/// to).
///
/// Every other cost shape is `false`, for two different reasons. Discard and
/// hand-exile already price at `self_cost_discard_per_card` (1.0) per card,
/// which is exactly the caller's real-cost floor, so listing them would change
/// no verdict. Sacrifice is deliberately excluded: it is priced against the
/// specific permanent the cost would consume, and the cheap end of that range
/// (`sacrifice_token_cost`) sits *below* the floor on purpose, so that cracking
/// a Clue, Food or Treasure stays available — a count bound has no meaning
/// there, because the resource is not fungible the way life is.
pub(crate) fn cost_is_material(
    state: &GameState,
    ai_player: PlayerId,
    source_id: ObjectId,
    cost: &AbilityCost,
    penalties: &PolicyPenalties,
) -> bool {
    match cost {
        AbilityCost::PayLife { amount } => {
            let points = resolve_quantity(state, amount, ai_player, source_id);
            // A zero-life leg costs nothing and can never be material, whatever
            // threshold a deserialized config carries.
            points > 0 && points >= penalties.self_cost_material_life
        }
        AbilityCost::Composite { costs } => costs
            .iter()
            .any(|c| cost_is_material(state, ai_player, source_id, c, penalties)),
        AbilityCost::OneOf { costs } => {
            !costs.is_empty()
                && costs
                    .iter()
                    .all(|c| cost_is_material(state, ai_player, source_id, c, penalties))
        }
        _ => false,
    }
}

/// Cost of the permanent(s) the sacrifice would consume. A `SelfRef` sacrifice
/// is priced against the ability's own source (never the cheapest permanent);
/// any other filter takes the cheapest AI-controlled match.
///
/// **KNOWN MISPRICING on the `SelfRef` branch when the source is a land.**
/// `sacrifice_cost` charges `sacrifice_land_penalty`, whose stated rationale is
/// CR 305.2's one-land-per-turn rate limit on the replacement drop. CR 305.4
/// refutes that for a fetchland: "Effects may also allow players to 'put' lands
/// onto the battlefield. This isn't the same as 'playing a land' and doesn't
/// count as a land played during the current turn." A fetchland puts its
/// replacement onto the battlefield, so it consumes no land drop and is close
/// to manabase-neutral — yet this path prices it as a full land lost, and the
/// AI under-activates it.
///
/// Not corrected here, but the correction is **cheap and the parts already
/// exist** — this is a scoping decision, not a research problem. The discount
/// cannot be "a land sacrificing itself is cheap": a land that sacrifices itself
/// for a non-land effect really does lose a source. The discriminator is whether
/// the ability *replaces* the land, and `policies::fetch_land_patience` already
/// carries both halves of that predicate:
///
/// - `cost_sacrifices_self` — matches `AbilityCost::Sacrifice(sac)` with
///   `sac.target == TargetFilter::SelfRef`, recursing through `Composite`, which
///   is exactly the shape this function short-circuits on;
/// - `effects_are_tapped_land_fetch` — `Effect::SearchLibrary` with a
///   land-referencing filter plus a `ChangeZone` to the battlefield. Relaxing
///   its `EtbTapState::Tapped` requirement generalizes Evolving Wilds to true
///   fetchlands (Flooded Strand), which is the case this docstring is about.
///   `features::mana_ramp::{chain_searches_for_land, chain_puts_land_to_safe_zone,
///   target_filter_references_land}` are the same building blocks.
///
/// Deferred because it is an **unmeasured AI behaviour change** across this
/// function's call sites, `scripts/ai-gate.sh` is 2-player-only and cannot reach
/// the Commander regime the reports come from, and
/// `crates/engine/data/card-data.json` is not generated in this tree, so a
/// printed fetchland's parsed representation was never observed end to end.
/// Owned follow-up; see UNIT2-IMPL-R3 §5.
fn sacrifice_leaf_cost(
    state: &GameState,
    ai_player: PlayerId,
    source_id: ObjectId,
    target: &TargetFilter,
    penalties: &PolicyPenalties,
) -> f64 {
    if matches!(target, TargetFilter::SelfRef) {
        return sacrifice_cost(state, source_id, penalties);
    }
    let filter_ctx = FilterContext::from_source(state, source_id);
    let min = state
        .battlefield
        .iter()
        .filter_map(|&id| {
            let obj = state.objects.get(&id)?;
            (obj.controller == ai_player && matches_target_filter(state, id, target, &filter_ctx))
                .then(|| sacrifice_cost(state, id, penalties))
        })
        .fold(f64::INFINITY, f64::min);
    if min.is_finite() {
        min
    } else {
        0.0
    }
}

/// CR 608.2k: whether the payoff reads the permanent sacrificed for its cost, so
/// that what the ability is worth depends on which one is chosen.
///
/// Wider than `Effect::references_cost_paid_object`, which leaves out search
/// filters, mass populations, copy sources and token power/toughness.
pub(crate) fn payoff_reads_cost_paid_object(ability: &AbilityDefinition) -> bool {
    let filter_reads = |filter: &TargetFilter| {
        filter_grammar_any(filter, &|node| match node {
            FilterGrammarNode::Filter(filter) => matches!(filter, TargetFilter::CostPaidObject),
            FilterGrammarNode::Prop(
                FilterProp::Cmc { value, .. }
                | FilterProp::PtComparison { value, .. }
                | FilterProp::Counters { count: value, .. },
            ) => value.references_cost_paid_object(),
            FilterGrammarNode::Prop(_) | FilterGrammarNode::Player(_) => false,
        })
    };
    collect_scoped_nodes(ability, AbilityScope::Potential)
        .into_iter()
        .any(|node| {
            let effect = &*node.effect;
            let mut quantity_reads = false;
            effect.for_each_quantity_expr(&mut |quantity| {
                quantity_reads |= quantity.references_cost_paid_object();
            });
            let searched = match effect {
                Effect::SearchLibrary { filter, .. } | Effect::Seek { filter, .. } => Some(filter),
                _ => None,
            };
            quantity_reads
                || node
                    .condition
                    .as_ref()
                    .is_some_and(AbilityCondition::references_cost_paid_object)
                || effect_parent_ref_slots(effect)
                    .into_iter()
                    .chain(mass_population_target(effect))
                    .chain(searched)
                    .any(filter_reads)
        })
}

/// Outcome of pricing an in-scope self-cost ability's payoff chain.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum BenefitAppraisal {
    /// No effect in the chain carries a real payoff.
    ///
    /// `any_unmodeled` separates the two very different ways a chain lands
    /// here. With `false` the chain is **Trivial-proper**: every effect was
    /// judged by an explicit classifier arm and every one of them said
    /// "trivial", so "there is no payoff" is a positive finding. With `true`
    /// at least one effect has no classifier arm at all
    /// ([`EffectTriviality::Unmodeled`] — `Effect::Pump` among them), so "no
    /// payoff" is only an absence of evidence. A caller imposing a categorical
    /// bound on the strength of the appraisal alone must require `false`.
    Trivial { any_unmodeled: bool },
    /// Every effect is explicitly classified, every non-trivial effect carries
    /// a confident card-equivalent price, and `value` is their sum.
    Priced { value: f64 },
    /// The chain has a real payoff but no sound comparison basis: either a
    /// classifier-non-trivial effect has no confident price (mana, land search,
    /// dynamic damage, removal, counters, self-protection under threat, ...) or
    /// an unmodeled rider sits beside a priced effect. Stand down.
    Unpriced,
}

/// Four-valued classification of a single chain effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EffectTriviality {
    /// An explicit classifier arm judged it: no meaningful immediate advantage.
    Trivial,
    /// An explicit classifier arm judged it: a real payoff.
    NonTrivial,
    /// An explicit classifier arm judged it: a priced cost incurred while
    /// receiving another effect's payoff.
    Drawback,
    /// No classifier arm models this effect at all (the old catch-all).
    Unmodeled,
}

/// AI's prediction of which player receives one effect in the chain.
///
/// This is intentionally private policy state: engine target matching remains
/// authoritative for actual resolution, while the policy only predicts its
/// own target chooser's preference before targets are bound.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RecipientClass {
    AiOnly,
    OpponentOnly,
    Mixed,
}

/// Ordered state shared by the classifier while it walks one payoff chain.
/// Opponent draws can only make later mandatory parent-target discards trivial
/// up to the cards they supplied.
struct BenefitClassificationContext<'a> {
    remaining_opponent_draw_churn: u32,
    /// Prices the ability's own cost. `None` when the caller asks only about the
    /// payoff.
    cost_penalties: Option<&'a PolicyPenalties>,
}

/// Ordered state shared by pricing while it walks one classified payoff chain.
#[derive(Default)]
struct BenefitPricingContext {
    ai_draws_so_far: u32,
}

impl EffectTriviality {
    /// Map a classifier arm's existing `is_trivial` bool onto the typed form.
    /// Every explicit arm keeps its exact judgement; only the catch-all becomes
    /// [`EffectTriviality::Unmodeled`].
    fn from_is_trivial(is_trivial: bool) -> Self {
        if is_trivial {
            Self::Trivial
        } else {
            Self::NonTrivial
        }
    }
}

/// Appraise the whole payoff chain: is there a real payoff, and can it be
/// priced confidently enough to compare against the self-cost?
///
/// Complements the off-ability synergy check in [`synergy_justifies_self_cost`]
/// — this one measures the ability's *intrinsic* payoff.
pub(crate) fn appraise_benefit(
    stack: &mut StackForecast<'_>,
    ai_player: PlayerId,
    source_id: ObjectId,
    ability: &AbilityDefinition,
    penalties: &PolicyPenalties,
) -> BenefitAppraisal {
    let state = stack.state();
    let effects = collect_chain_effects(ability);
    let classified = classify_effects(
        stack,
        ai_player,
        source_id,
        ability,
        &effects,
        Some(penalties),
    );
    let mut total = 0.0;
    let mut any_nontrivial = false;
    let mut any_unmodeled = false;
    let mut pricing = BenefitPricingContext::default();
    for (effect, recipient, triviality) in classified {
        match triviality {
            EffectTriviality::Trivial => continue,
            EffectTriviality::Unmodeled => any_unmodeled = true,
            EffectTriviality::NonTrivial => {
                any_nontrivial = true;
                match effect_benefit_value(
                    state,
                    ai_player,
                    source_id,
                    effect,
                    recipient,
                    &mut pricing,
                    penalties,
                ) {
                    Some(value) => total += value,
                    None => return BenefitAppraisal::Unpriced,
                }
            }
            EffectTriviality::Drawback => {
                match effect_benefit_value(
                    state,
                    ai_player,
                    source_id,
                    effect,
                    recipient,
                    &mut pricing,
                    penalties,
                ) {
                    Some(value) => total += value,
                    None => return BenefitAppraisal::Unpriced,
                }
            }
        }
    }
    if !any_nontrivial {
        // All-trivial AND all-unmodeled chains land here — preserving the old
        // `benefit_is_trivial() == true` behaviour byte for byte (the catch-all
        // mapped to trivial), so the reject/marginal gate is not weakened. The
        // flag is carried, not acted on: it lets a caller tell the two cases
        // apart without changing which chains land here.
        return BenefitAppraisal::Trivial { any_unmodeled };
    }
    if any_unmodeled {
        // An unmodeled rider beside a priced effect makes the sum neither a
        // lower nor an upper bound — the measured rider population carries both
        // signs (Token/Surveil benefits, Discard/LoseLife drawbacks), so no
        // directional conclusion is sound. Decided here, during the walk,
        // independent of what the net would have been.
        return BenefitAppraisal::Unpriced;
    }
    BenefitAppraisal::Priced { value: total }
}

/// Confident card-equivalent price of a single NON-TRIVIAL effect.
/// `None` = real but not confidently priceable — this module's documented
/// conservatism, typed as [`BenefitAppraisal::Unpriced`] by the caller.
fn effect_benefit_value(
    state: &GameState,
    ai_player: PlayerId,
    source_id: ObjectId,
    effect: &Effect,
    recipient: RecipientClass,
    pricing: &mut BenefitPricingContext,
    penalties: &PolicyPenalties,
) -> Option<f64> {
    match effect {
        // CR 121.1 + CR 121.2: one delivered card is one registry score unit,
        // but a multi-card instruction may deliver only a partial count. The
        // engine-owned preview runs that exact cloned instruction rather than
        // duplicating draw or replacement logic here.
        //
        // CR 614.6 + CR 614.11a: prevention and fully settled non-draw
        // substitutions are exact zeroes. A choice required to order or accept
        // a replacement—or raised by its continuation—is not a zero; the policy
        // returns `None` so `BenefitAppraisal::Unpriced` fails open.
        Effect::Draw { count, .. } if recipient == RecipientClass::AiOnly => {
            // `preview_draw_delivery` starts from its input state. A later
            // chained draw therefore cannot be priced independently without
            // replaying the earlier delivery; stand down rather than double-count.
            if pricing.ai_draws_so_far > 0 {
                return None;
            }
            let requested = resolve_quantity(state, count, ai_player, source_id).max(0) as u32;
            match preview_draw_delivery(state, ai_player, requested) {
                DrawDeliveryPreview::Exact { delivered } => {
                    pricing.ai_draws_so_far = pricing.ai_draws_so_far.saturating_add(delivered);
                    Some(f64::from(delivered) * SINGLE_CARD_VALUE)
                }
                DrawDeliveryPreview::Unknown => None,
            }
        }
        Effect::Discard {
            count,
            target: TargetFilter::ParentTarget,
            ..
        } if recipient == RecipientClass::AiOnly => {
            let requested = resolve_quantity(state, count, ai_player, source_id).max(0) as usize;
            let hand_size = state.players[ai_player.0 as usize].hand.len();
            // CR 609.3 + CR 701.9a: a mandatory discard does only as much as
            // possible, so cap the hand-to-graveyard discards at cards held
            // after earlier AI draws in this resolving chain.
            let discarded =
                requested.min(hand_size.saturating_add(pricing.ai_draws_so_far as usize));
            Some(-(discarded as f64) * penalties.self_cost_discard_per_card)
        }
        // Lifegain to the controller, life not a pressured resource: priced on
        // the same per-point axis as paying life. Under life pressure the value
        // is genuinely larger and hard to bound — stand down (`None`),
        // preserving the pre-comparison behaviour exactly.
        Effect::GainLife {
            amount,
            player: TargetFilter::Controller,
        } if !ai_life_critical(state, ai_player) => Some(
            resolve_quantity(state, amount, ai_player, source_id).max(0) as f64
                * penalties.self_cost_pay_life_per_point,
        ),
        // CR 707.2 + CR 202.3: a token copy of a creature card with the chosen
        // mana value. Priced X-AGNOSTICALLY at one card-equivalent: at the
        // activation decision the player has not announced X yet
        // (`ResolvedAbility::chosen_x` is `None`, so the `Variable("X")` bound
        // resolves to 0), and pricing a payoff off a placeholder zero would be
        // worse than pricing it off its shape. One card in hand becomes one
        // creature on the battlefield, so `SINGLE_CARD_VALUE` is the honest
        // floor; how big that creature should be is the scheduling question,
        // which `MomirCurvePolicy` owns.
        Effect::CreateTokenCopyFromPool { .. } => {
            (recipient == RecipientClass::AiOnly).then_some(SINGLE_CARD_VALUE)
        }
        _ => None,
    }
}

/// Classify a chain's effects in order, preserving the per-effect recipient
/// prediction and opponent-draw churn budget.
fn classify_effects<'a>(
    stack: &mut StackForecast<'_>,
    ai_player: PlayerId,
    source_id: ObjectId,
    ability: &AbilityDefinition,
    effects: &[&'a Effect],
    cost_penalties: Option<&PolicyPenalties>,
) -> Vec<(&'a Effect, RecipientClass, EffectTriviality)> {
    let state = stack.state();
    let recipients = recipient_classes(state, ai_player, source_id, ability, effects);
    let mut context = BenefitClassificationContext {
        remaining_opponent_draw_churn: 0,
        cost_penalties,
    };
    effects
        .iter()
        .copied()
        .zip(recipients)
        .map(|(effect, recipient)| {
            let triviality = effect_triviality(
                stack,
                ai_player,
                source_id,
                ability,
                effect,
                recipient,
                &mut context,
            );
            (effect, recipient, triviality)
        })
        .collect()
}

/// Classification view used by policy tests for ordered chain behavior.
#[cfg(test)]
pub(crate) fn chain_effect_trivialities(
    state: &GameState,
    ai_player: PlayerId,
    source_id: ObjectId,
    ability: &AbilityDefinition,
) -> Vec<EffectTriviality> {
    let effects = collect_chain_effects(ability);
    classify_effects(
        &mut StackForecast::new(state),
        ai_player,
        source_id,
        ability,
        &effects,
        None,
    )
    .into_iter()
    .map(|(_, _, triviality)| triviality)
    .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ResidualVerdict {
    TrivialAtXZero,
    MeaningfulAtXZero,
    Unknown,
}

/// Classifies residual effects at X=0. The caller removes X-scaled effects
/// before calling, so an omitted X draw cannot contribute opponent-discard churn.
pub(crate) fn residual_effects_at_x_zero(
    stack: &mut StackForecast<'_>,
    ai_player: PlayerId,
    source_id: ObjectId,
    ability: &AbilityDefinition,
    effects: &[&Effect],
) -> ResidualVerdict {
    let mut verdict = ResidualVerdict::TrivialAtXZero;
    for (effect, _, triviality) in
        classify_effects(stack, ai_player, source_id, ability, effects, None)
    {
        // CR 115.1: a `TargetOnly` only declares the target that a later instruction acts on
        // (Bonfire of the Damned), so it adds nothing of its own.
        if matches!(effect, Effect::TargetOnly { .. }) {
            continue;
        }
        match triviality {
            EffectTriviality::Trivial => {}
            EffectTriviality::Unmodeled => return ResidualVerdict::Unknown,
            EffectTriviality::NonTrivial | EffectTriviality::Drawback => {
                verdict = ResidualVerdict::MeaningfulAtXZero;
            }
        }
    }
    verdict
}

fn recipient_classes(
    state: &GameState,
    ai_player: PlayerId,
    source_id: ObjectId,
    ability: &AbilityDefinition,
    effects: &[&Effect],
) -> Vec<RecipientClass> {
    let root_player_recipient = matches!(
        recipient_filter(&ability.effect),
        Some(TargetFilter::Player)
    )
    .then(|| predicted_root_player_recipient(state, ai_player, source_id, effects));

    effects
        .iter()
        .map(|effect| match recipient_filter(effect) {
            Some(TargetFilter::Controller) => RecipientClass::AiOnly,
            Some(TargetFilter::ParentTarget) => {
                root_player_recipient.unwrap_or(RecipientClass::Mixed)
            }
            Some(TargetFilter::Player) if std::ptr::eq(*effect, &*ability.effect) => {
                root_player_recipient.unwrap_or(RecipientClass::Mixed)
            }
            Some(filter) => recipient_class_for_filter(state, ai_player, source_id, filter),
            None => RecipientClass::Mixed,
        })
        .collect()
}

fn recipient_filter(effect: &Effect) -> Option<&TargetFilter> {
    match effect {
        Effect::Draw { target, .. } | Effect::Discard { target, .. } => Some(target),
        _ => extract_target_filter(effect),
    }
}

fn predicted_root_player_recipient(
    state: &GameState,
    ai_player: PlayerId,
    source_id: ObjectId,
    effects: &[&Effect],
) -> RecipientClass {
    let source_controller = state
        .objects
        .get(&source_id)
        .map(|object| object.controller);
    let aggregate = aggregate_player_impact_in(effects);
    let mut ai_candidate = false;
    let mut ai_accepted = false;
    let mut opponent_candidate = false;
    let mut opponent_accepted = false;

    for player in state.players.iter().filter(|player| !player.is_eliminated) {
        let impact = targeted_player_impact_in_with_bound_parent_target(
            state,
            source_controller,
            Some(source_id),
            effects,
            player.id,
            player.id,
        )
        .unwrap_or(aggregate);
        let prefers_self = if impact > PLAYER_IMPACT_PREFERENCE_BAND {
            true
        } else if impact < -PLAYER_IMPACT_PREFERENCE_BAND {
            false
        } else {
            return RecipientClass::Mixed;
        };
        let accepted = prefers_self == (player.id == ai_player);

        if player.id == ai_player {
            ai_candidate = true;
            ai_accepted = accepted;
        } else if players::is_opponent(state, ai_player, player.id) {
            opponent_candidate = true;
            opponent_accepted |= accepted;
        } else {
            return RecipientClass::Mixed;
        }
    }

    if !ai_candidate || !opponent_candidate {
        return RecipientClass::Mixed;
    }
    match (ai_accepted, opponent_accepted) {
        (true, false) => RecipientClass::AiOnly,
        (false, true) => RecipientClass::OpponentOnly,
        (true, true) | (false, false) => RecipientClass::Mixed,
    }
}

fn recipient_class_for_filter(
    state: &GameState,
    ai_player: PlayerId,
    source_id: ObjectId,
    filter: &TargetFilter,
) -> RecipientClass {
    let source_controller = state
        .objects
        .get(&source_id)
        .map(|object| object.controller);
    let ai_matches = engine::game::filter::player_matches_target_filter_in_state(
        state,
        filter,
        ai_player,
        source_controller,
        Some(source_id),
    );
    let mut opponent_matches = false;
    for player in state.players.iter().filter(|player| !player.is_eliminated) {
        if player.id == ai_player {
            continue;
        }
        if !engine::game::filter::player_matches_target_filter_in_state(
            state,
            filter,
            player.id,
            source_controller,
            Some(source_id),
        ) {
            continue;
        }
        if players::is_opponent(state, ai_player, player.id) {
            opponent_matches = true;
        } else {
            return RecipientClass::Mixed;
        }
    }
    match (ai_matches, opponent_matches) {
        (true, false) => RecipientClass::AiOnly,
        (false, true) => RecipientClass::OpponentOnly,
        (true, true) | (false, false) => RecipientClass::Mixed,
    }
}

/// CR 400.7: an effect that moves the ability's own subject off the battlefield
/// to hand or exile is a **save**, not removal — the object ceases to exist and
/// returns as a new object, so whatever was aimed at it no longer applies.
///
/// This arm exists because the removal arms price a zone change through
/// `removal_is_trivial`, which counts only opponents' permanents. Without it
/// every self-bounce is "trivial", and the materiality veto forbids Selenia,
/// Dark Angel ("Pay 2 life: Return Selenia to its owner's hand") from saving
/// itself with a Doom Blade on the stack.
///
/// **Class, not a card.** In `data/card-data.json` the activated-ability shape
/// `Bounce { target: SelfRef }` covers 67 cards (Selenia, Crovax Ascendant Hero,
/// Amugaba, Arcanis the Omnipotent, …) and every one carries
/// `destination: null`, i.e. hand. Self-scoped `ChangeZone` adds `Hand` (54) and
/// `Exile` (37 — Aetherling, Anurid Brushhopper, Argent Sphinx: "exile it,
/// return it at end of turn").
///
/// The subject predicate is `target_filter_self_scoped`, the same one
/// `is_self_protection_effect` already applies to `Effect::PhaseOut` — the
/// blink-to-dodge sibling of this class — so both dodge shapes read the subject
/// through one authority.
///
/// Destinations are deliberately narrow. `Graveyard` is a self-sacrifice,
/// `Battlefield` is self-reanimation from the graveyard (149 cards), and
/// `Library` gives the card up outright (7); none of those is a save, and this
/// predicate claims none of them.
fn is_self_scoped_save_effect(effect: &Effect) -> bool {
    match effect {
        Effect::Bounce { target, .. } => target_filter_self_scoped(target),
        Effect::ChangeZone {
            destination: Zone::Hand | Zone::Exile,
            target,
            ..
        } => target_filter_self_scoped(target),
        _ => false,
    }
}

/// The gate every "save the source" shape shares: protection is only worth a
/// real cost when there is something to protect against.
///
/// Single authority for the self-protection grant (Adanto Vanguard's
/// indestructible) and the self-scoped zone-change dodge (Selenia's bounce), so
/// the two cannot drift. `self_protection_effect_payoff` answers exactly for the
/// `GenericEffect` grant shape and returns `None` for the zone-change shapes,
/// which then fall through to the threat check — and if the classifier is later
/// taught to preview a dodge exactly, this arm picks that up with no change.
fn save_shape_triviality(
    stack: &mut StackForecast<'_>,
    ai_player: PlayerId,
    source_id: ObjectId,
    effect: &Effect,
) -> EffectTriviality {
    let state = stack.state();
    EffectTriviality::from_is_trivial(
        match self_protection_effect_payoff(stack, ai_player, source_id, effect) {
            Some(has_payoff) => !has_payoff,
            None => !any_immediate_threat(state, ai_player),
        },
    )
}

/// Whether a single effect carries a meaningful immediate advantage, and
/// whether this module models it at all.
fn effect_triviality(
    stack: &mut StackForecast<'_>,
    ai_player: PlayerId,
    source_id: ObjectId,
    ability: &AbilityDefinition,
    effect: &Effect,
    recipient: RecipientClass,
    context: &mut BenefitClassificationContext<'_>,
) -> EffectTriviality {
    let state = stack.state();
    match effect {
        Effect::Draw { count, .. } => match recipient {
            RecipientClass::OpponentOnly => {
                if count.is_up_to() {
                    return EffectTriviality::Trivial;
                }
                let count = resolve_quantity(state, count, ai_player, source_id).max(0) as u32;
                context.remaining_opponent_draw_churn =
                    context.remaining_opponent_draw_churn.saturating_add(count);
                EffectTriviality::Trivial
            }
            RecipientClass::AiOnly => EffectTriviality::from_is_trivial(
                resolve_quantity(state, count, ai_player, source_id) < 1,
            ),
            RecipientClass::Mixed => EffectTriviality::NonTrivial,
        },
        Effect::Discard {
            count: count_expr,
            target: TargetFilter::ParentTarget,
            ..
        } => match recipient {
            RecipientClass::AiOnly => {
                let count = resolve_quantity(state, count_expr, ai_player, source_id);
                if count_expr.is_up_to() || count <= 0 {
                    EffectTriviality::Trivial
                } else {
                    EffectTriviality::Drawback
                }
            }
            RecipientClass::OpponentOnly => {
                let count = resolve_quantity(state, count_expr, ai_player, source_id);
                if count_expr.is_up_to() || count < 0 {
                    return EffectTriviality::NonTrivial;
                }
                let count = count as u32;
                let trivial = count <= context.remaining_opponent_draw_churn;
                context.remaining_opponent_draw_churn =
                    context.remaining_opponent_draw_churn.saturating_sub(count);
                EffectTriviality::from_is_trivial(trivial)
            }
            RecipientClass::Mixed => EffectTriviality::NonTrivial,
        },
        // Damage is non-trivial if it is dynamic (power-derived, e.g. Fling),
        // lethal to a player, kills a real creature, or exceeds the face-ping
        // ceiling.
        Effect::DealDamage { amount, target, .. } => EffectTriviality::from_is_trivial(
            deal_damage_is_trivial(state, ai_player, source_id, amount, target),
        ),
        // Small lifegain is trivial unless the AI is under life pressure.
        Effect::GainLife { amount, .. } => EffectTriviality::from_is_trivial(
            resolve_quantity(state, amount, ai_player, source_id) <= TRIVIAL_LIFEGAIN_CEILING
                && !ai_life_critical(state, ai_player),
        ),
        // A self-scoped zone change is a SAVE, not removal. This arm MUST stay
        // above the two removal arms below, which `Bounce` and
        // `ChangeZone { destination: Exile }` would otherwise match.
        effect if is_self_scoped_save_effect(effect) => {
            save_shape_triviality(stack, ai_player, source_id, effect)
        }
        // Removal is non-trivial when a worthwhile opponent permanent can be hit.
        Effect::Destroy { target, .. } | Effect::Bounce { target, .. } => {
            EffectTriviality::from_is_trivial(removal_is_trivial(
                stack,
                ai_player,
                source_id,
                ability,
                effect,
                target,
                context.cost_penalties,
            ))
        }
        Effect::ChangeZone {
            destination: Zone::Exile | Zone::Graveyard,
            target,
            ..
        } => EffectTriviality::from_is_trivial(removal_is_trivial(
            stack,
            ai_player,
            source_id,
            ability,
            effect,
            target,
            context.cost_penalties,
        )),
        // A beneficial counter (e.g. an indestructible keyword counter) is
        // non-trivial by default; a harmful counter is removal. The one trivial
        // case is a self-counter that fizzles because paying the cost removes
        // its only recipient (Carrion Feeder into an empty board).
        Effect::PutCounter {
            counter_type,
            target,
            ..
        } => EffectTriviality::from_is_trivial(put_counter_is_trivial(
            state,
            ai_player,
            source_id,
            ability,
            counter_type,
            target,
        )),
        // A mass counter mirrors the single-`PutCounter` classification: a
        // harmful mass counter (e.g. "-1/-1 counter on each creature") is real
        // board interaction and non-trivial whenever it wipes/shrinks a
        // worthwhile opponent creature — only trivial when it has no worthwhile
        // opponent-board impact. A beneficial mass counter is non-trivial by
        // default (conservative), consistent with single `PutCounter`.
        Effect::PutCounterAll {
            counter_type,
            target,
            ..
        } => EffectTriviality::from_is_trivial(if counter_is_harmful(counter_type) {
            creature_removal_is_trivial(state, ai_player, source_id, target)
        } else {
            false
        }),
        // Mana production is ramp — never trivial (Ashnod's/Phyrexian Altar).
        Effect::Mana { .. } => EffectTriviality::NonTrivial,
        // A library search for a land is ramp/fixing (sacrifice-a-land fetch
        // chains) — non-trivial.
        Effect::SearchLibrary { filter, .. } => EffectTriviality::from_is_trivial(
            !(ability_searches_library_for_land(ability) || target_filter_references_land(filter)),
        ),
        // A self-protection grant is only worth a cost when a threat is live.
        effect if is_self_protection_effect(effect) => {
            save_shape_triviality(stack, ai_player, source_id, effect)
        }
        // No modeled board impact at all — the honest third answer.
        // CR 707.2 + CR 202.3: a token that's a copy of a creature card chosen
        // at random from the whole corpus (the Momir's Madness emblem). It is a
        // real permanent, not an absence of evidence — leaving it `Unmodeled`
        // priced the payoff at zero and made `SelfCostValuePolicy` hard-veto
        // every activation whose discard met `REAL_COST_FLOOR`, which is every
        // activation. Only the controller's own token is a benefit here.
        Effect::CreateTokenCopyFromPool { .. } => match recipient {
            RecipientClass::AiOnly => EffectTriviality::NonTrivial,
            RecipientClass::OpponentOnly => EffectTriviality::Trivial,
            RecipientClass::Mixed => EffectTriviality::NonTrivial,
        },
        _ => EffectTriviality::Unmodeled,
    }
}

/// A fixed face ping at or below the ceiling, that neither kills a
/// player nor a real creature, is trivial. Dynamic (non-`Fixed`) damage is
/// power-derived (Fling and friends) and always treated as non-trivial so burn
/// finishers are never suppressed.
fn deal_damage_is_trivial(
    state: &GameState,
    ai_player: PlayerId,
    source_id: ObjectId,
    amount: &QuantityExpr,
    target: &TargetFilter,
) -> bool {
    let QuantityExpr::Fixed { value } = amount else {
        return false;
    };
    let value = *value;
    if value > FACE_DAMAGE_TRIVIAL_CEILING {
        return false;
    }
    if filter_admits_player(target) && damage_lethal_to_opponent(state, ai_player, value) {
        return false;
    }
    if damage_kills_creature(state, ai_player, source_id, target, value) {
        return false;
    }
    true
}

fn damage_lethal_to_opponent(state: &GameState, ai_player: PlayerId, value: i32) -> bool {
    players::opponents(state, ai_player).iter().any(|&opp| {
        let player = &state.players[opp.0 as usize];
        !player.is_eliminated && player.life <= value
    })
}

/// True when `value` fixed damage would be lethal to at least one opponent
/// creature the filter admits (via `lethal_to_creature`).
fn damage_kills_creature(
    state: &GameState,
    ai_player: PlayerId,
    source_id: ObjectId,
    target: &TargetFilter,
    value: i32,
) -> bool {
    let opponents = players::opponents(state, ai_player);
    let filter_ctx = FilterContext::from_source(state, source_id);
    let damage = Effect::DealDamage {
        amount: QuantityExpr::Fixed { value },
        target: TargetFilter::Any,
        damage_source: None,
        excess: None,
    };
    state.battlefield.iter().any(|&id| {
        let Some(obj) = state.objects.get(&id) else {
            return false;
        };
        opponents.contains(&obj.controller)
            && obj.card_types.core_types.contains(&CoreType::Creature)
            && matches_target_filter(state, id, target, &filter_ctx)
            && lethal_to_creature(state, id, &[&damage]) == Some(true)
    })
}

/// True when `removal` can hit no opponent's creature worth removing and isn't
/// proven to remove another permanent worth a card.
fn removal_is_trivial(
    stack: &mut StackForecast<'_>,
    ai_player: PlayerId,
    source_id: ObjectId,
    ability: &AbilityDefinition,
    removal: &Effect,
    target: &TargetFilter,
    cost_penalties: Option<&PolicyPenalties>,
) -> bool {
    creature_removal_is_trivial(stack.state(), ai_player, source_id, target)
        && !removes_worthwhile_permanent(
            stack,
            ai_player,
            source_id,
            ability,
            removal,
            cost_penalties,
        )
}

/// Whether `removal`, an instruction of `ability`, must hit one target, can take
/// a worthwhile opposing permanent off the battlefield for good, and costs at
/// most one permanent, which isn't a land the AI's hand still needs and, priced
/// with `cost_penalties`, isn't worth more than
/// [`NONCREATURE_REMOVAL_COST_CEILING`].
fn removes_worthwhile_permanent(
    stack: &mut StackForecast<'_>,
    ai_player: PlayerId,
    source_id: ObjectId,
    ability: &AbilityDefinition,
    removal: &Effect,
    cost_penalties: Option<&PolicyPenalties>,
) -> bool {
    let state = stack.state();
    if !costs_at_most_one_permanent(ability)
        || ability
            .cost
            .as_ref()
            .zip(cost_penalties)
            .is_some_and(|(cost, penalties)| {
                real_self_cost(state, ai_player, source_id, cost, penalties)
                    > NONCREATURE_REMOVAL_COST_CEILING
            })
        || (cost_sacrifices_land(state, source_id, ability)
            && hand_needs_every_land(state, ai_player))
        || matches!(removal, Effect::Bounce { .. })
        || returns_what_it_exiles(ability)
    {
        return false;
    }
    let Some(node) = std::iter::successors(Some(ability), |node| node.sub_ability.as_deref())
        .find(|node| std::ptr::eq(&*node.effect, removal))
    else {
        return false;
    };
    let mut instruction = node.clone();
    instruction.sub_ability = None;
    instruction.else_ability = None;
    // CR 115.6 + CR 601.2c: the engine's own slots leave out a hexproof
    // permanent and mark a target that may be declined. An amount or a filter
    // that needs X has no slots yet.
    let Ok(slots) = build_target_slots(
        state,
        &build_resolved_from_def(&instruction, source_id, ai_player),
    ) else {
        return false;
    };
    let [slot] = slots.as_slice() else {
        return false;
    };
    !slot.optional
        && slot.legal_targets.iter().any(|target| {
            matches!(target, TargetRef::Object(id)
                if removal_target_is_worthwhile(state, ai_player, *id)
                    && removal_takes_effect(stack, removal, *id))
        })
}

/// CR 603.7: whether `ability` exiles a permanent and returns it, at once or
/// with a delayed trigger.
fn returns_what_it_exiles(ability: &AbilityDefinition) -> bool {
    let mut effects = collect_chain_effects(ability);
    let delayed: Vec<_> = effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::CreateDelayedTrigger { effect, .. } => Some(collect_chain_effects(effect)),
            _ => None,
        })
        .flatten()
        .collect();
    effects.extend(delayed);
    effects_include_flicker(&effects)
}

/// CR 701.21a: whether the ability's cost sacrifices no more than one permanent
/// and pays no life.
fn costs_at_most_one_permanent(ability: &AbilityDefinition) -> bool {
    let Some(cost) = &ability.cost else {
        return true;
    };
    cost.payment_components()
        .into_iter()
        .try_fold(0, |total: u32, component| match component {
            AbilityCost::Sacrifice(sacrifice) => {
                Some(total.saturating_add(sacrifice.requirement.fixed_count()?))
            }
            AbilityCost::PayLife { .. } => None,
            _ => Some(total),
        })
        .is_some_and(|total| total <= 1)
}

/// CR 701.21a: whether paying the ability's cost can sacrifice one of the AI's
/// lands, the source itself included.
fn cost_sacrifices_land(
    state: &GameState,
    source_id: ObjectId,
    ability: &AbilityDefinition,
) -> bool {
    let is_land = |id| {
        state
            .objects
            .get(&id)
            .is_some_and(|object| object.card_types.core_types.contains(&CoreType::Land))
    };
    ability.cost.as_ref().is_some_and(|cost| {
        cost.payment_components()
            .into_iter()
            .any(|component| match component {
                AbilityCost::Sacrifice(sacrifice) => match &sacrifice.target {
                    TargetFilter::SelfRef => is_land(source_id),
                    filter => target_filter_references_land(filter),
                },
                _ => false,
            })
    })
}

/// Whether a card in the AI's hand needs every mana source it has: the card is
/// castable this turn or next with all of them, or it costs more and the AI is
/// still short on lands. Colours, alternative costs and the command zone are not
/// read.
fn hand_needs_every_land(state: &GameState, ai_player: PlayerId) -> bool {
    let sources = controlled_mana_sources(state, ai_player);
    let lands = controlled_lands(state, ai_player);
    state.players[ai_player.0 as usize]
        .hand
        .iter()
        .filter_map(|id| state.objects.get(id))
        .filter(|card| !card.card_types.core_types.contains(&CoreType::Land))
        .map(|card| card.mana_cost.mana_value() as usize)
        .any(|mana_value| {
            mana_value >= sources && (mana_value <= sources + 1 || lands < LOW_LAND_COUNT_FLOOR)
        })
}

/// True when the filter reaches no opponent's creature worth removing: the whole
/// test for a harmful counter, which only a creature minds.
fn creature_removal_is_trivial(
    state: &GameState,
    ai_player: PlayerId,
    source_id: ObjectId,
    target: &TargetFilter,
) -> bool {
    targetable_threat_value(state, ai_player, target, source_id) <= 0.0
}

/// A placed counter is beneficial-by-default (indestructible, +1/+1)
/// unless its sign is negative. A harmful counter routes through removal
/// semantics; a beneficial counter is trivial only when it fizzles.
fn put_counter_is_trivial(
    state: &GameState,
    ai_player: PlayerId,
    source_id: ObjectId,
    ability: &AbilityDefinition,
    counter_type: &CounterType,
    target: &TargetFilter,
) -> bool {
    if counter_is_harmful(counter_type) {
        return creature_removal_is_trivial(state, ai_player, source_id, target);
    }
    put_counter_fizzles(state, ai_player, source_id, ability, target)
}

/// A self-targeted beneficial counter fizzles when paying the cost necessarily
/// removes the source — sacrificing the only recipient (Carrion Feeder with no
/// other creature to feed it).
fn put_counter_fizzles(
    state: &GameState,
    ai_player: PlayerId,
    source_id: ObjectId,
    ability: &AbilityDefinition,
    counter_target: &TargetFilter,
) -> bool {
    if !matches!(counter_target, TargetFilter::SelfRef) {
        return false;
    }
    ability
        .cost
        .as_ref()
        .is_some_and(|cost| sacrifice_must_remove_source(state, ai_player, source_id, cost))
}

/// True when paying `cost` necessarily sacrifices the ability's source — either
/// a `SelfRef` sacrifice, or a filtered sacrifice whose only legal AI-controlled
/// target is the source itself.
fn sacrifice_must_remove_source(
    state: &GameState,
    ai_player: PlayerId,
    source_id: ObjectId,
    cost: &AbilityCost,
) -> bool {
    match cost {
        AbilityCost::Sacrifice(sacrifice) => {
            if matches!(sacrifice.target, TargetFilter::SelfRef) {
                return true;
            }
            let filter_ctx = FilterContext::from_source(state, source_id);
            let mut matched_any = false;
            let mut matched_other = false;
            for &id in &state.battlefield {
                let Some(obj) = state.objects.get(&id) else {
                    continue;
                };
                if obj.controller == ai_player
                    && matches_target_filter(state, id, &sacrifice.target, &filter_ctx)
                {
                    matched_any = true;
                    if id != source_id {
                        matched_other = true;
                    }
                }
            }
            matched_any && !matched_other
        }
        AbilityCost::Composite { costs } | AbilityCost::OneOf { costs } => costs
            .iter()
            .any(|c| sacrifice_must_remove_source(state, ai_player, source_id, c)),
        _ => false,
    }
}

/// Harmful counters are the negative-sign counters (`-1/-1`, negative
/// power/toughness, or a generic counter whose name reads negative). Everything
/// else — `+1/+1`, keyword counters (indestructible), and other typed counters —
/// is treated as beneficial-by-default for the gate.
fn counter_is_harmful(counter_type: &CounterType) -> bool {
    match counter_type {
        CounterType::Minus1Minus1 => true,
        CounterType::PowerToughness { power, toughness } => *power < 0 || *toughness < 0,
        CounterType::Generic(name) => name.starts_with('-'),
        _ => false,
    }
}

/// The AI's life is a pressured resource when it is at or
/// below 5, or at or below the opponents' combined board power. Mirrors
/// `LifeTotalResourcePolicy`'s `ai_critical` test.
fn ai_life_critical(state: &GameState, ai_player: PlayerId) -> bool {
    let ai_life = state.players[ai_player.0 as usize].life;
    let opp_total_power: i32 = players::opponents(state, ai_player)
        .iter()
        .map(|&opp| board_stats(state, opp).power)
        .sum();
    ai_life <= 5 || ai_life <= opp_total_power
}

fn pay_life_criticality_mult(state: &GameState, ai_player: PlayerId) -> f64 {
    if ai_life_critical(state, ai_player) {
        PAY_LIFE_CRITICALITY_MULT
    } else {
        1.0
    }
}

/// Whether off-ability deck synergy justifies paying this self-cost even though
/// the ability's own effect is trivial. Complements the intrinsic-payoff check
/// in [`appraise_benefit`] — it covers value that lands elsewhere in a
/// lifegain/reanimator engine fed by the resource spent.
pub(crate) fn synergy_justifies_self_cost(
    features: &DeckFeatures,
    ability: &AbilityDefinition,
) -> bool {
    ability.cost.as_ref().is_some_and(|cost| {
        !contains_sacrifice_cost(cost) && synergy_justifies_cost(features, cost)
    })
}

/// A sacrifice leaf remains a real cost even when nested in a composite or a
/// choice of costs.  Treating a sibling lifegain/reanimator cost as a reason to
/// waive the whole tree would reintroduce the aristocrats exception indirectly.
fn contains_sacrifice_cost(cost: &AbilityCost) -> bool {
    cost.categories()
        .contains(&CostCategory::SacrificesPermanent)
}

fn synergy_justifies_cost(features: &DeckFeatures, cost: &AbilityCost) -> bool {
    match cost {
        // Sacrificing the source is a concrete cost, not a generic aristocrats
        // discount.  Death triggers remain part of an ability's actual payoff
        // appraisal; they must not make an otherwise trivial activation free.
        AbilityCost::Sacrifice(_) => false,
        AbilityCost::PayLife { .. } => features.lifegain.commitment >= SYNERGY_COMMITMENT_FLOOR,
        AbilityCost::Discard { .. } => features.reanimator.commitment >= SYNERGY_COMMITMENT_FLOOR,
        // Exile from the AI's own hand/graveyard: no synergy stand-down. Graveyard
        // exile is a strict loss for a reanimator deck (it removes fuel), and no
        // real card pairs a trivial payoff with a hand-exile self-cost.
        AbilityCost::Exile { .. } => false,
        AbilityCost::Composite { costs } | AbilityCost::OneOf { costs } => costs
            .iter()
            .any(|cost| synergy_justifies_cost(features, cost)),
        _ => false,
    }
}

/// Count AI-controlled death-trigger payoff objects currently on the battlefield.
/// Uses `death_trigger_names` as an identity-lookup list — the structural
/// classification already happened at deck-build time in `aristocrats::detect`.
/// Shared with `FreeOutletActivationPolicy` (the aristocrats sac-outlet path).
pub(crate) fn count_death_triggers_on_board(
    state: &GameState,
    player: PlayerId,
    death_trigger_names: &[String],
) -> usize {
    if death_trigger_names.is_empty() {
        return 0;
    }
    state
        .battlefield
        .iter()
        .filter_map(|id| state.objects.get(id))
        .filter(|obj: &&GameObject| obj.controller == player && obj.zone == Zone::Battlefield)
        .filter(|obj| death_trigger_names.iter().any(|name| name == &obj.name))
        .count()
}

/// CR 603.6c + CR 603.10a: whether sacrificing `cards` fires a trigger that
/// `player` controls and that sacrificing `instead_of` would not. This reads the
/// live permanents, so it covers a permanent's own death trigger, the ones
/// keywords such as undying install, an attached Equipment's, and observers the
/// deck census does not count. An intervening "if" is not checked, so a trigger
/// that would fail it still counts.
pub(crate) fn sacrifice_fires_extra_trigger(
    state: &GameState,
    player: PlayerId,
    cards: &[ObjectId],
    instead_of: &[ObjectId],
) -> bool {
    battlefield_active_triggers(state)
        .filter(|(source, _)| source.controller == player)
        .any(|(source, active)| {
            let ctx = FilterContext::from_source(state, source.id);
            let fires = |cards: &[ObjectId]| {
                cards
                    .iter()
                    .any(|&id| trigger_sees_sacrifice(state, active.definition, id, &ctx))
            };
            fires(cards) && !fires(instead_of)
        })
}

/// CR 701.21a: a sacrifice is the sacrifice event itself and a move from the
/// battlefield to the graveyard.
fn trigger_sees_sacrifice(
    state: &GameState,
    trigger: &TriggerDefinition,
    sacrificed: ObjectId,
    ctx: &FilterContext<'_>,
) -> bool {
    let sees = |filter: Option<&TargetFilter>| {
        filter.is_none_or(|filter| matches_target_filter(state, sacrificed, filter, ctx))
    };
    let from = Some(Zone::Battlefield);
    let reaches = |destination: Option<Zone>, constraint: &DestinationConstraint| {
        destination.is_none_or(|zone| zone == Zone::Graveyard)
            && constraint.matches_from(&Some(Zone::Graveyard))
    };
    match trigger.mode {
        TriggerMode::Sacrificed | TriggerMode::SacrificedOnce => sees(trigger.valid_card.as_ref()),
        TriggerMode::ChangesZone | TriggerMode::ChangesZoneAll
            if !trigger.zone_change_clauses.is_empty() =>
        {
            trigger.zone_change_clauses.iter().any(|clause| {
                clause.origin.matches_from(&from)
                    && reaches(clause.destination, &clause.destination_constraint)
                    && sees(clause.valid_card.as_ref())
            })
        }
        TriggerMode::ChangesZone | TriggerMode::ChangesZoneAll | TriggerMode::LeavesBattlefield => {
            let leaves = if trigger.origin_zones.is_empty() {
                trigger.origin.is_none() || trigger.origin == from
            } else {
                trigger.origin_zones.contains(&Zone::Battlefield)
            };
            leaves
                && reaches(trigger.destination, &trigger.destination_constraint)
                && sees(trigger.valid_card.as_ref())
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AiConfig;
    use crate::context::AiContext;
    use crate::policies::context::{PolicyContext, SearchDepth};
    use crate::policies::registry::{PolicyVerdict, TacticalPolicy};
    use crate::policies::self_cost_value::SelfCostValuePolicy;
    use engine::ai_support::{ActionMetadata, AiDecisionContext, CandidateAction, TacticalClass};
    use engine::game::scenario::{GameScenario, P0};
    use engine::types::actions::GameAction;
    use engine::types::game_state::{CastPaymentMode, WaitingFor};
    use engine::types::phase::Phase;

    /// Penance and Hidden Retreat cost only a hand card. With an empty stack the
    /// activation buys nothing, so it must not look free: one hand card is priced
    /// as a discard. Battlefield Scrounger's three graveyard cards are priced as
    /// three graveyard exiles.
    #[test]
    fn cards_put_into_the_library_are_a_priced_self_cost() {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let penance = scenario
            .add_enchantment_from_oracle(
                P0,
                "Penance",
                "Put a card from your hand on top of your library: The next time a black or red source of your choice would deal damage this turn, prevent that damage.",
            )
            .id();
        let scrounger = scenario
            .add_creature_from_oracle(
                P0,
                "Battlefield Scrounger",
                3,
                3,
                "Threshold — Put three cards from your graveyard on the bottom of your library: This creature gets +3/+3 until end of turn. Activate only once each turn and only if there are seven or more cards in your graveyard.",
            )
            .id();
        scenario.add_card_to_hand(P0, "Hand Card");
        let runner = scenario.build();
        let state = runner.state();
        assert!(state.stack.is_empty());

        let config = AiConfig::default();
        let penalties = PolicyPenalties::default();
        for (source, price) in [
            (penance, penalties.self_cost_discard_per_card),
            (
                scrounger,
                3.0 * penalties.self_cost_exile_graveyard_per_card,
            ),
        ] {
            let cost = state.objects[&source].abilities[0]
                .cost
                .as_ref()
                .expect("the ability has a cost");
            assert!(self_cost_in_scope(cost));
            assert_eq!(real_self_cost(state, P0, source, cost, &penalties), price);
        }

        let candidate = CandidateAction {
            action: GameAction::ActivateAbility {
                source_id: penance,
                ability_index: 0,
                payment_mode: CastPaymentMode::Auto,
            },
            metadata: ActionMetadata::for_actor(Some(P0), TacticalClass::Ability),
        };
        let decision = AiDecisionContext {
            waiting_for: WaitingFor::Priority { player: P0 },
            candidates: Vec::new(),
        };
        let mut context = AiContext::empty(&config.weights);
        context.player = P0;
        let verdict = SelfCostValuePolicy.verdict(&PolicyContext {
            state,
            decision: &decision,
            candidate: &candidate,
            ai_player: P0,
            config: &config,
            context: &context,
            cast_facts: None,
            search_depth: SearchDepth::Root,
        });
        assert!(
            matches!(
                &verdict,
                PolicyVerdict::Reject { reason } if reason.kind == "self_cost_trivial_benefit"
            ),
            "got {verdict:?}"
        );
    }
}
