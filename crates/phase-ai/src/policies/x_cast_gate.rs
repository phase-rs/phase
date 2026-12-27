//! Gate for casting/activating an {X}-cost spell or ability whose only
//! affordable X is 0 and whose payoff scales with X — a guaranteed no-op.
//!
//! Issue: the AI commits to `GameAction::CastSpell` / `ActivateAbility` at the
//! `WaitingFor::Priority` seam, *before* X is chosen (X is announced downstream
//! at `WaitingFor::ChooseXValue`, CR 601.2b/f). When the only value the AI can
//! afford is X=0, nothing rejects the commitment, so it casts Exsanguinate for 0
//! (draining no life), pumps Helix Pinnacle by 0 counters, wipes its own board
//! to 0/0 with Mirror Entity, etc. `XValuePolicy` cannot help — it only scores
//! the `ChooseX` candidates *after* the cast is already committed.
//!
//! For a creature with an X-counter entry replacement and no spell ability,
//! forecast the zero-only cast through the first priority after it resolves.
//! For spells with resolution effects and activations, reject when:
//! 1. the cost carries an `{X}` mana shard,
//! 2. `casting_costs::max_x_value` (the engine's single X-affordability
//!    authority, CR 601.2b/f) reports the only legal X is 0, and no cost
//!    reduction may pay for more (`spell_x_can_only_be_zero`), and
//! 3. the payoff genuinely scales with X (via `x_reference`, the shared
//!    detector the ramp policy also consumes), with any *fixed* non-X residual
//!    still being trivial (classified by
//!    `self_cost::residual_effects_at_x_zero`).
//!
//! When every effect is proven to do nothing the verdict is a `Reject`: the AI
//! `Pass`es (always a Priority candidate) and holds the card until X≥1 is
//! affordable. Five shapes get a critical penalty instead, because a payoff
//! outside the spell could want the cast and no engine function lists them all;
//! the search still prices it when the candidate is in the root beam:
//! - a creature whose death is inferred from its X counters when the forecast abstains
//!   (`enters_and_dies_at_x_zero`),
//! - a prepared copy, which costs no card,
//! - a spell whose X is 0 only because of a tax,
//! - an effect whose target count is X,
//! - "draw X cards, then discard a card".
//!
//! The penalty is withheld when the commitment itself may trigger something
//! (`tactical_gate::cast_may_fire_trigger`).
//!
//! Build for the class, not the card: every rule 1–3 match is judged regardless
//! of card name; fixed-payoff {X} cards (whose payoff does not reference X) are
//! structurally spared.

use super::stack_awareness::StackForecast;
use engine::game::casting::effective_spell_cost;
use engine::game::effects::prepare::linked_prepared_copy_id;
use engine::game::filter::{matches_target_filter, FilterContext};
use engine::game::functioning_abilities::{active_replacements, game_functioning_statics};
use engine::game::game_object::GameObject;
use engine::game::keywords::{effective_keyword_instances, object_has_effective_keyword_kind};
use engine::game::max_x_value;
use engine::game::object_reads::Reader;
use engine::types::ability::{
    AbilityCost, AbilityDefinition, AbilityKind, ContinuousModification, ControllerRef, Effect,
    QuantityExpr, QuantityRef, ReplacementDefinition, ReplacementMode, TargetChoiceTiming,
    TargetFilter,
};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::game_state::{GameState, NextSpellModifier};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::{Keyword, KeywordKind};
use engine::types::mana::{ManaCost, ManaCostShard};
use engine::types::player::PlayerId;
use engine::types::replacements::ReplacementEvent;
use engine::types::statics::{CostModifyMode, StaticMode};
use engine::types::zones::Zone;

use crate::ability_chain::AbilityWalk;
use crate::cast_facts::{cast_facts_for_object, collect_definition_effects, CastFacts};
use crate::features::DeckFeatures;
use crate::tactical_gate::{cast_may_fire_trigger, target_filter_is_proven_disjoint_from_spell};

use super::context::PolicyContext;
use super::registry::{DecisionKind, PolicyId, PolicyReason, PolicyVerdict, TacticalPolicy};
use super::self_cost::{residual_effects_at_x_zero, ResidualVerdict};
use super::self_protection_classify::is_self_protection_effect;
use super::x_reference;

pub struct XCastGatePolicy;

impl TacticalPolicy for XCastGatePolicy {
    fn id(&self) -> PolicyId {
        PolicyId::XCastGate
    }

    fn decision_kinds(&self) -> &'static [DecisionKind] {
        &[DecisionKind::CastSpell, DecisionKind::ActivateAbility]
    }

    fn activation(
        &self,
        _features: &DeckFeatures,
        _state: &GameState,
        _player: PlayerId,
    ) -> Option<f32> {
        // A backstop for every {X}-cost cast / activation candidate, on or off
        // the AI's turn (instant-speed X). Its `Reject` and its penalty mean the
        // same thing in every deck and on every turn, so neither is scaled.
        // activation-constant: unconditional backstop; gating in `verdict`.
        Some(1.0)
    }

    fn verdict(&self, ctx: &PolicyContext<'_>) -> PolicyVerdict {
        self.verdict_in_sweep(
            ctx,
            &mut super::context::PolicySweep::new(ctx.state, ctx.decision),
        )
    }

    fn verdict_in_sweep(
        &self,
        ctx: &PolicyContext<'_>,
        sweep: &mut super::context::PolicySweep<'_>,
    ) -> PolicyVerdict {
        gate_verdict(ctx, &mut sweep.stack)
            .unwrap_or_else(|| PolicyVerdict::neutral(PolicyReason::new("x_cast_gate_na")))
    }
}

/// `Some(&object.mana_cost)` iff the object's printed mana cost carries an `{X}`
/// shard, else `None`.
fn spell_x_manacost(object: &GameObject) -> Option<&ManaCost> {
    mana_cost_has_x(&object.mana_cost).then_some(&object.mana_cost)
}

/// The `{X}`-bearing `ManaCost` inside an activated ability's cost, if any.
/// Exhaustive over the compositional cost shapes: a bare `Mana` cost is
/// X-checked directly; `Composite`/`OneOf` search their sub-costs. Every other
/// cost variant is fail-open (`None`) — a cost shape we do not model simply gets
/// no gate rather than a spurious veto.
fn activated_x_manacost(cost: &AbilityCost) -> Option<&ManaCost> {
    match cost {
        AbilityCost::Mana { cost } => mana_cost_has_x(cost).then_some(cost),
        AbilityCost::Composite { costs } | AbilityCost::OneOf { costs } => {
            costs.iter().find_map(activated_x_manacost)
        }
        _ => None,
    }
}

fn mana_cost_has_x(cost: &ManaCost) -> bool {
    matches!(cost, ManaCost::Cost { shards, .. } if shards.iter().any(|s| matches!(s, ManaCostShard::X)))
}

/// The payoff of a spell to price at X=0: its printed spell abilities, immediate
/// ETB triggers and immediate ETB replacements, from `CastFacts`'s definition
/// lists, because the boolean `EffectProfile` cannot yield `&Effect`s.
///
/// The payoff is kept as one walk per definition, in the order the flat list
/// used to concatenate them, so the created-token pairing (CR 608.2c) is read
/// against each definition's own chain and never across definitions. Each walk
/// stays beside its definition, whose nodes carry the conditions and target
/// counts an effect alone lacks.
fn spell_payoff_walks<'a>(
    facts: Option<CastFacts<'a>>,
    ability: &'a AbilityDefinition,
) -> Vec<(&'a AbilityDefinition, AbilityWalk<'a>)> {
    let Some(facts) = facts else {
        return vec![(ability, AbilityWalk::unconditional(ability))];
    };
    facts
        .primary_effects
        .into_iter()
        .chain(
            facts
                .immediate_etb_triggers
                .into_iter()
                .filter_map(|trigger| trigger.execute.as_deref()),
        )
        .chain(
            facts
                .immediate_replacements
                .into_iter()
                .filter_map(|replacement| replacement.execute.as_deref()),
        )
        .map(|definition| {
            (
                definition,
                AbilityWalk::of(definition, collect_definition_effects(definition)),
            )
        })
        .collect()
}

