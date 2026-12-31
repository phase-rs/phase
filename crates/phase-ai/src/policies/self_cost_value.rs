//! Net-value gate policy for self-cost ability activations.
//!
//! Thin adapter over `self_cost.rs`: fetches the activated ability, confirms its
//! cost spends a self-resource (sacrifice / pay-life / discard / self-exile),
//! stands down when off-ability deck synergy justifies the cost, then prices the
//! cost against the ability's immediate payoff. A real cost with a trivial
//! payoff is rejected (scoring `-inf`, so Pass wins); a cheap cost is merely
//! deprioritized; a payoff that can be confidently and completely priced is
//! compared against the cost — and a payoff **certified smaller than the cost is
//! rejected**, not discounted — and a real payoff that cannot be soundly priced
//! (unpriceable effect, or an unmodeled rider in the chain) is left alone.
//!
//! This policy is the **single authority** for the cost-vs-benefit question on
//! every self-cost activation, mana-costed sacrifice outlets included.
//!
//! # Why the underwater arm is categorical and not graduated
//!
//! An earlier revision scored the underwater case in proportion to the
//! shortfall, on the argument that search should stay able to override it. That
//! was **falsified by measurement** (see `policies::tests::sac_outlet_drain_repro`
//! for the executed record). The final decision is a softmax *sample*
//! (`search::softmax_select_pairs`) at Medium `temperature = 1.0`, repeated over
//! ~100 priority windows per game: repricing a repeatable outlet from `+0.85` to
//! `-0.65` cut the per-window activation probability 63.9% → 28.3%, a real 2.3×
//! improvement, and the board drained **identically**, because P(at least one
//! selection over that many windows) ≈ 1.0 either way.
//!
//! The general law, worth carrying to any policy verdict on a *repeatable*
//! candidate: **a graduated penalty is a rate, a `Reject` is a bound, and a rate
//! cannot enforce a bound over unbounded trials.** Only `-inf` is categorical —
//! its softmax weight is `exp(-inf) = 0`. So a graduated "discouragement" on a
//! trade this policy has certified as a loss means "do it eventually", which is
//! the opposite of what the certification says.
//!
//! # Why the trivial-payoff bound is a life COUNT and not a price
//!
//! The law above says a bound cannot be enforced by a rate — but stating a bound
//! still requires choosing the unit it is expressed in, and for the trivial
//! branch that unit is the resource, not its price.
//!
//! `self_cost::real_self_cost` prices pay-life at `points *
//! self_cost_pay_life_per_point` (0.15/point), multiplied by 4.0 only when life
//! is already a pressured resource. An unpressured Adanto Vanguard ("Pay 4 life:
//! this creature gains indestructible until end of turn") therefore prices at
//! 0.60, under `REAL_COST_FLOOR`, and lands on the graduated `self_cost_marginal`
//! branch — a −0.60 rate against an ability that can be activated in every
//! priority window, which is exactly the shape the law above forbids. Raising
//! `self_cost_pay_life_per_point` until 4 life clears the floor would reach that
//! case, but only by moving every *priced* comparison a life leg participates in
//! (the `Priced` arm's net, every mixed-cost outlet boundary) — a measured AI
//! behaviour change that needs an ai-gate calibration to justify.
//!
//! The veto side needs no calibration at all, because it never compares against
//! a benefit: the payoff has already been certified trivial. So the question it
//! asks is the one the player actually faces — **is this at least
//! `self_cost_material_life` life?** A count is the right unit for the same
//! reason `-inf` is the right verdict: the answer must not move when the rate
//! moves, and must not drift when CMA-ES retrains the per-point price.
//!
//! **The veto fires only on a Trivial-proper chain**
//! (`BenefitAppraisal::Trivial { any_unmodeled: false }`), where every effect
//! was explicitly classified trivial. A chain carrying an unmodeled effect —
//! `Effect::Pump` among them, so the whole Desolation Prowler class ("Pay 2
//! life: this creature gets +2/+2 until end of turn") — reports "no payoff" only
//! as an absence of evidence, so it keeps the graduated branch. Its activation
//! *timing* is a separate policy's job, not this one's.
//!
//! # The payment step
//!
//! At a spell's mana-payment step (CR 601.2g–h) the only question is whether a
//! self-cost mana activation is needed at all. CR 605.3a lets a mana ability
//! wait for any later priority, so once passing already pays the cost, another
//! activation spends a self-resource for mana the cast doesn't use. Each one is
//! an independent softmax trial at every payment decision — the repeatable
//! shape the law above covers — so the arm `Reject`s, and only when the engine
//! certifies the activation as surplus (`ai_support::surplus_mana_activation`:
//! the pass finalizes, the payer then has priority and can still activate it,
//! the new unit can't change anything the cast records under any spend, and the
//! cast triggers the same abilities either way).
//! Sources whose activation opens a choice (Blood Celebrant's colour, Ashnod's
//! Altar's sacrifice), multi-mana and rider-bearing units, ability payments
//! (CR 602.2b), and any spend permission (CR 609.4b) are not certified and stay
//! neutral.
//!
//! # The sacrifice payment
//!
//! The activation is admitted at the price of its cheapest fodder, but which
//! permanent is given up is a later, separate sample. Without a bound there, a
//! Clue on board admits the activation and a creature the gate would have
//! refused can still pay for it. So the same rule judges each offered selection
//! at its own price. The cheapest selection is never refused, because the AI
//! must be able to answer the prompt. The rule stands down when the choice
//! changes what the payment buys: the ability reads the sacrificed permanent, or
//! the AI controls a death payoff from its deck. It also spares any selection
//! that fires a trigger the cheapest one would not, such as the creature's own
//! "when this creature dies".
//!
//! # The removal target
//!
//! A removal ability is admitted for its best target, but the target is a later,
//! separate sample too, and the search cannot tell a dual land from Bazaar of
//! Baghdad. So a land that only makes one mana is discouraged while the same
//! opponent has a better one in the slot. It is a score because the dual can be
//! right, for example as the only source of a colour. The choice between
//! opponents is left to the policies that weigh them.

use engine::ai_support::{AppliedActivation, PaymentSurplusSeeds, SurplusManaActivation};
use engine::types::ability::{AbilityDefinition, AbilityTag, CostCategory, TargetRef};
use engine::types::actions::GameAction;
use engine::types::game_state::{CostResume, GameState, PayCostKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use super::context::{PolicyContext, PolicySweep, SacrificePayment};
use super::registry::{
    DecisionKind, PolicyId, PolicyReason, PolicyRegistry, PolicyVerdict, TacticalPolicy,
    CRITICAL_MAX,
};
use super::self_cost::{
    appraise_benefit, cost_is_material, count_death_triggers_on_board,
    payoff_reads_cost_paid_object, real_self_cost, sacrifice_fires_extra_trigger,
    self_cost_in_scope, self_counter_cost_preview, synergy_justifies_self_cost, BenefitAppraisal,
    SelfCounterCostPreview,
};
use super::stack_awareness::{removal_step, RemovalStep, StackForecast};
use super::strategy_helpers::{
    is_low_value_land, removal_takes_effect, removal_target_is_worthwhile, sacrifice_cost,
};
use crate::ability_chain::collect_chain_effects;
use crate::cast_facts::{effective_activated_ability, mana_activation_ability};
use crate::decision_kind::classify as classify_decision;
use crate::features::DeckFeatures;
use crate::planner::PreparedCandidate;

/// At or above this priced self-cost, a trivial-benefit activation is a real
/// loss and is rejected. Below it, a trivial-benefit activation is only
/// deprioritized (never hard-rejected) — but it is still never treated as a
/// benefit-present play.
const REAL_COST_FLOOR: f64 = 1.0;

pub struct SelfCostValuePolicy;

impl TacticalPolicy for SelfCostValuePolicy {
    fn id(&self) -> PolicyId {
        PolicyId::SelfCostValue
    }

    fn decision_kinds(&self) -> &'static [DecisionKind] {
        &[
            DecisionKind::ActivateAbility,
            DecisionKind::ManaPayment,
            DecisionKind::SelectTarget,
        ]
    }

    fn activation(
        &self,
        _features: &DeckFeatures,
        _state: &GameState,
        _player: PlayerId,
    ) -> Option<f32> {
        // activation-constant: cost-axis backstop for every activated-ability candidate; scope gating happens in `verdict`.
        Some(1.0)
    }

    fn verdict(&self, ctx: &PolicyContext<'_>) -> PolicyVerdict {
        self.verdict_in_sweep(ctx, &mut PolicySweep::new(ctx.state, ctx.decision))
    }

    fn verdict_in_sweep(
        &self,
        ctx: &PolicyContext<'_>,
        sweep: &mut PolicySweep<'_>,
    ) -> PolicyVerdict {
        // CR 601.2g: at a spell's payment step only the surplus arm runs, so an
        // activation the payment needs stays exactly neutral.
        if classify_decision(&ctx.decision.waiting_for, &ctx.candidate.action)
            == DecisionKind::ManaPayment
        {
            return payment_surplus_verdict(ctx, PolicyRegistry::shared());
        }

        if let GameAction::SelectCards { cards } = &ctx.candidate.action {
            return sacrifice_payment_verdict(ctx, sweep, cards);
        }

        if let GameAction::ChooseTarget {
            target: Some(TargetRef::Object(target)),
        } = &ctx.candidate.action
        {
            return removal_target_verdict(ctx, sweep, *target);
        }

        let GameAction::ActivateAbility { source_id, .. } = &ctx.candidate.action else {
            return PolicyVerdict::neutral(PolicyReason::new("self_cost_value_na"));
        };

        let Some(ability) = ctx.effective_activated_ability() else {
            return PolicyVerdict::neutral(PolicyReason::new("self_cost_value_na"));
        };

        if let Some(verdict) = counter_replenishment_verdict(
            self_counter_cost_preview(ctx.state, ctx.ai_player, *source_id, &ability),
            ctx.penalties(),
        ) {
            return verdict;
        }

        if ability.ability_tag == Some(AbilityTag::Cycling) {
            return PolicyVerdict::neutral(PolicyReason::new("self_cost_cycling_deferred"));
        }

        let Some(cost) = ability.cost.as_ref() else {
            return PolicyVerdict::neutral(PolicyReason::new("self_cost_value_na"));
        };

        if !self_cost_in_scope(cost) {
            return PolicyVerdict::neutral(PolicyReason::new("self_cost_value_na"));
        }

        let features = ctx
            .context
            .session
            .features
            .get(&ctx.ai_player)
            .cloned()
            .unwrap_or_default();

        if synergy_justifies_self_cost(&features, &ability) {
            return PolicyVerdict::neutral(PolicyReason::new("self_cost_synergy_justified"));
        }

        let cost_value =
            real_self_cost(ctx.state, ctx.ai_player, *source_id, cost, ctx.penalties());

        let cost_milli = (cost_value * 1000.0) as i64;

        let appraisal = appraise_benefit(
            &mut sweep.stack,
            ctx.ai_player,
            *source_id,
            &ability,
            ctx.penalties(),
        );
        let refused = trade_is_refused(appraisal, cost_value);

        match appraisal {
            BenefitAppraisal::Trivial { any_unmodeled } => {
                // Two independent grounds for the same categorical veto. The
                // priced one applies to every chain that reached here. The
                // materiality one is restricted to Trivial-PROPER chains: with
                // an unmodeled effect in the chain, "trivial" is an absence of
                // evidence rather than a finding, and a bound may not rest on
                // it. See the module docs for why the second is a life count.
                if refused
                    || (!any_unmodeled
                        && cost_is_material(
                            ctx.state,
                            ctx.ai_player,
                            *source_id,
                            cost,
                            ctx.penalties(),
                        ))
                {
                    return PolicyVerdict::reject(
                        PolicyReason::new("self_cost_trivial_benefit")
                            .with_fact("cost_milli", cost_milli)
                            .with_fact("benefit", 0),
                    );
                }
                // Trivial payoff, but the priced self-cost is below the
                // real-loss floor: deprioritize with an auto-banded negative
                // delta. No trivial self-cost play may resolve to
                // `self_cost_benefit_present`, and the `self_cost_marginal`
                // reason deliberately does NOT claim a benefit.
                PolicyVerdict::score(
                    -cost_value,
                    PolicyReason::new("self_cost_marginal").with_fact("cost_milli", cost_milli),
                )
            }
            BenefitAppraisal::Priced { value } => {
                let benefit_milli = (value * 1000.0) as i64;
                if !refused {
                    // Inclusive boundary: net == 0 covers. A 0/1 creature token
                    // prices at `max(creature_combat_value(0,1) = 1.0, 0.5) =
                    // 1.0` against draw(1) = 1.0 — exactly 0. Cracking it is
                    // intended; the comparison means "not a loss", and an
                    // exact-cover crack is allowed. Neutral rather than
                    // positive: `CardAdvantagePolicy`/`DrawPayoffPolicy` already
                    // reward the draw on this same candidate, so a positive
                    // delta here would double-count.
                    //
                    // NOTE: tap state is deliberately NOT part of this boundary.
                    // `sacrifice_cost` prices the permanent intrinsically, so a
                    // tapped 1/1 token still costs 2.5 and stays underwater. The
                    // earlier tapped-discounted reading put it at exactly 0 here
                    // and made this arm the escape hatch a whole board drained
                    // through. Fixed at the give-up authority, not at this
                    // boundary.
                    PolicyVerdict::neutral(
                        PolicyReason::new("self_cost_benefit_covers_cost")
                            .with_fact("cost_milli", cost_milli)
                            .with_fact("benefit_milli", benefit_milli),
                    )
                } else {
                    // net < 0: a CERTIFIED losing trade — the chain was fully
                    // priced, the quantity read, the cost bound
                    // filter-faithfully, and every modeled justification
                    // (synergy payoff on board, life pressure, unpriceable or
                    // unmodeled value, counter replenishment, cycling, cEDH
                    // bracket) already declined to stand the comparison down.
                    //
                    // Categorical, not graduated: under repeated softmax
                    // sampling any finite negative is eventually selected while
                    // fodder remains (measured — see the module docs and
                    // `policies::tests::sac_outlet_drain_repro`), so a graduated
                    // "discouragement" here means "do it eventually", the
                    // opposite of what this verdict certifies.
                    //
                    // There is no threshold constant in the restraint: the
                    // boundary is the sign of the net, inclusive at zero. The
                    // magnitudes that set WHERE that sign flips
                    // (`creature_combat_value`'s 1.5*P + T, `SINGLE_CARD_VALUE`,
                    // `sacrifice_token_cost`, the per-life coefficient) live in
                    // eval, which is where calibration belongs.
                    PolicyVerdict::reject(
                        PolicyReason::new("self_cost_benefit_underwater")
                            .with_fact("cost_milli", cost_milli)
                            .with_fact("benefit_milli", benefit_milli),
                    )
                }
            }
            BenefitAppraisal::Unpriced => {
                PolicyVerdict::neutral(PolicyReason::new("self_cost_benefit_present"))
            }
        }
    }
}

/// Whether giving up `price` for this payoff is a loss the policy refuses.
fn trade_is_refused(appraisal: BenefitAppraisal, price: f64) -> bool {
    match appraisal {
        BenefitAppraisal::Trivial { .. } => price >= REAL_COST_FLOOR,
        // Cost and benefit are summed from different coefficients, so an
        // exact-cover trade can land a few ULPs below zero. This veto is
        // categorical, so that rounding must not decide the boundary.
        BenefitAppraisal::Priced { value } => {
            value - price < -f64::EPSILON * value.abs().max(price.abs()).max(1.0)
        }
        BenefitAppraisal::Unpriced => false,
    }
}

/// CR 602.2b + CR 601.2h: the activation's cost is paid after the ability is
/// announced, so the permanent given up is chosen here. Rejects a selection the
/// activation gate would refuse at that price while a cheaper one is offered.
fn sacrifice_payment_verdict(
    ctx: &PolicyContext<'_>,
    sweep: &mut PolicySweep<'_>,
    cards: &[ObjectId],
) -> PolicyVerdict {
    let neutral = |reason| PolicyVerdict::neutral(PolicyReason::new(reason));
    let WaitingFor::PayCost {
        kind: PayCostKind::Sacrifice,
        resume: CostResume::Spell { spell },
        count,
        min_count,
        ..
    } = &ctx.decision.waiting_for
    else {
        return neutral("self_cost_value_na");
    };
    // With a variable count the payoff may grow with the number given up.
    let Some(ability_index) = spell
        .activation_ability_index
        .filter(|_| count == min_count)
    else {
        return neutral("self_cost_value_na");
    };
    let source_id = spell.object_id;
    let Some(ability) = effective_activated_ability(
        ctx.state,
        &GameAction::ActivateAbility {
            source_id,
            ability_index,
            payment_mode: spell.payment_mode,
        },
    ) else {
        return neutral("self_cost_value_na");
    };
    if payoff_reads_cost_paid_object(&ability) {
        return neutral("self_cost_payoff_reads_fodder");
    }
    // The appraisal prices only the ability's own effect. A death payoff in play
    // can make the creature worth more than the token, even win the game. How
    // much can depend on which creature dies, so every selection is spared.
    if ctx
        .context
        .session
        .features
        .get(&ctx.ai_player)
        .is_some_and(|features| {
            count_death_triggers_on_board(
                ctx.state,
                ctx.ai_player,
                &features.aristocrats.death_trigger_names,
            ) > 0
        })
    {
        return neutral("self_cost_payment_death_payoff");
    }

    let price_of = |cards: &[ObjectId]| -> f64 {
        cards
            .iter()
            .map(|&id| sacrifice_cost(ctx.state, id, ctx.penalties()))
            .sum()
    };
    let price = price_of(cards);
    let decision = sweep.decision;
    let payment = *sweep.sacrifice_payment.get_or_insert_with(|| {
        // A draw can be priced only while a player has priority. Appraise on
        // the priority window the ability was activated in.
        let mut at_activation = ctx.state.clone();
        at_activation.waiting_for = WaitingFor::Priority {
            player: ctx.ai_player,
        };
        let (cheapest, cheapest_price) = decision
            .candidates
            .iter()
            .filter_map(|candidate| match &candidate.action {
                GameAction::SelectCards { cards } => Some((cards.as_slice(), price_of(cards))),
                _ => None,
            })
            .min_by(|(_, a), (_, b)| a.total_cmp(b))
            .unwrap_or((&[], f64::INFINITY));
        SacrificePayment {
            cheapest,
            cheapest_price,
            appraisal: appraise_benefit(
                &mut StackForecast::new(&at_activation),
                ctx.ai_player,
                source_id,
                &ability,
                ctx.penalties(),
            ),
        }
    });
    if price > payment.cheapest_price && trade_is_refused(payment.appraisal, price) {
        // The appraisal does not price a trigger that only this selection fires.
        if sacrifice_fires_extra_trigger(ctx.state, ctx.ai_player, cards, payment.cheapest) {
            return neutral("self_cost_payment_fires_trigger");
        }
        return PolicyVerdict::reject(
            PolicyReason::new("self_cost_payment_over_payoff")
                .with_fact("cost_milli", (price * 1000.0) as i64)
                .with_fact("cheapest_milli", (payment.cheapest_price * 1000.0) as i64),
        );
    }
    neutral("self_cost_payment_admitted")
}

/// CR 602.2b + CR 601.2c: the ability's target is chosen after the activation is
/// announced. Discourages spending the removal on a land that only makes one
/// mana while the same opponent has a target worth the sacrifice.
fn removal_target_verdict(
    ctx: &PolicyContext<'_>,
    sweep: &mut PolicySweep<'_>,
    target: ObjectId,
) -> PolicyVerdict {
    let neutral = |reason| PolicyVerdict::neutral(PolicyReason::new(reason));
    let WaitingFor::TargetSelection {
        pending_cast,
        selection,
        ..
    } = &ctx.decision.waiting_for
    else {
        return neutral("self_cost_value_na");
    };
    let Some(ability_index) = pending_cast.activation_ability_index else {
        return neutral("self_cost_value_na");
    };
    if !is_low_value_land(ctx.state, ctx.ai_player, target) {
        return neutral("self_cost_removal_target_admitted");
    }
    let Some(ability) = effective_activated_ability(
        ctx.state,
        &GameAction::ActivateAbility {
            source_id: pending_cast.object_id,
            ability_index,
            payment_mode: pending_cast.payment_mode,
        },
    )
    .filter(|ability| {
        ability
            .cost_categories()
            .contains(&CostCategory::SacrificesPermanent)
    }) else {
        return neutral("self_cost_value_na");
    };
    let effects = collect_chain_effects(&ability);
    let [removal] = effects[..] else {
        return neutral("self_cost_value_na");
    };
    if !matches!(
        removal_step(removal),
        Some(
            RemovalStep::Destroy
                | RemovalStep::Bounce
                | RemovalStep::ChangeZone {
                    destination: Zone::Exile | Zone::Graveyard
                }
        )
    ) {
        return neutral("self_cost_value_na");
    }
    let controller_of = |id: ObjectId| ctx.state.objects.get(&id).map(|object| object.controller);
    let has_better_target = selection.current_legal_targets.iter().any(|other| {
        matches!(other, TargetRef::Object(other)
            if *other != target
                && controller_of(*other) == controller_of(target)
                && removal_target_is_worthwhile(ctx.state, ctx.ai_player, *other)
                && removal_takes_effect(&mut sweep.stack, removal, *other))
    });
    if !has_better_target {
        return neutral("self_cost_removal_target_admitted");
    }
    PolicyVerdict::critical(
        -CRITICAL_MAX,
        PolicyReason::new("self_cost_lesser_removal_target"),
    )
}

/// The mana activation the payment arm prices: `action` activates a mana
/// ability whose cost spends a self-resource.
fn payment_arm_activation(
    state: &GameState,
    action: &GameAction,
) -> Option<(ObjectId, AbilityDefinition)> {
    mana_activation_ability(state, action)
        .filter(|(_, ability)| ability.cost.as_ref().is_some_and(self_cost_in_scope))
}

/// The root's witnessed successors of the activations the payment arm prices,
/// as certificate seeds, so the certificate reads each one instead of applying
/// the activation again. `None` when the decision has none.
pub(crate) fn payment_surplus_seeds(
    state: &GameState,
    prepared: &[PreparedCandidate],
) -> Option<PaymentSurplusSeeds> {
    let applied: Vec<_> = prepared
        .iter()
        .filter(|prepared| payment_arm_activation(state, &prepared.candidate.action).is_some())
        .filter_map(|prepared| {
            Some((
                prepared.candidate.action.clone(),
                AppliedActivation {
                    state: prepared.payment_successor.clone()?,
                    trace: prepared.payment_trace.clone()?,
                },
            ))
        })
        .collect();
    (!applied.is_empty()).then(|| PaymentSurplusSeeds::new(state, applied))
}

/// The payment-step arm: a self-cost mana activation the engine certifies as
/// surplus (`ai_support::PaymentSurplusDecision`) is rejected, provided the
/// decision's pass — the finisher the certificate relies on — is itself an
/// admissible (finite) row under `registry`. Everything else is neutral. The
/// certificate's decision-level work (the finisher and the mana actions offered
/// after it) is prepared once per decision on `AiContext::payment_surplus`,
/// seeded with the activations the root already applied
/// ([`payment_surplus_seeds`]).
///
/// Each surplus activation is an independent softmax trial at every payment
/// step, so this is the repeatable-candidate shape the module docs' law covers:
/// only a `Reject` bounds it.
pub(crate) fn payment_surplus_verdict(
    ctx: &PolicyContext<'_>,
    registry: &PolicyRegistry,
) -> PolicyVerdict {
    let neutral = |reason| PolicyVerdict::neutral(PolicyReason::new(reason));
    // Lookahead nodes price the life in the leaf eval; the certificate's
    // simulations run only for the committed decision.
    if !ctx.at_root() {
        return neutral("self_cost_payment_surplus_na");
    }
    let Some((source_id, ability)) = payment_arm_activation(ctx.state, &ctx.candidate.action)
    else {
        return neutral("self_cost_payment_surplus_na");
    };
    let Some(cost) = ability.cost.as_ref() else {
        return neutral("self_cost_payment_surplus_na");
    };
    let features = ctx
        .context
        .session
        .features
        .get(&ctx.ai_player)
        .cloned()
        .unwrap_or_default();
    if synergy_justifies_self_cost(&features, &ability) {
        return neutral("self_cost_synergy_justified");
    }
    let decision = ctx.context.payment_surplus.decision(ctx.state);
    match decision.certify(ctx.state, &ctx.candidate.action) {
        SurplusManaActivation::NotCertified(_) => neutral("self_cost_payment_surplus_na"),
        SurplusManaActivation::Surplus if !finisher_admissible(ctx, registry) => {
            neutral("self_cost_payment_surplus_na")
        }
        SurplusManaActivation::Surplus => {
            let cost_value =
                real_self_cost(ctx.state, ctx.ai_player, source_id, cost, ctx.penalties());
            PolicyVerdict::reject(
                PolicyReason::new("self_cost_payment_surplus")
                    .with_fact("cost_milli", (cost_value * 1000.0) as i64),
            )
        }
    }
}