/// The reviewer's unified predicate, made chain-aware (v3 CORRECTION 1): the
/// payoff is a guaranteed no-op at X=0 iff every effect either scales with X (so
/// resolves to 0) or is a trivial fixed residual — and at least one effect
/// actually references X. `object_level_x` says the spell object itself
/// references X outside its spell ability (X-counter-ETB creatures, dynamic-P/T
/// statics).
///
/// `prev_was_x` tracks *only the immediately preceding* effect: an effect that
/// reads `PreviousEffectAmount` is transitively 0 at X=0 exactly when
/// its predecessor was X-scaled (Exsanguinate's "gain life equal to the life
/// lost this way" after "each opponent loses X life"). A non-X residual resets
/// `prev_was_x`, so `LoseLife{X}, GainLife{Fixed 5}, Draw{PreviousEffectAmount}`
/// does NOT treat the draw as X-scaled (the 5 came from the fixed gain).
///
/// CR 107.3 + CR 608.2c: both per-effect tests go through
/// `x_reference::effect_matches_in_walk`, so a `Token` whose created-token
/// placement is X-scaled is X-scaled itself, exactly as a
/// `Token { enter_with_counters: X }` is. The walks are visited in order and
/// the carry state crosses walk boundaries as the flat list did.
///
/// The veto is decided before the two weaker readings, so they never turn it
/// into a penalty.
fn no_op_at_x_zero(
    stack: &mut StackForecast<'_>,
    ai_player: PlayerId,
    source_id: ObjectId,
    ability: &AbilityDefinition,
    walks: &[(&AbilityDefinition, AbilityWalk<'_>)],
    object_level_x: bool,
) -> Option<ZeroCastVerdict> {
    let mut references_any_x = object_level_x;
    let mut prev_was_x = object_level_x;
    let mut draws_no_card = false;
    let mut residuals: Vec<(&AbilityDefinition, &Effect)> = Vec::new();
    for (definition, walk) in walks {
        for effect in walk.effects() {
            if x_reference::effect_matches_in_walk(walk, effect, x_reference::effect_references_x) {
                if grant_at_x_zero(effect) == ZeroProof::Meaningful {
                    return None;
                }
                let amount =
                    x_reference::effect_quantity(effect).filter(|amount| amount.contains_x());
                let proven_zero =
                    amount.is_some_and(x_reference::quantity_is_proven_zero_at_x_zero);
                // "X plus 1 damage" does something at X=0. A conditional amount
                // ("X plus 2 instead if ...") may not apply, so it doesn't count.
                if amount.is_some()
                    && !proven_zero
                    && x_reference::unconditional_node(definition, effect).is_some()
                {
                    return None;
                }
                draws_no_card |= proven_zero && matches!(effect, Effect::Draw { .. });
                references_any_x = true;
                prev_was_x = true;
                continue;
            }
            if prev_was_x
                && x_reference::effect_matches_in_walk(
                    walk,
                    effect,
                    x_reference::effect_references_previous_amount,
                )
            {
                // Chain-relative to an X-scaled predecessor → also 0 at X=0.
                references_any_x = true;
                prev_was_x = true;
                continue;
            }
            residuals.push((definition, effect));
            prev_was_x = false;
        }
    }

    let mut residuals_are_trivial = |residuals: &[(&AbilityDefinition, &Effect)]| {
        let effects: Vec<&Effect> = residuals.iter().map(|&(_, effect)| effect).collect();
        residual_effects_at_x_zero(stack, ai_player, source_id, ability, &effects)
            == ResidualVerdict::TrivialAtXZero
    };
    if references_any_x && residuals_are_trivial(&residuals) {
        return Some(ZeroCastVerdict::Reject);
    }

    let unreduced = residuals.len();
    residuals.retain(|(definition, effect)| {
        !x_reference::unconditional_node(definition, effect)
            .is_some_and(x_reference::chooses_nothing_at_x_zero)
    });
    if residuals.len() < unreduced && residuals_are_trivial(&residuals) {
        return Some(ZeroCastVerdict::Discourage);
    }

    let [(definition, effect)] = residuals.as_slice() else {
        return None;
    };
    (draws_no_card
        && is_mandatory_own_discard(definition, effect)
        && !holds_another_madness_card(stack.state(), ai_player, source_id))
    .then_some(ZeroCastVerdict::Discourage)
}

/// "Then discard a card": without the draw in front of it, only a loss.
fn is_mandatory_own_discard(definition: &AbilityDefinition, effect: &Effect) -> bool {
    matches!(
        effect,
        Effect::Discard {
            count,
            target: TargetFilter::Controller,
            ..
        } if !count.is_up_to()
    ) && x_reference::unconditional_node(definition, effect)
        .is_some_and(|node| !node.optional && node.optional_for.is_none())
}

/// CR 702.35a: discarding a card with madness casts it.
fn holds_another_madness_card(state: &GameState, player: PlayerId, source_id: ObjectId) -> bool {
    state.players[player.0 as usize].hand.iter().any(|&id| {
        id != source_id && object_has_effective_keyword_kind(state, id, KeywordKind::Madness)
    })
}

/// Whether a root's payoff is structurally dependent on the announced X.
/// Kept separate from [`ZeroProof`]: an X-dependent `X + 1` payload is not a
/// no-op at zero, while an unrelated fixed rider can still be trivial.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum XDependency {
    XDependent,
    NotXDependent,
}

/// Conservative proof of a root's X=0 result. `Unknown` always fails open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ZeroProof {
    ProvenZero,
    Meaningful,
    Unknown,
}

/// A real spell-level modal is safe to reject only when every selectable root
/// independently proves that its X-dependent payoff is zero. This deliberately
/// does not use `collect_definition_effects`: that helper flattens mode/else
/// branches, destroying the sequential provenance needed by
/// `PreviousEffectAmount`.
fn modal_spell_no_op_at_x_zero(
    stack: &mut StackForecast<'_>,
    ai_player: PlayerId,
    object: &GameObject,
    source_id: ObjectId,
) -> bool {
    let Some(modal) = &object.modal else {
        return false;
    };

    if modal.mode_count == 0
        || modal.mode_count != object.abilities.len()
        || !object
            .card_types
            .core_types
            .iter()
            .any(|ty| matches!(ty, CoreType::Instant | CoreType::Sorcery))
        || !object.parse_warnings.is_empty()
        || !object.trigger_definitions.is_empty()
        || !object.replacement_definitions.is_empty()
        || !object.static_definitions.is_empty()
        || !object.base_trigger_definitions.is_empty()
        || !object.base_replacement_definitions.is_empty()
        || !object.base_static_definitions.is_empty()
    {
        return false;
    }

    object.abilities.iter().all(|root| {
        root.kind == AbilityKind::Spell
            && matches!(
                prove_spell_root_at_x_zero(stack, ai_player, source_id, root),
                (XDependency::XDependent, ZeroProof::ProvenZero)
            )
    })
}

/// Prove one selectable modal root without crossing an effect-branch boundary.
/// A previous-effect amount inherits zero only from the immediately preceding,
/// mandatory, unconditional definition in this exact `sub_ability` chain.
fn prove_spell_root_at_x_zero(
    stack: &mut StackForecast<'_>,
    ai_player: PlayerId,
    source_id: ObjectId,
    root: &AbilityDefinition,
) -> (XDependency, ZeroProof) {
    let mut current = Some(root);
    let mut previous_zero = false;
    let mut dependency = XDependency::NotXDependent;
    let mut proof = ZeroProof::ProvenZero;
    let mut residuals = Vec::new();

    while let Some(ability) = current {
        // Else, nested modal metadata/modes, and embedded effect choices all
        // create alternate execution paths. Never merge them into this root.
        if ability.else_ability.is_some()
            || ability.modal.is_some()
            || !ability.mode_abilities.is_empty()
            || matches!(ability.effect.as_ref(), Effect::ChooseOneOf { .. })
        {
            return (dependency, ZeroProof::Unknown);
        }

        let mandatory_unconditional = !ability.optional
            && ability.optional_for.is_none()
            && ability.optional_player.is_none()
            && ability.condition.is_none();
        let effect = ability.effect.as_ref();

        let effect_proof = if matches!(effect, Effect::ChangeZone { up_to: true, .. })
            && ability.target_choice_timing == TargetChoiceTiming::Resolution
            && x_reference::chooses_nothing_at_x_zero(ability)
        {
            Some((XDependency::XDependent, ZeroProof::ProvenZero))
        } else if x_reference::effect_references_previous_amount(effect) {
            // `PreviousEffectAmount` is zero only as the exact quantity leaf.
            // A wrapper such as `that much plus one` has its own zero result and
            // must not inherit the predecessor proof wholesale.
            if effect_has_exact_previous_amount(effect) && previous_zero {
                Some((XDependency::XDependent, ZeroProof::ProvenZero))
            } else {
                Some((XDependency::NotXDependent, ZeroProof::Unknown))
            }
        } else if effect_has_any_x_reference(effect) {
            match x_reference::effect_quantity(effect) {
                Some(quantity) if quantity.contains_x() => {
                    let zero_proof = if x_reference::quantity_is_proven_zero_at_x_zero(quantity) {
                        ZeroProof::ProvenZero
                    } else {
                        ZeroProof::Meaningful
                    };
                    Some((XDependency::XDependent, zero_proof))
                }
                // X can live outside the scalar payload: for example, a fixed
                // counter count can still use an X-filtered target. The modal
                // gate must fail open unless the scalar X behavior is proven.
                _ => Some((XDependency::XDependent, grant_at_x_zero(effect))),
            }
        } else {
            None
        };

        match effect_proof {
            Some((XDependency::XDependent, effect_zero)) => {
                dependency = XDependency::XDependent;
                proof = combine_zero_proofs(proof, effect_zero);
                previous_zero = mandatory_unconditional && effect_zero == ZeroProof::ProvenZero;
            }
            Some((XDependency::NotXDependent, effect_zero)) => {
                proof = combine_zero_proofs(proof, effect_zero);
                previous_zero = false;
            }
            None => {
                residuals.push(effect);
                previous_zero = false;
            }
        }

        if !mandatory_unconditional {
            previous_zero = false;
        }
        current = ability.sub_ability.as_deref();
    }

    match residual_effects_at_x_zero(stack, ai_player, source_id, root, &residuals) {
        ResidualVerdict::TrivialAtXZero => (dependency, proof),
        ResidualVerdict::MeaningfulAtXZero => (dependency, ZeroProof::Meaningful),
        ResidualVerdict::Unknown => (dependency, ZeroProof::Unknown),
    }
}

/// What a continuous grant sized by X is worth at X=0. Setting the AI's own creatures to
/// X/X is worth nothing (Biomass Mutation, Chimeric Staff), and neither is +X/+X with a
/// combat keyword. Base power and toughness of X plus 1 (Fractalize) or hexproof (Tyvar's
/// Stand) still count.
fn grant_at_x_zero(effect: &Effect) -> ZeroProof {
    let Effect::GenericEffect {
        static_abilities,
        target,
        ..
    } = effect
    else {
        return ZeroProof::Unknown;
    };
    let mut meaningful = is_self_protection_effect(effect);
    let mut known = true;
    for granted in static_abilities {
        let recipients = match &granted.affected {
            Some(TargetFilter::ParentTarget) => target.as_ref(),
            affected => affected.as_ref(),
        };
        if granted.mode != StaticMode::Continuous
            || recipients.is_none_or(x_reference::target_filter_references_x)
        {
            return ZeroProof::Unknown;
        }
        let on_own_creatures = match recipients {
            Some(TargetFilter::SelfRef) => true,
            Some(TargetFilter::Typed(filter)) => filter.controller == Some(ControllerRef::You),
            _ => false,
        };
        for modification in &granted.modifications {
            match modification {
                ContinuousModification::AddKeyword { .. } => {}
                ContinuousModification::AddDynamicPower { value }
                | ContinuousModification::AddDynamicToughness { value }
                    if x_reference::quantity_is_proven_zero_at_x_zero(value) => {}
                ContinuousModification::SetPowerDynamic { value }
                | ContinuousModification::SetToughnessDynamic { value } => {
                    meaningful |= !(on_own_creatures
                        && x_reference::quantity_is_proven_zero_at_x_zero(value));
                }
                _ => known = false,
            }
        }
    }
    if meaningful {
        ZeroProof::Meaningful
    } else if known {
        ZeroProof::ProvenZero
    } else {
        ZeroProof::Unknown
    }
}

fn effect_has_exact_previous_amount(effect: &Effect) -> bool {
    matches!(
        x_reference::effect_quantity(effect),
        Some(QuantityExpr::Ref {
            qty: QuantityRef::PreviousEffectAmount { .. }
        })
    )
}

fn combine_zero_proofs(left: ZeroProof, right: ZeroProof) -> ZeroProof {
    match (left, right) {
        (ZeroProof::Unknown, _) | (_, ZeroProof::Unknown) => ZeroProof::Unknown,
        (ZeroProof::Meaningful, _) | (_, ZeroProof::Meaningful) => ZeroProof::Meaningful,
        (ZeroProof::ProvenZero, ZeroProof::ProvenZero) => ZeroProof::ProvenZero,
    }
}

/// True when `effect` contains an announced-X reference in either its scalar
/// payload or its primary target filter. The latter has no structural zero
/// proof, so [`prove_spell_root_at_x_zero`] treats it as unknown.
fn effect_has_any_x_reference(effect: &Effect) -> bool {
    x_reference::effect_references_x(effect)
        || effect
            .target_filter()
            .is_some_and(x_reference::target_filter_references_x)
}

fn zero_counter_creature_reason(
    ctx: &PolicyContext<'_>,
    object: &GameObject,
) -> Option<PolicyReason> {
    use engine::types::counter::CounterType;

    let facts = ctx.cast_facts()?;
    if !facts.is_creature() || !facts.immediate_etb_triggers.is_empty() {
        return None;
    }
    // CR 614.1c + CR 107.3m: Self-entry counters use the spell's announced X.
    let scales_from_zero = facts
        .immediate_replacements
        .iter()
        .filter_map(|replacement| replacement.execute.as_deref())
        .flat_map(collect_definition_effects)
        .any(|effect| {
            matches!(
                effect,
                Effect::PutCounter {
                    counter_type: CounterType::Plus1Plus1,
                    target: TargetFilter::SelfRef,
                    ..
                }
            ) && x_reference::chosen_x_counter_count(effect)
                .is_some_and(x_reference::quantity_is_proven_zero_at_x_zero)
        });
    if !scales_from_zero {
        return None;
    }

    let settled = forecast_zero_cast(ctx, object.id)?;
    // CR 704.3 + CR 704.5f: The engine has applied state-based actions before priority.
    (settled.objects.get(&object.id)?.zone == Zone::Graveyard)
        .then(|| PolicyReason::new("x_cast_zero_dies").with_fact("max_x", 0))
}

fn forecast_zero_cast(ctx: &PolicyContext<'_>, object_id: ObjectId) -> Option<GameState> {
    use crate::manland::{pass_at_priority, settle};
    use engine::game::engine::apply_as_current_for_simulation;
    use engine::types::game_state::{StackEntryKind, WaitingFor};

    let mut board = engine::ai_support::simulation_scratch(ctx.state);
    // CR 601.2b + CR 601.2f: Only the pending announcement accounts for
    // reductions that can make a positive X affordable.
    apply_as_current_for_simulation(&mut board, ctx.candidate.action.clone()).ok()?;
    if !matches!(&board.waiting_for, WaitingFor::ChooseXValue {
        player, min: 0, max: 0, pending_cast, ..
    } if *player == ctx.ai_player && pending_cast.object_id == object_id)
    {
        return None;
    }
    apply_as_current_for_simulation(&mut board, GameAction::ChooseX { value: 0 }).ok()?;
    let spell = board.stack.front()?;
    if board.stack.len() != 1
        || spell.source_id != object_id
        || !matches!(spell.kind, StackEntryKind::Spell { .. })
    {
        return None;
    }
    // CR 117.4 + CR 603.3: Never pass over a different entry. A cast
    // trigger precludes the forecast, and a death trigger stays pending.
    let spell_id = spell.id;
    settle(
        board,
        |state| {
            matches!(state.waiting_for, WaitingFor::Priority { .. })
                && !state.stack.iter().any(|entry| entry.id == spell_id)
        },
        |state| {
            if state.stack.len() != 1 || state.stack.front()?.id != spell_id {
                return None;
            }
            pass_at_priority(state)
        },
    )
}

/// What the policy concludes about a commitment whose X can only be 0.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ZeroCastVerdict {
    /// Every effect is proven to do nothing.
    Reject,
    /// The commitment buys nothing itself, but something this module can't
    /// enumerate (hand size, a graveyard count, a spell count) could want it.
    /// The candidate stays, so the search can still price that payoff.
    Discourage,
}

/// The verdict on the resolution of `object`, a spell with a spell ability.
fn spell_at_x_zero(
    ctx: &PolicyContext<'_>,
    stack: &mut StackForecast<'_>,
    object: &GameObject,
    facts: Option<CastFacts<'_>>,
) -> Option<ZeroCastVerdict> {
    if object.modal.is_some() {
        // Spell-level modes are alternatives at cast commitment. A modal veto is
        // sound only when every selectable mode proves zero independently; never
        // flatten roots into one chain.
        return modal_spell_no_op_at_x_zero(stack, ctx.ai_player, object, object.id)
            .then_some(ZeroCastVerdict::Reject);
    }
    // Conservative modal/multi-Spell-ability guard: a card with more than one
    // castable spell ability, or a modal `ChooseOneOf` chain, may have a
    // non-no-op mode at X=0 we do not analyse — don't gate (miss a veto rather
    // than suppress a real cast).
    let mut spell_abilities = object
        .abilities
        .iter()
        .filter(|a| a.kind == AbilityKind::Spell);
    let ability = spell_abilities.next()?;
    if spell_abilities.next().is_some()
        || collect_definition_effects(ability)
            .iter()
            .any(|e| matches!(e, Effect::ChooseOneOf { .. }))
    {
        return None;
    }
    let object_level_x = x_reference::spell_object_references_x(ctx.state, object.id);
    no_op_at_x_zero(
        stack,
        ctx.ai_player,
        object.id,
        ability,
        &spell_payoff_walks(facts, ability),
        object_level_x,
    )
}

/// Whether `object`, a spell with an {X} already being announced, would do nothing itself
/// at X=0, whatever the chance that something else pays for the cast.
pub(super) fn spell_does_nothing_at_x_zero(
    ctx: &PolicyContext<'_>,
    stack: &mut StackForecast<'_>,
    object: &GameObject,
) -> bool {
    if object.modal.is_some() {
        return modal_spell_no_op_at_x_zero(stack, ctx.ai_player, object, object.id);
    }
    if !object.parse_warnings.is_empty()
        || !object
            .card_types
            .core_types
            .iter()
            .any(|ty| matches!(ty, CoreType::Instant | CoreType::Sorcery))
    {
        return false;
    }
    let mut spells = object
        .abilities
        .iter()
        .filter(|root| root.kind == AbilityKind::Spell);
    let Some(root) = spells.next() else {
        return false;
    };
    spells.next().is_none()
        && matches!(
            prove_spell_root_at_x_zero(stack, ctx.ai_player, object.id, root),
            (XDependency::XDependent, ZeroProof::ProvenZero)
        )
}

/// CR 704.3 + CR 704.5f: a creature that is only its X counters is put into the
/// graveyard before any player gets priority, unless something changes how it
/// enters.
fn enters_and_dies_at_x_zero(state: &GameState, object: &GameObject) -> bool {
    is_only_a_body_of_x_counters(object) && !entry_may_be_changed(state, object)
}

fn is_only_a_body_of_x_counters(object: &GameObject) -> bool {
    matches!(object.zone, Zone::Hand | Zone::Command)
        && object.card_types.core_types.contains(&CoreType::Creature)
        && object
            .toughness(Reader::Outside)
            .is_some_and(|toughness| toughness <= 0)
        && object.trigger_definitions.is_empty()
        && object.base_trigger_definitions.is_empty()
        && object.static_definitions.is_empty()
        && object.base_static_definitions.is_empty()
        && !object.replacement_definitions.is_empty()
        && object
            .replacement_definitions
            .iter_unchecked()
            .all(enters_with_no_counters_at_x_zero)
}

/// CR 107.3m + CR 614.12: "This creature enters with X counters on it", and
/// nothing else.
fn enters_with_no_counters_at_x_zero(replacement: &ReplacementDefinition) -> bool {
    replacement.event == ReplacementEvent::Moved
        && replacement.mode == ReplacementMode::Mandatory
        && replacement.destination_zone == Some(Zone::Battlefield)
        && replacement.valid_card == Some(TargetFilter::SelfRef)
        && replacement.execute.as_deref().is_some_and(|execute| {
            execute.sub_ability.is_none()
                && execute.else_ability.is_none()
                && execute.mode_abilities.is_empty()
                && matches!(
                    &*execute.effect,
                    Effect::PutCounter {
                        count,
                        target: TargetFilter::SelfRef,
                        ..
                    } if x_reference::quantity_is_proven_zero_at_x_zero(count)
                )
        })
}

/// Whether anything else in the game could touch `object` as it enters, such as
/// an anthem or an additional counter. What the effect does is not read: one that
/// isn't proven to miss the creature counts.
fn entry_may_be_changed(state: &GameState, object: &GameObject) -> bool {
    let may_touch = |filter: Option<&TargetFilter>| match filter {
        None => true,
        Some(TargetFilter::SelfRef) => false,
        Some(filter) => !target_filter_is_proven_disjoint_from_spell(filter, object),
    };
    // CR 113.6 + CR 113.6b: a replacement works from the battlefield or as an
    // emblem unless it names its zones. A copy of the card in a library does nothing.
    let functions = |source: &GameObject, replacement: &ReplacementDefinition| {
        if replacement.active_zones.is_empty() {
            matches!(source.zone, Zone::Battlefield | Zone::Command)
        } else {
            replacement.active_zones.contains(&source.zone)
        }
    };
    game_functioning_statics(state).any(|(_, definition)| may_touch(definition.affected.as_ref()))
        || active_replacements(state).any(|(_, source, replacement)| {
            source.id != object.id
                && functions(source, replacement)
                && may_touch(replacement.valid_card.as_ref())
        })
        // CR 611.2c: a set fixed when the effect began can't include this creature.
        || state.transient_continuous_effects.iter().any(|effect| {
            effect.affected_recipient.is_none() && effect.fixed_affected_set.is_none()
        })
}

/// Whether no X above 0 can be paid for `spell`.
///
/// CR 601.2f: before the announcement the engine's cap reads a cost with {X} still
/// in it, so a reduction beyond that cost's generic mana, which would pay for X, is
/// lost. A board that may have one is unknown. The veto still holds while generic
/// mana is left over, because the reductions in that cost are then used up. A discount
/// that depends on targets (Killian, Ink Duelist) isn't in that cost, so the veto
/// misses it.
fn spell_x_can_only_be_zero(
    state: &GameState,
    caster: PlayerId,
    spell: &GameObject,
    printed: &ManaCost,
    verdict: ZeroCastVerdict,
) -> bool {
    let effective = effective_spell_cost(state, caster, spell.id).filter(mana_cost_has_x);
    let cost = effective.as_ref().unwrap_or(printed);
    let known_reductions_are_used_up =
        verdict == ZeroCastVerdict::Reject && matches!(cost, ManaCost::Cost { generic: 1.., .. });
    max_x_value(state, caster, cost, Some(spell.id)) == 0
        && (known_reductions_are_used_up || !cost_may_be_reduced(state, caster, spell))
}