/// Whether the decision's pass — the action that finalizes the payment — is a
/// finite row under `registry`, so a surplus `Reject` always leaves the AI an
/// admissible way to finish the cast.
pub(crate) fn finisher_admissible(ctx: &PolicyContext<'_>, registry: &PolicyRegistry) -> bool {
    let Some(pass) = ctx
        .decision
        .candidates
        .iter()
        .find(|candidate| candidate.action == GameAction::PassPriority)
    else {
        return false;
    };
    registry
        .score(&PolicyContext {
            state: ctx.state,
            decision: ctx.decision,
            candidate: pass,
            ai_player: ctx.ai_player,
            config: ctx.config,
            context: ctx.context,
            cast_facts: None,
            search_depth: ctx.search_depth,
        })
        .is_finite()
}

/// Conservatively prices the exact self-counter-replenishment preview.
///
/// CR 614.1: A replacement can prevent the counter event or redirect it to an
/// unsupported event class. Either outcome means this policy cannot assume the
/// activation repays its counter cost, so both receive the bounded penalty.
/// Applied, choice-required, and transformed outcomes remain neutral because
/// they do not establish that replenishment has failed.
fn counter_replenishment_verdict(
    preview: Option<SelfCounterCostPreview>,
    penalties: &crate::config::PolicyPenalties,
) -> Option<PolicyVerdict> {
    let reason = match preview {
        Some(SelfCounterCostPreview::Prevented) => "self_cost_counter_replacement_prevented",
        Some(SelfCounterCostPreview::Unsupported) => "self_cost_counter_replacement_unsupported",
        Some(
            SelfCounterCostPreview::Applied
            | SelfCounterCostPreview::ChoiceRequired
            | SelfCounterCostPreview::Transformed,
        )
        | None => return None,
    };
    Some(PolicyVerdict::strong(
        -penalties.self_cost_counter_replacement_prevented_penalty,
        PolicyReason::new(reason),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AiConfig;
    use crate::context::AiContext;
    use crate::features::aristocrats::AristocratsFeature;
    use crate::features::landfall::LandfallFeature;
    use crate::features::lifegain::LifegainFeature;
    use crate::features::reanimator::ReanimatorFeature;
    use crate::features::DeckFeatures;
    use crate::policies::self_cost::{chain_effect_trivialities, EffectTriviality};
    use crate::session::AiSession;
    use engine::ai_support::{ActionMetadata, AiDecisionContext, CandidateAction, TacticalClass};
    use engine::game::bracket_estimate::CommanderBracketTier;
    use engine::game::effects::draw::can_draw_at_least_one;
    use engine::game::object_reads::Reader;
    use engine::game::zones::create_object;
    use engine::types::ability::{
        AbilityCost, AbilityDefinition, AbilityKind, CardSelectionMode, ContinuousModification,
        ControllerRef, DiscardSelfScope, DrawReplacementScope, Duration, Effect, ManaContribution,
        ManaProduction, ObjectScope, PlayerScope, PtValue, QuantityExpr, QuantityModification,
        QuantityRef, ReplacementCondition, ReplacementDefinition, ReplacementMode,
        ReplacementPlayerScope, SacrificeCost, StaticDefinition, TargetFilter, TypeFilter,
        TypedFilter, EXILE_COST_ANY_NUMBER, EXILE_COST_X,
    };
    use engine::types::card_type::CoreType;
    use engine::types::counter::{CounterMatch, CounterType};
    use engine::types::game_state::{GameState, WaitingFor};
    use engine::types::identifiers::{CardId, ObjectId};
    use engine::types::keywords::{Keyword, KeywordKind};
    use engine::types::phase::Phase;
    use engine::types::player::PlayerId;
    use engine::types::replacements::ReplacementEvent;
    use engine::types::statics::{ProhibitionScope, StaticMode};
    use engine::types::zones::Zone;
    use std::sync::Arc;

    const AI: PlayerId = PlayerId(0);
    const OPP: PlayerId = PlayerId(1);

    // --- fixture builders -------------------------------------------------

    fn activated(effect: Effect, cost: AbilityCost) -> AbilityDefinition {
        let mut ability = AbilityDefinition::new(AbilityKind::Activated, effect);
        ability.cost = Some(cost);
        ability
    }

    fn sac_creature_cost() -> AbilityCost {
        AbilityCost::Sacrifice(SacrificeCost::count(
            TargetFilter::Typed(TypedFilter::creature().controller(ControllerRef::You)),
            1,
        ))
    }

    fn sac_land_cost() -> AbilityCost {
        AbilityCost::Sacrifice(SacrificeCost::count(
            TargetFilter::Typed(TypedFilter::new(TypeFilter::Land)),
            1,
        ))
    }

    fn gain_life(amount: i32) -> Effect {
        Effect::GainLife {
            amount: QuantityExpr::Fixed { value: amount },
            player: TargetFilter::Controller,
        }
    }

    fn draw(count: i32) -> Effect {
        Effect::Draw {
            count: QuantityExpr::Fixed { value: count },
            target: TargetFilter::Controller,
        }
    }

    fn deal_fixed(value: i32) -> Effect {
        Effect::DealDamage {
            amount: QuantityExpr::Fixed { value },
            target: TargetFilter::Any,
            damage_source: None,
            excess: None,
        }
    }

    fn deal_dynamic() -> Effect {
        // Fling shape: damage equal to a creature's power (non-Fixed quantity).
        Effect::DealDamage {
            amount: QuantityExpr::Ref {
                qty: QuantityRef::Power {
                    scope: ObjectScope::Source,
                    target_slot: engine::types::ability::PowerTargetSlot::Derived,
                },
            },
            target: TargetFilter::Player,
            damage_source: None,
            excess: None,
        }
    }

    fn add_two_colorless() -> Effect {
        Effect::Mana {
            produced: ManaProduction::Fixed {
                colors: Vec::new(),
                contribution: ManaContribution::Base,
            },
            restrictions: Vec::new(),
            grants: Vec::new(),
            expiry: None,
            target: None,
        }
    }

    fn search_for_land() -> Effect {
        Effect::SearchLibrary {
            zone_selection: Default::default(),
            source_zones: vec![Zone::Library],
            filter: TargetFilter::Typed(TypedFilter::new(TypeFilter::Land)),
            count: QuantityExpr::Fixed { value: 1 },
            reveal: false,
            target_player: None,
            selection_constraint: engine::types::ability::SearchSelectionConstraint::None,
            split: None,
        }
    }

    fn shroud_self_grant() -> Effect {
        Effect::GenericEffect {
            static_abilities: vec![StaticDefinition::continuous()
                .affected(TargetFilter::SelfRef)
                .modifications(vec![ContinuousModification::AddKeyword {
                    keyword: Keyword::Shroud,
                }])],
            target: Some(TargetFilter::SelfRef),
            duration: None,
            end_cost: None,
        }
    }

    /// Adanto Vanguard's payoff: "This creature gains indestructible until end
    /// of turn."
    ///
    /// Rebuilt from the parsed shape in `data/card-data.json`
    /// (`.["adanto vanguard"].abilities[0].effect`): `target: null` and
    /// `duration: "UntilEndOfTurn"`, with the static's `affected: SelfRef`. The
    /// `affected` field is the load-bearing one — `is_self_protection_effect`
    /// reads the outer `target` only as the fallback for an inner
    /// `ParentTarget`, so this classifies as self-protection on `affected`
    /// alone, exactly as the printed card does.
    fn indestructible_self_grant() -> Effect {
        Effect::GenericEffect {
            static_abilities: vec![StaticDefinition::continuous()
                .affected(TargetFilter::SelfRef)
                .modifications(vec![ContinuousModification::AddKeyword {
                    keyword: Keyword::Indestructible,
                }])],
            target: None,
            duration: Some(Duration::UntilEndOfTurn),
            end_cost: None,
        }
    }

    /// Selenia, Dark Angel / Crovax, Ascendant Hero: "Pay 2 life: Return ~ to
    /// its owner's hand."
    ///
    /// Rebuilt from the parsed shape in `data/card-data.json`
    /// (`.["selenia, dark angel"].abilities[0]`): `Bounce` with
    /// `target: SelfRef` and `destination: null`, cost `PayLife { Fixed 2 }`.
    fn self_bounce() -> Effect {
        Effect::Bounce {
            target: TargetFilter::SelfRef,
            destination: None,
            selection: Default::default(),
        }
    }

    /// Puts an opponent-controlled `Destroy` on the stack aimed at `victim`, so
    /// `any_immediate_threat` sees a live threat to an AI permanent.
    fn stack_removal_targeting(state: &mut GameState, victim: ObjectId) {
        use engine::types::ability::{ResolvedAbility, TargetRef};
        use engine::types::game_state::{StackEntry, StackEntryKind};

        let spell_id = create_object(
            state,
            CardId(next_id()),
            OPP,
            "Doom Blade".to_string(),
            Zone::Stack,
        );
        let ability = ResolvedAbility::new(
            Effect::Destroy {
                target: TargetFilter::Any,
                cant_regenerate: false,
            },
            vec![TargetRef::Object(victim)],
            spell_id,
            OPP,
        );
        state.stack.push_back(StackEntry {
            id: spell_id,
            source_id: spell_id,
            controller: OPP,
            kind: StackEntryKind::Spell {
                card_id: CardId(99),
                ability: Some(Box::new(ability)),
                casting_variant: Default::default(),
                actual_mana_spent: 0,
            },
        });
    }

    /// Desolation Prowler's payoff: "This creature gets +2/+2 until end of
    /// turn." `Effect::Pump` has no `effect_triviality` arm, so this is the
    /// Unmodeled side of the Trivial-proper split.
    fn pump_self(power: i32, toughness: i32) -> Effect {
        Effect::Pump {
            power: PtValue::Fixed(power),
            toughness: PtValue::Fixed(toughness),
            target: TargetFilter::SelfRef,
        }
    }

    fn pay_life_cost(amount: i32) -> AbilityCost {
        AbilityCost::PayLife {
            amount: QuantityExpr::Fixed { value: amount },
        }
    }

    fn put_counter(counter: CounterType, target: TargetFilter) -> Effect {
        Effect::PutCounter {
            counter_type: counter,
            count: QuantityExpr::Fixed { value: 1 },
            target,
        }
    }

    fn self_counter_replenisher() -> AbilityDefinition {
        activated(
            put_counter(CounterType::Plus1Plus1, TargetFilter::SelfRef),
            AbilityCost::RemoveCounter {
                count: 1,
                counter_type: CounterMatch::OfType(CounterType::Plus1Plus1),
                target: None,
                selection: Default::default(),
            },
        )
    }

    fn install_counter_replacement(state: &mut GameState, modification: QuantityModification) {
        let replacement = create_object(
            state,
            CardId(next_id()),
            AI,
            "Counter replacement".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&replacement)
            .expect("replacement exists")
            .replacement_definitions
            .push(
                ReplacementDefinition::new(ReplacementEvent::AddCounter)
                    .quantity_modification(modification),
            );
    }

    /// `GameState::new_two_player(42)` — the state every row in this module
    /// builds on — **with a real AI library**.
    ///
    /// `new_two_player` seeds NO library, and a draw from an empty library
    /// delivers no card (CR 704.5b), so a draw fixture built on the bare
    /// constructor prices its payoff at zero for the empty-library reason no
    /// matter what else the fixture says. Every row whose claim depends on a
    /// draw being WORTH something must start here, or it certifies something
    /// other than what its comment says. Three cards — more than any fixture's
    /// draw count — so library size is never the discriminator.
    fn state_with_library() -> GameState {
        let mut state = GameState::new_two_player(42);
        for i in 0..3 {
            create_object(
                &mut state,
                CardId(next_id()),
                AI,
                format!("Library Card {i}"),
                Zone::Library,
            );
        }
        state
    }

    /// Notion Thief on the OPPONENT's battlefield: "If an opponent would draw a
    /// card except the first one they draw in each of their draw steps, instead
    /// that player skips that draw and you draw a card."
    ///
    /// Rebuilt VERBATIM from the parsed shape in `data/card-data.json`
    /// (`.["notion thief"].replacements[0]`): `event: Draw`, `mode: Mandatory`,
    /// `valid_player: Opponent`, `condition: ExceptFirstDrawInDrawStep`,
    /// `draw_scope: IndividualDraw`, and an `execute` that is a lone
    /// `Draw{1, Controller}` ("you draw a card"). The "that player skips that
    /// draw" clause has no effect of its own — the replacement is the skip
    /// (CR 614.6) — so the parser drops it. A `Draw` head aimed at the
    /// replacement's controller is what makes the branch a substitution for an
    /// opponent's draw in `replacement::draw_is_substituted_away`, and the
    /// engine is runtime-proven correct on this card
    /// (`notion_thief_opponent_draw_redirect.rs`).
    ///
    /// The condition is a LIVE gate, not a decoration: it exempts the active
    /// player's first draw of their own draw step, so the caller must be in the
    /// main phase — which is where the reported drain happened — for the
    /// replacement to apply at all.
    fn opposing_notion_thief(state: &mut GameState) -> ObjectId {
        state.phase = Phase::PreCombatMain;
        let id = create_object(
            state,
            CardId(next_id()),
            OPP,
            "Notion Thief".to_string(),
            Zone::Battlefield,
        );
        let execute = AbilityDefinition::new(AbilityKind::Spell, draw(1));
        let mut replacement = ReplacementDefinition::new(ReplacementEvent::Draw)
            .draw_scope(DrawReplacementScope::IndividualDraw)
            .execute(execute)
            .condition(ReplacementCondition::ExceptFirstDrawInDrawStep);
        replacement.valid_player = Some(ReplacementPlayerScope::Opponent);
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        obj.replacement_definitions.push(replacement);
        id
    }

    /// A draw-restricting static (Spirit of the Labyrinth / Narset shape) on an
    /// OPPONENT permanent, scoped to all players so it covers the AI.
    fn add_draw_restricting_static(state: &mut GameState, mode: StaticMode) {
        let id = create_object(
            state,
            CardId(next_id()),
            OPP,
            "Draw Hoser".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        obj.static_definitions.push(StaticDefinition::new(mode));
    }

    /// Install a typed individual-draw replacement owned by the AI. These
    /// fixtures exercise the same engine preview that production pricing calls;
    /// none reproduces replacement applicability in phase-AI.
    fn install_ai_draw_replacement(state: &mut GameState, replacement: ReplacementDefinition) {
        let id = create_object(
            state,
            CardId(next_id()),
            AI,
            "AI Draw Replacement".to_string(),
            Zone::Battlefield,
        );
        let object = state
            .objects
            .get_mut(&id)
            .expect("replacement source exists");
        object.card_types.core_types.push(CoreType::Creature);
        object.set_power(Some(1));
        object.set_toughness(Some(1));
        object.replacement_definitions.push(replacement);
    }

    fn mandatory_draw_prevent() -> ReplacementDefinition {
        ReplacementDefinition::new(ReplacementEvent::Draw)
            .draw_scope(DrawReplacementScope::IndividualDraw)
            .quantity_modification(QuantityModification::Prevent)
    }

    fn optional_draw_prevent() -> ReplacementDefinition {
        ReplacementDefinition::new(ReplacementEvent::Draw)
            .draw_scope(DrawReplacementScope::IndividualDraw)
            .quantity_modification(QuantityModification::Prevent)
            .mode(ReplacementMode::Optional { decline: None })
    }

    fn mandatory_search_draw_substitute() -> ReplacementDefinition {
        ReplacementDefinition::new(ReplacementEvent::Draw)
            .draw_scope(DrawReplacementScope::IndividualDraw)
            .execute(AbilityDefinition::new(
                AbilityKind::Spell,
                search_for_land(),
            ))
    }

    fn add_library_land(state: &mut GameState) {
        let id = create_object(
            state,
            CardId(next_id()),
            AI,
            "Search Fixture Land".to_string(),
            Zone::Library,
        );
        state
            .objects
            .get_mut(&id)
            .expect("library land exists")
            .card_types
            .core_types
            .push(CoreType::Land);
    }

    // --- state / context helpers -----------------------------------------

    fn creature(
        state: &mut GameState,
        controller: PlayerId,
        name: &str,
        p: i32,
        t: i32,
    ) -> ObjectId {
        let id = create_object(
            state,
            CardId(next_id()),
            controller,
            name.to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        obj.set_power(Some(p));
        obj.set_toughness(Some(t));
        id
    }

    fn owned_commander_creature(
        state: &mut GameState,
        name: &str,
        power: i32,
        toughness: i32,
        command_zone_casts: u32,
    ) -> ObjectId {
        let id = creature(state, AI, name, power, toughness);
        let object = state.objects.get_mut(&id).unwrap();
        object.is_commander = true;
        object.mana_cost = engine::types::mana::ManaCost::generic(4);
        object.base_mana_cost = engine::types::mana::ManaCost::generic(4);
        state.format_config.command_zone = true;
        if command_zone_casts > 0 {
            state.commander_cast_count.insert(id, command_zone_casts);
        }
        id
    }

    fn token_creature(state: &mut GameState, name: &str, p: i32, t: i32) -> ObjectId {
        let id = creature(state, AI, name, p, t);
        state.objects.get_mut(&id).unwrap().is_token = true;
        id
    }

    fn artifact_token(state: &mut GameState, name: &str) -> ObjectId {
        let id = create_object(
            state,
            CardId(next_id()),
            AI,
            name.to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Artifact);
        obj.is_token = true;
        id
    }

    fn sac_artifact_cost() -> AbilityCost {
        AbilityCost::Sacrifice(SacrificeCost::count(
            TargetFilter::Typed(
                TypedFilter::new(TypeFilter::Artifact).controller(ControllerRef::You),
            ),
            1,
        ))
    }

    fn put_counter_all(counter: CounterType, target: TargetFilter) -> Effect {
        Effect::PutCounterAll {
            counter_type: counter,
            count: QuantityExpr::Fixed { value: 1 },
            target,
        }
    }

    fn land(state: &mut GameState, name: &str) -> ObjectId {
        let id = create_object(
            state,
            CardId(next_id()),
            AI,
            name.to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&id)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Land);
        id
    }

    fn source_with(
        state: &mut GameState,
        name: &str,
        core: &[CoreType],
        ability: AbilityDefinition,
    ) -> ObjectId {
        let id = create_object(
            state,
            CardId(next_id()),
            AI,
            name.to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        for &ct in core {
            obj.card_types.core_types.push(ct);
        }
        Arc::make_mut(&mut obj.abilities).push(ability);
        id
    }

    fn next_id() -> u64 {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(1000);
        COUNTER.fetch_add(1, Ordering::Relaxed)
    }

    fn features_with(
        landfall: f32,
        lifegain: f32,
        reanimator: f32,
        death_triggers: Vec<String>,
        bracket: CommanderBracketTier,
    ) -> DeckFeatures {
        DeckFeatures {
            landfall: LandfallFeature {
                commitment: landfall,
                ..Default::default()
            },
            lifegain: LifegainFeature {
                commitment: lifegain,
                ..Default::default()
            },
            reanimator: ReanimatorFeature {
                commitment: reanimator,
                ..Default::default()
            },
            aristocrats: AristocratsFeature {
                death_trigger_count: death_triggers.len() as u32,
                death_trigger_names: death_triggers,
                ..Default::default()
            },
            effective_bracket_tier: engine::game::bracket_estimate::effective_tier(
                Some(bracket),
                None,
            ),
            ..DeckFeatures::default()
        }
    }

    fn plain_features() -> DeckFeatures {
        features_with(0.0, 0.0, 0.0, Vec::new(), CommanderBracketTier::Core)
    }

    fn verdict_for(
        state: &GameState,
        source_id: ObjectId,
        features: DeckFeatures,
    ) -> PolicyVerdict {
        let config = AiConfig::default();
        let context = context_for(&config, features);
        verdict_for_in(&context, &config, state, source_id)
    }

    fn context_for(config: &AiConfig, features: DeckFeatures) -> AiContext {
        let mut session = AiSession::empty();
        session.features.insert(AI, features);
        let mut context = AiContext::empty(&config.weights);
        context.session = Arc::new(session);
        context.player = AI;
        context
    }

    fn verdict_for_in(
        context: &AiContext,
        config: &AiConfig,
        state: &GameState,
        source_id: ObjectId,
    ) -> PolicyVerdict {
        let candidate = CandidateAction {
            action: GameAction::ActivateAbility {
                source_id,
                ability_index: 0,
                payment_mode: engine::types::game_state::CastPaymentMode::Auto,
            },
            metadata: ActionMetadata::for_actor(Some(AI), TacticalClass::Ability),
        };
        let decision = AiDecisionContext {
            waiting_for: WaitingFor::Priority { player: AI },
            candidates: Vec::new(),
        };
        let ctx = PolicyContext {
            state,
            decision: &decision,
            candidate: &candidate,
            ai_player: AI,
            config,
            context,
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };
        SelfCostValuePolicy.verdict(&ctx)
    }

    fn assert_reject(verdict: &PolicyVerdict, kind: &str) {
        match verdict {
            PolicyVerdict::Reject { reason } => assert_eq!(reason.kind, kind, "reject kind"),
            PolicyVerdict::Score { delta, reason } => {
                panic!(
                    "expected reject {kind}, got Score {{ delta: {delta}, kind: {} }}",
                    reason.kind
                )
            }
        }
    }

    /// Pins the arithmetic of a verdict that carries no delta. A `Reject`
    /// propagates to `-inf`, so the comparison it certifies is only observable
    /// through `PolicyReason::facts` — these are `(value * 1000.0) as i64`, so
    /// the expectations are exact, not epsilon'd.
    fn assert_facts(verdict: &PolicyVerdict, cost_milli: i64, benefit_milli: i64) {
        let reason = match verdict {
            PolicyVerdict::Reject { reason } | PolicyVerdict::Score { reason, .. } => reason,
        };
        assert_eq!(
            reason.facts,
            vec![("cost_milli", cost_milli), ("benefit_milli", benefit_milli)],
            "verdict facts"
        );
    }

    fn assert_trivial_facts(verdict: &PolicyVerdict, cost_milli: i64) {
        let reason = match verdict {
            PolicyVerdict::Reject { reason } | PolicyVerdict::Score { reason, .. } => reason,
        };
        assert_eq!(
            reason.facts,
            vec![("cost_milli", cost_milli), ("benefit", 0)],
            "trivial verdict facts"
        );
    }

    fn assert_neutral(verdict: &PolicyVerdict, kind: &str) {
        match verdict {
            PolicyVerdict::Score { delta, reason } => {
                assert_eq!(reason.kind, kind, "neutral kind");
                assert_eq!(*delta, 0.0, "neutral delta");
            }
            PolicyVerdict::Reject { reason } => {
                panic!("expected neutral {kind}, got Reject {}", reason.kind)
            }
        }
    }

    fn assert_not_reject(verdict: &PolicyVerdict) {
        assert!(
            matches!(verdict, PolicyVerdict::Score { .. }),
            "expected a Score (not a hard veto)"
        );
    }

    // --- Row 1: sac-creature trivial lifegain rejected --------------------

    #[test]
    fn sac_creature_for_small_lifegain_rejected() {
        let mut state = GameState::new_two_player(42);
        creature(&mut state, AI, "Bear", 2, 2);
        let source = source_with(
            &mut state,
            "High Market",
            &[CoreType::Land],
            activated(gain_life(1), sac_creature_cost()),
        );
        assert_reject(
            &verdict_for(&state, source, plain_features()),
            "self_cost_trivial_benefit",
        );
    }

    #[test]
    fn sac_creature_for_draw_is_vetoed_underwater() {
        // Row 1's positive reach-guard, now pinning the VETO contract:
        // identical cost to `sac_creature_for_small_lifegain_rejected`, real
        // payoff (a card), so the input passed `self_cost_in_scope` and the
        // chain walk classified the draw NON-trivial — reaching `underwater` at
        // all proves both, which is the reach-guard this test carries.
        //
        // The comparison: the Bear prices at `evaluate_creature_intrinsic(2,2)`
        // = 1.5*2+2 = 5.0 against `draw(1)` = 1.0 → net -4.0, certified losing.
        //
        // HISTORY: before the veto this arm emitted a graduated `Score` with
        // delta -4.0. The graduated shape was falsified by measurement (module
        // docs) — a rate cannot bound a repeatable candidate. Reverting to a
        // graduated score flips this to `Score` and the test goes red on shape;
        // reverting the pricing entirely flips the kind to
        // `self_cost_benefit_present` and it goes red on kind.
        //
        // The library is seeded because the 1000 is the whole claim: on the bare
        // constructor's empty library the draw would price 0 and this row would
        // certify the empty-library rule instead of the arithmetic it names.
        let mut state = state_with_library();
        creature(&mut state, AI, "Bear", 2, 2);
        let source = source_with(
            &mut state,
            "High Market",
            &[CoreType::Land],
            activated(draw(1), sac_creature_cost()),
        );
        let verdict = verdict_for(&state, source, plain_features());
        assert_reject(&verdict, "self_cost_benefit_underwater");
        assert_facts(&verdict, 5000, 1000);
    }

    // --- Row 2: Fling-class dynamic damage NOT rejected -------------------

    #[test]
    fn dynamic_power_damage_not_rejected() {
        let mut state = GameState::new_two_player(42);
        state.players[OPP.0 as usize].life = 12;
        creature(&mut state, AI, "Bear", 2, 2);
        let source = source_with(
            &mut state,
            "Fling-like",
            &[CoreType::Artifact],
            activated(deal_dynamic(), sac_creature_cost()),
        );
        assert_neutral(
            &verdict_for(&state, source, plain_features()),
            "self_cost_benefit_present",
        );
    }

    #[test]
    fn fixed_one_face_ping_rejected() {
        // Hostile boundary for row 2: same sac cost, a fixed 1 to face with no
        // kill is trivial → reject.
        let mut state = GameState::new_two_player(42);
        state.players[OPP.0 as usize].life = 12;
        creature(&mut state, AI, "Bear", 2, 2);
        let source = source_with(
            &mut state,
            "Pinger",
            &[CoreType::Artifact],
            activated(deal_fixed(1), sac_creature_cost()),
        );
        assert_reject(
            &verdict_for(&state, source, plain_features()),
            "self_cost_trivial_benefit",
        );
    }

    // --- Row 3: burn above the ceiling NOT rejected, boundary at 2 --------

    #[test]
    fn fixed_three_face_damage_not_rejected() {
        let mut state = GameState::new_two_player(42);
        state.players[OPP.0 as usize].life = 20;
        creature(&mut state, AI, "Bear", 2, 2);
        let source = source_with(
            &mut state,
            "Burn",
            &[CoreType::Artifact],
            activated(deal_fixed(3), sac_creature_cost()),
        );
        assert_neutral(
            &verdict_for(&state, source, plain_features()),
            "self_cost_benefit_present",
        );
    }

    #[test]
    fn fixed_two_face_damage_no_kill_rejected() {
        let mut state = GameState::new_two_player(42);
        state.players[OPP.0 as usize].life = 20;
        creature(&mut state, AI, "Bear", 2, 2);
        let source = source_with(
            &mut state,
            "Weak Burn",
            &[CoreType::Artifact],
            activated(deal_fixed(2), sac_creature_cost()),
        );
        assert_reject(
            &verdict_for(&state, source, plain_features()),
            "self_cost_trivial_benefit",
        );
    }

    // --- Row 4 / 4b: Zuran Orb rejected, land-search allowed --------------

    #[test]
    fn zuran_orb_land_sac_lifegain_rejected() {
        let mut state = GameState::new_two_player(42);
        land(&mut state, "Forest");
        let source = source_with(
            &mut state,
            "Zuran Orb",
            &[CoreType::Artifact],
            activated(gain_life(2), sac_land_cost()),
        );
        assert_reject(
            &verdict_for(&state, source, plain_features()),
            "self_cost_trivial_benefit",
        );
    }

    #[test]
    fn zuran_orb_still_rejected_in_landfall_deck() {
        // NEW-1 regression guard: landfall commitment above the synergy floor
        // must NOT stand Zuran Orb down — landfall triggers on a land entering,
        // never on one being sacrificed.
        let mut state = GameState::new_two_player(42);
        land(&mut state, "Forest");
        let source = source_with(
            &mut state,
            "Zuran Orb",
            &[CoreType::Artifact],
            activated(gain_life(2), sac_land_cost()),
        );
        let features = features_with(0.9, 0.0, 0.0, Vec::new(), CommanderBracketTier::Core);
        assert_reject(
            &verdict_for(&state, source, features),
            "self_cost_trivial_benefit",
        );
    }

    #[test]
    fn land_sac_search_for_land_allowed_even_in_landfall_deck() {
        // Reach-guard for 4b: a real "sacrifice a land: search a land" ramp line
        // reaches scoring (in-scope land sacrifice) and is allowed via the
        // SearchLibrary-for-land arm, NOT a synergy stand-down.
        let mut state = GameState::new_two_player(42);
        land(&mut state, "Forest");
        let source = source_with(
            &mut state,
            "Ramp Land",
            &[CoreType::Land],
            activated(search_for_land(), sac_land_cost()),
        );
        let features = features_with(0.9, 0.0, 0.0, Vec::new(), CommanderBracketTier::Core);
        assert_neutral(
            &verdict_for(&state, source, features),
            "self_cost_benefit_present",
        );
    }

    // --- Row 5: Ashnod's Altar (mana) allowed, cEDH stand-down ------------

    #[test]
    fn sac_for_mana_not_rejected() {
        let mut state = GameState::new_two_player(42);
        creature(&mut state, AI, "Bear", 2, 2);
        let source = source_with(
            &mut state,
            "Ashnod's Altar",
            &[CoreType::Artifact],
            activated(add_two_colorless(), sac_creature_cost()),
        );
        assert_neutral(
            &verdict_for(&state, source, plain_features()),
            "self_cost_benefit_present",
        );
    }

    #[test]
    fn cedh_bracket_does_not_waive_a_trivial_sacrifice_cost() {
        // Bracket classification is deck metadata, not a payment exemption:
        // a trivial sacrifice activation remains a real loss in CEDH too.
        let mut state = GameState::new_two_player(42);
        creature(&mut state, AI, "Bear", 2, 2);
        creature(&mut state, AI, "Diregraf Captain", 2, 2);
        let source = source_with(
            &mut state,
            "Spark Reaper",
            &[CoreType::Creature],
            activated(gain_life(1), sac_creature_cost()),
        );
        let source_object = state
            .objects
            .get_mut(&source)
            .expect("Spark Reaper source exists");
        source_object.set_power(Some(1));
        source_object.set_toughness(Some(1));
        let features = features_with(
            0.0,
            0.0,
            0.0,
            vec!["Diregraf Captain".to_string()],
            CommanderBracketTier::Cedh,
        );
        assert_reject(
            &verdict_for(&state, source, features),
            "self_cost_trivial_benefit",
        );
    }

    #[test]
    fn cedh_aristocrats_never_waives_a_sacrifice_leaf_direct_or_nested() {
        let features = features_with(
            0.0,
            1.0,
            0.0,
            vec!["Diregraf Captain".to_string()],
            CommanderBracketTier::Cedh,
        );
        let costs = [
            sac_creature_cost(),
            AbilityCost::Composite {
                costs: vec![AbilityCost::Tap, sac_creature_cost()],
            },
            AbilityCost::OneOf {
                costs: vec![
                    sac_creature_cost(),
                    AbilityCost::PayLife {
                        amount: QuantityExpr::Fixed { value: 1 },
                    },
                ],
            },
            AbilityCost::Composite {
                costs: vec![
                    AbilityCost::PerCounter {
                        counter: CounterType::Age,
                        target: TargetFilter::SelfRef,
                        base: Box::new(sac_creature_cost()),
                    },
                    AbilityCost::PayLife {
                        amount: QuantityExpr::Fixed { value: 1 },
                    },
                ],
            },
        ];

        for cost in costs {
            let ability = activated(gain_life(1), cost);
            assert!(
                !synergy_justifies_self_cost(&features, &ability),
                "a sacrifice leaf must remain priced even in a CEDH aristocrats deck"
            );
        }
    }

    // --- Row 6: discard-to-grant no-threat rejected -----------------------

    #[test]
    fn discard_for_self_protection_no_threat_rejected() {
        let mut state = GameState::new_two_player(42);
        state.active_player = AI;
        // Give the AI a spare card so the discard cost is meaningful context.
        create_object(
            &mut state,
            CardId(next_id()),
            AI,
            "Filler".to_string(),
            Zone::Hand,
        );
        let cost = AbilityCost::Discard {
            count: QuantityExpr::Fixed { value: 1 },
            filter: None,
            selection: Default::default(),
            self_scope: Default::default(),
        };
        let source = source_with(
            &mut state,
            "Loopy Creature",
            &[CoreType::Creature],
            activated(shroud_self_grant(), cost),
        );
        assert_reject(
            &verdict_for(&state, source, plain_features()),
            "self_cost_trivial_benefit",
        );
    }

    #[test]
    fn discard_stands_down_in_reanimator_deck() {
        let mut state = GameState::new_two_player(42);
        state.active_player = AI;
        let cost = AbilityCost::Discard {
            count: QuantityExpr::Fixed { value: 1 },
            filter: None,
            selection: Default::default(),
            self_scope: Default::default(),
        };
        let source = source_with(
            &mut state,
            "Loopy Creature",
            &[CoreType::Creature],
            activated(shroud_self_grant(), cost),
        );
        let features = features_with(0.0, 0.0, 0.9, Vec::new(), CommanderBracketTier::Core);
        assert_neutral(
            &verdict_for(&state, source, features),
            "self_cost_synergy_justified",
        );
    }

    // --- Row 7: self-exile-graveyard priced cheap (marginal, not reject) --

    #[test]
    fn self_exile_graveyard_single_card_is_marginal_not_rejected() {
        // DEVIATION from matrix row 7 ("reject"): the plan prices graveyard
        // exile at 0.15/card, well below the 0.5 marginal floor, so a single
        // self-exile is deprioritized, never hard-vetoed. Multi-card exiles
        // (>=7 cards) would clear the reject floor.
        let mut state = GameState::new_two_player(42);
        let cost = AbilityCost::Exile {
            count: 1,
            zone: Some(Zone::Graveyard),
            filter: Some(TargetFilter::SelfRef),
        };
        let source = source_with(
            &mut state,
            "Psychic Frog",
            &[CoreType::Creature],
            activated(shroud_self_grant(), cost),
        );
        let verdict = verdict_for(&state, source, plain_features());
        assert_not_reject(&verdict);
        match verdict {
            PolicyVerdict::Score { delta, reason } => {
                assert_eq!(reason.kind, "self_cost_marginal");
                assert!(delta < 0.0, "expected a deprioritizing nudge, got {delta}");
            }
            PolicyVerdict::Reject { .. } => unreachable!(),
        }
    }

    #[test]
    fn self_exile_hand_is_in_scope_and_priced_as_discard() {
        // Exile{Hand} is priced as a discard (1.0/card), so a trivial-benefit
        // hand-exile clears the reject floor — proves Exile{Hand} reaches scoring.
        let mut state = GameState::new_two_player(42);
        let cost = AbilityCost::Exile {
            count: 1,
            zone: Some(Zone::Hand),
            filter: None,
        };
        let source = source_with(
            &mut state,
            "Hand Exiler",
            &[CoreType::Creature],
            activated(shroud_self_grant(), cost),
        );
        assert_reject(
            &verdict_for(&state, source, plain_features()),
            "self_cost_trivial_benefit",
        );
    }

    #[test]
    fn exile_count_sentinels_price_the_marginal_unit() {
        // March of Otherworldly Light's exile-any-number cost and Necropolis
        // Fiend's exile-X cost must not price at their compact sentinel values
        // (~4e9 cards): the count is chosen after the decision priced here, so
        // each prices one card — the marginal unit.
        let state = GameState::new_two_player(42);
        let penalties = crate::config::PolicyPenalties::default();
        for (count, zone, expected) in [
            (
                EXILE_COST_ANY_NUMBER,
                Zone::Hand,
                penalties.self_cost_discard_per_card,
            ),
            (
                EXILE_COST_X,
                Zone::Graveyard,
                penalties.self_cost_exile_graveyard_per_card,
            ),
        ] {
            let price = real_self_cost(
                &state,
                AI,
                ObjectId(7),
                &AbilityCost::Exile {
                    count,
                    zone: Some(zone),
                    filter: None,
                },
                &penalties,
            );
            assert_eq!(price, expected, "{zone:?}");
        }
    }

    // --- Row 8: ExilesCards siblings never fire the gate ------------------

    #[test]
    fn exile_cost_siblings_out_of_scope() {
        // CollectEvidence / ExileWithAggregate / Behold are structurally
        // distinct from a self-resource exile — the gate must not fire.
        assert!(!self_cost_in_scope(&AbilityCost::CollectEvidence {
            amount: 3
        }));
        assert!(!self_cost_in_scope(&AbilityCost::Exile {
            count: 1,
            zone: Some(Zone::Library),
            filter: None,
        }));
        assert!(!self_cost_in_scope(&AbilityCost::Exile {
            count: 1,
            zone: None,
            filter: None,
        }));
        // A Composite of only out-of-scope costs stays out of scope.
        assert!(!self_cost_in_scope(&AbilityCost::Composite {
            costs: vec![AbilityCost::Tap, AbilityCost::CollectEvidence { amount: 2 },],
        }));
        // Selective, not blanket: a graveyard/hand exile IS in scope.
        assert!(self_cost_in_scope(&AbilityCost::Exile {
            count: 1,
            zone: Some(Zone::Graveyard),
            filter: None,
        }));
    }

    #[test]
    fn collect_evidence_cost_yields_na() {
        let mut state = GameState::new_two_player(42);
        let source = source_with(
            &mut state,
            "Evidence Card",
            &[CoreType::Creature],
            activated(gain_life(1), AbilityCost::CollectEvidence { amount: 3 }),
        );
        assert_neutral(
            &verdict_for(&state, source, plain_features()),
            "self_cost_value_na",
        );
    }

    // --- Row 9: Tyrite-Sanctum-class beneficial counter allowed (M2) ------

    #[test]
    fn beneficial_indestructible_counter_not_rejected() {
        // M2: real card Tyrite Sanctum parses this as PutCounter{Keyword(
        // Indestructible)} on a target God — a beneficial counter, non-trivial.
        let mut state = GameState::new_two_player(42);
        let effect = put_counter(
            CounterType::Keyword(KeywordKind::Indestructible),
            TargetFilter::Typed(TypedFilter::default()),
        );
        let cost = AbilityCost::Composite {
            costs: vec![AbilityCost::Tap, sac_land_cost()],
        };
        land(&mut state, "Forest");
        let source = source_with(
            &mut state,
            "Tyrite Sanctum",
            &[CoreType::Land],
            activated(effect, cost),
        );
        assert_neutral(
            &verdict_for(&state, source, plain_features()),
            "self_cost_benefit_present",
        );
    }

    // --- Row 10: Carrion Feeder fizzle rejected, multi-authority guards ---

    #[test]
    fn self_counter_fizzles_when_source_is_only_sac_target() {
        // Sacrifice a creature: +1/+1 on itself. With only the source creature
        // on board, paying the cost removes the counter's only recipient →
        // trivial → reject.
        let mut state = GameState::new_two_player(42);
        let effect = put_counter(CounterType::Plus1Plus1, TargetFilter::SelfRef);
        let source = source_with(
            &mut state,
            "Carrion Feeder",
            &[CoreType::Creature],
            activated(effect, sac_creature_cost()),
        );
        // Make the source itself a creature that matches the sac filter.
        {
            let obj = state.objects.get_mut(&source).unwrap();
            obj.set_power(Some(1));
            obj.set_toughness(Some(1));
        }
        assert_reject(
            &verdict_for(&state, source, plain_features()),
            "self_cost_trivial_benefit",
        );
    }

    #[test]
    fn self_counter_does_not_fizzle_with_other_fodder() {
        // Multi-authority: a separate token can be sacrificed instead, so the
        // +1/+1 counter lands → non-trivial → not rejected.
        let mut state = GameState::new_two_player(42);
        let effect = put_counter(CounterType::Plus1Plus1, TargetFilter::SelfRef);
        let source = source_with(
            &mut state,
            "Carrion Feeder",
            &[CoreType::Creature],
            activated(effect, sac_creature_cost()),
        );
        {
            let obj = state.objects.get_mut(&source).unwrap();
            obj.set_power(Some(1));
            obj.set_toughness(Some(1));
        }
        token_creature(&mut state, "Zombie Token", 1, 1);
        assert_neutral(
            &verdict_for(&state, source, plain_features()),
            "self_cost_benefit_present",
        );
    }

    #[test]
    fn counter_on_other_creature_does_not_fizzle() {
        // recipient != source: even with the source as the only sac target, a
        // counter aimed at a different creature filter is not a fizzle.
        let mut state = GameState::new_two_player(42);
        let effect = put_counter(
            CounterType::Plus1Plus1,
            TargetFilter::Typed(TypedFilter::creature().controller(ControllerRef::You)),
        );
        let source = source_with(
            &mut state,
            "Counter Sac",
            &[CoreType::Creature],
            activated(effect, sac_creature_cost()),
        );
        {
            let obj = state.objects.get_mut(&source).unwrap();
            obj.set_power(Some(1));
            obj.set_toughness(Some(1));
        }
        assert_neutral(
            &verdict_for(&state, source, plain_features()),
            "self_cost_benefit_present",
        );
    }

    // --- Row 11: non-self-cost / OneOf-min untouched ----------------------

    #[test]
    fn tap_only_ability_yields_na() {
        let mut state = GameState::new_two_player(42);
        let source = source_with(
            &mut state,
            "Tapper",
            &[CoreType::Artifact],
            activated(gain_life(1), AbilityCost::Tap),
        );
        assert_neutral(
            &verdict_for(&state, source, plain_features()),
            "self_cost_value_na",
        );
    }

    #[test]
    fn one_of_min_picks_free_alternative_never_rejects() {
        // OneOf{ pay 3 life | {2} } — the cheapest branch is the mana cost (0),
        // so the priced self-cost is 0 and the gate never rejects.
        let mut state = GameState::new_two_player(42);
        let cost = AbilityCost::OneOf {
            costs: vec![
                AbilityCost::PayLife {
                    amount: QuantityExpr::Fixed { value: 3 },
                },
                AbilityCost::Mana {
                    cost: engine::types::mana::ManaCost::generic(2),
                },
            ],
        };
        let source = source_with(
            &mut state,
            "Flexible",
            &[CoreType::Artifact],
            activated(gain_life(1), cost),
        );
        assert_not_reject(&verdict_for(&state, source, plain_features()));
    }

    // --- Marginal branch: cheap pay-life deprioritized, never vetoed ------

    #[test]
    fn cheap_pay_life_trivial_is_marginal() {
        let mut state = GameState::new_two_player(42);
        let cost = AbilityCost::PayLife {
            amount: QuantityExpr::Fixed { value: 1 },
        };
        let source = source_with(
            &mut state,
            "Life Sink",
            &[CoreType::Artifact],
            activated(gain_life(1), cost),
        );
        let verdict = verdict_for(&state, source, plain_features());
        match verdict {
            PolicyVerdict::Score { delta, reason } => {
                assert_eq!(reason.kind, "self_cost_marginal");
                assert!(
                    delta < 0.0 && delta > -0.5,
                    "expected small nudge, got {delta}"
                );
            }
            PolicyVerdict::Reject { .. } => panic!("cheap pay-life must never be vetoed"),
        }
    }

    // --- MED-1: trivial self-costs in [0.5, 1.0) deprioritize, never neutral --

    #[test]
    fn pay_five_life_trivial_deprioritizes_not_neutral() {
        // RE-CHARTERED. This row was written for MED-1, which only had to prove
        // that pay 5 life (0.75 priced, inside the [0.5, 1.0) sub-veto range)
        // for a trivial 1 lifegain stopped resolving to
        // `self_cost_benefit_present` — a losing play mislabeled as a benefit.
        // It asserted `self_cost_marginal` because that was the strongest
        // verdict the priced floor could reach at 0.75.
        //
        // The materiality veto now reaches further on this exact input: the
        // chain is Trivial-proper (`gain_life(1)` is classified trivial by an
        // explicit arm, not left unmodeled) and 5 life is at or above
        // `self_cost_material_life`, so the correct verdict is `Reject`. The
        // MED-1 claim is strictly preserved — a reject is even further from
        // `self_cost_benefit_present` than the marginal score was — and the
        // assertion is strengthened rather than relaxed.
        //
        // A verdict of `self_cost_marginal` here now means the materiality veto
        // is gone; `self_cost_benefit_present` means MED-1's own fix regressed.
        // The name is kept so the MED-1 audit trail stays greppable — read it as
        // "not neutral", which is still exactly what the row certifies.
        let mut state = GameState::new_two_player(42);
        let cost = AbilityCost::PayLife {
            amount: QuantityExpr::Fixed { value: 5 },
        };
        let source = source_with(
            &mut state,
            "Life Sink",
            &[CoreType::Artifact],
            activated(gain_life(1), cost),
        );
        let verdict = verdict_for(&state, source, plain_features());
        assert_reject(&verdict, "self_cost_trivial_benefit");
        assert_trivial_facts(&verdict, 750);
    }

    // --- S19: pay-life materiality veto on Trivial-PROPER chains -----------

    #[test]
    fn pay_four_life_for_trivial_payoff_is_rejected() {
        // Adanto Vanguard, Oracle text confirmed against Scryfall: "Pay 4 life:
        // This creature gains indestructible until end of turn."
        //
        // The chain is Trivial-PROPER, not merely unmodeled: the grant matches
        // `is_self_protection_effect`, so the classifier's explicit
        // self-protection arm judges it — and with the AI active, an empty
        // stack, and full life there is no threat for indestructible to answer,
        // so that arm returns Trivial. (Same fixture conditions as
        // `discard_for_self_protection_no_threat_rejected`.)
        //
        // REVERT-FAILING: 4 life prices at 4 * 0.15 = 0.60, below
        // `REAL_COST_FLOOR`, so with the materiality veto removed this input
        // falls through to `self_cost_marginal` — a −0.60 rate on an ability
        // with no activation limit, which is the shape the module's law forbids.
        let mut state = GameState::new_two_player(42);
        state.active_player = AI;
        let source = source_with(
            &mut state,
            "Adanto Vanguard",
            &[CoreType::Creature],
            activated(indestructible_self_grant(), pay_life_cost(4)),
        );
        let verdict = verdict_for(&state, source, plain_features());
        assert_reject(&verdict, "self_cost_trivial_benefit");
        // Pinned so the row certifies the MATERIALITY ground and not the priced
        // one: 600 is well below `REAL_COST_FLOOR * 1000`, so a reject carrying
        // this fact cannot have come from `cost_value >= REAL_COST_FLOOR`.
        assert_trivial_facts(&verdict, 600);
    }

    #[test]
    fn pay_one_life_for_trivial_payoff_is_marginal_not_rejected() {
        // Hostile boundary for the row above: the identical chain at 1 life is
        // below `self_cost_material_life`, so the bound does not apply and the
        // graduated branch keeps it. Without this pair the veto could be
        // "reject every pay-life trivial activation" and still pass.
        let mut state = GameState::new_two_player(42);
        state.active_player = AI;
        let source = source_with(
            &mut state,
            "Adanto Vanguard",
            &[CoreType::Creature],
            activated(indestructible_self_grant(), pay_life_cost(1)),
        );
        let verdict = verdict_for(&state, source, plain_features());
        match verdict {
            PolicyVerdict::Score { delta, reason } => {
                assert_eq!(reason.kind, "self_cost_marginal");
                assert!(delta < 0.0, "expected a deprioritizing nudge, got {delta}");
            }
            PolicyVerdict::Reject { .. } => {
                panic!("one life is below the materiality bound and must not hard-veto")
            }
        }
    }

    #[test]
    fn pay_life_with_priced_benefit_unchanged() {
        // The materiality bound belongs to the trivial branch alone. The same 4
        // life that is vetoed above, against a payoff the module CAN price,
        // still resolves through the net comparison: 0.60 cost vs a 1.0 draw is
        // not a loss, so the verdict is `covers_cost` — the facts pin both
        // sides, so a materiality check leaking into the `Priced` arm would show
        // up as a `Reject` here rather than as a silent re-band.
        let mut state = state_with_library();
        let source = source_with(
            &mut state,
            "Necropotence-ish",
            &[CoreType::Enchantment],
            activated(draw(1), pay_life_cost(4)),
        );
        let verdict = verdict_for(&state, source, plain_features());
        assert_neutral(&verdict, "self_cost_benefit_covers_cost");
        assert_facts(&verdict, 600, 1000);
    }

    #[test]
    fn prowler_shape_unmodeled_pump_is_not_rejected() {
        // Desolation Prowler, Oracle text confirmed against Scryfall: "Pay 2
        // life: This creature gets +2/+2 until end of turn."
        //
        // 2 life IS material, so this row isolates the OTHER half of the gate:
        // `Effect::Pump` has no classifier arm, so the chain is
        // `Trivial { any_unmodeled: true }` and "no payoff" is an absence of
        // evidence, not a finding. A bound may not rest on that, so the veto
        // stands down and the graduated branch keeps the candidate. Whether a
        // pump is worth activating outside a combat window is a timing question
        // owned by the tactical gate, not a cost-materiality one.
        let mut state = GameState::new_two_player(42);
        state.active_player = AI;
        let source = source_with(
            &mut state,
            "Desolation Prowler",
            &[CoreType::Creature],
            activated(pump_self(2, 2), pay_life_cost(2)),
        );
        let verdict = verdict_for(&state, source, plain_features());
        assert_not_reject(&verdict);
        match verdict {
            PolicyVerdict::Score { reason, .. } => assert_eq!(reason.kind, "self_cost_marginal"),
            PolicyVerdict::Reject { .. } => unreachable!(),
        }
    }

    #[test]
    fn unmodeled_chain_still_rejects_on_the_priced_floor() {
        // The stand-down above is scoped to the MATERIALITY ground only — the
        // pre-existing priced veto still applies to an unmodeled chain. Same
        // unmodeled pump payoff, but discarding a card prices at 1.0, which is
        // at `REAL_COST_FLOOR`. Reverting the `!any_unmodeled` guard would leave
        // this green; weakening the priced arm to Trivial-proper chains only
        // would turn it red, which is the regression this row exists to catch.
        let mut state = GameState::new_two_player(42);
        state.active_player = AI;
        create_object(
            &mut state,
            CardId(next_id()),
            AI,
            "Filler".to_string(),
            Zone::Hand,
        );
        let cost = AbilityCost::Discard {
            count: QuantityExpr::Fixed { value: 1 },
            filter: None,
            selection: Default::default(),
            self_scope: Default::default(),
        };
        let source = source_with(
            &mut state,
            "Pump Loop",
            &[CoreType::Creature],
            activated(pump_self(2, 2), cost),
        );
        let verdict = verdict_for(&state, source, plain_features());
        assert_reject(&verdict, "self_cost_trivial_benefit");
        assert_trivial_facts(&verdict, 1000);
    }

    #[test]
    fn self_bounce_save_under_hostile_removal_is_not_rejected() {
        // Selenia, Dark Angel: "Pay 2 life: Return Selenia to its owner's hand."
        // A self-bounce is a SAVE (CR 400.7 — it comes back a new object), so
        // with opposing removal on the stack aimed at it the dodge is a real
        // payoff and the veto must stand down.
        //
        // REVERT-FAILING for the routing fix: `Bounce` matches the removal arm,
        // where the AI's own creature is no target worth removing →
        // Trivial-proper, and 2 life is material, so without the self-scoped
        // save arm this is a `-inf` veto on the save.
        let mut state = GameState::new_two_player(42);
        state.active_player = OPP;
        let source = source_with(
            &mut state,
            "Selenia, Dark Angel",
            &[CoreType::Creature],
            activated(self_bounce(), pay_life_cost(2)),
        );
        stack_removal_targeting(&mut state, source);
        assert_neutral(
            &verdict_for(&state, source, plain_features()),
            "self_cost_benefit_present",
        );
    }

    #[test]
    fn self_bounce_with_no_threat_pays_material_life_is_rejected() {
        // Hostile boundary for the row above, and the reason the fix routes
        // through the threat gate rather than blanket-exempting self-bounces:
        // the identical ability with an empty stack, the AI active and full life
        // has nothing to dodge, so returning Selenia to hand for 2 life is the
        // repeatable no-payoff activation S19 exists to veto.
        let mut state = GameState::new_two_player(42);
        state.active_player = AI;
        let source = source_with(
            &mut state,
            "Selenia, Dark Angel",
            &[CoreType::Creature],
            activated(self_bounce(), pay_life_cost(2)),
        );
        let verdict = verdict_for(&state, source, plain_features());
        assert_reject(&verdict, "self_cost_trivial_benefit");
        // 300 is far below `REAL_COST_FLOOR * 1000`, so the reject provably
        // comes from the materiality ground, not the priced floor.
        assert_trivial_facts(&verdict, 300);
    }

    #[test]
    fn one_of_with_a_free_alternative_is_not_material() {
        // `cost_is_material` mirrors `real_self_cost`'s `OneOf` fold: the payer
        // picks, so the cost is material only when EVERY alternative is. This is
        // the same input as `one_of_min_picks_free_alternative_never_rejects`
        // read at the materiality seam, and it is what keeps that row green by
        // construction rather than by luck.
        let mut state = GameState::new_two_player(42);
        let penalties = crate::config::PolicyPenalties::default();
        // Any AI-controlled object serves as the quantity-resolution source; the
        // costs under test carry `Fixed` amounts.
        let source = land(&mut state, "Forest");

        let mixed = AbilityCost::OneOf {
            costs: vec![
                pay_life_cost(3),
                AbilityCost::Mana {
                    cost: engine::types::mana::ManaCost::generic(2),
                },
            ],
        };
        assert!(
            !cost_is_material(&state, AI, source, &mixed, &penalties),
            "a payable-with-mana alternative is not material"
        );

        // Both alternatives material → the payer has no escape, so the cost is.
        let both = AbilityCost::OneOf {
            costs: vec![pay_life_cost(3), pay_life_cost(2)],
        };
        assert!(
            cost_is_material(&state, AI, source, &both, &penalties),
            "every alternative material means the cost is material"
        );

        // Composite charges every leg, so one material leg is enough.
        let composite = AbilityCost::Composite {
            costs: vec![AbilityCost::Tap, pay_life_cost(2)],
        };
        assert!(
            cost_is_material(&state, AI, source, &composite, &penalties),
            "a composite is material when any leg is"
        );
    }

    #[test]
    fn non_creature_token_sac_trivial_deprioritizes_not_neutral() {
        // MED-1: sacrifice a non-creature token (0.5 priced, the lower edge of the
        // [0.5, 1.0) range) for a trivial 1 lifegain must deprioritize, not resolve
        // to `self_cost_benefit_present`.
        let mut state = GameState::new_two_player(42);
        artifact_token(&mut state, "Treasure");
        // The source is an enchantment (not an artifact) so the sole artifact the
        // "sacrifice an artifact" cost can consume is the 0.5-priced token.
        let source = source_with(
            &mut state,
            "Token Sink",
            &[CoreType::Enchantment],
            activated(gain_life(1), sac_artifact_cost()),
        );
        let verdict = verdict_for(&state, source, plain_features());
        match verdict {
            PolicyVerdict::Score { delta, reason } => {
                assert_eq!(
                    reason.kind, "self_cost_marginal",
                    "must not be benefit_present"
                );
                assert!(delta < 0.0, "expected a deprioritizing nudge, got {delta}");
            }
            PolicyVerdict::Reject { .. } => panic!("0.5 priced cost must not hard-veto"),
        }
    }

    // --- MED-2: harmful mass counter with a worthwhile target is non-trivial --

    #[test]
    fn mass_harmful_counter_hitting_opponent_creature_not_rejected() {
        // MED-2: "Sacrifice a creature: put a -1/-1 counter on each creature" with a
        // worthwhile opponent creature present is real board interaction — it must
        // NOT be auto-classified trivial and hard-vetoed. Reverting the fix (the old
        // `counter_is_harmful(counter_type)` arm returns true → trivial) turns this
        // into a `self_cost_trivial_benefit` reject.
        let mut state = GameState::new_two_player(42);
        creature(&mut state, AI, "Bear", 2, 2);
        creature(&mut state, OPP, "Ogre", 4, 4);
        let effect = put_counter_all(
            CounterType::Minus1Minus1,
            TargetFilter::Typed(TypedFilter::creature()),
        );
        let source = source_with(
            &mut state,
            "Mass Wither",
            &[CoreType::Artifact],
            activated(effect, sac_creature_cost()),
        );
        assert_neutral(
            &verdict_for(&state, source, plain_features()),
            "self_cost_benefit_present",
        );
    }

    #[test]
    fn mass_harmful_counter_no_worthwhile_target_rejected() {
        // Hostile boundary for MED-2: the same mass -1/-1 with no opponent creature
        // on board has no worthwhile board impact → trivial → reject. This pairs
        // with the positive row above so neither is a vacuous assertion.
        let mut state = GameState::new_two_player(42);
        creature(&mut state, AI, "Bear", 2, 2);
        let effect = put_counter_all(
            CounterType::Minus1Minus1,
            TargetFilter::Typed(TypedFilter::creature()),
        );
        let source = source_with(
            &mut state,
            "Mass Wither",
            &[CoreType::Artifact],
            activated(effect, sac_creature_cost()),
        );
        assert_reject(
            &verdict_for(&state, source, plain_features()),
            "self_cost_trivial_benefit",
        );
    }

    // --- Row 6 threat waiver: self-protection under threat allowed --------

    #[test]
    fn discard_for_self_protection_allowed_under_threat() {
        let mut state = GameState::new_two_player(42);
        state.active_player = OPP;
        let cost = AbilityCost::Discard {
            count: QuantityExpr::Fixed { value: 1 },
            filter: None,
            selection: Default::default(),
            self_scope: Default::default(),
        };
        let source = source_with(
            &mut state,
            "Loopy Creature",
            &[CoreType::Creature],
            activated(shroud_self_grant(), cost),
        );
        // Opponent removal on the stack targeting the creature that receives
        // shroud makes the protection grant a live payoff.
        stack_removal_targeting(&mut state, source);
        assert_neutral(
            &verdict_for(&state, source, plain_features()),
            "self_cost_benefit_present",
        );
    }

    // --- Parsed-Oracle reach-guards (production parser AST) ----------------

    #[test]
    fn parsed_zuran_orb_rejected() {
        use engine::parser::oracle::parse_oracle_text;

        let mut state = GameState::new_two_player(42);
        land(&mut state, "Forest");
        let parsed = parse_oracle_text(
            "Sacrifice a land: You gain 2 life.",
            "Zuran Orb",
            &[],
            &["Artifact".to_string()],
            &[],
        );
        let ability = parsed
            .abilities
            .into_iter()
            .next()
            .expect("one activated ability");
        let source = create_object(
            &mut state,
            CardId(next_id()),
            AI,
            "Zuran Orb".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&source).unwrap();
            obj.card_types.core_types.push(CoreType::Artifact);
            *Arc::make_mut(&mut obj.abilities) = vec![ability];
        }
        assert_reject(
            &verdict_for(&state, source, plain_features()),
            "self_cost_trivial_benefit",
        );
    }

    #[test]
    fn parsed_ashnods_altar_not_rejected() {
        use engine::parser::oracle::parse_oracle_text;

        let mut state = GameState::new_two_player(42);
        creature(&mut state, AI, "Bear", 2, 2);
        let parsed = parse_oracle_text(
            "Sacrifice a creature: Add {C}{C}.",
            "Ashnod's Altar",
            &[],
            &["Artifact".to_string()],
            &[],
        );
        let ability = parsed
            .abilities
            .into_iter()
            .next()
            .expect("one activated ability");
        let source = create_object(
            &mut state,
            CardId(next_id()),
            AI,
            "Ashnod's Altar".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&source).unwrap();
            obj.card_types.core_types.push(CoreType::Artifact);
            *Arc::make_mut(&mut obj.abilities) = vec![ability];
        }
        assert_not_reject(&verdict_for(&state, source, plain_features()));
    }

    #[test]
    fn parsed_necropolis_fiend_x_exile_not_rejected() {
        use engine::parser::oracle::parse_oracle_text;

        let mut state = GameState::new_two_player(42);
        let parsed = parse_oracle_text(
            "Delve (Each card you exile from your graveyard while casting this spell pays for {1}.)\nFlying\n{X}, {T}, Exile X cards from your graveyard: Target creature gets -X/-X until end of turn.",
            "Necropolis Fiend",
            &["Delve".to_string(), "Flying".to_string()],
            &["Creature".to_string()],
            &["Demon".to_string()],
        );
        let ability = parsed
            .abilities
            .into_iter()
            .find(|ability| ability.cost.as_ref().is_some_and(self_cost_in_scope))
            .expect("the graveyard-exile activation");
        // Reach-guard: the cost carries the unannounced-X count the price reads.
        let Some(AbilityCost::Composite { costs }) = &ability.cost else {
            panic!("expected a composite cost: {:?}", ability.cost);
        };
        assert!(costs.contains(&AbilityCost::Exile {
            count: EXILE_COST_X,
            zone: Some(Zone::Graveyard),
            filter: None,
        }));
        let source = source_with(
            &mut state,
            "Necropolis Fiend",
            &[CoreType::Creature],
            ability,
        );
        let verdict = verdict_for(&state, source, plain_features());
        assert_not_reject(&verdict);
        let (PolicyVerdict::Score { reason, .. } | PolicyVerdict::Reject { reason }) = &verdict;
        assert_eq!(reason.kind, "self_cost_marginal");
    }

    #[test]
    fn parsed_tyrite_sanctum_indestructible_counter_not_rejected() {
        // LOW: production-parser reach guard for the M2 beneficial-counter path.
        // Tyrite Sanctum's third ability parses as a Composite{Mana, Tap,
        // Sacrifice(SelfRef)} cost with a PutCounter{indestructible} payoff on a
        // target God — a beneficial counter, so the self-cost activation must NOT
        // be vetoed even though the sacrificed land prices at 4.0. Guards the M2
        // classification against future parser AST changes.
        use engine::parser::oracle::parse_oracle_text;

        let mut state = GameState::new_two_player(42);
        let parsed = parse_oracle_text(
            "{T}: Add {C}.\n{2}, {T}: Target legendary creature becomes a God in addition to its other types. Put a +1/+1 counter on it.\n{4}, {T}, Sacrifice this land: Put an indestructible counter on target God.",
            "Tyrite Sanctum",
            &[],
            &["Land".to_string()],
            &[],
        );
        let ability = parsed
            .abilities
            .into_iter()
            .find(|a| a.cost.as_ref().is_some_and(self_cost_in_scope))
            .expect("the sacrifice-this-land activation");
        let source = create_object(
            &mut state,
            CardId(next_id()),
            AI,
            "Tyrite Sanctum".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&source).unwrap();
            obj.card_types.core_types.push(CoreType::Land);
            *Arc::make_mut(&mut obj.abilities) = vec![ability];
        }
        assert_not_reject(&verdict_for(&state, source, plain_features()));
    }

    #[test]
    fn self_counter_replenishment_preview_outcomes_only_penalize_prevention() {
        let applied = |_state: &mut GameState| {};
        let transformed = |state: &mut GameState| {
            install_counter_replacement(state, QuantityModification::DOUBLE);
        };
        let prevented = |state: &mut GameState| {
            install_counter_replacement(state, QuantityModification::Prevent);
        };
        let choice_required = |state: &mut GameState| {
            install_counter_replacement(state, QuantityModification::DOUBLE);
            install_counter_replacement(state, QuantityModification::Plus { value: 1 });
        };

        for (install, expected_preview, expected_reason, penalized) in [
            (
                applied as fn(&mut GameState),
                SelfCounterCostPreview::Applied,
                "self_cost_value_na",
                false,
            ),
            (
                transformed as fn(&mut GameState),
                SelfCounterCostPreview::Transformed,
                "self_cost_value_na",
                false,
            ),
            (
                prevented as fn(&mut GameState),
                SelfCounterCostPreview::Prevented,
                "self_cost_counter_replacement_prevented",
                true,
            ),
            (
                choice_required as fn(&mut GameState),
                SelfCounterCostPreview::ChoiceRequired,
                "self_cost_value_na",
                false,
            ),
        ] {
            let mut state = GameState::new_two_player(42);
            install(&mut state);
            let source = source_with(
                &mut state,
                "Counter Replenisher",
                &[CoreType::Creature],
                self_counter_replenisher(),
            );
            state
                .objects
                .get_mut(&source)
                .expect("source exists")
                .counters_mut(Reader::Outside)
                .insert(CounterType::Plus1Plus1, 1);

            let ability = state.objects[&source]
                .abilities
                .first()
                .expect("counter replenisher ability");
            assert_eq!(
                self_counter_cost_preview(&state, AI, source, ability),
                Some(expected_preview),
                "replacement preview must reach the expected outcome"
            );

            let result = verdict_for(&state, source, plain_features());
            if penalized {
                assert!(matches!(
                    result,
                    PolicyVerdict::Score { delta, reason }
                        if delta < 0.0 && reason.kind == expected_reason
                ));
            } else {
                assert_neutral(&result, expected_reason);
            }
        }
    }

    #[test]
    fn self_counter_replenishment_preview_accepts_single_cost_composite() {
        let mut state = GameState::new_two_player(42);
        let mut ability = self_counter_replenisher();
        let remove_counter = ability.cost.take().expect("counter payment");
        ability.cost = Some(AbilityCost::Composite {
            costs: vec![remove_counter],
        });
        let source = source_with(
            &mut state,
            "Composite Counter Replenisher",
            &[CoreType::Creature],
            ability,
        );
        state
            .objects
            .get_mut(&source)
            .expect("source exists")
            .counters_mut(Reader::Outside)
            .insert(CounterType::Plus1Plus1, 1);

        let ability = state.objects[&source]
            .abilities
            .first()
            .expect("counter replenisher ability");
        assert_eq!(
            self_counter_cost_preview(&state, AI, source, ability),
            Some(SelfCounterCostPreview::Applied)
        );
    }

    #[test]
    fn self_counter_replenishment_preview_rejects_multi_cost_composite() {
        let mut state = GameState::new_two_player(42);
        let mut ability = self_counter_replenisher();
        let remove_counter = ability.cost.take().expect("counter payment");
        ability.cost = Some(AbilityCost::Composite {
            costs: vec![AbilityCost::Tap, remove_counter],
        });
        let source = source_with(
            &mut state,
            "Composite Counter Replenisher",
            &[CoreType::Creature],
            ability,
        );
        state
            .objects
            .get_mut(&source)
            .expect("source exists")
            .counters_mut(Reader::Outside)
            .insert(CounterType::Plus1Plus1, 1);

        let ability = state.objects[&source]
            .abilities
            .first()
            .expect("counter replenisher ability");
        assert_eq!(self_counter_cost_preview(&state, AI, source, ability), None);
    }

    #[test]
    fn self_counter_rewritten_preview_is_conservatively_deprioritized() {
        let config = AiConfig::default();

        assert!(matches!(
            counter_replenishment_verdict(
                Some(SelfCounterCostPreview::Unsupported),
                &config.policy_penalties,
            ),
            Some(PolicyVerdict::Score { delta, reason })
                if delta < 0.0 && reason.kind == "self_cost_counter_replacement_unsupported"
        ));
    }

    // --- The priced comparison: cost vs benefit ---------------------------
    //
    // Every test below reaches `BenefitAppraisal` through the real
    // `SelfCostValuePolicy::verdict` entry point via `verdict_for`, past the
    // scope gate and the synergy stand-down.

    /// Chain an extra effect onto an ability as its `sub_ability`, so
    /// `collect_chain_effects` yields both in order.
    fn with_rider(mut ability: AbilityDefinition, rider: Effect) -> AbilityDefinition {
        ability.sub_ability = Some(Box::new(AbilityDefinition::new(
            AbilityKind::Activated,
            rider,
        )));
        ability
    }

    fn with_riders(mut ability: AbilityDefinition, riders: Vec<Effect>) -> AbilityDefinition {
        let mut current = &mut ability;
        for rider in riders {
            current.sub_ability = Some(Box::new(AbilityDefinition::new(
                AbilityKind::Activated,
                rider,
            )));
            current = current
                .sub_ability
                .as_deref_mut()
                .expect("rider was just attached");
        }
        ability
    }

    fn draw_to(count: i32, target: TargetFilter) -> Effect {
        Effect::Draw {
            count: QuantityExpr::Fixed { value: count },
            target,
        }
    }

    fn parent_discard(count: QuantityExpr) -> Effect {
        Effect::Discard {
            count,
            target: TargetFilter::ParentTarget,
            selection: CardSelectionMode::Chosen,
            unless_filter: None,
            filter: None,
            min_count: 0,
        }
    }

    fn discard_cost(count: i32) -> AbilityCost {
        AbilityCost::Discard {
            count: QuantityExpr::Fixed { value: count },
            filter: None,
            selection: CardSelectionMode::Chosen,
            self_scope: DiscardSelfScope::FromHand,
        }
    }

    fn sacrifice_self_cost() -> AbilityCost {
        AbilityCost::Sacrifice(SacrificeCost::count(TargetFilter::SelfRef, 1))
    }

    fn add_hand_cards(state: &mut GameState, player: PlayerId, count: usize) {
        for index in 0..count {
            create_object(
                state,
                CardId(next_id()),
                player,
                format!("Hand Card {index}"),
                Zone::Hand,
            );
        }
    }

    fn opponent_player_filter() -> TargetFilter {
        TargetFilter::Typed(TypedFilter::default().controller(ControllerRef::Opponent))
    }

    #[test]
    fn cephalid_coliseum_shape_rejects_trivial_opponent_churn() {
        let mut state = state_with_library();
        let source = source_with(
            &mut state,
            "Cephalid Coliseum",
            &[CoreType::Land],
            with_rider(
                activated(draw_to(3, TargetFilter::Player), sacrifice_self_cost()),
                parent_discard(QuantityExpr::Fixed { value: 3 }),
            ),
        );

        let verdict = verdict_for(&state, source, plain_features());
        assert_reject(&verdict, "self_cost_trivial_benefit");
        assert_trivial_facts(&verdict, 4500);
    }

    #[test]
    fn ai_draw_then_parent_discard_prices_the_drawback() {
        let mut state = state_with_library();
        add_hand_cards(&mut state, AI, 2);
        let source = source_with(
            &mut state,
            "Drawback Fixture",
            &[CoreType::Enchantment],
            with_rider(
                activated(draw_to(3, TargetFilter::Player), discard_cost(2)),
                parent_discard(QuantityExpr::Fixed { value: 2 }),
            ),
        );

        let verdict = verdict_for(&state, source, plain_features());
        assert_reject(&verdict, "self_cost_benefit_underwater");
        assert_facts(&verdict, 2000, 1000);
    }

    /// T15: delivery of all three cards makes the ordered mandatory discard cap
    /// two cards from a formerly empty hand: `3 - 2 = 1` benefit against a 2.0
    /// discard cost.
    #[test]
    fn full_ai_draw_delivery_feeds_parent_discard_cap() {
        let mut state = state_with_library();
        let source = source_with(
            &mut state,
            "Full Draw Delivery Cap",
            &[CoreType::Enchantment],
            with_rider(
                activated(draw_to(3, TargetFilter::Player), discard_cost(2)),
                parent_discard(QuantityExpr::Fixed { value: 2 }),
            ),
        );

        let verdict = verdict_for(&state, source, plain_features());
        assert_reject(&verdict, "self_cost_benefit_underwater");
        assert_facts(&verdict, 2000, 1000);
    }

    /// T16: CR 121.2b leaves only one delivered card under this draw limit, so
    /// the following mandatory discard can only discard that one card and the
    /// exact ordered benefit is zero, not the requested-three arithmetic.
    #[test]
    fn partial_ai_draw_delivery_feeds_parent_discard_cap() {
        let mut state = state_with_library();
        add_draw_restricting_static(
            &mut state,
            StaticMode::PerTurnDrawLimit {
                who: ProhibitionScope::AllPlayers,
                max: 1,
            },
        );
        let source = source_with(
            &mut state,
            "Partial Draw Delivery Cap",
            &[CoreType::Enchantment],
            with_rider(
                activated(draw_to(3, TargetFilter::Player), discard_cost(2)),
                parent_discard(QuantityExpr::Fixed { value: 2 }),
            ),
        );

        let verdict = verdict_for(&state, source, plain_features());
        assert_reject(&verdict, "self_cost_benefit_underwater");
        assert_facts(&verdict, 2000, 0);
    }

    /// T17a: a mandatory CR 614.6 prevention is a certified exact-zero draw,
    /// so it is priced as zero rather than treated as an unresolved branch.
    #[test]
    fn prevented_ai_draw_is_exact_zero_for_parent_discard_cap() {
        let mut state = state_with_library();
        install_ai_draw_replacement(&mut state, mandatory_draw_prevent());
        let source = source_with(
            &mut state,
            "Prevented Draw Delivery Cap",
            &[CoreType::Enchantment],
            with_rider(
                activated(draw_to(3, TargetFilter::Player), discard_cost(2)),
                parent_discard(QuantityExpr::Fixed { value: 2 }),
            ),
        );

        let verdict = verdict_for(&state, source, plain_features());
        assert_reject(&verdict, "self_cost_benefit_underwater");
        assert_facts(&verdict, 2000, 0);
    }

    /// T17b: the mandatory replacement is not enough to price its search
    /// continuation. The engine reaches `SearchChoice` (covered at the engine
    /// seam), so the policy must fail open as an unpriced benefit.
    #[test]
    fn mandatory_search_substitute_stands_down_parent_discard_cap() {
        let mut state = state_with_library();
        add_library_land(&mut state);
        install_ai_draw_replacement(&mut state, mandatory_search_draw_substitute());
        let source = source_with(
            &mut state,
            "Search Substitute Delivery Cap",
            &[CoreType::Enchantment],
            with_rider(
                activated(draw_to(3, TargetFilter::Player), discard_cost(2)),
                parent_discard(QuantityExpr::Fixed { value: 2 }),
            ),
        );

        assert_neutral(
            &verdict_for(&state, source, plain_features()),
            "self_cost_benefit_present",
        );
    }

    /// T18: CR 614.11 offers the optional replacement even with no library
    /// cards. Its choice is unknown rather than an empty-library zero, so the
    /// benefit comparison remains neutral.
    #[test]
    fn empty_library_optional_draw_replacement_stands_down_parent_discard_cap() {
        let mut state = GameState::new_two_player(42);
        install_ai_draw_replacement(&mut state, optional_draw_prevent());
        let source = source_with(
            &mut state,
            "Empty Library Optional Replacement Cap",
            &[CoreType::Enchantment],
            with_rider(
                activated(draw_to(3, TargetFilter::Player), discard_cost(2)),
                parent_discard(QuantityExpr::Fixed { value: 2 }),
            ),
        );

        assert_neutral(
            &verdict_for(&state, source, plain_features()),
            "self_cost_benefit_present",
        );
    }

    #[test]
    fn limestone_golem_shape_prices_a_player_draw_for_the_ai() {
        let mut state = state_with_library();
        let source = source_with(
            &mut state,
            "Limestone Golem",
            &[CoreType::Creature],
            activated(draw_to(1, TargetFilter::Player), sacrifice_self_cost()),
        );
        let object = state.objects.get_mut(&source).expect("source exists");
        object.set_power(Some(3));
        object.set_toughness(Some(4));

        let verdict = verdict_for(&state, source, plain_features());
        assert_reject(&verdict, "self_cost_benefit_underwater");
        assert_facts(&verdict, 8500, 1000);
    }

    #[test]
    fn opponent_only_draw_is_trivial() {
        let mut state = state_with_library();
        let source = source_with(
            &mut state,
            "Opponent Draw Fixture",
            &[CoreType::Creature],
            activated(draw_to(2, opponent_player_filter()), sacrifice_self_cost()),
        );
        let object = state.objects.get_mut(&source).expect("source exists");
        object.set_power(Some(3));
        object.set_toughness(Some(4));

        let verdict = verdict_for(&state, source, plain_features());
        assert_reject(&verdict, "self_cost_trivial_benefit");
        assert_trivial_facts(&verdict, 8500);
    }

    #[test]
    fn each_player_draw_stands_down_as_mixed() {
        let mut state = state_with_library();
        let source = source_with(
            &mut state,
            "Each Player Draw Fixture",
            &[CoreType::Land],
            activated(draw_to(1, TargetFilter::Any), sacrifice_self_cost()),
        );

        assert_neutral(
            &verdict_for(&state, source, plain_features()),
            "self_cost_benefit_present",
        );
    }

    #[test]
    fn optional_parent_discard_is_not_charged() {
        let mut state = state_with_library();
        add_hand_cards(&mut state, AI, 2);
        let source = source_with(
            &mut state,
            "Optional Drawback Fixture",
            &[CoreType::Enchantment],
            with_rider(
                activated(draw_to(2, TargetFilter::Player), discard_cost(2)),
                parent_discard(QuantityExpr::up_to(QuantityExpr::Fixed { value: 2 })),
            ),
        );

        let verdict = verdict_for(&state, source, plain_features());
        assert_neutral(&verdict, "self_cost_benefit_covers_cost");
        assert_facts(&verdict, 2000, 2000);
    }

    #[test]
    fn survey_mechan_damage_rider_remains_unpriced() {
        let mut state = state_with_library();
        let source = source_with(
            &mut state,
            "Survey Mechan",
            &[CoreType::Land],
            with_rider(
                activated(deal_fixed(3), sacrifice_self_cost()),
                draw_to(3, TargetFilter::Player),
            ),
        );

        assert_neutral(
            &verdict_for(&state, source, plain_features()),
            "self_cost_benefit_present",
        );
    }

    #[test]
    fn opponent_discard_beyond_draw_churn_stands_down() {
        let mut state = state_with_library();
        add_hand_cards(&mut state, AI, 3);
        let source = source_with(
            &mut state,
            "Bounded Opponent Churn",
            &[CoreType::Land],
            with_rider(
                activated(draw_to(1, TargetFilter::Player), sacrifice_self_cost()),
                parent_discard(QuantityExpr::Fixed { value: 3 }),
            ),
        );

        assert_neutral(
            &verdict_for(&state, source, plain_features()),
            "self_cost_benefit_present",
        );
    }

    #[test]
    fn mandatory_parent_discard_caps_to_available_hand_cards() {
        for (hand_cards, benefit_milli) in [(3, -3000), (0, 0)] {
            let mut state = state_with_library();
            add_hand_cards(&mut state, AI, hand_cards);
            add_draw_restricting_static(
                &mut state,
                StaticMode::CantDraw {
                    who: ProhibitionScope::AllPlayers,
                },
            );
            let source = source_with(
                &mut state,
                "Mandatory Drawback Cap",
                &[CoreType::Land],
                with_rider(
                    activated(draw_to(4, TargetFilter::Player), sacrifice_self_cost()),
                    parent_discard(QuantityExpr::Fixed { value: 3 }),
                ),
            );

            let verdict = verdict_for(&state, source, plain_features());
            assert_reject(&verdict, "self_cost_benefit_underwater");
            assert_facts(&verdict, 4500, benefit_milli);
        }
    }

    #[test]
    fn controller_wheel_discard_remains_unmodeled() {
        let mut state = state_with_library();
        let wheel_discard = Effect::Discard {
            count: QuantityExpr::Ref {
                qty: QuantityRef::HandSize {
                    player: PlayerScope::Controller,
                },
            },
            target: TargetFilter::Controller,
            selection: CardSelectionMode::Chosen,
            unless_filter: None,
            filter: None,
            min_count: 0,
        };
        let source = source_with(
            &mut state,
            "Wheel Fixture",
            &[CoreType::Land],
            with_rider(
                activated(wheel_discard, sacrifice_self_cost()),
                draw_to(7, TargetFilter::Controller),
            ),
        );

        assert_neutral(
            &verdict_for(&state, source, plain_features()),
            "self_cost_benefit_present",
        );
    }

    #[test]
    fn conflicting_player_target_choices_stand_down_as_mixed() {
        let mut state = state_with_library();
        let source = source_with(
            &mut state,
            "Conflicting Player Targets",
            &[CoreType::Land],
            with_riders(
                activated(draw_to(1, TargetFilter::Player), sacrifice_self_cost()),
                vec![
                    Effect::ExtraTurn {
                        target: TargetFilter::Player,
                        count: QuantityExpr::Fixed { value: 1 },
                    },
                    Effect::LoseLife {
                        amount: QuantityExpr::Fixed { value: 20 },
                        target: Some(TargetFilter::Controller),
                    },
                ],
            ),
        );

        assert_neutral(
            &verdict_for(&state, source, plain_features()),
            "self_cost_benefit_present",
        );
    }

    #[test]
    fn opponent_draw_churn_is_consumed_once_per_parent_discard() {
        let mut state = state_with_library();
        let ability = with_riders(
            activated(draw_to(1, TargetFilter::Player), sacrifice_self_cost()),
            vec![
                parent_discard(QuantityExpr::Fixed { value: 1 }),
                parent_discard(QuantityExpr::Fixed { value: 1 }),
            ],
        );
        let source = source_with(
            &mut state,
            "Churn Saturation Fixture",
            &[CoreType::Land],
            ability,
        );
        let ability = state.objects[&source].abilities[0].clone();

        assert_eq!(
            chain_effect_trivialities(&state, AI, source, &ability),
            vec![
                EffectTriviality::Trivial,
                EffectTriviality::Trivial,
                EffectTriviality::NonTrivial,
            ],
        );
        assert_neutral(
            &verdict_for(&state, source, plain_features()),
            "self_cost_benefit_present",
        );
    }

    #[test]
    fn non_player_root_keeps_parent_target_mixed() {
        let mut state = state_with_library();
        let source = source_with(
            &mut state,
            "Non-Player Parent Target",
            &[CoreType::Land],
            with_rider(
                activated(draw_to(3, opponent_player_filter()), sacrifice_self_cost()),
                parent_discard(QuantityExpr::Fixed { value: 1 }),
            ),
        );

        assert_neutral(
            &verdict_for(&state, source, plain_features()),
            "self_cost_benefit_present",
        );
    }

    /// A token-creation rider: no `effect_triviality` arm models `Effect::Token`,
    /// so it classifies `Unmodeled`. Benefit-signed.
    fn create_token_rider() -> Effect {
        Effect::Token {
            attack_requirement: None,
            enters_blocking: None,
            name: "Servo".to_string(),
            power: engine::types::ability::PtValue::Fixed(1),
            toughness: engine::types::ability::PtValue::Fixed(1),
            types: vec!["Artifact".to_string(), "Creature".to_string()],
            colors: Vec::new(),
            keywords: Vec::new(),
            tapped: false,
            count: QuantityExpr::Fixed { value: 1 },
            owner: TargetFilter::Controller,
            attach_to: None,
            enters_attacking: false,
            attack_destination: engine::types::ability::TokenAttackDestination::ControllerChooses,
            supertypes: Vec::new(),
            static_abilities: Vec::new(),
            enter_with_counters: Vec::new(),
            additional_members: Vec::new(),
        }
    }

    /// A life-loss rider: also `Unmodeled`, but drawback-signed. The pair proves
    /// the stand-down is direction-independent.
    fn lose_life_rider() -> Effect {
        Effect::LoseLife {
            amount: QuantityExpr::Fixed { value: 2 },
            target: None,
        }
    }

    #[test]
    fn noncreature_token_sac_for_draw_covers_cost() {
        // A Clue/Food/Treasure-class crack: the artifact token prices at
        // `sacrifice_token_cost` = 0.5 against draw(1) = 1.0 → net +0.5, so the
        // comparison must NOT deprioritize it. Source is an enchantment so it
        // cannot itself join the artifact cheapest-match pool. The draw is
        // DELIVERABLE (seeded library, no suppressor), which is what makes the
        // 1.0 real — see `thief_suppressed_draw_is_vetoed_underwater` for the
        // same board with the payoff removed by an opponent.
        let mut state = state_with_library();
        artifact_token(&mut state, "Clue");
        let source = source_with(
            &mut state,
            "Token Cracker",
            &[CoreType::Enchantment],
            activated(draw(1), sac_artifact_cost()),
        );
        let verdict = verdict_for(&state, source, plain_features());
        assert_neutral(&verdict, "self_cost_benefit_covers_cost");
        // Facts pinned so this row is an EXACT negative control for
        // `thief_suppressed_draw_is_vetoed_underwater`: same 500 cost, and the
        // 1000 benefit that the thief takes away.
        assert_facts(&verdict, 500, 1000);
    }

    #[test]
    fn draw_quantity_scales_the_comparison() {
        // Same 1/1 fodder (2.5) as the underwater token case, but drawing THREE
        // cards (3.0) clears it. The quantity must be read, not assumed to be 1
        // — an implementation hardcoding SINGLE_CARD_VALUE reports `underwater`.
        let mut state = state_with_library();
        creature(&mut state, AI, "Squire", 1, 1);
        let source = source_with(
            &mut state,
            "High Market",
            &[CoreType::Land],
            activated(draw(3), sac_creature_cost()),
        );
        assert_neutral(
            &verdict_for(&state, source, plain_features()),
            "self_cost_benefit_covers_cost",
        );
    }

    #[test]
    fn pricing_uses_cheapest_matching_fodder() {
        // MULTI-AUTHORITY hostile fixture for the identity contract: two legal
        // sacrifices are on board, a 1/1 token (2.5) and a Bear (5.0). draw(3)
        // = 3.0 covers the CHEAPEST but not the dearest, so a binding that
        // priced anything other than the cheapest live match reports
        // `underwater` here.
        let mut state = state_with_library();
        token_creature(&mut state, "Goblin Token", 1, 1);
        creature(&mut state, AI, "Bear", 2, 2);
        let source = source_with(
            &mut state,
            "High Market",
            &[CoreType::Land],
            activated(draw(3), sac_creature_cost()),
        );
        assert_neutral(
            &verdict_for(&state, source, plain_features()),
            "self_cost_benefit_covers_cost",
        );
    }

    /// The filtered-sacrifice leaf is reached through `real_self_cost` and the
    /// `SelfCostValuePolicy` adapter. A draw is worth 1.0: an ordinary 4/4
    /// leaves a -9.0 margin, while the owned commander cast once costs 16.0 and
    /// leaves -15.0. Both are categorical rejects; the exact margins prevent a
    /// threshold change from hiding behind that shared verdict shape.
    #[test]
    fn commander_sacrifice_cost_widens_the_self_cost_veto_margin() {
        let config = AiConfig::default();

        let mut commander_state = state_with_library();
        let commander = owned_commander_creature(&mut commander_state, "Commander", 4, 4, 1);
        let commander_source = source_with(
            &mut commander_state,
            "High Market",
            &[CoreType::Land],
            activated(draw(1), sac_creature_cost()),
        );
        let commander_ability = commander_state.objects[&commander_source]
            .abilities
            .first()
            .expect("fixture source has its sacrifice ability");
        let commander_cost = real_self_cost(
            &commander_state,
            AI,
            commander_source,
            commander_ability
                .cost
                .as_ref()
                .expect("fixture ability has a cost"),
            &config.policy_penalties,
        );

        assert_eq!(
            commander_cost, 16.0,
            "reach guard: the commander must be the sole matching sacrifice and carry its 6.0 premium"
        );
        assert_eq!(1.0 - commander_cost, -15.0);
        let commander_verdict = verdict_for(&commander_state, commander_source, plain_features());
        assert_reject(&commander_verdict, "self_cost_benefit_underwater");
        assert_facts(&commander_verdict, 16000, 1000);

        let mut ordinary_state = state_with_library();
        ordinary_state.format_config.command_zone = true;
        creature(&mut ordinary_state, AI, "Bear", 4, 4);
        let ordinary_source = source_with(
            &mut ordinary_state,
            "High Market",
            &[CoreType::Land],
            activated(draw(1), sac_creature_cost()),
        );
        let ordinary_ability = ordinary_state.objects[&ordinary_source]
            .abilities
            .first()
            .expect("fixture source has its sacrifice ability");
        let ordinary_cost = real_self_cost(
            &ordinary_state,
            AI,
            ordinary_source,
            ordinary_ability
                .cost
                .as_ref()
                .expect("fixture ability has a cost"),
            &config.policy_penalties,
        );

        assert_eq!(
            ordinary_cost, 10.0,
            "commander-free control: command-zone format alone must not uplift an ordinary 4/4"
        );
        assert_eq!(1.0 - ordinary_cost, -9.0);
        let ordinary_verdict = verdict_for(&ordinary_state, ordinary_source, plain_features());
        assert_reject(&ordinary_verdict, "self_cost_benefit_underwater");
        assert_facts(&ordinary_verdict, 10000, 1000);

        assert_eq!(
            commander_cost - ordinary_cost,
            6.0,
            "the self-cost leaf reaches the premium exactly once"
        );
        assert_ne!(
            commander, commander_source,
            "the source must not join the creature fodder pool"
        );
    }

    /// At six prior command-zone casts, the same 4/4's 16.0 repurchase premium
    /// makes its sacrifice cost 26.0. Against draw(1), the verdict remains a
    /// reject with a -25.0 margin; the finite price is intentionally observed at
    /// the self-cost veto seam rather than assumed from the helper alone.
    #[test]
    fn high_tax_commander_reaches_the_self_cost_veto_with_its_live_margin() {
        let config = AiConfig::default();
        let mut state = state_with_library();
        let commander = owned_commander_creature(&mut state, "Commander", 4, 4, 6);
        let source = source_with(
            &mut state,
            "High Market",
            &[CoreType::Land],
            activated(draw(1), sac_creature_cost()),
        );
        assert_eq!(
            state.commander_cast_count.get(&commander),
            Some(&6),
            "reach guard: the high-tax fixture must record exactly six prior command-zone casts"
        );
        let ability = state.objects[&source]
            .abilities
            .first()
            .expect("fixture source has its sacrifice ability");
        let cost = real_self_cost(
            &state,
            AI,
            source,
            ability.cost.as_ref().expect("fixture ability has a cost"),
            &config.policy_penalties,
        );

        assert_eq!(cost, 26.0, "10.0 board value + 4.0 mana value + 12.0 tax");
        assert_eq!(1.0 - cost, -25.0);
        let verdict = verdict_for(&state, source, plain_features());
        assert_reject(&verdict, "self_cost_benefit_underwater");
        assert_facts(&verdict, 26000, 1000);
        assert!(
            state.format_config.command_zone && state.objects[&commander].is_commander,
            "reach guard: this high-tax fixture must be an owned commander in a command-zone format"
        );
    }

    #[test]
    fn large_lifegain_is_vetoed_underwater() {
        // The second pricing arm. gain_life(10) exceeds TRIVIAL_LIFEGAIN_CEILING
        // so it classifies NON-trivial, then prices at 10 *
        // self_cost_pay_life_per_point (0.15) = 1.5 against the Bear's 5.0 →
        // net -3.5, certified losing. Pricing lifegain on the same per-point
        // axis the cost side already uses is what makes this comparable at all.
        //
        // HISTORY: graduated delta -3.5 before the veto.
        let mut state = GameState::new_two_player(42);
        creature(&mut state, AI, "Bear", 2, 2);
        let source = source_with(
            &mut state,
            "High Market",
            &[CoreType::Land],
            activated(gain_life(10), sac_creature_cost()),
        );
        let verdict = verdict_for(&state, source, plain_features());
        assert_reject(&verdict, "self_cost_benefit_underwater");
        assert_facts(&verdict, 5000, 1500);
    }

    #[test]
    fn large_lifegain_unpriced_under_life_pressure() {
        // NEGATIVE SIBLING of the row above: identical fixture, AI life dropped
        // to 4 so `ai_life_critical` holds. Life is then genuinely worth more
        // than the per-point axis can bound, so the pricing arm declines and the
        // comparison stands down to the pre-existing neutral — today's exact
        // behaviour, preserved. An implementation that priced lifegain
        // unconditionally reports `underwater` here.
        let mut state = GameState::new_two_player(42);
        state.players[AI.0 as usize].life = 4;
        creature(&mut state, AI, "Bear", 2, 2);
        let source = source_with(
            &mut state,
            "High Market",
            &[CoreType::Land],
            activated(gain_life(10), sac_creature_cost()),
        );
        assert_neutral(
            &verdict_for(&state, source, plain_features()),
            "self_cost_benefit_present",
        );
    }

    #[test]
    fn mixed_chain_with_unpriceable_effect_stands_down() {
        // Aggregation guard: `Effect::Mana` is classifier-NON-trivial but has no
        // confident price, so one unpriceable member must suppress the whole
        // comparison rather than let a partial sum (draw 1.0 vs Bear 5.0) go
        // underwater. Reaches the `None => Unpriced` early return.
        //
        // The library is seeded so the named partial sum (draw 1.0) is the real
        // one: the stand-down must be caused by the unpriceable member, not by a
        // payoff that was worth nothing anyway.
        let mut state = state_with_library();
        creature(&mut state, AI, "Bear", 2, 2);
        let source = source_with(
            &mut state,
            "High Market",
            &[CoreType::Land],
            with_rider(activated(draw(1), sac_creature_cost()), add_two_colorless()),
        );
        assert_neutral(
            &verdict_for(&state, source, plain_features()),
            "self_cost_benefit_present",
        );
    }

    #[test]
    fn unmodeled_benefit_rider_stands_down_the_comparison() {
        // UNMODELED rider, BENEFIT direction. A rider-blind implementation
        // prices this chain at draw(1) = 1.0 against the Bear's 5.0 and reports
        // `underwater` with the token silently valued at 0 — understating the
        // payoff. The sum is not a lower bound, so no conclusion is drawn.
        // Library seeded so the "prices this chain at draw(1) = 1.0" story is
        // literally true of this fixture.
        let mut state = state_with_library();
        creature(&mut state, AI, "Bear", 2, 2);
        let source = source_with(
            &mut state,
            "High Market",
            &[CoreType::Land],
            with_rider(
                activated(draw(1), sac_creature_cost()),
                create_token_rider(),
            ),
        );
        assert_neutral(
            &verdict_for(&state, source, plain_features()),
            "self_cost_benefit_present",
        );
    }

    #[test]
    fn unmodeled_drawback_rider_blocks_covers_conclusion() {
        // UNMODELED rider, DRAWBACK direction — the paired sibling. Cheap
        // artifact-token fodder (0.5) vs draw(1) = 1.0, so the partial sum
        // "covers"; but the chain also loses 2 life, which the sum omits. An
        // implementation that helpfully concluded `covers_cost` from a partial
        // sum fails on the reason kind here. Together these two rows pin that
        // the stand-down never consults the net's sign.
        //
        // Library seeded: the "partial sum covers" half of that discrimination
        // story is only true when the draw is DELIVERABLE. On the bare
        // constructor's empty library the partial sum is 0.0 vs 0.5 —
        // underwater — and this row would keep passing while telling a false
        // story about why.
        let mut state = state_with_library();
        artifact_token(&mut state, "Clue");
        let source = source_with(
            &mut state,
            "Token Cracker",
            &[CoreType::Enchantment],
            with_rider(activated(draw(1), sac_artifact_cost()), lose_life_rider()),
        );
        assert_neutral(
            &verdict_for(&state, source, plain_features()),
            "self_cost_benefit_present",
        );
    }

    #[test]
    fn underwater_veto_is_categorical_at_any_depth() {
        // DEPTH-INVARIANCE discriminator (replaces
        // `underwater_delta_routes_through_the_band_rescale`, whose whole
        // discrimination — WHERE in the critical band a shortfall lands — died
        // with the graduated arm). Sole fodder is an 8/8 non-token, untapped,
        // keywordless: cost = creature_combat_value(8,8) = 1.5*8 + 8 = 20.0;
        // benefit = 1.0; net = -19.0.
        //
        // The source MUST be a non-creature (the High Market land pattern):
        // `sac_creature_cost()` is Typed(creature, You) with no `Another`
        // property, so a creature-typed source would join the cheapest-match
        // pool and silently break the 20.0 arithmetic.
        //
        // What this now pins: a -19.0 shortfall and the -4.0 shortfall of
        // `sac_creature_for_draw_is_vetoed_underwater` share ONE categorical
        // fate. Any implementation that re-introduces depth sensitivity — a band
        // rescale, a clamp, a "only veto past N" threshold — produces a `Score`
        // here and goes red on shape. The facts still carry the depth, so the
        // magnitude remains observable without being actionable.
        let mut state = state_with_library();
        creature(&mut state, AI, "Colossus", 8, 8);
        let source = source_with(
            &mut state,
            "High Market",
            &[CoreType::Land],
            activated(draw(1), sac_creature_cost()),
        );
        let verdict = verdict_for(&state, source, plain_features());
        assert_reject(&verdict, "self_cost_benefit_underwater");
        assert_facts(&verdict, 20000, 1000);
    }

    #[test]
    fn tapped_fodder_still_prices_at_full_body_value() {
        // THE TAPPED-INHERITANCE DISCRIMINATOR. Sole fodder is a 1/1 creature
        // token that is TAPPED; source is a non-creature so it cannot join the
        // cheapest-match pool.
        //
        // Correct pricing: `max(evaluate_creature_intrinsic(1,1) = 2.5,
        // sacrifice_token_cost = 0.5) = 2.5` against draw(1) = 1.0 → net -1.5 →
        // vetoed.
        //
        // Revert image (this is the exact defect the unit exists to close):
        // routing `sacrifice_cost` back through `evaluate_creature` prices the
        // tapped token at `max(2.5 - 1.5, 0.5) = 1.0` against 1.0 → net exactly
        // 0 → `self_cost_benefit_covers_cost`. The test then goes red on BOTH
        // the verdict shape and the reason kind. That `covers_cost` boundary is
        // the escape hatch a five-body board measurably drained through the
        // moment its tokens attacked and tapped.
        let mut state = state_with_library();
        let fodder = token_creature(&mut state, "Goblin Token", 1, 1);
        state.objects.get_mut(&fodder).unwrap().tapped = true;
        let source = source_with(
            &mut state,
            "High Market",
            &[CoreType::Land],
            activated(draw(1), sac_creature_cost()),
        );
        // Reach guard: the fixture is genuinely tapped, or it proves nothing
        // about tap inheritance.
        assert!(state.objects[&fodder].tapped);

        let verdict = verdict_for(&state, source, plain_features());
        assert_reject(&verdict, "self_cost_benefit_underwater");
        assert_facts(&verdict, 2500, 1000);
    }

    #[test]
    fn zero_power_token_crack_covers_at_the_boundary() {
        // The INCLUSIVE boundary's positive pin, replacing the tapped-1/1
        // example the boundary comment used to carry (that example is now false
        // — a tapped 1/1 is underwater). A 0/1 creature token prices at
        // `max(creature_combat_value(0,1) = 0*1.5 + 1 = 1.0, 0.5) = 1.0` against
        // draw(1) = 1.0 → net exactly 0.
        //
        // Revert image: an EXCLUSIVE boundary (`net > 0.0`) vetoes this
        // exact-cover crack and the test goes red on shape — the veto-overreach
        // direction, paired against `tapped_fodder_still_prices_at_full_body_value`
        // one arm over.
        let mut state = state_with_library();
        token_creature(&mut state, "Wall Token", 0, 1);
        let source = source_with(
            &mut state,
            "High Market",
            &[CoreType::Land],
            activated(draw(1), sac_creature_cost()),
        );
        let verdict = verdict_for(&state, source, plain_features());
        assert_neutral(&verdict, "self_cost_benefit_covers_cost");
        assert_facts(&verdict, 1000, 1000);
    }

    #[test]
    fn one_of_free_branch_still_covers() {
        // `OneOf` takes the payer's cheapest branch: the mana leg is out of
        // scope and prices 0, so the priced self-cost is 0 and draw(1) covers.
        // The comparison must not resurrect a cost the payer would never choose.
        //
        // Library seeded so the covering side is a real 1.0 against 0.0. Without
        // it this row would read 0.0 vs 0.0 and still pass — the free-branch
        // claim would be certified by "nothing for nothing", which is the
        // degenerate world, not the one under test.
        let mut state = state_with_library();
        let cost = AbilityCost::OneOf {
            costs: vec![
                AbilityCost::PayLife {
                    amount: QuantityExpr::Fixed { value: 3 },
                },
                AbilityCost::Mana {
                    cost: engine::types::mana::ManaCost::generic(2),
                },
            ],
        };
        let source = source_with(
            &mut state,
            "Flexible",
            &[CoreType::Artifact],
            activated(draw(1), cost),
        );
        let verdict = verdict_for(&state, source, plain_features());
        assert_neutral(&verdict, "self_cost_benefit_covers_cost");
        // Facts pinned so this row is an EXACT test of the free branch, and so
        // the library seeding above cannot silently disarm it.
        //
        // The mutant this row exists to catch is `real_self_cost`'s `OneOf` arm
        // folding with `max` or `sum` instead of `min` (`self_cost.rs`). Under
        // that mutant the PayLife branch prices 3 * 0.15 = 0.45, which sits
        // BELOW `SINGLE_CARD_VALUE`, so against the seeded 1.0 benefit the net
        // is +0.55 and the verdict is still `covers_cost` — a kind-only
        // assertion stays green and the mutant escapes. Pinning
        // `cost_milli == 0` catches it, and is strictly better than raising the
        // PayLife amount because no `max`/`sum` fold can produce a zero.
        //
        // GENERAL RULE for anyone adding a row here: raising the benefit side
        // (e.g. by seeding a library) moves a row TOWARD `covers_cost`, so it is
        // safe only for rows that pin facts, or that decide before any price is
        // consulted (`BenefitAppraisal::Unpriced`) — a row asserting
        // `covers_cost` on kind alone is moved toward its own assertion, i.e.
        // away from failure, and silently stops discriminating.
        assert_facts(&verdict, 0, 1000);
    }

    #[test]
    fn token_cost_default_stays_below_single_card_value() {
        // The invariant that keeps Clue/Food/Treasure cracking profitable under
        // the comparison. STATED LIMITATION: this pins the shipped DEFAULT only.
        // `sacrifice_token_cost` is a CMA-ES-tuned parameter; a retrain that
        // pushed it to or above 1.0 would flip non-creature token cracking to
        // `underwater` without failing any test but this one.
        //
        // That consequence is now STRONGER, not weaker: since the underwater arm
        // became a categorical veto, crossing this constant does not merely
        // deprioritize Clue cracking — it forbids it outright, at every
        // difficulty, on every deck. This pin matters more after the veto than
        // it did before it.
        assert!(
            crate::config::PolicyPenalties::default().sacrifice_token_cost
                < crate::policies::strategy_helpers::SINGLE_CARD_VALUE,
            "a token must stay cheaper than the card a crack draws"
        );
    }

    // --- draw deliverability: a draw the pipeline removes buys nothing ------

    #[test]
    fn opposing_notion_thief_is_visible_to_the_draw_preflight() {
        // FIXTURE REACH PROBE — the non-vacuity guard every row below stands
        // on. A hand-built replacement that never reaches
        // `find_applicable_replacements` would make every "suppressed" row
        // below pass for the empty-library reason instead, so the fixture is
        // proven to move the engine's own predicate BEFORE any policy verdict
        // is consulted. Both directions are asserted in one state: seeded
        // library + no thief ⇒ deliverable; add the thief ⇒ not deliverable.
        let mut state = state_with_library();
        state.phase = Phase::PreCombatMain;
        assert!(
            can_draw_at_least_one(&state, AI),
            "positive control: a seeded library with no suppressor must deliver"
        );
        opposing_notion_thief(&mut state);
        assert!(
            !can_draw_at_least_one(&state, AI),
            "an opponent's Notion Thief must remove the AI's draw"
        );
    }

    #[test]
    fn thief_suppressed_draw_is_vetoed_underwater() {
        // THE REPORTED BUG, at the seam that decides it. Same Clue board as
        // `noncreature_token_sac_for_draw_covers_cost` — the paired negative
        // control, identical in every respect except the thief — so the ONLY
        // difference between "crack it" and "never crack it" is an opponent's
        // permanent that takes the card.
        //
        // Each activation costs a permanent and {1}{B}, draws the AI nothing,
        // and hands an opponent a card (CR 614.6: the replaced draw never
        // happens). Priced honestly the trade is 0.0 against 0.5 → net -0.5 →
        // categorical veto.
        //
        // Revert image: restore the unconditional `count * SINGLE_CARD_VALUE`
        // and this reads neutral `self_cost_benefit_covers_cost` with
        // `benefit_milli` 1000 — red on the verdict SHAPE, on the reason KIND,
        // and on the FACTS. That green-on-a-lie state is exactly what this test
        // was watched passing in, pre-fix, before the arm was changed.
        //
        // Reach: `opposing_notion_thief_is_visible_to_the_draw_preflight` proves
        // the fixture actually moves `can_draw_at_least_one`, so the zero here
        // cannot be the empty-library confound.
        let mut state = state_with_library();
        artifact_token(&mut state, "Clue");
        opposing_notion_thief(&mut state);
        let source = source_with(
            &mut state,
            "Token Cracker",
            &[CoreType::Enchantment],
            activated(draw(1), sac_artifact_cost()),
        );
        let verdict = verdict_for(&state, source, plain_features());
        assert_reject(&verdict, "self_cost_benefit_underwater");
        assert_facts(&verdict, 500, 0);
    }

    #[test]
    fn draw_price_follows_the_suppressor_leaving_within_one_state() {
        // LIVENESS / NON-LATCHING. The deliverability gate is a LIVE predicate,
        // recomputed on every scoring pass and deliberately never snapshotted,
        // latched, or memoized. Every other row here builds a fresh
        // `GameState`, so none of them can observe the SAME source's price
        // CHANGE — this row is the only place that property is pinned.
        //
        // THIS TEST EXISTS TO MAKE A MEMOIZATION OF `can_draw_at_least_one`
        // FAIL LOUDLY. Caching it per turn, per game, or process-global is the
        // obvious perf follow-up — that is exactly the set the two red-watch
        // legs demonstrated, and it is the set that can produce the failure
        // described below. A memo scoped to a single DECISION is NOT caught:
        // `verdict_for_in` rebuilds `CandidateAction`/`AiDecisionContext`/
        // `PolicyContext` per call, and the house parks search memos on
        // `PlannerServices` (planner/mod.rs:474, `eval_cache` and
        // `transposition_table`), which this row never constructs. That scope
        // is harmless here: it is discarded between decisions, so it cannot
        // outlive the suppressor's departure. `AiContext` is in that same
        // harmless class in production — `PlannerServices` owns one per
        // decision (planner/mod.rs:478) — but this row shares one across BOTH
        // verdicts, so a memo parked there IS caught. `AiSession`, `GameState`
        // and process-global are caught for the same reason.
        //
        // ONE HOME ESCAPES, recorded rather than papered over: a memo field on
        // `SelfCostValuePolicy` ITSELF. This row calls
        // `SelfCostValuePolicy.verdict(&ctx)` on a fresh value per call, while
        // production reaches the policy through `PolicyRegistry::shared()` — a
        // `OnceLock` static (registry.rs:433-434) holding
        // `Box::new(SelfCostValuePolicy)` (:388) — so the policy value is
        // process-global there and reborn here. Policy-instance state is an
        // established pattern in this registry (`ComboLinePolicy::new()`),
        // though none is interior-mutable today. A future interior-mutable memo
        // on this struct would slip past this row; catching it would need a row
        // that scores through `PolicyRegistry::shared()`.
        // Nothing else in the suite would go red: the
        // end-to-end arm's `suppressed_activations == 0` becomes only MORE true
        // under a latch, and the thiefless control has no suppressor to lose.
        // The AI would silently keep pricing its cracks at 0.0 after the thief
        // died and decline correct play for the rest of the duration.
        //
        // The suppressor is removed from the LIVE state and the SAME source is
        // re-verdicted, so a stale value has nowhere to hide.
        let mut state = state_with_library();
        artifact_token(&mut state, "Clue");
        let thief = opposing_notion_thief(&mut state);
        let source = source_with(
            &mut state,
            "Token Cracker",
            &[CoreType::Enchantment],
            activated(draw(1), sac_artifact_cost()),
        );

        let config = AiConfig::default();
        let context = context_for(&config, plain_features());

        // Suppressed: the draw buys nothing, exactly as the row above.
        assert_facts(&verdict_for_in(&context, &config, &state, source), 500, 0);

        // The thief dies. The zone gate that decides whether a replacement is
        // even a candidate reads `obj.zone`
        // (`replacement.rs::object_replacement_candidate_applies`,
        // `zones_to_scan.contains(&obj.zone)`), NOT `state.battlefield` — so
        // retaining the id out of the battlefield vector alone would leave the
        // replacement live and make this row a no-op. Both are updated.
        state.battlefield.retain(|&id| id != thief);
        state.objects.get_mut(&thief).unwrap().zone = Zone::Graveyard;

        // Same source, same state: the price must FOLLOW the board.
        let revived = verdict_for_in(&context, &config, &state, source);
        assert_neutral(&revived, "self_cost_benefit_covers_cost");
        assert_facts(&revived, 500, 1000);
    }

    #[test]
    fn empty_library_draw_buys_nothing() {
        // CR 704.5b: drawing from an empty library delivers no card (it records
        // an attempted draw and loses the game at the next SBA check), so the
        // same Clue crack buys nothing. A DIFFERENT leg of
        // `can_draw_at_least_one` from the thief row — `select_cards_to_draw`,
        // not the replacement pipeline — reaching the same zero, which is what
        // makes the gate a class fix rather than a Notion Thief special case.
        // Deliberately built on the BARE constructor: this is the one row whose
        // subject IS the empty library.
        let mut state = GameState::new_two_player(42);
        state.phase = Phase::PreCombatMain;
        artifact_token(&mut state, "Clue");
        let source = source_with(
            &mut state,
            "Token Cracker",
            &[CoreType::Enchantment],
            activated(draw(1), sac_artifact_cost()),
        );
        let verdict = verdict_for(&state, source, plain_features());
        assert_reject(&verdict, "self_cost_benefit_underwater");
        assert_facts(&verdict, 500, 0);
    }

    #[test]
    fn cant_draw_static_makes_the_crack_underwater() {
        // The STATICS authority (`allowed_draw_count`), a third leg to the same
        // zero — an opponent's Spirit of the Labyrinth-class permanent, not a
        // replacement and not an empty library.
        let mut state = state_with_library();
        state.phase = Phase::PreCombatMain;
        artifact_token(&mut state, "Clue");
        add_draw_restricting_static(
            &mut state,
            StaticMode::CantDraw {
                who: ProhibitionScope::AllPlayers,
            },
        );
        let source = source_with(
            &mut state,
            "Token Cracker",
            &[CoreType::Enchantment],
            activated(draw(1), sac_artifact_cost()),
        );
        let verdict = verdict_for(&state, source, plain_features());
        assert_reject(&verdict, "self_cost_benefit_underwater");
        assert_facts(&verdict, 500, 0);
    }

    #[test]
    fn per_turn_draw_limit_suppresses_only_once_exhausted() {
        // THE LIMIT AND ITS HOSTILE SIBLING, one fixture two states: the same
        // `PerTurnDrawLimit { max: 1 }` reads suppressing or harmless purely
        // from `cards_drawn_this_turn`. A gate that treated the mere PRESENCE of
        // a draw-limiting static as suppression passes the (a) leg and fails the
        // (b) leg — which is why both are here.
        //
        // CR 121.2 boundary, disclosed rather than tested: the price is binary,
        // so with headroom 1 a `draw(3)` would still price 3.0. Over-pricing is
        // the conservative direction (it can let a marginal crack through, never
        // forbid a paying one).
        for (drawn_this_turn, expect_veto) in [(1_u32, true), (0_u32, false)] {
            let mut state = state_with_library();
            state.phase = Phase::PreCombatMain;
            artifact_token(&mut state, "Clue");
            add_draw_restricting_static(
                &mut state,
                StaticMode::PerTurnDrawLimit {
                    who: ProhibitionScope::AllPlayers,
                    max: 1,
                },
            );
            state.players[AI.0 as usize].cards_drawn_this_turn = drawn_this_turn;
            let source = source_with(
                &mut state,
                "Token Cracker",
                &[CoreType::Enchantment],
                activated(draw(1), sac_artifact_cost()),
            );
            let verdict = verdict_for(&state, source, plain_features());
            if expect_veto {
                assert_reject(&verdict, "self_cost_benefit_underwater");
                assert_facts(&verdict, 500, 0);
            } else {
                assert_neutral(&verdict, "self_cost_benefit_covers_cost");
                assert_facts(&verdict, 500, 1000);
            }
        }
    }

    #[test]
    fn optional_thief_mode_stands_down_as_unpriced() {
        // An OPTIONAL replacement requires an accept/decline decision. The
        // preview must not select either branch, so delivery is Unknown rather
        // than the mandatory thief's settled zero. That makes the benefit
        // unpriced and leaves the cost comparison neutral.
        //
        // Multi-authority row: identical source, identical player scope,
        // identical substitute — only the MODE differs from
        // `thief_suppressed_draw_is_vetoed_underwater`.
        let mut state = state_with_library();
        artifact_token(&mut state, "Clue");
        let thief = opposing_notion_thief(&mut state);
        state
            .objects
            .get_mut(&thief)
            .unwrap()
            .replacement_definitions[0]
            .mode = ReplacementMode::Optional { decline: None };
        let source = source_with(
            &mut state,
            "Token Cracker",
            &[CoreType::Enchantment],
            activated(draw(1), sac_artifact_cost()),
        );
        let verdict = verdict_for(&state, source, plain_features());
        assert_neutral(&verdict, "self_cost_benefit_present");
    }

    #[test]
    fn opponent_self_scoped_substitution_leaves_the_ai_draw_alone() {
        // The PLAYER-SCOPE authority. Same opponent, same mandatory non-Draw
        // substitution, but scoped to its own controller's draws (the Chains of
        // Mephistopheles shape, `valid_player: None` ⇒ source player only)
        // rather than to opponents. The AI's draw is untouched, so the crack
        // still pays.
        //
        // This is the row that proves the gate inherits the engine's LIVE
        // applicability decision instead of scanning definitions by event: an
        // implementation that asked "is there a mandatory non-Draw Draw
        // replacement anywhere on the board?" vetoes here and goes red.
        let mut state = state_with_library();
        artifact_token(&mut state, "Clue");
        let thief = opposing_notion_thief(&mut state);
        state
            .objects
            .get_mut(&thief)
            .unwrap()
            .replacement_definitions[0]
            .valid_player = None;
        let source = source_with(
            &mut state,
            "Token Cracker",
            &[CoreType::Enchantment],
            activated(draw(1), sac_artifact_cost()),
        );
        let verdict = verdict_for(&state, source, plain_features());
        assert_neutral(&verdict, "self_cost_benefit_covers_cost");
        assert_facts(&verdict, 500, 1000);
    }

    #[test]
    fn suppressed_draw_beside_an_unmodeled_rider_still_stands_down() {
        // COMPOSITION GUARD 1. The zero must not be allowed to manufacture a
        // conclusion the module's own conservatism forbids: an unmodeled rider
        // beside the dead draw still yields `Unpriced` → neutral stand-down, not
        // a veto. The hostile version of
        // `unmodeled_benefit_rider_stands_down_the_comparison` (same row with
        // the draw alive), because a zeroed payoff makes the underwater
        // conclusion look MORE attractive, not less.
        let mut state = state_with_library();
        artifact_token(&mut state, "Clue");
        opposing_notion_thief(&mut state);
        let source = source_with(
            &mut state,
            "Token Cracker",
            &[CoreType::Enchantment],
            with_rider(
                activated(draw(1), sac_artifact_cost()),
                create_token_rider(),
            ),
        );
        assert_neutral(
            &verdict_for(&state, source, plain_features()),
            "self_cost_benefit_present",
        );
    }

    #[test]
    fn a_dead_draw_does_not_zero_its_priced_chain_mates() {
        // COMPOSITION GUARD 2. Pricing is PER EFFECT: the suppressed draw goes
        // to 0.0, but the lifegain beside it keeps its own price (10 *
        // self_cost_pay_life_per_point 0.15 = 1.5), so 1.5 against the Clue's
        // 0.5 still covers.
        //
        // Revert image, and the reason this row exists: an implementation that
        // took the "the draw is dead" fact and zeroed the whole CHAIN reports
        // `underwater` here and goes red on shape, kind, and facts.
        let mut state = state_with_library();
        artifact_token(&mut state, "Clue");
        opposing_notion_thief(&mut state);
        let source = source_with(
            &mut state,
            "Token Cracker",
            &[CoreType::Enchantment],
            with_rider(activated(draw(1), sac_artifact_cost()), gain_life(10)),
        );
        let verdict = verdict_for(&state, source, plain_features());
        assert_neutral(&verdict, "self_cost_benefit_covers_cost");
        assert_facts(&verdict, 500, 1500);
    }
    // --- the payment-step surplus arm (phase-rs/phase#10922) ------------------

    const TREASONOUS_OGRE: &str = "Dethrone (Whenever this creature attacks the player with the most life or tied for most life, put a +1/+1 counter on it.)\nPay 3 life: Add {R}.";

    /// The production-built Unsubstantiate decision with passing already able
    /// to pay: the Island paid {U}, one Ogre activation paid {R}.
    fn saturated_payment_decision() -> (GameState, AiDecisionContext, CandidateAction) {
        use engine::game::mana_sources::activatable_mana_actions_for_player;
        use engine::game::scenario::{GameScenario, P1};
        use engine::types::mana::{ManaColor, ManaCost, ManaCostShard};

        let mut sc = GameScenario::new();
        sc.at_phase(Phase::PreCombatMain);
        let bears = sc.add_creature(P1, "Grizzly Bears", 2, 2).id();
        let island = sc.add_basic_land(AI, ManaColor::Blue);
        let ogre = sc
            .add_creature(AI, "Treasonous Ogre", 2, 3)
            .from_oracle_text_with_keywords(&["Dethrone"], TREASONOUS_OGRE)
            .id();
        let spell = sc
            .add_spell_to_hand_from_oracle(
                AI,
                "Unsubstantiate",
                true,
                "Return target spell or creature to its owner's hand.",
            )
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Blue],
                generic: 1,
            })
            .id();
        let mut state = sc.build().state().clone();
        let card_id = state.objects[&spell].card_id;
        let ogre_activation = GameAction::ActivateAbility {
            source_id: ogre,
            ability_index: 0,
            payment_mode: engine::types::game_state::CastPaymentMode::Auto,
        };
        for action in [
            GameAction::CastSpell {
                object_id: spell,
                card_id,
                targets: vec![],
                payment_mode: engine::types::game_state::CastPaymentMode::Auto,
            },
            GameAction::ChooseTarget {
                target: Some(engine::types::ability::TargetRef::Object(bears)),
            },
        ] {
            engine::game::engine::apply_as_current_for_simulation(&mut state, action)
                .expect("the cast reaches its payment step");
        }
        let tap_island = activatable_mana_actions_for_player(&state, AI)
            .into_iter()
            .find(|action| {
                matches!(action, GameAction::TapLandForMana { selection, .. } if selection.source.object_id == island)
            })
            .expect("the Island taps for {U}");
        for action in [tap_island, ogre_activation.clone()] {
            engine::game::engine::apply_as_current_for_simulation(&mut state, action)
                .expect("payment step action");
        }
        let decision = engine::ai_support::build_decision_context(&state);
        assert!(matches!(
            decision.waiting_for,
            WaitingFor::ManaPayment { .. }
        ));
        let candidate = decision
            .candidates
            .iter()
            .find(|candidate| candidate.action == ogre_activation)
            .cloned()
            .expect("reach: the Ogre activation is a payment-step candidate");
        (state, decision, candidate)
    }

    /// A test-only policy that rejects the pass at a payment step.
    struct RejectsPass;

    impl TacticalPolicy for RejectsPass {
        fn id(&self) -> PolicyId {
            PolicyId::SelfCostValue
        }

        fn decision_kinds(&self) -> &'static [DecisionKind] {
            &[DecisionKind::ManaPayment]
        }

        fn activation(&self, _: &DeckFeatures, _: &GameState, _: PlayerId) -> Option<f32> {
            // activation-constant: a test-only policy that always runs.
            Some(1.0)
        }

        fn verdict(&self, ctx: &PolicyContext<'_>) -> PolicyVerdict {
            match ctx.candidate.action {
                GameAction::PassPriority => {
                    PolicyVerdict::reject(PolicyReason::new("test_rejects_pass"))
                }
                _ => PolicyVerdict::neutral(PolicyReason::new("test_rejects_pass_na")),
            }
        }
    }

    /// SM4-2: the arm's finisher-admissibility gate, run inside the one
    /// production implementation. Case A (the production registry): the pass is
    /// admissible and the certified surplus activation is rejected. Case B (the
    /// production policies plus a pass-rejecting test policy): the pass is not
    /// admissible, so the arm stays neutral rather than leave no finite row.
    #[test]
    fn payment_surplus_arm_requires_an_admissible_pass() {
        let (state, decision, candidate) = saturated_payment_decision();
        assert_eq!(
            engine::ai_support::surplus_mana_activation(&state, &candidate.action),
            engine::ai_support::SurplusManaActivation::Surplus,
            "reach: the engine certifies the surplus"
        );
        let config = AiConfig::default();
        let context = context_for(&config, plain_features());
        let ctx = PolicyContext {
            state: &state,
            decision: &decision,
            candidate: &candidate,
            ai_player: AI,
            config: &config,
            context: &context,
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };

        let production = PolicyRegistry::shared();
        assert!(finisher_admissible(&ctx, production));
        assert_reject(
            &payment_surplus_verdict(&ctx, production),
            "self_cost_payment_surplus",
        );
        assert_reject(
            &SelfCostValuePolicy.verdict(&ctx),
            "self_cost_payment_surplus",
        );

        let rejects_pass = PolicyRegistry::default_with_for_tests(Box::new(RejectsPass));
        assert!(!finisher_admissible(&ctx, &rejects_pass));
        assert_neutral(
            &payment_surplus_verdict(&ctx, &rejects_pass),
            "self_cost_payment_surplus_na",
        );
    }

    /// Lookahead nodes leave the payment-step activation to the leaf eval.
    #[test]
    fn payment_surplus_arm_is_root_only() {
        let (state, decision, candidate) = saturated_payment_decision();
        let config = AiConfig::default();
        let context = context_for(&config, plain_features());
        let ctx = PolicyContext {
            state: &state,
            decision: &decision,
            candidate: &candidate,
            ai_player: AI,
            config: &config,
            context: &context,
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Lookahead,
        };
        assert_neutral(
            &payment_surplus_verdict(&ctx, PolicyRegistry::shared()),
            "self_cost_payment_surplus_na",
        );
    }

    /// The production root path seeds the certificate with the activations its
    /// payment witness already applied: one Easy `score_candidates` on the T1
    /// decision makes one preparation, it was offered seeds, and the surplus
    /// Ogre row is rejected.
    #[test]
    fn root_scoring_seeds_the_certificate_with_witnessed_activations() {
        use crate::config::{create_config, AiDifficulty, Platform};
        use crate::context::{PAYMENT_SURPLUS_PREPARATIONS, PAYMENT_SURPLUS_SEEDED_PREPARATIONS};

        let (state, _, candidate) = saturated_payment_decision();
        PAYMENT_SURPLUS_PREPARATIONS.with(|count| count.set(0));
        PAYMENT_SURPLUS_SEEDED_PREPARATIONS.with(|count| count.set(0));
        let scored = crate::search::score_candidates(
            &state,
            AI,
            &create_config(AiDifficulty::Easy, Platform::Native),
        );
        assert_eq!(PAYMENT_SURPLUS_PREPARATIONS.with(std::cell::Cell::get), 1);
        assert_eq!(
            PAYMENT_SURPLUS_SEEDED_PREPARATIONS.with(std::cell::Cell::get),
            1
        );
        let ogre = scored
            .iter()
            .find(|(action, _)| *action == candidate.action)
            .map(|(_, score)| *score)
            .expect("reach: the Ogre activation is scored");
        assert_eq!(ogre, f64::NEG_INFINITY);
    }

    /// The printed F1 board (#10928 review), through production actions: P0 at
    /// `life` controls Liberator, Urza's Battlethopter, Thraben Doomsayer, a
    /// Forest and two Fiery Islets, and announces Grizzly Bears ({1}{G}); the
    /// Forest's {G} and Islet A's {R} pay it. Returns the state and Islet B's
    /// {R} action.
    fn liberator_payment_decision(life: i32) -> (GameState, GameAction) {
        use engine::game::mana_sources::activatable_mana_actions_for_player;
        use engine::game::scenario::GameScenario;
        use engine::types::game_state::CastPaymentMode;
        use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType};

        const ISLET: &str =
            "{T}, Pay 1 life: Add {U} or {R}.\n{1}, {T}, Sacrifice this land: Draw a card.";
        let mut sc = GameScenario::new();
        sc.at_phase(Phase::PreCombatMain);
        sc.with_life(AI, life);
        sc.add_creature(AI, "Liberator, Urza's Battlethopter", 1, 2)
            .from_oracle_text_with_keywords(
                &["Flash", "Flying"],
                "Flash\nFlying\nYou may cast colorless spells and artifact spells as though they had flash.\nWhenever you cast a spell, if the amount of mana spent to cast that spell is greater than Liberator's power, put a +1/+1 counter on Liberator.",
            );
        sc.add_creature(AI, "Thraben Doomsayer", 2, 2).from_oracle_text(
            "{T}: Create a 1/1 white Human creature token.\nFateful hour — As long as you have 5 or less life, other creatures you control get +2/+2.",
        );
        let forest = sc.add_basic_land(AI, ManaColor::Green);
        let islets = [
            sc.add_land_from_oracle(AI, "Fiery Islet", ISLET).id(),
            sc.add_land_from_oracle(AI, "Fiery Islet", ISLET).id(),
        ];
        let bears = sc
            .add_creature_to_hand_from_oracle(AI, "Grizzly Bears", 2, 2, "")
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Green],
                generic: 1,
            })
            .id();
        let mut state = sc.build().state().clone();
        let card_id = state.objects[&bears].card_id;
        engine::game::engine::apply_as_current_for_simulation(
            &mut state,
            GameAction::CastSpell {
                object_id: bears,
                card_id,
                targets: vec![],
                payment_mode: CastPaymentMode::Manual,
            },
        )
        .expect("the cast reaches its payment step");
        let mana_action = |state: &GameState, source, color: Option<ManaType>| {
            activatable_mana_actions_for_player(state, AI)
                .into_iter()
                .find(|action| {
                    matches!(action,
                    GameAction::TapLandForMana { selection, .. }
                        if selection.source.object_id == source
                            && color.is_none_or(|color| selection.mana_type == color))
                })
                .expect("the land offers its mana action")
        };
        for (source, color) in [(forest, None), (islets[0], Some(ManaType::Red))] {
            let action = mana_action(&state, source, color);
            engine::game::engine::apply_as_current_for_simulation(&mut state, action)
                .expect("payment step action");
        }
        assert!(matches!(state.waiting_for, WaitingFor::ManaPayment { .. }));
        let islet_b = mana_action(&state, islets[1], Some(ManaType::Red));
        (state, islet_b)
    }

    /// `activation`'s root score on `state` at Easy.
    fn root_score(state: &GameState, activation: &GameAction) -> f64 {
        use crate::config::{create_config, AiDifficulty, Platform};
        crate::search::score_candidates(
            state,
            AI,
            &create_config(AiDifficulty::Easy, Platform::Native),
        )
        .into_iter()
        .find(|(action, _)| action == activation)
        .map(|(_, score)| score)
        .expect("reach: the activation is scored")
    }

    /// F1 (#10928 review): Islet B's 1 life drops P0 to 5, Thraben Doomsayer's
    /// fateful hour makes Liberator 3/4, and its cast trigger no longer fires
    /// (CR 601.2i). The engine refuses the certificate and root scoring keeps
    /// the activation finite. Control: from 8 life the trigger fires either
    /// way and the activation is rejected.
    #[test]
    fn root_scoring_keeps_an_activation_that_changes_a_cast_trigger() {
        let (state, islet_b) = liberator_payment_decision(7);
        assert_eq!(
            engine::ai_support::surplus_mana_activation(&state, &islet_b),
            engine::ai_support::SurplusManaActivation::NotCertified(
                engine::ai_support::SurplusNotCertified::CastTriggersDiverge
            ),
            "reach: the engine refuses on the cast-trigger comparison"
        );
        assert!(root_score(&state, &islet_b).is_finite());

        let (state, islet_b) = liberator_payment_decision(8);
        assert_eq!(root_score(&state, &islet_b), f64::NEG_INFINITY);
    }

    /// The arm prepares the certificate's decision-level work once per
    /// decision: scoring every candidate of the decision, repeatedly, through
    /// the production registry reuses one preparation, and the next decision
    /// (after another Ogre activation) gets its own.
    #[test]
    fn payment_surplus_arm_prepares_once_per_decision() {
        use crate::context::PAYMENT_SURPLUS_PREPARATIONS;

        let (state, decision, candidate) = saturated_payment_decision();
        let config = AiConfig::default();
        let context = context_for(&config, plain_features());
        let ogre_score = |state: &GameState, decision: &AiDecisionContext| {
            let mut ogre = f64::NAN;
            for scored in &decision.candidates {
                let score = PolicyRegistry::shared().score(&PolicyContext {
                    state,
                    decision,
                    candidate: scored,
                    ai_player: AI,
                    config: &config,
                    context: &context,
                    cast_facts: None,
                    search_depth: crate::policies::context::SearchDepth::Root,
                });
                if scored.action == candidate.action {
                    ogre = score;
                }
            }
            ogre
        };

        PAYMENT_SURPLUS_PREPARATIONS.with(|count| count.set(0));
        for _ in 0..3 {
            assert_eq!(ogre_score(&state, &decision), f64::NEG_INFINITY);
        }
        assert_eq!(PAYMENT_SURPLUS_PREPARATIONS.with(std::cell::Cell::get), 1);

        let mut later = state.clone();
        engine::game::engine::apply_as_current_for_simulation(&mut later, candidate.action.clone())
            .expect("the Ogre activates again");
        let later_decision = engine::ai_support::build_decision_context(&later);
        assert_eq!(ogre_score(&later, &later_decision), f64::NEG_INFINITY);
        assert_eq!(PAYMENT_SURPLUS_PREPARATIONS.with(std::cell::Cell::get), 2);
    }
    /// T7: a costed land's indexed mana ability (`TapLandForMana`, Fiery
    /// Islet) reaches the arm: the second Islet's pinned {R} is a surplus once
    /// the Island and the first Islet's {R} pay Words of Wisdom.
    #[test]
    fn payment_surplus_arm_reaches_a_costed_land() {
        use engine::game::mana_sources::activatable_mana_actions_for_player;
        use engine::game::scenario::GameScenario;
        use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType};

        let mut sc = GameScenario::new();
        sc.at_phase(Phase::PreCombatMain);
        let island = sc.add_basic_land(AI, ManaColor::Blue);
        let islets: Vec<_> = (0..2)
            .map(|_| {
                sc.add_land_from_oracle(
                    AI,
                    "Fiery Islet",
                    "{T}, Pay 1 life: Add {U} or {R}.\n{1}, {T}, Sacrifice this land: Draw a card.",
                )
                .id()
            })
            .collect();
        let spell = sc
            .add_spell_to_hand_from_oracle(
                AI,
                "Words of Wisdom",
                true,
                "You draw two cards, then each other player draws a card.",
            )
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Blue],
                generic: 1,
            })
            .id();
        let mut state = sc.build().state().clone();
        let card_id = state.objects[&spell].card_id;
        engine::game::engine::apply_as_current_for_simulation(
            &mut state,
            GameAction::CastSpell {
                object_id: spell,
                card_id,
                targets: vec![],
                payment_mode: engine::types::game_state::CastPaymentMode::Manual,
            },
        )
        .expect("the cast reaches its payment step");
        let tap = |state: &GameState, source: ObjectId, color: ManaType| {
            activatable_mana_actions_for_player(state, AI)
                .into_iter()
                .find(|action| {
                    matches!(action, GameAction::TapLandForMana { selection, .. }
                        if selection.source.object_id == source && selection.mana_type == color)
                })
                .expect("the land taps for that colour")
        };
        for action in [
            tap(&state, island, ManaType::Blue),
            tap(&state, islets[0], ManaType::Red),
        ] {
            engine::game::engine::apply_as_current_for_simulation(&mut state, action)
                .expect("payment step action");
        }
        let second = tap(&state, islets[1], ManaType::Red);
        let decision = engine::ai_support::build_decision_context(&state);
        let candidate = decision
            .candidates
            .iter()
            .find(|candidate| candidate.action == second)
            .cloned()
            .expect("reach: the second Islet's {R} is a payment-step candidate");
        let config = AiConfig::default();
        let context = context_for(&config, plain_features());
        let ctx = PolicyContext {
            state: &state,
            decision: &decision,
            candidate: &candidate,
            ai_player: AI,
            config: &config,
            context: &context,
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };
        assert_reject(
            &SelfCostValuePolicy.verdict(&ctx),
            "self_cost_payment_surplus",
        );
    }
}