/// Whether any effect may make `spell` cheaper for `caster`. Affinity counts its
/// permanents; other amounts and conditions are not read.
fn cost_may_be_reduced(state: &GameState, caster: PlayerId, spell: &GameObject) -> bool {
    let reduces = |keyword: &Keyword| match keyword {
        // CR 702.41a: {1} less for each matching permanent the caster controls.
        Keyword::Affinity(counted) => {
            let filter = TargetFilter::Typed(counted.clone());
            let filter_ctx = FilterContext::from_source(state, spell.id);
            state.battlefield.iter().any(|&id| {
                state.objects[&id].controller == caster
                    && matches_target_filter(state, id, &filter, &filter_ctx)
            })
        }
        // CR 702.125a: {1} less for each opponent.
        Keyword::Undaunted => true,
        _ => false,
    };
    // `Affinity` has no `KeywordKind` of its own.
    [KeywordKind::Unknown, KeywordKind::Undaunted]
        .into_iter()
        .any(|kind| {
            effective_keyword_instances(state, spell.id, kind)
                .iter()
                .any(&reduces)
        })
        || spell.static_definitions.iter_all().any(|definition| {
            matches!(
                definition.mode,
                StaticMode::ModifyCost {
                    mode: CostModifyMode::Reduce,
                    ..
                }
            )
        })
        || spell
            .casting_permissions
            .iter()
            .any(|permission| permission.cast_cost_modifier().is_some())
        || state
            .pending_spell_cost_reductions
            .iter()
            .any(|reduction| reduction.player == caster)
        || state.pending_next_spell_modifiers.iter().any(|next| {
            next.player == caster
                && matches!(&next.modifier, NextSpellModifier::HasKeyword { keyword } if reduces(keyword))
        })
        || state.transient_continuous_effects.iter().any(|effect| {
            effect.modifications.iter().any(|modification| {
                matches!(modification, ContinuousModification::GrantStaticAbility { .. })
            })
        })
        || game_functioning_statics(state).any(|(source, definition)| match &definition.mode {
            StaticMode::CastWithKeyword { keyword } => reduces(keyword),
            StaticMode::DefilerCostReduction { .. } => source.controller == caster,
            _ => definition.board_wide_cost_modifier().is_some_and(|modifier| {
                modifier.mode == CostModifyMode::Reduce
                    && modifier.caster_scope.admits(caster, source.controller)
                    && !modifier.spell_filter.is_some_and(|filter| {
                        target_filter_is_proven_disjoint_from_spell(filter, spell)
                    })
            }),
        })
}

fn gate_verdict(ctx: &PolicyContext<'_>, stack: &mut StackForecast<'_>) -> Option<PolicyVerdict> {
    // Perf: the board-wide `max_x_value` affordability sweep below only needs to
    // be correct at the committed decision. In beam/rollout lookahead an X=0 cast
    // is already dominated by its resulting-state eval, so scoring it neutral there
    // costs nothing and removes the per-node sweep that regressed large boards.
    if !ctx.at_root() {
        return None;
    }

    // Card-local payoff walk FIRST (no board sweep): if the payoff is not a
    // guaranteed no-op at X=0 (a fixed meaningful residual, or it does not scale
    // with X), the gate can never fire — skip the affordability sweep entirely.
    let state = ctx.state;
    let (verdict, reason, object_id, x_manacost) = match &ctx.candidate.action {
        GameAction::CastSpell { object_id, .. } => {
            let object = state.objects.get(object_id)?;
            let x_manacost = spell_x_manacost(object)?;
            let resolves = object
                .abilities
                .iter()
                .any(|ability| ability.kind == AbilityKind::Spell);
            let (verdict, reason) = if resolves {
                let verdict = spell_at_x_zero(ctx, stack, object, ctx.cast_facts())?;
                (verdict, "x_cast_zero_no_op")
            } else if let Some(reason) = zero_counter_creature_reason(ctx, object) {
                // The settled cast already proved both affordability and death.
                return Some(PolicyVerdict::reject(reason));
            } else if enters_and_dies_at_x_zero(state, object) {
                (ZeroCastVerdict::Discourage, "x_cast_zero_dead_body")
            } else {
                return None;
            };
            (verdict, reason, *object_id, x_manacost)
        }
        // CR 722.3c: the copy waiting in exile is the spell that is cast. Casting
        // it costs no card, so nothing is lost by a later cast.
        GameAction::CastPreparedCopy { source } => {
            let copy = state
                .objects
                .get(&linked_prepared_copy_id(state, *source)?)?;
            let x_manacost = spell_x_manacost(copy)?;
            spell_at_x_zero(ctx, stack, copy, Some(cast_facts_for_object(copy)))?;
            (
                ZeroCastVerdict::Discourage,
                "x_cast_zero_prepared_copy",
                copy.id,
                x_manacost,
            )
        }
        GameAction::ActivateAbility {
            source_id,
            ability_index,
            ..
        } => {
            let object = state.objects.get(source_id)?;
            let ability = object.abilities.get(*ability_index)?;
            let x_manacost = ability.cost.as_ref().and_then(activated_x_manacost)?;
            let verdict = no_op_at_x_zero(
                stack,
                ctx.ai_player,
                *source_id,
                ability,
                &[(ability, AbilityWalk::unconditional(ability))],
                false,
            )?;
            (verdict, "x_cast_zero_no_op", *source_id, x_manacost)
        }
        _ => return None,
    };

    // CR 601.2f: a tax alone leaves only X=0 (Thalia), so a payoff may still want the cast.
    let verdict = match verdict {
        ZeroCastVerdict::Reject
            if max_x_value(state, ctx.ai_player, x_manacost, Some(object_id)) != 0 =>
        {
            ZeroCastVerdict::Discourage
        }
        verdict => verdict,
    };

    // The commitment itself can be the payoff (prowess, Blood Artist).
    if verdict == ZeroCastVerdict::Discourage && cast_may_fire_trigger(state, object_id) {
        return None;
    }

    // Board-wide affordability sweep LAST, only for genuine no-op-at-X=0 payoffs
    // at the root. `max_x_value` already caps X to what the caster can legally
    // pay (CR 601.2b/f), so max ≥ 1 means the ramp path (`XValuePolicy`) handles
    // it — don't gate.
    let x_can_only_be_zero = match &ctx.candidate.action {
        GameAction::ActivateAbility { .. } => {
            max_x_value(state, ctx.ai_player, x_manacost, Some(object_id)) == 0
        }
        _ => spell_x_can_only_be_zero(
            state,
            ctx.ai_player,
            state.objects.get(&object_id)?,
            x_manacost,
            verdict,
        ),
    };
    if !x_can_only_be_zero {
        return None;
    }

    let reason = PolicyReason::new(reason).with_fact("max_x", 0);
    Some(match verdict {
        ZeroCastVerdict::Reject => PolicyVerdict::reject(reason),
        ZeroCastVerdict::Discourage => {
            PolicyVerdict::critical(x_reference::X_ZERO_WASTE_PENALTY, reason)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cast_facts::cast_facts_for_object;
    use crate::config::AiConfig;
    use crate::context::AiContext;
    use crate::policies::context::SearchDepth;
    use engine::ai_support::{ActionMetadata, AiDecisionContext, CandidateAction, TacticalClass};
    use engine::game::zones::create_object;
    use engine::types::ability::{
        AbilityCondition, ChooseOneOfKind, CommanderOwnership, Comparator, ContinuousModification,
        Duration, FilterProp, ModalChoice, ModalSelectionCondition, ModalSelectionConstraint,
        OpponentMayScope, QuantityExpr, QuantityRef, ReplacementDefinition, StaticCondition,
        StaticDefinition, TargetFilter, TypedFilter,
    };
    use engine::types::card_type::CoreType;
    use engine::types::counter::CounterType;
    use engine::types::game_state::{GameState, WaitingFor};
    use engine::types::identifiers::{CardId, ObjectId, TrackedSetId};
    use engine::types::keywords::Keyword;
    use engine::types::mana::{ManaCost, ManaPipId, ManaType, ManaUnit};
    use engine::types::replacements::ReplacementEvent;
    use engine::types::zones::Zone;
    use std::sync::Arc;

    const AI: PlayerId = PlayerId(0);
    const OPP: PlayerId = PlayerId(1);

    // --- fixture builders -------------------------------------------------

    fn x_expr() -> QuantityExpr {
        QuantityExpr::Ref {
            qty: QuantityRef::Variable {
                name: "X".to_string(),
            },
        }
    }

    fn x_only_cost() -> AbilityCost {
        AbilityCost::Mana {
            cost: ManaCost::Cost {
                shards: vec![ManaCostShard::X],
                generic: 0,
            },
        }
    }

    fn x_bb_manacost() -> ManaCost {
        ManaCost::Cost {
            shards: vec![ManaCostShard::X, ManaCostShard::Black, ManaCostShard::Black],
            generic: 0,
        }
    }

    fn colorless_unit() -> ManaUnit {
        ManaUnit {
            color: ManaType::Colorless,
            source_id: ObjectId(0),
            pip_id: ManaPipId(0),
            supertype: None,
            source_could_produce_two_or_more_colors: false,
            restrictions: Vec::new(),
            grants: Vec::new(),
            expiry: None,
        }
    }

    fn add_pool(state: &mut GameState, player: PlayerId, count: usize) {
        for _ in 0..count {
            state.players[player.0 as usize]
                .mana_pool
                .add(colorless_unit());
        }
    }

    fn add_blue_pool(state: &mut GameState, player: PlayerId, count: usize) {
        for _ in 0..count {
            let mut unit = colorless_unit();
            unit.color = ManaType::Blue;
            state.players[player.0 as usize].mana_pool.add(unit);
        }
    }

    fn base_state() -> GameState {
        let mut state = GameState::new_two_player(42);
        state.active_player = AI;
        state.priority_player = AI;
        state
    }

    /// Battlefield object carrying a single activated ability.
    fn activated_source(state: &mut GameState, name: &str, ability: AbilityDefinition) -> ObjectId {
        let id = create_object(
            state,
            CardId(next_id()),
            AI,
            name.to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Enchantment);
        *Arc::make_mut(&mut obj.abilities) = vec![ability];
        id
    }

    /// Hand object representing an {X}-cost spell with the given spell ability.
    fn spell_source(
        state: &mut GameState,
        name: &str,
        ability: AbilityDefinition,
        mana_cost: ManaCost,
    ) -> (ObjectId, CardId) {
        let card_id = CardId(next_id());
        let id = create_object(state, card_id, AI, name.to_string(), Zone::Hand);
        let obj = state.objects.get_mut(&id).unwrap();
        obj.mana_cost = mana_cost;
        *Arc::make_mut(&mut obj.abilities) = vec![ability];
        (id, card_id)
    }

    fn activated(effect: Effect, cost: AbilityCost) -> AbilityDefinition {
        let mut ability = AbilityDefinition::new(AbilityKind::Activated, effect);
        ability.cost = Some(cost);
        ability
    }

    fn spell(effect: Effect) -> AbilityDefinition {
        AbilityDefinition::new(AbilityKind::Spell, effect)
    }

    /// Scryfall's Drown in Dreams shape: `{X}{2}{U}`, a spell-level modal with
    /// one draw-X root and one mill-(twice X) root. The object-level `ModalChoice`
    /// is deliberate: mode roots are separate Spell definitions, not an embedded
    /// `ChooseOneOf` effect.
    fn drown_in_dreams_source(state: &mut GameState) -> (ObjectId, CardId) {
        let card_id = CardId(next_id());
        let id = create_object(
            state,
            card_id,
            AI,
            "Drown in Dreams".to_string(),
            Zone::Hand,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.mana_cost = ManaCost::Cost {
            shards: vec![ManaCostShard::X, ManaCostShard::Blue],
            generic: 2,
        };
        obj.card_types.core_types.push(CoreType::Instant);
        *Arc::make_mut(&mut obj.abilities) = vec![
            spell(Effect::Draw {
                count: x_expr(),
                target: TargetFilter::Player,
            }),
            spell(Effect::Mill {
                count: QuantityExpr::Multiply {
                    factor: 2,
                    inner: Box::new(x_expr()),
                },
                target: TargetFilter::Player,
                destination: Zone::Graveyard,
                position: engine::types::ability::LibraryPosition::Top,
            }),
        ];
        obj.modal = Some(ModalChoice {
            min_choices: 1,
            max_choices: 1,
            mode_count: 2,
            constraints: vec![ModalSelectionConstraint::ConditionalMaxChoices {
                condition: ModalSelectionCondition::Static {
                    condition: StaticCondition::ControlsCommander {
                        ownership: CommanderOwnership::Any,
                    },
                },
                max_choices: 2,
                otherwise_max_choices: 1,
            }],
            ..ModalChoice::default()
        });
        (id, card_id)
    }

    fn modal_x_spell_source(
        state: &mut GameState,
        name: &str,
        modes: Vec<AbilityDefinition>,
    ) -> (ObjectId, CardId) {
        let card_id = CardId(next_id());
        let id = create_object(state, card_id, AI, name.to_string(), Zone::Hand);
        let obj = state.objects.get_mut(&id).unwrap();
        obj.mana_cost = ManaCost::Cost {
            shards: vec![ManaCostShard::X],
            generic: 0,
        };
        obj.card_types.core_types.push(CoreType::Sorcery);
        let mode_count = modes.len();
        *Arc::make_mut(&mut obj.abilities) = modes;
        obj.modal = Some(ModalChoice {
            min_choices: 1,
            max_choices: 1,
            mode_count,
            ..ModalChoice::default()
        });
        (id, card_id)
    }

    fn draw_previous_amount() -> AbilityDefinition {
        spell(Effect::Draw {
            count: QuantityExpr::Ref {
                qty: QuantityRef::PreviousEffectAmount {
                    channel: engine::types::ability::DamageChannel::Total,
                    aggregate: engine::types::ability::AggregateFunction::Sum,
                },
            },
            target: TargetFilter::Controller,
        })
    }

    fn next_id() -> u64 {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(5000);
        COUNTER.fetch_add(1, Ordering::Relaxed)
    }

    // --- Exsanguinate real AST: LoseLife{X} + GainLife{PreviousEffectAmount} --

    fn exsanguinate_ability() -> AbilityDefinition {
        let mut ability = spell(Effect::LoseLife {
            amount: x_expr(),
            target: None,
        });
        ability.sub_ability = Some(Box::new(spell(Effect::GainLife {
            amount: QuantityExpr::Ref {
                qty: QuantityRef::PreviousEffectAmount {
                    channel: engine::types::ability::DamageChannel::Total,
                    aggregate: engine::types::ability::AggregateFunction::Sum,
                },
            },
            player: TargetFilter::Controller,
        })));
        ability
    }

    fn helix_ability() -> AbilityDefinition {
        activated(
            Effect::PutCounter {
                counter_type: CounterType::Generic("tower".to_string()),
                count: x_expr(),
                target: TargetFilter::SelfRef,
            },
            x_only_cost(),
        )
    }

    // Mirror Entity: {X}: creatures you control become X/X (dynamic P/T via
    // CostXPaid) and gain all creature types.
    fn mirror_entity_ability() -> AbilityDefinition {
        let cost_x_paid = || QuantityExpr::Ref {
            qty: QuantityRef::CostXPaid,
        };
        let static_def = StaticDefinition::continuous()
            .affected(TargetFilter::Typed(
                TypedFilter::creature().controller(ControllerRef::You),
            ))
            .modifications(vec![
                ContinuousModification::SetPowerDynamic {
                    value: cost_x_paid(),
                },
                ContinuousModification::SetToughnessDynamic {
                    value: cost_x_paid(),
                },
                ContinuousModification::AddAllCreatureTypes,
            ]);
        activated(
            Effect::GenericEffect {
                static_abilities: vec![static_def],
                duration: Some(Duration::UntilEndOfTurn),
                target: None,
                end_cost: None,
            },
            x_only_cost(),
        )
    }

    // Day of Black Sun: GenericEffect granting RemoveAllAbilities over an
    // X-filtered subject (mana value X or less), then Destroy those creatures.
    fn day_of_black_sun_ability() -> AbilityDefinition {
        let static_def = StaticDefinition::continuous()
            .affected(TargetFilter::Typed(TypedFilter::creature().properties(
                vec![FilterProp::Cmc {
                    comparator: Comparator::LE,
                    value: x_expr(),
                }],
            )))
            .modifications(vec![ContinuousModification::RemoveAllAbilities]);
        let mut ability = spell(Effect::GenericEffect {
            static_abilities: vec![static_def],
            duration: Some(Duration::UntilEndOfTurn),
            target: None,
            end_cost: None,
        });
        ability.sub_ability = Some(Box::new(spell(Effect::Destroy {
            target: TargetFilter::TrackedSet {
                id: TrackedSetId(0),
            },
            cant_regenerate: false,
        })));
        ability
    }

    /// Hangarback-shape ETB-X-counter creature: `{X}{X}` Artifact Creature that
    /// "enters with X +1/+1 counters on it", modeled (per the
    /// `spell_object_references_x` doc) as a `Moved`→`Battlefield` `SelfRef`
    /// self-replacement whose execute puts X `+1/+1` counters. The X payoff
    /// lives OUTSIDE the resolving spell ability, so it is recognized via
    /// `object_level_x` (the spell-object scan), the branch no other cast test
    /// reaches.
    ///
    /// The synthetic `NoOp` spell ability deliberately selects the spell-residual
    /// branch. Printed creatures without a spell ability use the separate zero-counter forecast.
    fn etb_x_counter_creature(state: &mut GameState) -> (ObjectId, CardId) {
        let card_id = CardId(next_id());
        let id = create_object(
            state,
            card_id,
            AI,
            "Hangarback Walker".to_string(),
            Zone::Hand,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.mana_cost = ManaCost::Cost {
            shards: vec![ManaCostShard::X, ManaCostShard::X],
            generic: 0,
        };
        obj.card_types.core_types.push(CoreType::Artifact);
        obj.card_types.core_types.push(CoreType::Creature);
        *Arc::make_mut(&mut obj.abilities) = vec![spell(Effect::NoOp)];
        obj.replacement_definitions.push(
            ReplacementDefinition::new(ReplacementEvent::Moved)
                .execute(AbilityDefinition::new(
                    AbilityKind::Spell,
                    Effect::PutCounter {
                        counter_type: CounterType::Plus1Plus1,
                        count: x_expr(),
                        target: TargetFilter::SelfRef,
                    },
                ))
                .valid_card(TargetFilter::SelfRef)
                .destination_zone(Zone::Battlefield),
        );
        (id, card_id)
    }

    // --- context / verdict helpers ---------------------------------------

    fn verdict_for_activate(state: &GameState, source_id: ObjectId) -> PolicyVerdict {
        let candidate = CandidateAction {
            action: GameAction::ActivateAbility {
                source_id,
                ability_index: 0,
                payment_mode: engine::types::game_state::CastPaymentMode::Auto,
            },
            metadata: ActionMetadata::for_actor(Some(AI), TacticalClass::Ability),
        };
        verdict_for(state, candidate, SearchDepth::Root)
    }

    fn verdict_for_cast(state: &GameState, object_id: ObjectId, card_id: CardId) -> PolicyVerdict {
        let candidate = CandidateAction {
            action: GameAction::CastSpell {
                object_id,
                card_id,
                targets: Vec::new(),
                payment_mode: engine::types::game_state::CastPaymentMode::Auto,
            },
            metadata: ActionMetadata::for_actor(Some(AI), TacticalClass::Spell),
        };
        verdict_for(state, candidate, SearchDepth::Root)
    }

    /// Like [`verdict_for_cast`] but populates the `PolicyContext::cast_facts`
    /// field with the real [`cast_facts_for_object`] (the constructor
    /// production uses), so the gate walks the `Some(facts)` branch of
    /// `payoff_effects_and_x_ref` from a genuinely populated `CastFacts` rather
    /// than the lazily-rebuilt path or the `None` fallback.
    fn verdict_for_cast_with_facts(
        state: &GameState,
        object_id: ObjectId,
        card_id: CardId,
    ) -> PolicyVerdict {
        let facts = cast_facts_for_object(state.objects.get(&object_id).expect("cast object"));
        let candidate = CandidateAction {
            action: GameAction::CastSpell {
                object_id,
                card_id,
                targets: Vec::new(),
                payment_mode: engine::types::game_state::CastPaymentMode::Auto,
            },
            metadata: ActionMetadata::for_actor(Some(AI), TacticalClass::Spell),
        };
        let config = AiConfig::default();
        let context = AiContext::empty(&config.weights);
        let decision = AiDecisionContext {
            waiting_for: WaitingFor::Priority { player: AI },
            candidates: Vec::new(),
        };
        let ctx = PolicyContext {
            state,
            decision: &decision,
            candidate: &candidate,
            ai_player: AI,
            config: &config,
            context: &context,
            cast_facts: Some(facts),
            search_depth: SearchDepth::Root,
        };
        XCastGatePolicy.verdict(&ctx)
    }

    /// Activation verdict at a caller-chosen search depth — lets a test drive the
    /// identical fixture at both `Root` and `Lookahead` to prove the depth guard
    /// is the sole cause of a verdict flip.
    fn verdict_for_activate_at(
        state: &GameState,
        source_id: ObjectId,
        search_depth: SearchDepth,
    ) -> PolicyVerdict {
        let candidate = CandidateAction {
            action: GameAction::ActivateAbility {
                source_id,
                ability_index: 0,
                payment_mode: engine::types::game_state::CastPaymentMode::Auto,
            },
            metadata: ActionMetadata::for_actor(Some(AI), TacticalClass::Ability),
        };
        verdict_for(state, candidate, search_depth)
    }

    fn verdict_for(
        state: &GameState,
        candidate: CandidateAction,
        search_depth: SearchDepth,
    ) -> PolicyVerdict {
        let config = AiConfig::default();
        let context = AiContext::empty(&config.weights);
        let decision = AiDecisionContext {
            waiting_for: WaitingFor::Priority { player: AI },
            candidates: Vec::new(),
        };
        let ctx = PolicyContext {
            state,
            decision: &decision,
            candidate: &candidate,
            ai_player: AI,
            config: &config,
            context: &context,
            cast_facts: None,
            search_depth,
        };
        XCastGatePolicy.verdict(&ctx)
    }

    fn assert_reject(verdict: &PolicyVerdict, kind: &str) {
        match verdict {
            PolicyVerdict::Reject { reason } => assert_eq!(reason.kind, kind, "reject kind"),
            PolicyVerdict::Score { delta, reason } => panic!(
                "expected reject {kind}, got Score {{ delta: {delta}, kind: {} }}",
                reason.kind
            ),
        }
    }

    fn assert_not_reject(verdict: &PolicyVerdict) {
        assert!(
            matches!(verdict, PolicyVerdict::Score { .. }),
            "expected a non-reject (neutral) verdict, got {verdict:?}"
        );
    }

    // --- Helix Pinnacle: detector-based gate (HIGH) -----------------------

    #[test]
    fn helix_pinnacle_max_x_zero_rejected() {
        // {X}: put X tower counters on ~, with no mana → max X = 0. Discriminating:
        // the reason is `x_cast_zero_no_op`, driven by the PutCounter-X detector.
        // An `appraise_benefit`-delegating gate would NOT reject (Helix's
        // beneficial self-counter is non-trivial), so a Reject here proves the
        // detector-based gate, not a triviality delegation.
        let mut state = base_state();
        let source = activated_source(&mut state, "Helix Pinnacle", helix_ability());
        assert_reject(&verdict_for_activate(&state, source), "x_cast_zero_no_op");
    }

    #[test]
    fn helix_pinnacle_lookahead_returns_neutral() {
        // The fix, discriminating: the IDENTICAL zero-mana Helix fixture that
        // `helix_pinnacle_max_x_zero_rejected` rejects at `Root` must return a
        // neutral (non-reject) verdict at `Lookahead`. Same inputs, opposite
        // verdicts, differing ONLY in `search_depth` — so the depth guard is the
        // sole cause. Reverting the `if !ctx.at_root() { return None; }` first line
        // of `gate_rejects` makes this reject (the board sweep runs, max_x=0, the
        // PutCounter-X payoff is a no-op) → `assert_not_reject` fails.
        //
        // Non-vacuous: the paired Root-reject test proves the fixture reaches the
        // real gate arm (genuine {X} no-op payoff), so neutrality here is caused by
        // depth, not by an upstream short-circuit (non-{X} cost, wrong action, etc.).
        let mut state = base_state();
        let source = activated_source(&mut state, "Helix Pinnacle", helix_ability());
        assert_not_reject(&verdict_for_activate_at(
            &state,
            source,
            SearchDepth::Lookahead,
        ));
    }

    #[test]
    fn helix_pinnacle_max_x_one_not_rejected() {
        // Reach-guard: one mana available → max X = 1 → the ramp handles it, the
        // gate stands down (proves the gate keys on live affordability, not on
        // {X}-presence).
        let mut state = base_state();
        let source = activated_source(&mut state, "Helix Pinnacle", helix_ability());
        add_pool(&mut state, AI, 1);
        assert_not_reject(&verdict_for_activate(&state, source));
    }

    // --- Exsanguinate: chain-relative residual, THREE states (v3) ---------

    #[test]
    fn exsanguinate_max_x_zero_rejected_healthy() {
        let mut state = base_state();
        let (obj, card) = spell_source(
            &mut state,
            "Exsanguinate",
            exsanguinate_ability(),
            x_bb_manacost(),
        );
        assert_reject(&verdict_for_cast(&state, obj, card), "x_cast_zero_no_op");
    }

    #[test]
    fn exsanguinate_max_x_zero_rejected_life_critical() {
        // Without the chain-aware handling, a low-life AI treats
        // GainLife{PreviousEffectAmount} as a non-trivial residual (self_cost's
        // GainLife arm is non-trivial when life-critical) and does NOT gate. The
        // chain-relative branch keeps it gated.
        let mut state = base_state();
        state.players[AI.0 as usize].life = 3; // ai_life_critical (<= 5)
        let (obj, card) = spell_source(
            &mut state,
            "Exsanguinate",
            exsanguinate_ability(),
            x_bb_manacost(),
        );
        assert_reject(&verdict_for_cast(&state, obj, card), "x_cast_zero_no_op");
    }

    #[test]
    fn exsanguinate_max_x_zero_rejected_stale_last_effect_amount() {
        // A stale `last_effect_amount` above the lifegain ceiling would make the
        // GainLife residual resolve non-trivially through the shared residual
        // classifier. The
        // chain-relative branch short-circuits that path, so it stays gated.
        let mut state = base_state();
        state.last_effect_amount = Some(10); // > TRIVIAL_LIFEGAIN_CEILING
        let (obj, card) = spell_source(
            &mut state,
            "Exsanguinate",
            exsanguinate_ability(),
            x_bb_manacost(),
        );
        assert_reject(&verdict_for_cast(&state, obj, card), "x_cast_zero_no_op");
    }

    #[test]
    fn exsanguinate_max_x_one_not_rejected() {
        // Reach-guard: {X}{B}{B} with three mana → max X = 1 → not gated.
        let mut state = base_state();
        let (obj, card) = spell_source(
            &mut state,
            "Exsanguinate",
            exsanguinate_ability(),
            x_bb_manacost(),
        );
        add_pool(&mut state, AI, 3);
        assert_not_reject(&verdict_for_cast(&state, obj, card));
    }

    // --- Interleaved-chain negative: prev_was_x resets (guards over-gating) --

    #[test]
    fn interleaved_fixed_gain_then_prev_amount_not_gated() {
        // LoseLife{X}, GainLife{Fixed 5}, Draw{PreviousEffectAmount}: the draw's
        // PreviousEffectAmount is 5 (from the fixed gain), NOT X. The fixed
        // GainLife{5} is a meaningful non-X residual (> the lifegain ceiling), so
        // the gate stands down. Reverting the immediate-predecessor reset (treating
        // "any prior X" as latching) would wrongly gate this.
        let mut state = base_state();
        let mut ability = spell(Effect::LoseLife {
            amount: x_expr(),
            target: None,
        });
        let mut draw = spell(Effect::Draw {
            count: QuantityExpr::Ref {
                qty: QuantityRef::PreviousEffectAmount {
                    channel: engine::types::ability::DamageChannel::Total,
                    aggregate: engine::types::ability::AggregateFunction::Sum,
                },
            },
            target: TargetFilter::Controller,
        });
        // (draw is the tail; gain is the middle)
        draw.sub_ability = None;
        let mut gain = spell(Effect::GainLife {
            amount: QuantityExpr::Fixed { value: 5 },
            player: TargetFilter::Controller,
        });
        gain.sub_ability = Some(Box::new(draw));
        ability.sub_ability = Some(Box::new(gain));
        let (obj, card) = spell_source(&mut state, "Interleaved", ability, x_bb_manacost());
        assert_not_reject(&verdict_for_cast(&state, obj, card));
    }

    // --- Fixed-payoff {X}: references_any_x requirement (MEDIUM-HIGH) ------

    #[test]
    fn fixed_generic_keyword_grant_not_gated() {
        // {X} ability whose only payoff is a FIXED non-X keyword grant (GenericEffect
        // AddKeyword). The shared residual classifier treats it as trivial, but
        // references_any_x is
        // false → the gate stands down. Reverting the references_any_x requirement
        // (gate whenever all effects are trivial) would REJECT this.
        let mut state = base_state();
        let static_def = StaticDefinition::continuous()
            .affected(TargetFilter::SelfRef)
            .modifications(vec![ContinuousModification::AddKeyword {
                keyword: Keyword::Flying,
            }]);
        let ability = activated(
            Effect::GenericEffect {
                static_abilities: vec![static_def],
                duration: Some(Duration::UntilEndOfTurn),
                target: None,
                end_cost: None,
            },
            x_only_cost(),
        );
        let source = activated_source(&mut state, "Fixed Grant", ability);
        assert_not_reject(&verdict_for_activate(&state, source));
    }

    #[test]
    fn x_referencing_rider_now_gated() {
        // Positive reach-guard for the row above: with the rider's count referencing
        // X (Draw{X} standing in for Token{Variable X} to avoid a 16-field Token
        // literal — same references_any_x flip via the count-X arm), the gate now
        // rejects. Proves the fixed-payoff stand-down is not vacuous.
        let mut state = base_state();
        let ability = activated(
            Effect::Draw {
                count: x_expr(),
                target: TargetFilter::Controller,
            },
            x_only_cost(),
        );
        let source = activated_source(&mut state, "X Draw", ability);
        assert_reject(&verdict_for_activate(&state, source), "x_cast_zero_no_op");
    }

    // --- RC1: Mirror Entity (CostXPaid) + Day of Black Sun (filter-CMC-X) --

    #[test]
    fn mirror_entity_max_x_zero_rejected() {
        // Reaches the gate only via RC1: the GenericEffect-static arm of
        // effect_references_x + expr_references_chosen_x recognising CostXPaid in
        // SetPowerDynamic. Reverting either arm makes references_any_x false → not
        // gated → this Reject fails. Gating avoids wiping the AI's board to 0/0.
        let mut state = base_state();
        let source = activated_source(&mut state, "Mirror Entity", mirror_entity_ability());
        assert_reject(&verdict_for_activate(&state, source), "x_cast_zero_no_op");
    }

    #[test]
    fn mirror_entity_max_x_one_not_rejected() {
        let mut state = base_state();
        let source = activated_source(&mut state, "Mirror Entity", mirror_entity_ability());
        add_pool(&mut state, AI, 1);
        assert_not_reject(&verdict_for_activate(&state, source));
    }

    #[test]
    fn day_of_black_sun_max_x_zero_rejected() {
        // Reaches the gate only via RC1: the GenericEffect-static arm +
        // target_filter_references_x recognising FilterProp::Cmc{LE, X} in the
        // granted static's AFFECTED subject filter. At X=0 the symmetric −X/−X wipe
        // (here modeled as RemoveAllAbilities + Destroy of the empty X-filtered set)
        // is a no-op. Reverting the affected-filter walk makes references_any_x false.
        let mut state = base_state();
        let (obj, card) = spell_source(
            &mut state,
            "Day of Black Sun",
            day_of_black_sun_ability(),
            x_bb_manacost(),
        );
        assert_reject(&verdict_for_cast(&state, obj, card), "x_cast_zero_no_op");
    }

    // --- Non-{X} cost: cheap short-circuit, never gated -------------------

    #[test]
    fn non_x_cost_activation_not_gated() {
        // A fixed-cost activated ability (no {X} shard) short-circuits to None
        // before the affordability sweep — the gate only ever fires on {X} costs.
        let mut state = base_state();
        let ability = activated(
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
            AbilityCost::Mana {
                cost: ManaCost::generic(2),
            },
        );
        let source = activated_source(&mut state, "Fixed Draw", ability);
        assert_not_reject(&verdict_for_activate(&state, source));
    }

    // --- Multi-Spell-ability guard: conservative stand-down ---------------

    #[test]
    fn multi_spell_ability_object_not_gated() {
        // Two Spell abilities on one object → we cannot know which resolves; the
        // conservative guard declines to gate even at max X = 0.
        let mut state = base_state();
        let card_id = CardId(next_id());
        let id = create_object(&mut state, card_id, AI, "Twin".to_string(), Zone::Hand);
        {
            let obj = state.objects.get_mut(&id).unwrap();
            obj.mana_cost = x_bb_manacost();
            *Arc::make_mut(&mut obj.abilities) = vec![
                spell(Effect::LoseLife {
                    amount: x_expr(),
                    target: None,
                }),
                spell(Effect::GainLife {
                    amount: x_expr(),
                    player: TargetFilter::Controller,
                }),
            ];
        }
        assert_not_reject(&verdict_for_cast(&state, id, card_id));
        let _ = OPP;
    }

    // --- ETB-X-counter creature: object_level_x + Some(cast_facts) branch ---

    #[test]
    fn x_counter_forecast_stops_before_standing_auto_pass_on_death_trigger() {
        use engine::database::CardDatabase;
        use engine::game::scenario::{GameScenario, P0, P1};
        use engine::game::scenario_db::GameScenarioDbExt;
        use engine::types::game_state::{CastPaymentMode, PriorityPassingMode, StackEntryKind};
        use engine::types::phase::Phase;

        let db = CardDatabase::from_integration_fixture_cached().unwrap();
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.add_real_card(P1, "Vedalken Orrery", Zone::Battlefield, &db);
        let id = scenario.add_real_card(P1, "Hangarback Walker", Zone::Hand, &db);
        let mut runner = scenario.build();
        runner.act(GameAction::PassPriority).unwrap();
        let mode = GameAction::pick_priority_passing_mode(
            runner.state(),
            P0,
            PriorityPassingMode::AutoPass,
        );
        engine::game::engine::apply(runner.state_mut(), P0, mode).unwrap();
        let state = runner.state();
        assert_eq!(state.active_player, P0);
        assert!(matches!(
            state.waiting_for,
            WaitingFor::Priority { player: P1 }
        ));
        let decision = AiDecisionContext {
            waiting_for: state.waiting_for.clone(),
            candidates: engine::ai_support::candidate_actions(state),
        };
        let cast = decision.candidates.iter().find(|c| matches!(c.action,
            GameAction::CastSpell { object_id, payment_mode: CastPaymentMode::Auto, .. } if object_id == id
        )).expect("Orrery permits casting Walker on the opponent's turn");
        let config = AiConfig::default();
        let ctx = PolicyContext {
            state,
            decision: &decision,
            candidate: cast,
            ai_player: P1,
            config: &config,
            context: &AiContext::empty(&config.weights),
            cast_facts: None,
            search_depth: SearchDepth::Root,
        };
        assert_reject(&XCastGatePolicy.verdict(&ctx), "x_cast_zero_dies");
        let board = forecast_zero_cast(&ctx, id).expect("zero cast settles");
        // CR 117.3b + CR 603.3: The active player gets first priority with the death trigger pending.
        assert!(matches!(
            board.waiting_for,
            WaitingFor::Priority { player: P0 }
        ));
        assert_eq!(board.stack.len(), 1);
        assert_eq!(board.stack[0].source_id, id);
        assert!(matches!(
            board.stack[0].kind,
            StackEntryKind::TriggeredAbility { .. }
        ));
        assert_eq!(
            state.priority_passing_mode(P0),
            PriorityPassingMode::AutoPass
        );
    }

    #[test]
    fn x_counter_creature_forecast_is_root_only() {
        use engine::database::CardDatabase;
        use engine::game::scenario::GameScenario;
        use engine::game::scenario_db::GameScenarioDbExt;
        use engine::types::phase::Phase;

        let db = CardDatabase::from_integration_fixture_cached().unwrap();
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let id = scenario.add_real_card(AI, "Walking Ballista", Zone::Hand, &db);
        let runner = scenario.build();
        let state = runner.state();
        let cast = engine::ai_support::candidate_actions(state)
            .into_iter()
            .find(
                |c| matches!(c.action, GameAction::CastSpell { object_id, .. } if object_id == id),
            )
            .expect("issued Ballista cast");
        assert_reject(
            &verdict_for(state, cast.clone(), SearchDepth::Root),
            "x_cast_zero_dies",
        );
        assert_not_reject(&verdict_for(state, cast, SearchDepth::Lookahead));
    }

    #[test]
    fn etb_x_counter_creature_max_x_zero_abstains_for_unmodeled_residual() {
        // A Hangarback-shape {X}{X} creature that "enters with X +1/+1 counters"
        // via a Moved→Battlefield SelfRef replacement. At max X = 0 it would
        // enter as a 0/0 and die immediately. The object-level X reference is
        // detected, but the residual replacement is unmodeled, so the gate must
        // conservatively abstain rather than reject the cast.
        //
        // This fixture exercises object-level X detection in the spell-residual
        // branch and verifies conservative abstention.
        let mut state = base_state();
        let (obj, card) = etb_x_counter_creature(&mut state);

        // Verify by construction that this drives the Some(facts) branch and
        // object_level_x, not the None fallback:
        // - the ETB replacement is an immediate self-replacement, so the real
        //   CastFacts (the constructor production uses) carries it, and the
        //   Some(facts) arm sources effects from `immediate_replacements`;
        // - `spell_object_references_x` sees the object-level X, so
        //   `object_level_x` is true.
        let facts = cast_facts_for_object(state.objects.get(&obj).unwrap());
        assert_eq!(
            facts.immediate_replacements.len(),
            1,
            "the ETB replacement must be an immediate self-replacement so the \
             Some(cast_facts) branch sources it"
        );
        assert!(
            x_reference::spell_object_references_x(&state, obj),
            "object_level_x must be true — the X lives on the spell object's \
             replacement, not its spell-ability effect"
        );

        assert_not_reject(&verdict_for_cast_with_facts(&state, obj, card));
    }

    #[test]
    fn etb_x_counter_creature_max_x_one_not_rejected() {
        // Reach-guard for the row above: two mana → max X = 1 → the creature
        // enters as a 1/1, a real body, so the gate stands down (proves the
        // X=0 rejection is not vacuous). `max_x_value != 0` short-circuits
        // before the payoff walk even runs.
        let mut state = base_state();
        let (obj, card) = etb_x_counter_creature(&mut state);
        add_pool(&mut state, AI, 2);
        assert_not_reject(&verdict_for_cast_with_facts(&state, obj, card));
    }

    // --- Drown in Dreams: spell-level modal roots (Discord #1544805279936282634) ---
    #[test]
    fn modal_root_with_x_filtered_fixed_scalar_fails_open() {
        let state = base_state();
        let mut root = spell(Effect::Draw {
            count: x_expr(),
            target: TargetFilter::Controller,
        });
        root.sub_ability = Some(Box::new(spell(Effect::PutCounter {
            counter_type: CounterType::Generic("tower".to_string()),
            count: QuantityExpr::Fixed { value: 0 },
            target: TargetFilter::Typed(TypedFilter::creature().properties(vec![
                FilterProp::Cmc {
                    comparator: Comparator::LE,
                    value: x_expr(),
                },
            ])),
        })));

        assert_eq!(
            prove_spell_root_at_x_zero(&mut StackForecast::new(&state), AI, ObjectId(0), &root),
            (XDependency::XDependent, ZeroProof::Unknown),
            "an X reference outside the scalar payload must prevent a modal veto"
        );
    }

    #[test]
    fn drown_in_dreams_modal_x_zero_rejected() {
        let mut state = base_state();
        let (object, card) = drown_in_dreams_source(&mut state);

        assert_reject(&verdict_for_cast(&state, object, card), "x_cast_zero_no_op");
    }

    #[test]
    fn drown_in_dreams_modal_x_one_is_not_rejected() {
        let mut state = base_state();
        let (object, card) = drown_in_dreams_source(&mut state);
        add_pool(&mut state, AI, 3);
        add_blue_pool(&mut state, AI, 1);

        assert_not_reject(&verdict_for_cast(&state, object, card));
    }

    #[test]
    fn modal_previous_amount_cannot_cross_mode_boundaries() {
        let mut state = base_state();
        let (object, card) = modal_x_spell_source(
            &mut state,
            "Cross-mode previous amount",
            vec![
                spell(Effect::Draw {
                    count: x_expr(),
                    target: TargetFilter::Controller,
                }),
                draw_previous_amount(),
            ],
        );

        assert_not_reject(&verdict_for_cast(&state, object, card));
    }

    #[test]
    fn modal_same_chain_mandatory_previous_amount_is_proven_zero() {
        let mut state = base_state();
        let mut first = spell(Effect::Draw {
            count: x_expr(),
            target: TargetFilter::Controller,
        });
        first.sub_ability = Some(Box::new(draw_previous_amount()));
        let (object, card) =
            modal_x_spell_source(&mut state, "Same-chain previous amount", vec![first]);

        assert_reject(&verdict_for_cast(&state, object, card), "x_cast_zero_no_op");
    }

    #[test]
    fn modal_optional_or_conditional_predecessor_clears_previous_amount_provenance() {
        let make_mode = |mut predecessor: AbilityDefinition| {
            predecessor.sub_ability = Some(Box::new(draw_previous_amount()));
            predecessor
        };

        let variants = [
            make_mode({
                let mut ability = spell(Effect::Draw {
                    count: x_expr(),
                    target: TargetFilter::Controller,
                });
                ability.optional = true;
                ability
            }),
            make_mode({
                let mut ability = spell(Effect::Draw {
                    count: x_expr(),
                    target: TargetFilter::Controller,
                });
                ability.optional_for = Some(OpponentMayScope::AnyOpponent);
                ability
            }),
            make_mode({
                let mut ability = spell(Effect::Draw {
                    count: x_expr(),
                    target: TargetFilter::Controller,
                });
                ability.optional_player = Some(TargetFilter::Any);
                ability
            }),
            make_mode({
                let mut ability = spell(Effect::Draw {
                    count: x_expr(),
                    target: TargetFilter::Controller,
                });
                ability.condition = Some(AbilityCondition::IsYourTurn);
                ability
            }),
        ];

        for mode in variants {
            let mut state = base_state();
            let (object, card) =
                modal_x_spell_source(&mut state, "Optional predecessor", vec![mode]);
            assert_not_reject(&verdict_for_cast(&state, object, card));
        }
    }

    #[test]
    fn modal_wrapped_previous_amount_fails_open() {
        let previous = || QuantityExpr::Ref {
            qty: QuantityRef::PreviousEffectAmount {
                channel: engine::types::ability::DamageChannel::Total,
                aggregate: engine::types::ability::AggregateFunction::Sum,
            },
        };
        let wrapped = [
            QuantityExpr::Offset {
                inner: Box::new(previous()),
                offset: 1,
            },
            QuantityExpr::Sum {
                exprs: vec![previous(), QuantityExpr::Fixed { value: 1 }],
            },
            QuantityExpr::Max {
                exprs: vec![previous(), QuantityExpr::Fixed { value: 1 }],
            },
        ];

        for count in wrapped {
            let mut state = base_state();
            let mut first = spell(Effect::Draw {
                count: x_expr(),
                target: TargetFilter::Controller,
            });
            first.sub_ability = Some(Box::new(spell(Effect::Draw {
                count,
                target: TargetFilter::Controller,
            })));
            let (object, card) =
                modal_x_spell_source(&mut state, "Wrapped previous amount", vec![first]);
            assert_not_reject(&verdict_for_cast(&state, object, card));
        }
    }

    #[test]
    fn modal_x_plus_one_is_meaningful_at_zero() {
        let mut state = base_state();
        let (object, card) = modal_x_spell_source(
            &mut state,
            "X plus one",
            vec![spell(Effect::Draw {
                count: QuantityExpr::Offset {
                    inner: Box::new(x_expr()),
                    offset: 1,
                },
                target: TargetFilter::Controller,
            })],
        );

        assert_not_reject(&verdict_for_cast(&state, object, card));
    }

    #[test]
    fn modal_mixed_fixed_mode_and_embedded_choice_fail_open() {
        let mut state = base_state();
        let (mixed_object, mixed_card) = modal_x_spell_source(
            &mut state,
            "Mixed fixed mode",
            vec![
                spell(Effect::Draw {
                    count: x_expr(),
                    target: TargetFilter::Controller,
                }),
                spell(Effect::Draw {
                    count: QuantityExpr::Fixed { value: 1 },
                    target: TargetFilter::Controller,
                }),
            ],
        );
        assert_not_reject(&verdict_for_cast(&state, mixed_object, mixed_card));

        let (choice_object, choice_card) = modal_x_spell_source(
            &mut state,
            "Embedded choice",
            vec![spell(Effect::ChooseOneOf {
                chooser: Default::default(),
                branches: vec![spell(Effect::Draw {
                    count: x_expr(),
                    target: TargetFilter::Controller,
                })],
                kind: ChooseOneOfKind::Ordinary,
            })],
        );
        assert_not_reject(&verdict_for_cast(&state, choice_object, choice_card));
    }

    #[test]
    fn modal_extra_object_level_payoff_fails_open() {
        let mut state = base_state();
        let (object, card) = drown_in_dreams_source(&mut state);
        state
            .objects
            .get_mut(&object)
            .unwrap()
            .static_definitions
            .push(StaticDefinition::continuous());

        assert_not_reject(&verdict_for_cast(&state, object, card));
    }

    // --- created-token placement: X sized by the placement (CR 107.3) ------

    use crate::policies::tests::created_token_placement_parity::{
        declarative_token_with_counters, effect_chain, imperative_token_then_placement,
        last_created_placement, token_effect,
    };
    use engine::types::ability::SubAbilityLink;

    fn with_x_cost(mut ability: AbilityDefinition) -> AbilityDefinition {
        ability.cost = Some(x_only_cost());
        ability
    }

    fn imperative_x_token(kind: AbilityKind) -> AbilityDefinition {
        imperative_token_then_placement(
            kind,
            SubAbilityLink::ContinuationStep,
            (0, 0),
            CounterType::Plus1Plus1,
            x_expr(),
        )
    }

    fn fractal_summoning_cost() -> ManaCost {
        ManaCost::Cost {
            shards: vec![
                ManaCostShard::X,
                ManaCostShard::GreenBlue,
                ManaCostShard::GreenBlue,
            ],
            generic: 0,
        }
    }

    /// A 0/0 token with X counters at X = 0 dies to CR 704.5f, so with max X = 0
    /// the activation is a no-op, in the imperative shape as in the declarative.
    #[test]
    fn created_token_with_x_placement_max_x_zero_rejected() {
        let mut state = base_state();
        let source = activated_source(
            &mut state,
            "Berta",
            with_x_cost(imperative_x_token(AbilityKind::Activated)),
        );
        assert_reject(&verdict_for_activate(&state, source), "x_cast_zero_no_op");

        // Reach guard: one mana makes X = 1 affordable.
        add_pool(&mut state, AI, 1);
        assert_not_reject(&verdict_for_activate(&state, source));

        // BASE pin: the declarative twin rejects the same way.
        let mut state = base_state();
        let source = activated_source(
            &mut state,
            "Berta",
            with_x_cost(declarative_token_with_counters(
                AbilityKind::Activated,
                (0, 0),
                CounterType::Plus1Plus1,
                x_expr(),
            )),
        );
        assert_reject(&verdict_for_activate(&state, source), "x_cast_zero_no_op");
    }

    /// The spell form, through the populated `CastFacts` production builds.
    #[test]
    fn created_token_with_x_placement_spell_max_x_zero_rejected() {
        let mut state = base_state();
        let (obj, card) = spell_source(
            &mut state,
            "Fractal Summoning",
            imperative_x_token(AbilityKind::Spell),
            fractal_summoning_cost(),
        );
        assert_reject(
            &verdict_for_cast_with_facts(&state, obj, card),
            "x_cast_zero_no_op",
        );
    }

    /// Parity of the chain-relative carry: `LoseLife { X }` then a token sized
    /// by `PreviousEffectAmount` reads the same in both representations.
    #[test]
    fn previous_amount_sized_token_matches_its_declarative_twin() {
        let previous = || QuantityExpr::Ref {
            qty: QuantityRef::PreviousEffectAmount {
                channel: engine::types::ability::DamageChannel::Total,
                aggregate: engine::types::ability::AggregateFunction::Sum,
            },
        };
        let lose_life = || Effect::LoseLife {
            amount: x_expr(),
            target: None,
        };
        let imperative = effect_chain(
            AbilityKind::Activated,
            SubAbilityLink::ContinuationStep,
            vec![
                lose_life(),
                token_effect(0, 0, vec![]),
                last_created_placement(CounterType::Plus1Plus1, previous()),
            ],
        );
        let declarative = effect_chain(
            AbilityKind::Activated,
            SubAbilityLink::ContinuationStep,
            vec![
                lose_life(),
                token_effect(0, 0, vec![(CounterType::Plus1Plus1, previous())]),
            ],
        );
        for ability in [imperative, declarative] {
            let mut state = base_state();
            let source = activated_source(&mut state, "Drain Maker", with_x_cost(ability));
            assert_reject(&verdict_for_activate(&state, source), "x_cast_zero_no_op");
        }
    }

    /// Hostiles: an X placement on an existing creature does not size the
    /// `Token` (which stays an unmodeled residual), and an X placement in the
    /// "otherwise" leg of a root `Token` never resolves after it (CR 608.2c).
    #[test]
    fn unpaired_x_placements_do_not_size_the_token() {
        let typed = with_x_cost(effect_chain(
            AbilityKind::Activated,
            SubAbilityLink::ContinuationStep,
            vec![
                token_effect(0, 0, vec![]),
                Effect::PutCounter {
                    counter_type: CounterType::Plus1Plus1,
                    count: x_expr(),
                    target: TargetFilter::Typed(TypedFilter::creature()),
                },
            ],
        ));
        let mut otherwise = with_x_cost(AbilityDefinition::new(
            AbilityKind::Activated,
            token_effect(0, 0, vec![]),
        ));
        otherwise.condition = Some(AbilityCondition::IsYourTurn);
        otherwise.else_ability = Some(Box::new(AbilityDefinition::new(
            AbilityKind::Spell,
            last_created_placement(CounterType::Plus1Plus1, x_expr()),
        )));
        for ability in [typed, otherwise] {
            let mut state = base_state();
            let source = activated_source(&mut state, "Hostile", ability);
            assert_not_reject(&verdict_for_activate(&state, source));
        }
    }
}