/// Removal that can hit a noncreature permanent, paid for with a permanent.
/// Every card is printed, with its verbatim Oracle text, and every judged
/// action is one the engine offered.
#[cfg(test)]
mod noncreature_removal_tests {
    use rand::rngs::SmallRng;
    use rand::SeedableRng;

    use engine::ai_support::build_decision_context;
    use engine::game::effects::attach::attach_to;
    use engine::game::engine::apply_as_current;
    use engine::game::scenario::GameScenario;
    use engine::types::ability::{CostCategory, ReplacementDefinition, TargetFilter, TargetRef};
    use engine::types::actions::GameAction;
    use engine::types::counter::CounterType;
    use engine::types::game_state::{CastPaymentMode, GameState, WaitingFor};
    use engine::types::identifiers::ObjectId;
    use engine::types::keywords::{Keyword, KeywordKind};
    use engine::types::mana::{ManaColor, ManaCost, ManaCostShard};
    use engine::types::phase::Phase;
    use engine::types::player::PlayerId;
    use engine::types::replacements::ReplacementEvent;
    use engine::types::zones::Zone;

    use crate::config::{create_config, AiDifficulty, Platform};
    use crate::context::AiContext;
    use crate::policies::context::{PolicyContext, SearchDepth};
    use crate::policies::registry::{PolicyId, PolicyRegistry, PolicyVerdict};
    use crate::policies::strategy_helpers::removal_target_is_worthwhile;
    use crate::search::choose_action;

    const AI: PlayerId = PlayerId(0);
    const OPP: PlayerId = PlayerId(1);
    const OTHER_OPP: PlayerId = PlayerId(2);
    const SEEDS: std::ops::RangeInclusive<u64> = 1..=8;

    const WASTELAND: &str =
        "{T}: Add {C}.\n{T}, Sacrifice this land: Destroy target nonbasic land.";
    const PRIDEMAGE: &str = "Exalted (Whenever a creature you control attacks alone, that creature gets +1/+1 until end of turn.)\n{1}, Sacrifice this creature: Destroy target artifact or enchantment.";
    const FUME_SPITTER: &str = "Sacrifice this creature: Put a -1/-1 counter on target creature.";
    const SEAL_OF_REMOVAL: &str =
        "Sacrifice this enchantment: Return target creature to its owner's hand.";
    const SOL_RING: &str = "{T}: Add {C}{C}.";
    const THE_ONE_RING: &str = "Indestructible\nWhen The One Ring enters, if you cast it, you gain protection from everything until your next turn.\nAt the beginning of your upkeep, you lose 1 life for each burden counter on The One Ring.\n{T}: Put a burden counter on The One Ring, then draw a card for each burden counter on The One Ring.";
    const COSMIC_CUBE: &str = "Ward {2}\nWhenever you attack, look at the top six cards of your library. You may cast a spell from among them with mana value less than or equal to the greatest power among attacking creatures you control without paying its mana cost. Put the rest on the bottom of your library in a random order.";
    const ORCISH_SETTLERS: &str =
        "{X}{X}{R}, {T}, Sacrifice this creature: Destroy X target lands.";
    const RUMBLING_CRESCENDO: &str = "At the beginning of your upkeep, you may put a verse counter on this enchantment.\n{R}, Sacrifice this enchantment: Destroy up to X target lands, where X is the number of verse counters on this enchantment.";
    const KELDON_ARSONIST: &str = "{1}, Sacrifice two lands: Destroy target land.";
    const KRARK_CLAN_ENGINEERS: &str = "{R}, Sacrifice two artifacts: Destroy target artifact.";
    const LODESTONE_MYR: &str =
        "Trample\nTap an untapped artifact you control: This creature gets +1/+1 until end of turn.";
    const VONA: &str = "Vigilance, lifelink\n{T}, Pay 7 life: Destroy target nonland permanent. Activate only during your turn.";
    const JESTERS_CAP: &str = "{2}, {T}, Sacrifice this artifact: Search target player's library for three cards and exile them. Then that player shuffles.";
    const DISPERSING_ORB: &str =
        "{3}{U}, Sacrifice a permanent: Return target permanent to its owner's hand.";
    const TOUCH: &str = "When this enchantment enters, exile up to one target artifact or creature until this enchantment leaves the battlefield.\nChannel \u{2014} {1}{W}, Discard this card: Exile target artifact or creature. Return it to the battlefield under its owner's control at the beginning of the next end step.";
    const SHIVAN_HARVEST: &str = "{1}{R}, Sacrifice a creature: Destroy target nonbasic land.";
    const GOBLIN_TRASHMASTER: &str =
        "Other Goblins you control get +1/+1.\nSacrifice a Goblin: Destroy target artifact.";
    const TREASURE: &str = "{T}, Sacrifice this token: Add one mana of any color.";
    const WILD_GROWTH: &str = "Enchant land\nWhenever enchanted land is tapped for mana, its controller adds an additional {G}.";

    const BAZAAR: Land = Land::new(
        "Bazaar of Baghdad",
        &[],
        "{T}: Draw two cards, then discard three cards.",
    );
    const MUTAVAULT: Land = Land::new("Mutavault", &[], "{T}: Add {C}.\n{1}: This land becomes a 2/2 creature with all creature types until end of turn. It's still a land.");
    const COFFERS: Land = Land::new(
        "Cabal Coffers",
        &[],
        "{2}, {T}: Add {B} for each Swamp you control.",
    );
    const ANCIENT_TOMB: Land = Land::new(
        "Ancient Tomb",
        &[],
        "{T}: Add {C}{C}. This land deals 2 damage to you.",
    );
    const TEMPLE_GARDEN: Land = Land::new("Temple Garden", &["Forest", "Plains"], "({T}: Add {G} or {W}.)\nAs this land enters, you may pay 2 life. If you don't, it enters tapped.");
    const FLOODED_STRAND: Land = Land::new("Flooded Strand", &[], "{T}, Pay 1 life, Sacrifice this land: Search your library for a Plains or Island card, put it onto the battlefield, then shuffle.");
    const ZAGOTH_TRIOME: Land = Land::new("Zagoth Triome", &["Swamp", "Forest", "Island"], "({T}: Add {B}, {G}, or {U}.)\nThis land enters tapped.\nCycling {3} ({3}, Discard this card: Draw a card.)");
    const MYSTIC_GATE: Land = Land::new(
        "Mystic Gate",
        &[],
        "{T}: Add {C}.\n{W/U}, {T}: Add {W}{W}, {W}{U}, or {U}{U}.",
    );
    const TABERNACLE: Land = Land::new("The Tabernacle at Pendrell Vale", &[], "All creatures have \"At the beginning of your upkeep, destroy this creature unless you pay {1}.\"");
    const LOTUS_FIELD: Land = Land::new("Lotus Field", &[], "Hexproof\nThis land enters tapped.\nWhen this land enters, sacrifice two lands.\n{T}: Add three mana of any one color.");
    const DIAMOND_CITY: Land = Land::new("Diamond City", &[], "This land enters with a shield counter on it. (If it would be dealt damage or destroyed, remove a shield counter from it instead.)\n{T}: Add {C}.\n{T}: Move a shield counter from this land onto target creature. Activate only if two or more creatures entered the battlefield under your control this turn.");
    const CRYSTAL_VEIN: Land = Land::new(
        "Crystal Vein",
        &[],
        "{T}: Add {C}.\n{T}, Sacrifice this land: Add {C}{C}.",
    );
    const PEAT_BOG: Land = Land::new("Peat Bog", &[], "This land enters tapped with two depletion counters on it.\n{T}, Remove a depletion counter from this land: Add {B}{B}. If there are no depletion counters on this land, sacrifice it.");
    const URZAS_TOWER: Land = Land::new("Urza's Tower", &["Urza's", "Tower"], "{T}: Add {C}. If you control an Urza's Mine and an Urza's Power-Plant, add {C}{C}{C} instead.");
    const URZAS_MINE: Land = Land::new("Urza's Mine", &["Urza's", "Mine"], "{T}: Add {C}. If you control an Urza's Power-Plant and an Urza's Tower, add {C}{C} instead.");
    const URZAS_POWER_PLANT: Land = Land::new(
        "Urza's Power Plant",
        &["Urza's", "Power-Plant"],
        "{T}: Add {C}. If you control an Urza's Mine and an Urza's Tower, add {C}{C} instead.",
    );
    const CAVERN_OF_SOULS: Land = Land::new("Cavern of Souls", &[], "As this land enters, choose a creature type.\n{T}: Add {C}.\n{T}: Add one mana of any color. Spend this mana only to cast a creature spell of the chosen type, and that spell can't be countered.");

    #[derive(Clone, Copy)]
    struct Land {
        name: &'static str,
        subtypes: &'static [&'static str],
        oracle: &'static str,
    }

    impl Land {
        const fn new(
            name: &'static str,
            subtypes: &'static [&'static str],
            oracle: &'static str,
        ) -> Self {
            Self {
                name,
                subtypes,
                oracle,
            }
        }

        fn add(self, scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
            scenario
                .add_land(player, self.name)
                .with_subtypes(self.subtypes.to_vec())
                .from_oracle_text(self.oracle)
                .id()
        }
    }

    fn scenario(players: u8) -> GameScenario {
        let mut scenario = GameScenario::new_n_player(players, 42);
        scenario.at_phase(Phase::PreCombatMain);
        for player in 0..players {
            scenario.with_library_top(PlayerId(player), &["Forest"; 25]);
        }
        scenario
    }

    fn basics(scenario: &mut GameScenario, player: PlayerId, color: ManaColor, count: usize) {
        for _ in 0..count {
            scenario.add_basic_land(player, color);
        }
    }

    /// The AI's Wasteland and `plains` Plains against the opponent's `lands`
    /// and three Forests, on the AI's main phase.
    fn wasteland_board(plains: usize, lands: &[Land]) -> (GameScenario, ObjectId) {
        let mut scenario = scenario(2);
        let wasteland = Land::new("Wasteland", &[], WASTELAND).add(&mut scenario, AI);
        basics(&mut scenario, AI, ManaColor::White, plains);
        basics(&mut scenario, OPP, ManaColor::Green, 3);
        for land in lands {
            land.add(&mut scenario, OPP);
        }
        (scenario, wasteland)
    }

    fn built(scenario: GameScenario) -> GameState {
        scenario.build().state().clone()
    }

    fn cost(shards: &[ManaCostShard], generic: u32) -> ManaCost {
        ManaCost::Cost {
            shards: shards.to_vec(),
            generic,
        }
    }

    fn serra_angel(scenario: &mut GameScenario) {
        scenario
            .add_creature_to_hand_from_oracle(
                AI,
                "Serra Angel",
                4,
                4,
                "Flying\nVigilance (Attacking doesn't cause this creature to tap.)",
            )
            .with_mana_cost(cost(&[ManaCostShard::White, ManaCostShard::White], 3));
    }

    fn grizzly_bears_in_hand(scenario: &mut GameScenario) {
        scenario
            .add_creature_to_hand_from_oracle(AI, "Grizzly Bears", 2, 2, "")
            .with_mana_cost(cost(&[ManaCostShard::Green], 1));
    }

    /// The activation of `source`'s ability that sacrifices a permanent.
    fn sacrifice_activation(state: &GameState, source: ObjectId) -> GameAction {
        activation_paying(state, source, CostCategory::SacrificesPermanent)
    }

    fn activation_paying(state: &GameState, source: ObjectId, cost: CostCategory) -> GameAction {
        let ability_index = state.objects[&source]
            .abilities
            .iter()
            .position(|ability| ability.cost_categories().contains(&cost))
            .expect("the source has an ability with that cost");
        GameAction::ActivateAbility {
            source_id: source,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        }
    }

    /// The production registry's verdicts on `action`, which the engine must
    /// have offered.
    fn verdicts(state: &GameState, action: &GameAction) -> Vec<(PolicyId, PolicyVerdict)> {
        let config = create_config(AiDifficulty::Medium, Platform::Native);
        let context = AiContext::empty(&config.weights);
        let decision = build_decision_context(state);
        let candidate = decision
            .candidates
            .iter()
            .find(|candidate| candidate.action == *action)
            .unwrap_or_else(|| panic!("{action:?} is not offered at {:?}", state.waiting_for));
        PolicyRegistry::shared().verdicts(&PolicyContext {
            state,
            decision: &decision,
            candidate,
            ai_player: AI,
            config: &config,
            context: &context,
            cast_facts: None,
            search_depth: SearchDepth::Root,
        })
    }

    #[derive(Debug, PartialEq, Eq)]
    enum Gate {
        Finite,
        Refused(&'static str),
    }

    const TRIVIAL: Gate = Gate::Refused("self_cost_trivial_benefit");

    /// What the registry says about activating `source`: finite, or the reason
    /// `SelfCostValuePolicy` refuses it. Another policy may refuse it as well.
    fn gate(state: &GameState, source: ObjectId) -> Gate {
        gate_on(state, &sacrifice_activation(state, source))
    }

    fn gate_on(state: &GameState, action: &GameAction) -> Gate {
        let rejects: Vec<_> = verdicts(state, action)
            .into_iter()
            .filter_map(|(id, verdict)| match verdict {
                PolicyVerdict::Reject { reason } => Some((id, reason.kind)),
                PolicyVerdict::Score { .. } => None,
            })
            .collect();
        if rejects.is_empty() {
            return Gate::Finite;
        }
        rejects
            .iter()
            .find(|(id, _)| *id == PolicyId::SelfCostValue)
            .map(|(_, kind)| Gate::Refused(kind))
            .unwrap_or_else(|| panic!("refused only by {rejects:?}"))
    }

    /// Activates `source` and stops at the prompt that picks its target.
    fn at_target(mut state: GameState, source: ObjectId) -> GameState {
        let activation = sacrifice_activation(&state, source);
        apply_as_current(&mut state, activation).expect("the source can be activated");
        assert!(
            matches!(state.waiting_for, WaitingFor::TargetSelection { .. }),
            "expected a target prompt, got {:?}",
            state.waiting_for
        );
        state
    }

    fn choose(target: ObjectId) -> GameAction {
        GameAction::ChooseTarget {
            target: Some(TargetRef::Object(target)),
        }
    }

    /// The delta the target step gives `target`, `None` when it is neutral.
    fn target_penalty(state: &GameState, target: ObjectId) -> Option<f64> {
        verdicts(state, &choose(target))
            .into_iter()
            .find_map(|(id, verdict)| match verdict {
                PolicyVerdict::Score { delta, reason } if id == PolicyId::SelfCostValue => {
                    (delta != 0.0).then(|| {
                        assert_eq!(reason.kind, "self_cost_lesser_removal_target");
                        delta
                    })
                }
                PolicyVerdict::Score { .. } => None,
                PolicyVerdict::Reject { reason } => panic!("{} rejects a target", reason.kind),
            })
    }

    fn named(state: &GameState, name: &str) -> ObjectId {
        state
            .battlefield
            .iter()
            .copied()
            .find(|id| state.objects[id].name == name)
            .unwrap_or_else(|| panic!("{name} is not on the battlefield"))
    }

    // --- The activation ---------------------------------------------------

    #[test]
    fn a_land_worth_a_wasteland_lifts_the_veto() {
        for land in [BAZAAR, MUTAVAULT, COFFERS, ANCIENT_TOMB] {
            let (scenario, wasteland) = wasteland_board(3, &[land]);
            assert_eq!(
                gate(&built(scenario), wasteland),
                Gate::Finite,
                "{}",
                land.name
            );
        }
    }

    #[test]
    fn a_land_that_makes_no_more_lasting_mana_than_a_basic_keeps_the_veto() {
        for land in [
            TEMPLE_GARDEN,
            FLOODED_STRAND,
            ZAGOTH_TRIOME,
            MYSTIC_GATE,
            CRYSTAL_VEIN,
            PEAT_BOG,
        ] {
            let (scenario, wasteland) = wasteland_board(3, &[land]);
            assert_eq!(gate(&built(scenario), wasteland), TRIVIAL, "{}", land.name);
        }
        let state = {
            let (scenario, _) = wasteland_board(3, &[ZAGOTH_TRIOME]);
            built(scenario)
        };
        assert!(
            state.objects[&named(&state, ZAGOTH_TRIOME.name)]
                .abilities
                .iter()
                .any(|ability| ability.activation_zone == Some(Zone::Hand)),
            "reach: Zagoth Triome's cycling is one of its abilities"
        );
    }

    #[test]
    fn each_assembled_urza_land_is_worth_a_wasteland() {
        let lands = [URZAS_TOWER, URZAS_MINE, URZAS_POWER_PLANT];
        let (scenario, wasteland) = wasteland_board(3, &lands);
        let state = built(scenario);
        assert_eq!(gate(&state, wasteland), Gate::Finite);
        for land in lands {
            assert!(
                removal_target_is_worthwhile(&state, AI, named(&state, land.name)),
                "{}",
                land.name
            );
        }
    }

    #[test]
    fn urza_lands_missing_a_piece_keep_the_veto() {
        for (present, missing) in [
            ([URZAS_TOWER, URZAS_MINE], URZAS_POWER_PLANT),
            ([URZAS_TOWER, URZAS_POWER_PLANT], URZAS_MINE),
            ([URZAS_MINE, URZAS_POWER_PLANT], URZAS_TOWER),
        ] {
            let (scenario, wasteland) = wasteland_board(3, &present);
            assert_eq!(
                gate(&built(scenario), wasteland),
                TRIVIAL,
                "no {}",
                missing.name
            );

            let (mut scenario, wasteland) = wasteland_board(3, &present);
            missing.add(&mut scenario, OPP);
            assert_eq!(gate(&built(scenario), wasteland), Gate::Finite);
        }
    }

    /// CR 109.5: "you" is the land's controller.
    #[test]
    fn the_ais_own_urza_lands_do_not_assemble_the_opponents_tower() {
        for (owner, expected) in [(AI, TRIVIAL), (OPP, Gate::Finite)] {
            let (mut scenario, wasteland) = wasteland_board(3, &[URZAS_TOWER]);
            URZAS_MINE.add(&mut scenario, owner);
            URZAS_POWER_PLANT.add(&mut scenario, owner);
            assert_eq!(gate(&built(scenario), wasteland), expected, "{owner:?}");
        }
    }

    #[test]
    fn the_ais_own_land_is_not_a_target_worth_a_wasteland() {
        let (mut scenario, wasteland) = wasteland_board(3, &[]);
        BAZAAR.add(&mut scenario, AI);
        assert_eq!(gate(&built(scenario), wasteland), TRIVIAL);
    }

    fn pridemage_board(target: &str, oracle: &str) -> (GameState, ObjectId, ObjectId) {
        let mut scenario = scenario(2);
        let pridemage = scenario
            .add_creature_from_oracle(AI, "Qasali Pridemage", 2, 2, PRIDEMAGE)
            .with_mana_cost(cost(&[ManaCostShard::Green, ManaCostShard::White], 0))
            .id();
        basics(&mut scenario, AI, ManaColor::White, 2);
        let target = scenario.add_artifact_from_oracle(OPP, target, oracle).id();
        (built(scenario), pridemage, target)
    }

    #[test]
    fn an_artifact_is_worth_a_pridemage_and_a_token_is_not() {
        let (state, pridemage, _) = pridemage_board("Sol Ring", SOL_RING);
        assert_eq!(gate(&state, pridemage), Gate::Finite);

        let (mut state, pridemage, treasure) = pridemage_board("Treasure", TREASURE);
        state.objects.get_mut(&treasure).unwrap().is_token = true;
        assert_eq!(gate(&state, pridemage), TRIVIAL);
    }

    #[test]
    fn a_harmful_counter_still_needs_a_creature() {
        let mut scenario = scenario(2);
        let spitter = scenario
            .add_creature_from_oracle(AI, "Fume Spitter", 1, 1, FUME_SPITTER)
            .with_mana_cost(cost(&[ManaCostShard::Black], 0))
            .id();
        BAZAAR.add(&mut scenario, OPP);
        scenario.add_artifact_from_oracle(OPP, "Sol Ring", SOL_RING);
        assert_eq!(gate(&built(scenario), spitter), TRIVIAL);
    }

    #[test]
    fn a_land_the_hand_needs_is_not_traded() {
        type Hand = fn(&mut GameScenario);
        for (plains, hand, expected) in [
            (1, grizzly_bears_in_hand as Hand, TRIVIAL),
            (1, serra_angel, TRIVIAL),
            (3, serra_angel, TRIVIAL),
            (6, serra_angel, Gate::Finite),
        ] {
            let (mut scenario, wasteland) = wasteland_board(plains, &[BAZAAR]);
            hand(&mut scenario);
            let state = built(scenario);
            assert_eq!(state.players[0].hand.len(), 1);
            assert_eq!(gate(&state, wasteland), expected, "{plains} Plains");
        }
    }

    #[test]
    fn a_land_the_removal_cannot_hit_or_destroy_keeps_the_veto() {
        let (scenario, wasteland) = wasteland_board(3, &[LOTUS_FIELD, TEMPLE_GARDEN]);
        let state = built(scenario);
        let field = named(&state, LOTUS_FIELD.name);
        assert!(state.objects[&field].has_keyword(&Keyword::Hexproof));
        assert_eq!(gate(&state, wasteland), TRIVIAL, "Lotus Field");

        for (shields, expected) in [(1, TRIVIAL), (0, Gate::Finite)] {
            let (mut scenario, wasteland) = wasteland_board(3, &[]);
            let city = DIAMOND_CITY.add(&mut scenario, OPP);
            scenario.with_counter(city, CounterType::Shield, shields);
            let state = built(scenario);
            assert_eq!(gate(&state, wasteland), expected, "{shields} shields");
        }
    }

    #[test]
    fn an_artifact_the_removal_cannot_destroy_keeps_the_veto() {
        let (state, pridemage, ring) = pridemage_board("The One Ring", THE_ONE_RING);
        assert!(state.objects[&ring].has_keyword(&Keyword::Indestructible));
        assert_eq!(gate(&state, pridemage), TRIVIAL, "The One Ring");

        let (state, pridemage, cube) = pridemage_board("Cosmic Cube", COSMIC_CUBE);
        assert!(state.objects[&cube].has_keyword_kind(KeywordKind::Ward));
        assert_eq!(gate(&state, pridemage), TRIVIAL, "Cosmic Cube");
    }

    /// The opponent regenerated the artifact earlier in the turn.
    #[test]
    fn a_regenerating_artifact_keeps_the_veto() {
        let (mut state, pridemage, ring) = pridemage_board("Sol Ring", SOL_RING);
        assert_eq!(gate(&state, pridemage), Gate::Finite);
        state
            .objects
            .get_mut(&ring)
            .unwrap()
            .replacement_definitions
            .push(
                ReplacementDefinition::new(ReplacementEvent::Destroy)
                    .valid_card(TargetFilter::SelfRef)
                    .regeneration_shield(),
            );
        assert_eq!(gate(&state, pridemage), TRIVIAL);
    }

    #[test]
    fn a_land_already_being_destroyed_is_not_worth_a_second_wasteland() {
        let (mut scenario, wasteland) = wasteland_board(3, &[BAZAAR]);
        let second = Land::new("Wasteland", &[], WASTELAND).add(&mut scenario, AI);
        let mut state = at_target(built(scenario), wasteland);
        let bazaar = choose(named(&state, BAZAAR.name));
        apply_as_current(&mut state, bazaar).expect("Bazaar is a legal target");
        assert_eq!(state.stack.len(), 1);
        assert_eq!(gate(&state, second), TRIVIAL);
    }

    /// A noncreature source of the AI's with `mana` lands of each colour.
    fn source_board(
        add: impl FnOnce(&mut GameScenario) -> ObjectId,
        mana: &[(ManaColor, usize)],
    ) -> (GameScenario, ObjectId) {
        let mut scenario = scenario(2);
        let source = add(&mut scenario);
        for &(color, count) in mana {
            basics(&mut scenario, AI, color, count);
        }
        (scenario, source)
    }

    #[test]
    fn removal_that_may_hit_nothing_keeps_the_veto() {
        for red in [1, 3] {
            let (mut scenario, settlers) = source_board(
                |scenario| {
                    scenario
                        .add_creature_from_oracle(AI, "Orcish Settlers", 1, 1, ORCISH_SETTLERS)
                        .with_mana_cost(cost(&[ManaCostShard::Red], 1))
                        .id()
                },
                &[(ManaColor::Red, red)],
            );
            MUTAVAULT.add(&mut scenario, OPP);
            assert_eq!(gate(&built(scenario), settlers), TRIVIAL, "{red} Mountains");
        }

        for verses in [0, 2] {
            let (mut scenario, crescendo) = source_board(
                |scenario| {
                    scenario
                        .add_enchantment_from_oracle(AI, "Rumbling Crescendo", RUMBLING_CRESCENDO)
                        .with_mana_cost(cost(&[ManaCostShard::Red, ManaCostShard::Red], 3))
                        .id()
                },
                &[(ManaColor::Red, 1)],
            );
            MUTAVAULT.add(&mut scenario, OPP);
            scenario.with_counter(crescendo, CounterType::Generic("verse".into()), verses);
            assert_eq!(
                gate(&built(scenario), crescendo),
                TRIVIAL,
                "{verses} verses"
            );
        }
    }

    #[test]
    fn a_removal_spell_with_no_mana_for_x_is_not_cast() {
        for (name, color, shard, oracle) in [
            (
                "Release the Gremlins",
                ManaColor::Red,
                ManaCostShard::Red,
                "Destroy X target artifacts. Create X 2/2 red Gremlin creature tokens.",
            ),
            (
                "Pest Infestation",
                ManaColor::Green,
                ManaCostShard::Green,
                "Destroy up to X target artifacts and/or enchantments. Create twice X 1/1 black and green Pest creature tokens with \"When this token dies, you gain 1 life.\"",
            ),
        ] {
            let x_reject = |lands| {
                let mut scenario = scenario(2);
                let spell = scenario
                    .add_spell_to_hand_from_oracle(AI, name, false, oracle)
                    .with_mana_cost(cost(&[ManaCostShard::X, ManaCostShard::X, shard], 0))
                    .id();
                basics(&mut scenario, AI, color, lands);
                scenario.add_artifact_from_oracle(OPP, "Sol Ring", SOL_RING);
                let state = built(scenario);
                let cast = GameAction::CastSpell {
                    object_id: spell,
                    card_id: state.objects[&spell].card_id,
                    targets: vec![],
                    payment_mode: CastPaymentMode::Auto,
                };
                verdicts(&state, &cast)
                    .into_iter()
                    .find_map(|(id, verdict)| match verdict {
                        PolicyVerdict::Reject { reason } if id == PolicyId::XCastGate => {
                            Some(reason.kind)
                        }
                        PolicyVerdict::Reject { .. } | PolicyVerdict::Score { .. } => None,
                    })
            };
            assert_eq!(x_reject(1), Some("x_cast_zero_no_op"), "{name}");
            assert_eq!(x_reject(3), None, "{name}");
        }
    }

    #[test]
    fn a_cost_of_more_than_one_permanent_keeps_the_veto() {
        let (mut scenario, arsonist) = source_board(
            |scenario| {
                scenario
                    .add_creature_from_oracle(AI, "Keldon Arsonist", 1, 1, KELDON_ARSONIST)
                    .with_mana_cost(cost(&[ManaCostShard::Red], 2))
                    .id()
            },
            &[(ManaColor::Red, 5)],
        );
        MUTAVAULT.add(&mut scenario, OPP);
        assert_eq!(gate(&built(scenario), arsonist), TRIVIAL, "Keldon Arsonist");

        let engineers_against = |add_target: fn(&mut GameScenario)| {
            let (mut scenario, engineers) = source_board(
                |scenario| {
                    scenario
                        .add_creature_from_oracle(
                            AI,
                            "Krark-Clan Engineers",
                            2,
                            2,
                            KRARK_CLAN_ENGINEERS,
                        )
                        .with_mana_cost(cost(&[ManaCostShard::Red], 3))
                        .id()
                },
                &[(ManaColor::Red, 1)],
            );
            for _ in 0..2 {
                scenario
                    .add_artifact_from_oracle(AI, "Sol Ring", SOL_RING)
                    .with_mana_cost(cost(&[], 1));
            }
            add_target(&mut scenario);
            gate(&built(scenario), engineers)
        };
        assert_eq!(
            engineers_against(|scenario| {
                scenario.add_artifact_from_oracle(OPP, "Sol Ring", SOL_RING);
            }),
            TRIVIAL,
            "Krark-Clan Engineers"
        );
        // An artifact creature is judged as a creature, whatever the cost.
        assert_eq!(
            engineers_against(|scenario| {
                scenario
                    .add_creature_from_oracle(OPP, "Lodestone Myr", 2, 2, LODESTONE_MYR)
                    .as_artifact_creature()
                    .with_mana_cost(cost(&[], 4));
            }),
            Gate::Finite
        );
    }

    /// Shivan Harvest against a lone Mutavault, with `creatures` to sacrifice.
    fn harvest_board(creatures: &[(&str, i32, i32)]) -> (GameState, ObjectId) {
        let (mut scenario, harvest) = source_board(
            |scenario| {
                scenario
                    .add_enchantment_from_oracle(AI, "Shivan Harvest", SHIVAN_HARVEST)
                    .with_mana_cost(cost(&[ManaCostShard::Red], 1))
                    .id()
            },
            &[(ManaColor::Red, 2)],
        );
        for &(name, power, toughness) in creatures {
            scenario.add_creature(AI, name, power, toughness);
        }
        MUTAVAULT.add(&mut scenario, OPP);
        (built(scenario), harvest)
    }

    #[test]
    fn a_creature_worth_more_than_a_land_is_not_traded_for_one() {
        const APE: (&str, i32, i32) = ("Silverback Ape", 5, 5);
        const RAIDERS: (&str, i32, i32) = ("Mons's Goblin Raiders", 1, 1);
        const BEARS: (&str, i32, i32) = ("Grizzly Bears", 2, 2);
        const GIANT: (&str, i32, i32) = ("Hill Giant", 3, 3);
        for (creatures, expected) in [
            (&[APE][..], TRIVIAL),
            (&[GIANT], TRIVIAL),
            (&[BEARS], Gate::Finite),
            (&[RAIDERS], Gate::Finite),
            (&[APE, RAIDERS], Gate::Finite),
        ] {
            let (state, harvest) = harvest_board(creatures);
            assert_eq!(gate(&state, harvest), expected, "{creatures:?}");
        }

        let (mut state, harvest) = harvest_board(&[("Goblin", 1, 1)]);
        let goblin = named(&state, "Goblin");
        state.objects.get_mut(&goblin).unwrap().is_token = true;
        assert_eq!(gate(&state, harvest), Gate::Finite, "a Goblin token");
    }

    /// Goblin Trashmaster is itself a Goblin, so it can always pay.
    #[test]
    fn a_trashmaster_is_not_traded_for_an_artifact_but_a_lesser_goblin_is() {
        for (raiders, expected) in [(false, TRIVIAL), (true, Gate::Finite)] {
            let mut scenario = scenario(2);
            let trashmaster = scenario
                .add_creature_from_oracle(AI, "Goblin Trashmaster", 3, 3, GOBLIN_TRASHMASTER)
                .with_subtypes(vec!["Goblin", "Warrior"])
                .with_mana_cost(cost(&[ManaCostShard::Red, ManaCostShard::Red], 2))
                .id();
            if raiders {
                scenario
                    .add_creature(AI, "Mons's Goblin Raiders", 1, 1)
                    .with_subtypes(vec!["Goblin"])
                    .with_mana_cost(cost(&[ManaCostShard::Red], 0));
            }
            scenario.add_artifact_from_oracle(OPP, "Sol Ring", SOL_RING);
            assert_eq!(
                gate(&built(scenario), trashmaster),
                expected,
                "raiders: {raiders}"
            );
        }
    }

    #[test]
    fn a_large_life_payment_for_an_artifact_keeps_the_veto() {
        let mut scenario = scenario(2);
        let vona = scenario
            .add_creature_from_oracle(AI, "Vona, Butcher of Magan", 4, 4, VONA)
            .with_mana_cost(cost(&[ManaCostShard::White, ManaCostShard::Black], 3))
            .id();
        scenario.add_artifact_from_oracle(OPP, "Sol Ring", SOL_RING);
        let state = built(scenario);
        let action = activation_paying(&state, vona, CostCategory::PaysLife);
        assert_eq!(gate_on(&state, &action), TRIVIAL);
    }

    /// The exile takes cards out of a library, so no permanent leaves.
    #[test]
    fn exile_from_a_library_does_not_remove_an_artifact() {
        let (mut scenario, cap) = source_board(
            |scenario| {
                scenario
                    .add_artifact_from_oracle(AI, "Jester's Cap", JESTERS_CAP)
                    .with_mana_cost(cost(&[], 4))
                    .id()
            },
            &[(ManaColor::White, 2)],
        );
        scenario.add_artifact_from_oracle(OPP, "Sol Ring", SOL_RING);
        assert_eq!(gate(&built(scenario), cap), TRIVIAL);
    }

    #[test]
    fn an_artifact_that_comes_back_keeps_the_veto() {
        let (mut scenario, orb) = source_board(
            |scenario| {
                scenario
                    .add_enchantment_from_oracle(AI, "Dispersing Orb", DISPERSING_ORB)
                    .with_mana_cost(cost(&[ManaCostShard::Blue, ManaCostShard::Blue], 3))
                    .id()
            },
            &[(ManaColor::Blue, 5)],
        );
        scenario.add_artifact_from_oracle(OPP, "Sol Ring", SOL_RING);
        assert_eq!(gate(&built(scenario), orb), TRIVIAL, "Dispersing Orb");

        let (mut scenario, realm) = source_board(
            |scenario| {
                scenario
                    .add_enchantment_to_hand_from_oracle(AI, "Touch the Spirit Realm", TOUCH)
                    .with_mana_cost(cost(&[ManaCostShard::White], 2))
                    .id()
            },
            &[(ManaColor::White, 2)],
        );
        scenario.add_artifact_from_oracle(OPP, "Sol Ring", SOL_RING);
        let state = built(scenario);
        let channel = activation_paying(&state, realm, CostCategory::Discards);
        assert_eq!(gate_on(&state, &channel), TRIVIAL, "Touch the Spirit Realm");
    }

    // --- The target -------------------------------------------------------

    #[test]
    fn a_plain_dual_yields_to_a_better_land() {
        for better in [BAZAAR, COFFERS] {
            let (scenario, wasteland) = wasteland_board(3, &[better, TEMPLE_GARDEN]);
            let state = at_target(built(scenario), wasteland);
            let garden = target_penalty(&state, named(&state, TEMPLE_GARDEN.name));
            assert!(garden.is_some_and(|delta| delta < 0.0), "{garden:?}");
            assert_eq!(target_penalty(&state, named(&state, better.name)), None);
        }
    }

    #[test]
    fn a_land_with_unread_value_is_not_penalized() {
        for (better, unread) in [(MUTAVAULT, TABERNACLE), (BAZAAR, URZAS_TOWER)] {
            let (scenario, wasteland) = wasteland_board(3, &[better, unread]);
            let state = at_target(built(scenario), wasteland);
            assert_eq!(target_penalty(&state, named(&state, unread.name)), None);
        }
    }

    /// Cavern of Souls makes mana that keeps the spell from being countered.
    #[test]
    fn a_land_whose_mana_carries_a_grant_is_not_a_plain_land() {
        let (scenario, wasteland) = wasteland_board(3, &[BAZAAR, CAVERN_OF_SOULS, TEMPLE_GARDEN]);
        let state = at_target(built(scenario), wasteland);
        let garden = target_penalty(&state, named(&state, TEMPLE_GARDEN.name));
        assert!(garden.is_some_and(|delta| delta < 0.0), "{garden:?}");
        assert_eq!(
            target_penalty(&state, named(&state, CAVERN_OF_SOULS.name)),
            None
        );
    }

    #[test]
    fn a_plain_dual_with_no_better_target_is_not_penalized() {
        let (scenario, wasteland) = wasteland_board(3, &[TEMPLE_GARDEN]);
        let state = at_target(built(scenario), wasteland);
        assert_eq!(
            target_penalty(&state, named(&state, TEMPLE_GARDEN.name)),
            None
        );
    }

    #[test]
    fn a_plain_dual_does_not_yield_to_a_land_that_would_survive() {
        let (mut scenario, wasteland) = wasteland_board(3, &[TEMPLE_GARDEN]);
        let city = DIAMOND_CITY.add(&mut scenario, OPP);
        scenario.with_counter(city, CounterType::Shield, 1);
        let state = at_target(built(scenario), wasteland);
        assert_eq!(
            target_penalty(&state, named(&state, TEMPLE_GARDEN.name)),
            None
        );
    }

    #[test]
    fn an_enchanted_dual_is_not_penalized() {
        let (mut scenario, wasteland) = wasteland_board(3, &[BAZAAR]);
        let garden = TEMPLE_GARDEN.add(&mut scenario, OPP);
        let growth = scenario
            .add_enchantment_from_oracle(OPP, "Wild Growth", WILD_GROWTH)
            .with_subtypes(vec!["Aura"])
            .id();
        let mut state = built(scenario);
        attach_to(&mut state, growth, garden);
        assert_eq!(state.objects[&garden].attachments, vec![growth]);
        let state = at_target(state, wasteland);
        assert_eq!(target_penalty(&state, garden), None);
    }

    #[test]
    fn the_target_step_does_not_choose_between_opponents() {
        let mut scenario = scenario(3);
        let wasteland = Land::new("Wasteland", &[], WASTELAND).add(&mut scenario, AI);
        basics(&mut scenario, AI, ManaColor::White, 3);
        BAZAAR.add(&mut scenario, OPP);
        let garden = TEMPLE_GARDEN.add(&mut scenario, OTHER_OPP);
        let state = at_target(built(scenario), wasteland);
        assert_eq!(target_penalty(&state, garden), None);
    }

    /// Returning the AI's own creature in response to removal saves it.
    #[test]
    fn saving_the_ais_own_creature_is_not_penalized() {
        let mut scenario = scenario(2);
        let seal = scenario
            .add_enchantment_from_oracle(AI, "Seal of Removal", SEAL_OF_REMOVAL)
            .id();
        let wurm = scenario
            .add_creature(AI, "Craw Wurm", 6, 4)
            .with_mana_cost(cost(&[ManaCostShard::Green, ManaCostShard::Green], 4))
            .id();
        scenario.add_creature(OPP, "Grizzly Bears", 2, 2);
        basics(&mut scenario, OPP, ManaColor::Black, 3);
        let murder = scenario
            .add_spell_to_hand_from_oracle(OPP, "Murder", true, "Destroy target creature.")
            .with_mana_cost(cost(&[ManaCostShard::Black, ManaCostShard::Black], 1))
            .id();
        let mut state = built(scenario);
        let card_id = state.objects[&murder].card_id;
        for action in [
            GameAction::PassPriority,
            GameAction::CastSpell {
                object_id: murder,
                card_id,
                targets: vec![],
                payment_mode: CastPaymentMode::Auto,
            },
            choose(wurm),
            GameAction::PassPriority,
        ] {
            apply_as_current(&mut state, action).expect("Murder is cast on Craw Wurm");
        }
        assert_eq!(state.stack.len(), 1);
        assert_eq!(state.waiting_for.acting_player(), Some(AI));
        assert_eq!(target_penalty(&at_target(state, seal), wurm), None);
    }

    // --- Played through `choose_action` -----------------------------------

    /// How many seeds end the AI's turn with `target` destroyed.
    fn seeds_that_destroy(target: Land, difficulty: AiDifficulty) -> usize {
        SEEDS
            .filter(|&seed| {
                let (scenario, _) = wasteland_board(3, &[target]);
                let mut state = built(scenario);
                let target = named(&state, target.name);
                let turn = state.turn_number;
                let config = create_config(difficulty, Platform::Native).into_measurement(seed);
                let mut rng = SmallRng::seed_from_u64(seed);
                while state.turn_number == turn && state.objects[&target].zone == Zone::Battlefield
                {
                    let action = if state.waiting_for.acting_player() == Some(AI) {
                        choose_action(&state, AI, &config, &mut rng).expect("the AI acts")
                    } else {
                        GameAction::PassPriority
                    };
                    apply_as_current(&mut state, action).expect("the action is legal");
                }
                state.objects[&target].zone == Zone::Graveyard
            })
            .count()
    }

    /// How many seeds pick `Bazaar of Baghdad` over `Temple Garden`.
    fn seeds_that_target_the_bazaar(difficulty: AiDifficulty) -> usize {
        let (scenario, wasteland) = wasteland_board(3, &[BAZAAR, TEMPLE_GARDEN]);
        let state = at_target(built(scenario), wasteland);
        let bazaar = choose(named(&state, BAZAAR.name));
        SEEDS
            .filter(|&seed| {
                let config = create_config(difficulty, Platform::Native).into_measurement(seed);
                let mut rng = SmallRng::seed_from_u64(seed);
                choose_action(&state, AI, &config, &mut rng).as_ref() == Some(&bazaar)
            })
            .count()
    }

    /// One test per board and difficulty, so that no test plays more than
    /// eight turns.
    macro_rules! played {
        ($($module:ident: $difficulty:ident;)*) => {$(
            mod $module {
                use super::*;

                #[test]
                fn the_ai_wastes_a_bazaar() {
                    let hits = seeds_that_destroy(BAZAAR, AiDifficulty::$difficulty);
                    println!("{hits} of 8 seeds");
                    assert!(hits >= 6, "{hits} of 8 seeds");
                }

                #[test]
                fn the_ai_wastes_a_mutavault() {
                    let hits = seeds_that_destroy(MUTAVAULT, AiDifficulty::$difficulty);
                    println!("{hits} of 8 seeds");
                    assert!(hits >= 6, "{hits} of 8 seeds");
                }

                #[test]
                fn the_ai_picks_the_bazaar_over_a_dual() {
                    let hits = seeds_that_target_the_bazaar(AiDifficulty::$difficulty);
                    println!("{hits} of 8 seeds");
                    assert!(hits >= 7, "{hits} of 8 seeds");
                }
            }
        )*};
    }

    played! {
        very_easy: VeryEasy;
        easy: Easy;
        medium: Medium;
        hard: Hard;
        very_hard: VeryHard;
        cedh: CEDH;
    }
}
