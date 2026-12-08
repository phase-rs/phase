use std::ops::ControlFlow;

use nom::branch::alt;
use nom::bytes::complete::{tag, take_till1, take_until};
use nom::character::complete::{multispace0, multispace1, satisfy};
use nom::combinator::{
    all_consuming, eof, map, map_opt, map_parser, not, opt, peek, recognize, rest, value, verify,
};
use nom::multi::many0;
use nom::sequence::{delimited, pair, preceded, terminated};
use nom::Parser;

use super::super::oracle_nom::bridge::{nom_on_lower, nom_parse_lower, split_once_on_lower};
use super::super::oracle_nom::duration::{
    parse_duration, parse_for_as_long_as_condition, parse_until_source_exiles_another_card_body,
};
use super::super::oracle_nom::enters_under::{
    parse_control_clause, parse_leading_control_clause, ControlClausePossessor,
};
use super::super::oracle_nom::error::{oracle_err, OracleError, OracleResult};
use super::super::oracle_nom::primitives as nom_primitives;
use super::super::oracle_nom::quantity as nom_quantity;
use super::super::oracle_nom::target::{
    parse_declared_target_prefix, parse_return_to_hand_destination,
};
use super::super::oracle_quantity::{
    parse_cda_quantity, parse_cda_quantity_with_context, parse_event_context_quantity,
    parse_event_context_quantity_with_context, parse_for_each_clause, parse_for_each_clause_expr,
    parse_for_each_clause_expr_with_context, parse_for_each_grouped_clause_expr,
    parse_for_each_short_of_clause_expr, parse_player_attribute_attr_clause, parse_quantity_ref,
};
use super::super::oracle_target::{
    parse_bare_was_dealt_damage_suffix, parse_block_history_clause,
    parse_controller_predicate_leaves, parse_except_for_qualified_subset, parse_target,
    parse_target_with_ctx, parse_target_with_syntax, parse_that_clause_suffix,
    parse_type_phrase_folding, parse_type_phrase_folding_with_ctx, TargetSyntax,
};
use super::super::oracle_util::{
    parse_comparator_prefix, parse_count_expr, parse_count_expr_combinator, strip_after, TextPair,
};
use super::gap_diagnosis::clause_gap_unimplemented;
use crate::parser::oracle_ir::ast::*;
use crate::parser::oracle_ir::context::{HeadWindowProbe, ParseContext, PlayerAntecedents};
use crate::parser::oracle_ir::diagnostic::OracleDiagnostic;
use crate::parser::oracle_ir::effect_chain::{
    AcceptingPlayerBinding, ClauseIr, EffectChainIr, RepeatCount,
};
use crate::types::ability::AttackRelationReading;
use crate::types::ability::{
    AbilityCondition, AbilityCost, AbilityDefinition, AbilityKind, AggregateFunction,
    AttackSubject, CardTypeSetSource, CastCostModifier, CastFromZoneDriver,
    CastPermissionConstraint, CastingPermission, ChoiceType, CoinFlipRun, CombatHistoryScope,
    Comparator, ConjureSource, ContinuousEffectOnset, ContinuousModification, ControllerRef,
    CountBinding, DamageChannel, DamageSource, DelayedTriggerCondition, Duration, Effect,
    EffectScope, ExiledSpellRider, FilterProp, GameRestriction, LibraryPosition,
    LingeringCastBudget, MultiTargetSpec, NameStickerSet, ObjectProperty, ObjectScope,
    PermissionGrantee, PlayerFilter, PlayerRelation, PreventionAmount, PreventionScope,
    PropertyAggregate, PtValue, QuantityExpr, QuantityRef, RepeatForTiming, RestrictionPlayerScope,
    RestrictionScope, RoundingMode, SpellStackToGraveyardReplacement, StaticCondition,
    StaticDefinition, SubAbilityLink, TargetChoiceTiming, TargetFilter, TargetSelectionMode,
    TokenCreationMember, TypeFilter, TypedFilter,
};
use crate::types::ability_visit::nodes_mut::visit_ability_def;
use crate::types::ability_visit::DefinitionNodeMut;
use crate::types::counter::CounterType;
use crate::types::game_state_kinds::{DistributionUnit, TargetSelectionConstraint};
use crate::types::phase::Phase;
use crate::types::statics::{CostModifyMode, StaticMode};
use crate::types::zones::{EtbTapState, Zone};

// Parse-phase functions from the parent module (oracle_effect/mod.rs).
// These are private to oracle_effect but accessible here as a descendant module.
use super::subject;
use super::{
    declared_player_controller_ref, each_target_filter_mut, has_typed_target,
    is_broadcast_population_filter, parse_effect_clause, parse_event_context_ref_with_ctx,
    parse_for_each_object_copy_parts, refine_damage_target_remainder, replace_player_anaphor,
    scan_contains_phrase, target_filter_controller_ref, ParsedEffectClause,
};
use crate::types::ability::filter_contains_filter_prop;
use crate::types::ability::generic_effect_population_filter;

pub(super) fn rewrite_player_anaphor_targets_in_definition(def: &mut AbilityDefinition) {
    replace_player_anaphor(def.effect.as_mut(), || TargetFilter::ParentTarget);
    if let Some(sub) = def.sub_ability.as_deref_mut() {
        rewrite_player_anaphor_targets_in_definition(sub);
    }
    if let Some(else_ability) = def.else_ability.as_deref_mut() {
        rewrite_player_anaphor_targets_in_definition(else_ability);
    }
}

/// CR 115.10a + CR 120.1 + CR 120.3: Ghyrson-style "that permanent or player"
/// is a non-target damage recipient bound to the raw `DamageDealt.target`.
/// Keep this local to single-source DealDamage lowering so generic event-context
/// refs and EachTarget/EachSource damage stay object-only.
fn parse_damage_event_target_recipient<'a>(
    input: &'a str,
    ctx: &ParseContext,
) -> Option<(TargetFilter, &'a str)> {
    if !ctx.in_trigger {
        return None;
    }
    let lower = input.to_lowercase();
    nom_on_lower(input, &lower, |i| {
        value(
            TargetFilter::EventTarget,
            alt((
                tag::<_, _, OracleError<'_>>("that permanent or player"),
                tag("that permanent or a player"),
            )),
        )
        .parse(i)
    })
}

/// CR 608.2c: True when an ability's primary effect acts on the ability's own
/// source permanent (`TargetFilter::SelfRef`). Self-targeting "If <self status>,
/// A on it. Otherwise, B it." abilities (Repeat Offender) lower the "if" body's
/// "it" to `SelfRef`, which the runtime resolves to `source_id`; the "otherwise"
/// body's "it" is the SAME anaphor (the source), so — applying the rules of
/// English to the whole text (CR 608.2c) — it must resolve the same way.
pub(super) fn definition_targets_self_source(def: &AbilityDefinition) -> bool {
    matches!(def.effect.target_filter(), Some(TargetFilter::SelfRef))
}

/// CR 608.2c: True when a `QuantityExpr` is a bare reference to the
/// immediately-preceding instruction's amount (`EventContextAmount`) — the
/// runtime binding for the "that much" / "that many" anaphor. Used to detect a
/// dangling "that much" in an else branch whose antecedent instruction is
/// skipped on that branch.
fn is_event_context_amount(expr: &QuantityExpr) -> bool {
    matches!(
        expr,
        QuantityExpr::Ref {
            qty: QuantityRef::EventContextAmount
        }
    )
}

/// CR 608.2c: A "stable" antecedent amount is one whose resolution does NOT
/// depend on which conditional branch ran — i.e. it is bound to an object or
/// fixed value established before the branch (e.g. the revealed card's mana
/// value, `ObjectManaValue { Demonstrative }`), not the per-instruction
/// `EventContextAmount` channel. Only such an amount may be propagated into an
/// else branch's "that much" anaphor.
pub(super) fn is_stable_branch_amount(expr: &QuantityExpr) -> bool {
    !is_event_context_amount(expr)
}

/// CR 608.2c: Replace every `EventContextAmount` reference in an else-branch
/// definition tree with the stable antecedent amount `stable`. Applied when the
/// gated ("if") clause's magnitude is a stable quantity (e.g. the revealed
/// card's mana value) and the else branch's "that much" anaphor would otherwise
/// read the per-instruction `EventContextAmount` channel — which is 0 on the
/// else branch because the antecedent instruction was skipped (Caustic Bronco:
/// "You lose life equal to that card's mana value if ~ isn't saddled. Otherwise,
/// each opponent loses that much life."). "That much" refers to the SAME printed
/// quantity as the if branch, so it must resolve to that stable amount on both
/// branches. Recurses through `count_expr` plus `sub_ability` / `else_ability`.
pub(super) fn rewrite_else_event_context_to_stable(
    def: &mut AbilityDefinition,
    stable: &QuantityExpr,
) {
    if let Some(expr) = def.effect.count_expr_mut() {
        if is_event_context_amount(expr) {
            *expr = stable.clone();
        }
    }
    if let Some(sub) = def.sub_ability.as_deref_mut() {
        rewrite_else_event_context_to_stable(sub, stable);
    }
    if let Some(else_ability) = def.else_ability.as_deref_mut() {
        rewrite_else_event_context_to_stable(else_ability, stable);
    }
}

/// CR 608.2c: Rewrite an anaphoric `TargetFilter::ParentTarget` to
/// `TargetFilter::SelfRef` throughout an else-branch definition tree. Used when
/// the gated ("if") clause acts on the source (`SelfRef`) but the lowered
/// else-branch defaulted its "it" anaphor to `ParentTarget`. For a self-targeting
/// activated ability that announces no chosen target, `ParentTarget` resolves
/// against an empty target list (a no-op); the antecedent of the else's "it" is
/// the same source the "if" body acted on, so `SelfRef` is the correct binding
/// (the runtime rewrites `SelfRef` to `source_id`). Only `ParentTarget` is
/// rewritten — every other anaphor (already-resolved targets, `LastCreated`,
/// player anaphors) is left untouched.
pub(super) fn rewrite_else_parent_target_to_self_ref(def: &mut AbilityDefinition) {
    each_target_filter_mut(def.effect.as_mut(), &mut |filter| {
        if matches!(filter, TargetFilter::ParentTarget) {
            *filter = TargetFilter::SelfRef;
        }
    });
    if let Some(sub) = def.sub_ability.as_deref_mut() {
        rewrite_else_parent_target_to_self_ref(sub);
    }
    if let Some(else_ability) = def.else_ability.as_deref_mut() {
        rewrite_else_parent_target_to_self_ref(else_ability);
    }
}

/// CR 608.2c + CR 608.2b: A chained tap/untap anaphor ("untap him"/"untap it")
/// inherits its referent from the active antecedent. When the source itself
/// (`SelfRef` — The Incredible Hulk: "put a +1/+1 counter on him ... untap him")
/// is the active antecedent, a chained single-permanent `SetTapState` whose target
/// lowered to the `ParentTarget` anaphor refers to the source, so rewrite it to
/// `SelfRef` (the runtime then binds it to `source_id`).
///
/// The active antecedent is carried DOWN the sub-ability chain, so an intervening
/// instruction that introduces NO new permanent referent ("... You gain 2 life.
/// Untap him." / Hulk's extra-phase rider) does not break the rewrite — the
/// immediate-child-only earlier version silently no-op'd those. It is reset only
/// when an effect establishes a NEW OBJECT antecedent: a non-`SelfRef`,
/// non-player-scoped target ("destroy target creature. Untap it." — "it" is the
/// creature, not the source). Targetless and player-directed effects (life gain,
/// extra phases, draws) leave the permanent antecedent intact.
///
/// A head with a real or *optional* target (Tyvar Kell: "...up to one target Elf.
/// Untap it.") is NOT `SelfRef`, so its anaphor stays `ParentTarget`: it binds the
/// chosen target, and a DECLINED optional target leaves the target list empty so
/// the sub correctly does nothing (CR 608.2b — the anaphor has no referent).
///
/// Sibling of [`rewrite_else_parent_target_to_self_ref`] for the `sub_ability`
/// chain. Must run at lowering time: by resolution the discriminator is erased
/// (both Hulk and a declined-optional anaphor reach the resolver with the same
/// empty target list), so the head's subject filter — visible only here — is the
/// only thing that tells them apart. Scope is restricted to `Single` (the
/// anaphoric singular) — `All` ("untap all ...") is a population filter.
pub(super) fn patch_self_ref_head_tap_anaphor(def: &mut AbilityDefinition) {
    fn walk(def: &mut AbilityDefinition, carried_self_ref: bool) {
        // Update the active permanent antecedent for THIS node, then apply it to
        // the immediate chained sub before recursing further down the chain.
        let active_self_ref = match def.effect.target_filter() {
            Some(TargetFilter::SelfRef) => true,
            // A new object antecedent (target creature/permanent/...) takes over.
            Some(filter) if !target_filter_is_player_scoped(filter) => false,
            // Player-directed (life/phase/draw) or targetless effects introduce no
            // permanent referent — carry the antecedent through unchanged.
            _ => carried_self_ref,
        };
        if let Some(sub) = def.sub_ability.as_deref_mut() {
            if active_self_ref {
                if let Effect::SetTapState {
                    target: target @ TargetFilter::ParentTarget,
                    scope: EffectScope::Single,
                    ..
                } = sub.effect.as_mut()
                {
                    *target = TargetFilter::SelfRef;
                }
            }
            walk(sub, active_self_ref);
        }
    }
    walk(def, false);
}

/// CR 608.2c: After a head that FREEZES a broadcast population, a chained
/// "then untap them" continuation refers to that population (Lulu, Loyal
/// Hollyphant; Jeskai Ascendancy, issue #6857). Phase-trigger bodies carry
/// `ctx.subject = Any`, so `resolve_it_pronoun` wrongly binds "them" to
/// `SelfRef` (the trigger source), and a spell body defaults it to
/// `ParentTarget`. Rewrite to `TrackedSet(0)` so the runtime binds the
/// published population via `affected_objects_from_events`. Sibling of
/// [`patch_self_ref_head_tap_anaphor`] for the population-head / plural-anaphor
/// polarity.
pub(super) fn patch_population_head_tap_anaphor(def: &mut AbilityDefinition) {
    /// CR 608.2c + CR 611.2c: heads that freeze a broadcast population at
    /// resolution and publish it as the chain tracked set. Mirrors the
    /// publishers in `game/effects/mod.rs::affected_objects_from_events`:
    ///   * `PutCounterAll` -> `CounterAdded` events (CR 122.1 — counters are
    ///     the signal for THIS leg only)          (Lulu, The Fifth Doctor)
    ///   * `PumpAll`       -> `pump::pump_all_affected_objects` (issue #6857)
    ///   * `GenericEffect` -> filter re-enumeration            (issue #6682)
    ///
    /// The broadcast test is `is_broadcast_population_filter`, NOT the
    /// runtime's `generic_effect_affected_uses_inherited_targets`: the latter
    /// does not exclude `SelfRef`, and using it here would rewrite self-scoped
    /// grants whose `SelfRef`/`ParentTarget` tail is already correct.
    fn is_population_publisher(effect: &Effect) -> bool {
        match effect {
            Effect::PutCounterAll { target, .. } | Effect::PumpAll { target, .. } => {
                is_broadcast_population_filter(target)
            }
            // Same authority the runtime publish arm selects with, so a head can
            // never be routed here and then declined there (or vice versa).
            Effect::GenericEffect {
                static_abilities,
                target,
                ..
            } => generic_effect_population_filter(target.as_ref(), static_abilities)
                .is_some_and(is_broadcast_population_filter),
            _ => false,
        }
    }

    fn walk(def: &mut AbilityDefinition, carried_population: bool) {
        let active_population = if is_population_publisher(&def.effect) {
            true
        } else {
            match def.effect.target_filter() {
                Some(filter) if !target_filter_is_player_scoped(filter) => false,
                _ => carried_population,
            }
        };
        if let Some(sub) = def.sub_ability.as_deref_mut() {
            if active_population {
                if let Effect::SetTapState {
                    target,
                    scope: EffectScope::Single,
                    ..
                } = sub.effect.as_mut()
                {
                    // CR 608.2c: under a broadcast-population head the anaphor's
                    // antecedent is that frozen population, whichever resolver
                    // produced the placeholder — the spell-body default
                    // `ParentTarget` (`oracle_target::resolve_pronoun_target`),
                    // the self-subject trigger default `SelfRef`, or the
                    // named-subject trigger default `TriggeringSource`
                    // (`oracle_effect::resolve_it_pronoun`). All three name a
                    // SINGLE referent, and a head that has just frozen a
                    // population is the only live antecedent, so all three
                    // rebind to the published set. `scope: Single` stays in the
                    // pattern above: a mass "untap all …" is a population filter
                    // in its own right, not an anaphor.
                    if matches!(
                        target,
                        TargetFilter::SelfRef
                            | TargetFilter::ParentTarget
                            | TargetFilter::TriggeringSource
                    ) {
                        *target = TargetFilter::TrackedSet {
                            id: crate::types::identifiers::TrackedSetId(0),
                        };
                    }
                }
            }
            walk(sub, active_population);
        }
    }
    walk(def, false);
}

/// CR 608.2c: After a "choose a card …" interactive selection, the chained
/// "… {remove|put} that many counters {from|on} it" continuation's "it" refers to
/// the chosen card. The standalone continuation clause lowers its "it" anaphor to
/// `TargetFilter::SelfRef` (the chain split gives it no parser subject), which the
/// counter resolver would bind to the ability's source object instead of the
/// chosen card. When such a clause is the `sub_ability` of an
/// `Effect::ChooseFromZone`, rebind its target to `ParentTarget` so it inherits
/// the chosen object the `ChooseFromZoneChoice` handler installs as the
/// continuation's target. Amy Pond: "choose a suspended card you own and remove
/// that many time counters from it". `ChooseFromZone` exposes no other object
/// referent, so the rebind is general across the whole "choose a card, then
/// counters {on|from} it" class. Sibling of `patch_self_ref_head_tap_anaphor`.
pub(super) fn patch_choose_from_zone_counter_continuation_target(def: &mut AbilityDefinition) {
    let mut cursor: &mut AbilityDefinition = def;
    loop {
        if matches!(&*cursor.effect, Effect::ChooseFromZone { .. }) {
            if let Some(sub) = cursor.sub_ability.as_deref_mut() {
                match &mut *sub.effect {
                    Effect::RemoveCounter { target, .. } | Effect::PutCounter { target, .. }
                        if matches!(target, TargetFilter::SelfRef) =>
                    {
                        *target = TargetFilter::ParentTarget;
                    }
                    _ => {}
                }
            }
        }
        match cursor.sub_ability.as_deref_mut() {
            Some(next) => cursor = next,
            None => break,
        }
    }
}

/// CR 601.2c + CR 608.2c: Guard a reflexive-target rider against a *declined*
/// optional antecedent target. When an ability declares a variable number of
/// targets that may be zero — "destroy **up to one** target creature"
/// (`multi_target.min_is_fixed_zero()`, CR 601.2c) — and chains a conditional
/// rider whose condition anaphors that target ("**if that creature** wasn't
/// dealt damage this turn, its controller draws two cards"), declining the
/// target leaves the rider's `TargetMatchesFilter` with no antecedent. At
/// runtime that condition falls back to the trigger source (effects/mod.rs), so
/// a `Not`-wrapped rider wrongly fires. Conjoining the rider condition with
/// `HasObjectTarget` (`And{[HasObjectTarget, existing]}`) suppresses the rider
/// when no object target was chosen, while leaving the chosen-target case
/// unchanged (the conjunct is trivially true).
///
/// The optional-target context is threaded DOWN the chain via an inner `walk`: a node
/// whose own `multi_target` is `None` inherits its parent's optionality, so a
/// rider nested deeper than the immediate `sub_ability` — or hanging off an
/// `else_ability` — is still gated against the declined PARENT target (CR 608.2c:
/// read the whole text; the anaphor binds the parent's chosen target, not the
/// intervening instruction). A node that declares its OWN targets establishes a
/// NEW antecedent and recomputes optionality from its own `multi_target`, so a
/// mandatory intervening target (always present) does NOT spuriously gate a rider
/// that anaphors it. Both `sub_ability` and `else_ability` conditions are gated.
///
/// Class-level (Faller's Faithful, Sunpearl Kirin, Zephyr Sentinel, Rescue //
/// Pepper Potts), both polarities. No-op for mandatory-single-target
/// antecedents: those carry `multi_target == None` at the head with no optional
/// ancestor, so optionality is false and the wrapper is never applied. Idempotent
/// — an already-wrapped `And{..}` is not itself a reflexive-target condition, so
/// re-lowering does not double-wrap.
pub(super) fn gate_reflexive_rider_on_declined_optional_target(def: &mut AbilityDefinition) {
    // CR 601.2c + CR 608.2c: wrap a child's reflexive-target rider so a declined
    // optional antecedent target suppresses it; a non-reflexive condition (or no
    // condition) is left untouched.
    fn gate_child_condition(child: &mut AbilityDefinition) {
        if let Some(existing) = child.condition.take() {
            if is_reflexive_target_condition(&existing) {
                child.condition = Some(AbilityCondition::And {
                    conditions: vec![AbilityCondition::HasObjectTarget, existing],
                });
            } else {
                child.condition = Some(existing);
            }
        }
    }
    // Carry the parent's optional-target context down the chain; a node that
    // declares its own targets establishes a NEW antecedent and recomputes it.
    fn walk(def: &mut AbilityDefinition, parent_optional: bool) {
        let optional_here = match def.multi_target.as_ref() {
            Some(mt) => mt.min_is_fixed_zero(),
            None => parent_optional,
        };
        if optional_here {
            if let Some(sub) = def.sub_ability.as_deref_mut() {
                gate_child_condition(sub);
            }
            if let Some(els) = def.else_ability.as_deref_mut() {
                gate_child_condition(els);
            }
        }
        if let Some(sub) = def.sub_ability.as_deref_mut() {
            walk(sub, optional_here);
        }
        if let Some(els) = def.else_ability.as_deref_mut() {
            walk(els, optional_here);
        }
    }
    walk(def, false);
}

/// CR 608.2c: A reflexive-target condition reads the parent's chosen target via
/// an anaphor ("that creature"/"it"/"that much"), so a declined optional target
/// leaves it without an antecedent. `TargetMatchesFilter` (current/LKI target
/// match) and `PreviousEffectAmount` ("that much") are the affected shapes, in
/// either polarity (`Not`-wrapped).
fn is_reflexive_target_condition(cond: &AbilityCondition) -> bool {
    match cond {
        AbilityCondition::TargetMatchesFilter { .. }
        | AbilityCondition::PreviousEffectAmount { .. } => true,
        AbilityCondition::Not { condition } => is_reflexive_target_condition(condition),
        _ => false,
    }
}

/// CR 608.2c: True for `TargetFilter`s that refer to a PLAYER (or set of players),
/// which therefore do NOT establish a new permanent antecedent for a chained
/// tap/untap "him"/"it" anaphor (see [`patch_self_ref_head_tap_anaphor`]).
///
/// Deliberately a NON-exhaustive allow-list: any unlisted filter is treated as a
/// potential new object antecedent, which only ever STOPS a rewrite (leaving the
/// anaphor as `ParentTarget` — the pre-fix behavior), never causes a wrong-object
/// untap. So an omission is safe; a false inclusion would not be, which is why
/// only unambiguously player-referencing variants are listed.
fn target_filter_is_player_scoped(filter: &TargetFilter) -> bool {
    matches!(
        filter,
        TargetFilter::Player
            | TargetFilter::Controller
            | TargetFilter::AllPlayers
            | TargetFilter::DefendingPlayer { .. }
            | TargetFilter::ScopedPlayer
            | TargetFilter::TriggeringPlayer
            | TargetFilter::OriginalController
            | TargetFilter::SourceChosenPlayer
            | TargetFilter::ParentTargetController
            | TargetFilter::ParentTargetOwner
            | TargetFilter::TriggeringSpellController
            | TargetFilter::TriggeringSpellOwner
            | TargetFilter::TriggeringSourceController
            | TargetFilter::EventTargetController
            | TargetFilter::PostReplacementSourceController
            | TargetFilter::SpecificPlayer { .. }
    )
}

#[cfg(test)]
mod gate_reflexive_rider_tests {
    use super::*;

    /// "if that creature wasn't dealt damage this turn" — the reflexive-target
    /// rider shape (`Not{TargetMatchesFilter{use_lki}}`) that anaphors the parent's
    /// chosen target.
    fn reflexive_rider() -> AbilityCondition {
        AbilityCondition::Not {
            condition: Box::new(AbilityCondition::TargetMatchesFilter {
                filter: TargetFilter::Typed(
                    TypedFilter::default().properties(vec![FilterProp::WasDealtDamageThisTurn]),
                ),
                use_lki: true,
                subject_slot: None,
                subject: ObjectScope::Target,
            }),
        }
    }

    fn draw_effect() -> Effect {
        Effect::Draw {
            count: QuantityExpr::Fixed { value: 2 },
            target: TargetFilter::ParentTargetController,
        }
    }

    /// Leaf rider node carrying `condition`.
    fn leaf_with_condition(condition: AbilityCondition) -> Box<AbilityDefinition> {
        let mut def = AbilityDefinition::new(AbilityKind::Spell, draw_effect());
        def.condition = Some(condition);
        Box::new(def)
    }

    /// A head that declares an OPTIONAL "up to one" target (`min_is_fixed_zero()`).
    fn optional_head() -> AbilityDefinition {
        let mut def = AbilityDefinition::new(AbilityKind::Spell, draw_effect());
        def.multi_target = Some(MultiTargetSpec::up_to(QuantityExpr::Fixed { value: 1 }));
        def
    }

    /// True iff `condition` is the gated form `And{[HasObjectTarget, reflexive_rider]}`.
    fn is_gated(condition: &Option<AbilityCondition>) -> bool {
        matches!(
            condition,
            Some(AbilityCondition::And { conditions })
                if conditions.as_slice()
                    == [AbilityCondition::HasObjectTarget, reflexive_rider()]
        )
    }

    /// Baseline: the immediate `sub_ability` rider under an optional head is gated.
    /// (Passes under both the old direct-child code and the threaded fix.)
    #[test]
    fn direct_rider_under_optional_head_is_gated() {
        let mut head = optional_head();
        head.sub_ability = Some(leaf_with_condition(reflexive_rider()));

        gate_reflexive_rider_on_declined_optional_target(&mut head);

        let sub = head.sub_ability.as_ref().unwrap();
        assert!(
            is_gated(&sub.condition),
            "direct rider must be gated: {:?}",
            sub.condition
        );
    }

    /// DISCRIMINATOR (nested): head[up to one] → sub1[own `multi_target == None`,
    /// non-reflexive `IsYourTurn`] → sub2[reflexive rider]. The rider is two levels
    /// below the optional antecedent. The fix threads the parent's optionality
    /// through sub1 (which declares no own target), so sub2 is gated; the
    /// intervening non-reflexive condition is left untouched. REVERT-PROBE: the old
    /// direct-child recursion recomputes optionality from sub1's own `multi_target`
    /// (`None` → false), so sub2 is NOT gated and this assertion fails.
    #[test]
    fn nested_deeper_rider_under_optional_head_is_gated() {
        let mut sub1 = AbilityDefinition::new(AbilityKind::Spell, draw_effect());
        sub1.condition = Some(AbilityCondition::IsYourTurn);
        sub1.sub_ability = Some(leaf_with_condition(reflexive_rider()));
        let mut head = optional_head();
        head.sub_ability = Some(Box::new(sub1));

        gate_reflexive_rider_on_declined_optional_target(&mut head);

        let sub1 = head.sub_ability.as_ref().unwrap();
        assert_eq!(
            sub1.condition,
            Some(AbilityCondition::IsYourTurn),
            "intervening non-reflexive condition must be left untouched"
        );
        let sub2 = sub1.sub_ability.as_ref().unwrap();
        assert!(
            is_gated(&sub2.condition),
            "deeper rider must be gated with HasObjectTarget (bug: old code lost the guard here): {:?}",
            sub2.condition
        );
    }

    /// DISCRIMINATOR (else): head[up to one] → else_ability[reflexive rider]. The
    /// fix gates the else branch's own reflexive condition. REVERT-PROBE: the old
    /// code only gated `sub_ability` and never touched `else_ability`, so this
    /// assertion fails.
    #[test]
    fn else_branch_rider_under_optional_head_is_gated() {
        let mut head = optional_head();
        head.else_ability = Some(leaf_with_condition(reflexive_rider()));

        gate_reflexive_rider_on_declined_optional_target(&mut head);

        let els = head.else_ability.as_ref().unwrap();
        assert!(
            is_gated(&els.condition),
            "else-branch rider must be gated: {:?}",
            els.condition
        );
    }

    /// NEGATIVE (new mandatory antecedent): head[up to one] → sub1[own EXACT(1)
    /// target — a NEW, always-present antecedent] → sub2[reflexive rider]. sub2's
    /// "that creature" anaphors sub1's mandatory target, which is never declined, so
    /// the rider must NOT be gated. Guards against a naive fix that threads the
    /// parent's optionality unconditionally past a node that establishes its own
    /// target.
    #[test]
    fn mandatory_intervening_target_does_not_gate_deeper_rider() {
        let mut sub1 = AbilityDefinition::new(AbilityKind::Spell, draw_effect());
        sub1.multi_target = Some(MultiTargetSpec::exact(QuantityExpr::Fixed { value: 1 }));
        sub1.sub_ability = Some(leaf_with_condition(reflexive_rider()));
        let mut head = optional_head();
        head.sub_ability = Some(Box::new(sub1));

        gate_reflexive_rider_on_declined_optional_target(&mut head);

        let sub2 = head
            .sub_ability
            .as_ref()
            .unwrap()
            .sub_ability
            .as_ref()
            .unwrap();
        assert_eq!(
            sub2.condition,
            Some(reflexive_rider()),
            "rider under a mandatory own-target antecedent must NOT be gated"
        );
    }

    /// NO-OP: a mandatory single-target head (`multi_target == Some(exact(1))`,
    /// `min_is_fixed_zero()` false, no optional ancestor) does not gate its rider —
    /// the 7 clean S01 mandatory cards are unaffected.
    #[test]
    fn mandatory_head_does_not_gate_rider() {
        let mut head = AbilityDefinition::new(AbilityKind::Spell, draw_effect());
        head.multi_target = Some(MultiTargetSpec::exact(QuantityExpr::Fixed { value: 1 }));
        head.sub_ability = Some(leaf_with_condition(reflexive_rider()));

        gate_reflexive_rider_on_declined_optional_target(&mut head);

        let sub = head.sub_ability.as_ref().unwrap();
        assert_eq!(
            sub.condition,
            Some(reflexive_rider()),
            "mandatory single-target head must not wrap its rider"
        );
    }

    /// NO-OP: a non-reflexive condition under an optional head is left untouched
    /// (the gate only wraps reflexive-target riders).
    #[test]
    fn non_reflexive_rider_under_optional_head_untouched() {
        let mut head = optional_head();
        head.sub_ability = Some(leaf_with_condition(AbilityCondition::IsYourTurn));

        gate_reflexive_rider_on_declined_optional_target(&mut head);

        let sub = head.sub_ability.as_ref().unwrap();
        assert_eq!(
            sub.condition,
            Some(AbilityCondition::IsYourTurn),
            "non-reflexive condition must be left untouched"
        );
    }
}

#[cfg(test)]
mod self_ref_tap_anaphor_tests {
    use super::*;
    use crate::types::ability::TapStateChange;

    /// Builds a `PutCounter{head_target}` head with a chained
    /// `SetTapState{ParentTarget, scope}` untap sub — the shape every chained
    /// tap/untap anaphor lowers to.
    fn put_counter_all_then_untap_chain(head_target: TargetFilter) -> AbilityDefinition {
        let mut def = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::PutCounterAll {
                counter_type: CounterType::Plus1Plus1,
                count: QuantityExpr::Fixed { value: 1 },
                target: head_target,
            },
        );
        def.sub_ability = Some(Box::new(AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::SetTapState {
                target: TargetFilter::SelfRef,
                scope: EffectScope::Single,
                state: TapStateChange::Untap,
            },
        )));
        def
    }

    fn put_counter_then_untap_chain(
        head_target: TargetFilter,
        sub_scope: EffectScope,
    ) -> AbilityDefinition {
        let mut def = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::PutCounter {
                counter_type: CounterType::Plus1Plus1,
                count: QuantityExpr::Fixed { value: 1 },
                target: head_target,
            },
        );
        def.sub_ability = Some(Box::new(AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::SetTapState {
                target: TargetFilter::ParentTarget,
                scope: sub_scope,
                state: TapStateChange::Untap,
            },
        )));
        def
    }

    // CR 608.2c: a chained "untap him" anaphor after a `SelfRef`-subject head (The
    // Incredible Hulk: "put a +1/+1 counter on him ... untap him") refers to the
    // source, so the patch rewrites its `ParentTarget` to `SelfRef`.
    #[test]
    fn self_ref_head_tap_anaphor_rewrites_to_self_ref() {
        let mut def = put_counter_then_untap_chain(TargetFilter::SelfRef, EffectScope::Single);
        patch_self_ref_head_tap_anaphor(&mut def);
        let sub = def.sub_ability.expect("sub-ability");
        assert!(
            matches!(
                &*sub.effect,
                Effect::SetTapState {
                    target: TargetFilter::SelfRef,
                    ..
                }
            ),
            "SelfRef-head anaphor must be rewritten to SelfRef, got {:?}",
            sub.effect
        );
    }

    // CR 608.2b: a head with a real/optional target (Tyvar Kell "...up to one
    // target Elf. Untap it.") is NOT `SelfRef`, so the anaphor MUST stay
    // `ParentTarget` — it binds the chosen target, and a declined optional target
    // leaves the target list empty so the sub no-ops. This is exactly the
    // discrimination the rejected bare-`is_empty()` resolver arm lacked (it would
    // have wrongly untapped the source planeswalker on a declined target).
    #[test]
    fn typed_head_tap_anaphor_stays_parent_target() {
        let mut def = put_counter_then_untap_chain(
            TargetFilter::Typed(TypedFilter::default()),
            EffectScope::Single,
        );
        patch_self_ref_head_tap_anaphor(&mut def);
        let sub = def.sub_ability.expect("sub-ability");
        assert!(
            matches!(
                &*sub.effect,
                Effect::SetTapState {
                    target: TargetFilter::ParentTarget,
                    ..
                }
            ),
            "Typed-head anaphor must stay ParentTarget (CR 608.2b), got {:?}",
            sub.effect
        );
    }

    // CR 608.2c + CR 122.1: a chained "untap them" after `PutCounterAll` binds
    // to the countered set, not the trigger source (Lulu, Loyal Hollyphant).
    #[test]
    fn put_counter_all_head_plural_untap_rewrites_to_tracked_set() {
        let mut def = put_counter_all_then_untap_chain(TargetFilter::Typed(
            TypedFilter::creature()
                .controller(ControllerRef::You)
                .properties(vec![FilterProp::Tapped]),
        ));
        patch_population_head_tap_anaphor(&mut def);
        let sub = def.sub_ability.expect("sub-ability");
        assert!(
            matches!(
                &*sub.effect,
                Effect::SetTapState {
                    target: TargetFilter::TrackedSet {
                        id: crate::types::identifiers::TrackedSetId(0)
                    },
                    ..
                }
            ),
            "PutCounterAll-head plural untap must bind TrackedSet(0), got {:?}",
            sub.effect
        );
    }

    // Scope guard: `All` ("untap all ...") is a population filter, never an
    // anaphor — it must not be rewritten even under a `SelfRef` head.
    #[test]
    fn self_ref_head_tap_all_scope_not_rewritten() {
        let mut def = put_counter_then_untap_chain(TargetFilter::SelfRef, EffectScope::All);
        patch_self_ref_head_tap_anaphor(&mut def);
        let sub = def.sub_ability.expect("sub-ability");
        assert!(
            matches!(
                &*sub.effect,
                Effect::SetTapState {
                    target: TargetFilter::ParentTarget,
                    scope: EffectScope::All,
                    ..
                }
            ),
            "All-scope SetTapState must not be rewritten, got {:?}",
            sub.effect
        );
    }

    /// Builds `PutCounter{head_target}` -> `middle` -> `SetTapState{ParentTarget,
    /// Single}` untap — a THREE-node chain to exercise antecedent propagation
    /// across an intervening instruction.
    fn head_middle_untap_chain(head_target: TargetFilter, middle: Effect) -> AbilityDefinition {
        let mut def = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::PutCounter {
                counter_type: CounterType::Plus1Plus1,
                count: QuantityExpr::Fixed { value: 1 },
                target: head_target,
            },
        );
        let mut middle_def = AbilityDefinition::new(AbilityKind::Spell, middle);
        middle_def.sub_ability = Some(Box::new(AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::SetTapState {
                target: TargetFilter::ParentTarget,
                scope: EffectScope::Single,
                state: TapStateChange::Untap,
            },
        )));
        def.sub_ability = Some(Box::new(middle_def));
        def
    }

    fn untap_of(chain: AbilityDefinition) -> AbilityDefinition {
        *chain
            .sub_ability
            .expect("middle")
            .sub_ability
            .expect("untap")
    }

    // CR 608.2c: an intervening PLAYER-directed instruction (here "you gain 2
    // life") between a `SelfRef` head and the untap does NOT introduce a new
    // permanent referent, so the source antecedent carries through and the untap
    // is still rewritten to `SelfRef`. Discrimination: the immediate-child-only
    // version (and gemini's `target_filter().is_some()` reset) left this as
    // `ParentTarget` — a runtime no-op.
    #[test]
    fn self_ref_head_intermediate_player_effect_still_rewrites() {
        let mut def = head_middle_untap_chain(
            TargetFilter::SelfRef,
            Effect::GainLife {
                amount: QuantityExpr::Fixed { value: 2 },
                player: TargetFilter::Controller,
            },
        );
        patch_self_ref_head_tap_anaphor(&mut def);
        let untap = untap_of(def);
        assert!(
            matches!(
                &*untap.effect,
                Effect::SetTapState {
                    target: TargetFilter::SelfRef,
                    ..
                }
            ),
            "anaphor after SelfRef head + intervening player effect must rewrite to SelfRef, got {:?}",
            untap.effect
        );
    }

    // CR 608.2b/608.2c: an intervening effect that establishes a NEW OBJECT
    // antecedent (here pairing with a chosen creature) resets the antecedent, so a
    // following "untap it" binds THAT object (`ParentTarget`), not the source.
    // This is the target-head negative fixture the maintainer asked for.
    #[test]
    fn self_ref_head_intermediate_object_target_does_not_rewrite() {
        let mut def = head_middle_untap_chain(
            TargetFilter::SelfRef,
            Effect::PairWith {
                target: TargetFilter::Typed(TypedFilter::default()),
            },
        );
        patch_self_ref_head_tap_anaphor(&mut def);
        let untap = untap_of(def);
        assert!(
            matches!(
                &*untap.effect,
                Effect::SetTapState {
                    target: TargetFilter::ParentTarget,
                    ..
                }
            ),
            "anaphor after an intervening object-target effect must stay ParentTarget, got {:?}",
            untap.effect
        );
    }
}

/// CR 608.2c + CR 401.4: After an optional `CastFromZone` from a linked-exile
/// pool (Sanwell, Chaos Wand class), a trailing "put the rest / put the exiled
/// cards … on the bottom" clause must route uncards still linked to the source
/// through `ExiledBySource`, not a `TrackedSet` of library cards.
pub(super) fn normalize_linked_exile_cast_bottom_cleanup(effect: &mut Effect) {
    if let Effect::PutAtLibraryPosition {
        ref mut target,
        ref mut count,
        position,
        arranger: _,
    } = effect
    {
        if matches!(position, LibraryPosition::Bottom) {
            *target = TargetFilter::ExiledBySource;
            *count = QuantityExpr::Fixed { value: 0 };
        }
    }
}

/// CR 608.2c + CR 701.13a: Head-aware companion to
/// [`is_linked_exile_cast_bottom_cleanup`] for the exile-until "the rest" class —
/// `ExileFromTopUntil { NextMatches }` → a step acting on the hit through
/// `ParentTarget` → `PutAtLibraryPosition { Bottom, TrackedSet }`. The hit step
/// is any instruction about "that card": Jodah, the Unifier's optional
/// `CastFromZone`, or The Borg Queen's assimilate move onto the battlefield.
/// CR 608.2c: "the rest" is the exiled pile minus the hit whatever the earlier
/// instruction did with the hit, so what that instruction is does not matter —
/// only that it names the hit.
///
/// The plain linked-exile gate cannot fire here: neither the `ParentTarget`
/// step nor the parser-default `TrackedSet` cleanup references
/// `ExiledBySource`, so `is_linked_exile_cast_bottom_cleanup` returns false and
/// the "put the rest on the bottom" step is left addressing the wrong pool (a
/// tracked set nothing publishes) — the whole exiled pile is then stranded.
///
/// The distinguishing feature is the chain HEAD being
/// `ExileFromTopUntil { until: NextMatches }`: those cards are physically in the
/// exile zone, so the cleanup must scan exile, NOT the library. The Dig/look
/// class ("look at the top N, put the rest on the bottom") legitimately keeps
/// the parser-default library-only `TrackedSet` — its rest-cards never left the
/// library — and is excluded because its head is not `ExileFromTopUntil`.
pub(super) fn is_exile_until_hit_bottom_cleanup(
    head_effect: &Effect,
    hit_step_effect: &Effect,
    cleanup_effect: &Effect,
) -> bool {
    if !matches!(
        head_effect,
        Effect::ExileFromTopUntil {
            until: crate::types::ability::UntilCondition::NextMatches { .. },
            ..
        }
    ) {
        return false;
    }
    // The hit step anaphors the hit via `ParentTarget`; a cast that already
    // reads `ExiledBySource` is the plain Chaos Wand / Etali shape handled
    // elsewhere.
    if hit_step_effect.target_filter() != Some(&TargetFilter::ParentTarget) {
        return false;
    }
    matches!(
        cleanup_effect,
        Effect::PutAtLibraryPosition {
            position: LibraryPosition::Bottom,
            target: TargetFilter::TrackedSet { .. } | TargetFilter::TrackedSetFiltered { .. },
            ..
        }
    )
}

/// CR 608.2c + CR 701.13a: Rewrite the Jodah bottom-cleanup to "the rest"
/// semantics — every card this ExileFromTopUntil exiled EXCEPT the hit the
/// player may have cast. `And { ExiledBySource, DistinctFrom { ParentTarget } }`
/// scans the exile zone (via `ExiledBySource`) and, per the Scryfall ruling,
/// excludes the ParentTarget: a DECLINED hit REMAINS IN EXILE, so it must not be
/// swept to the bottom. `DistinctFrom { ParentTarget }` fails open when the
/// cleanup carries no object targets (the no-hit / library-exhausted case),
/// which is exactly right — with no hit, all exiled cards go to the bottom.
pub(super) fn normalize_exile_until_hit_bottom_cleanup(effect: &mut Effect) {
    if let Effect::PutAtLibraryPosition {
        ref mut target,
        ref mut count,
        position,
        arranger: _,
    } = effect
    {
        if matches!(position, LibraryPosition::Bottom) {
            *target = TargetFilter::And {
                filters: vec![
                    TargetFilter::ExiledBySource,
                    TargetFilter::Typed(TypedFilter::default().properties(vec![
                        FilterProp::DistinctFrom {
                            reference: Box::new(TargetFilter::ParentTarget),
                        },
                    ])),
                ],
            };
            // "All of them" placeholder — mirrors the existing linked-exile
            // normalize; the resolver treats `count: 0` on a Bottom cleanup as
            // "every matching card".
            *count = QuantityExpr::Fixed { value: 0 };
        }
    }
}

/// CR 608.2c: an anaphor in the instruction after a mass zone move
/// ("Exile the Borg assimilated with this Saga, then return it to the
/// battlefield" — The Best of Both Worlds, whose exile moves every recorded
/// Borg) names every object that move affected, so a one-object move of the
/// chain's tracked-set sentinel becomes the set-wide move of that set.
pub(super) fn widen_sentinel_move_after_mass_move(prior: &Effect, next: &mut Effect) {
    if !matches!(prior, Effect::ChangeZoneAll { .. }) {
        return;
    }
    let Effect::ChangeZone {
        origin,
        destination,
        target,
        enters_under,
        enter_tapped,
        enter_with_counters,
        ..
    } = next
    else {
        return;
    };
    if !matches!(
        target,
        TargetFilter::TrackedSet {
            id: crate::types::identifiers::TrackedSetId(0)
        }
    ) {
        return;
    }
    *next = super::imperative::return_all_to_zone_effect(
        *origin,
        *destination,
        target.clone(),
        enters_under.take(),
        *enter_tapped,
        std::mem::take(enter_with_counters),
    );
}

/// CR 614.1a + CR 608.2n: Fold a "if that spell would be put into a graveyard,
/// [put it on the library / return it to its owner's hand] instead" rider onto
/// the immediately-preceding optional `CastFromZone` as its canonical
/// sub-ability — targeting the cast spell (`ParentTarget`), count 1, the parsed
/// destination. The rider is a CR 608.2n destination-replacement on the *cast
/// spell* (Kylox's Voltstrider → library bottom; the hand variant), NOT a
/// sibling effect and NOT the Sanwell/Chaos-Wand free-cast bottom-cleanup that
/// `is_linked_exile_cast_bottom_cleanup` would otherwise mistake the
/// `PutAtLibraryPosition{Bottom}` for (mis-binding it to `ExiledBySource`,
/// count 0, and duplicating it into a bogus `else_ability`). Building the rider
/// directly here bypasses that generic mis-route.
///
/// The generic singular-spell route intentionally leaves exile to the existing
/// `ChangeZone{Exile, ParentTarget}` anaphor path. The exact plural "a spell
/// cast this way" form is handled separately by
/// `attach_graveyard_redirect_rider_to_prior_free_cast_from_zones`, which is
/// the only route that may attach stack/ParentTarget metadata for that wording.
pub(super) fn attach_graveyard_redirect_rider_to_prior_cast_from_zone(
    defs: &mut [AbilityDefinition],
    dest: SpellStackToGraveyardReplacement,
) -> bool {
    let rider_effect = match dest {
        SpellStackToGraveyardReplacement::Library { position } => Effect::PutAtLibraryPosition {
            target: TargetFilter::ParentTarget,
            count: QuantityExpr::Fixed { value: 1 },
            position,
            arranger: None,
        },
        SpellStackToGraveyardReplacement::Hand => Effect::ChangeZone {
            actor: crate::types::ability::LibraryInstructionActor::Controller,
            library_shuffle: Default::default(),
            destination: Zone::Hand,
            origin: None,
            target: TargetFilter::ParentTarget,
            owner_library: false,
            enter_transformed: false,
            enters_under: None,
            enter_tapped: EtbTapState::Unspecified,
            enters_attacking: false,
            up_to: false,
            enter_with_counters: vec![],
            conditional_enter_with_counters: vec![],
            face_down_profile: None,
            enters_modified_if: None,
        },
        SpellStackToGraveyardReplacement::Exile => return false,
    };
    let Some(prev) = defs.last_mut() else {
        return false;
    };
    if !matches!(&*prev.effect, Effect::CastFromZone { .. }) || prev.sub_ability.is_some() {
        return false;
    }
    let mut rider = AbilityDefinition::new(AbilityKind::Spell, rider_effect);
    rider.sub_link = SubAbilityLink::SequentialSibling;
    prev.sub_ability = Some(Box::new(rider));
    true
}

/// CR 614.1a: absorb an exact "a spell cast this way" destination rider into
/// the immediately preceding class-wide graveyard cast permission ("Until end of
/// turn, you may cast instant and sorcery spells from any graveyard. If a spell
/// cast this way would be put into a graveyard, exile it instead." — The Great
/// Work). "Cast this way" names every spell cast under that permission, which is
/// what `GraveyardCastPermission::graveyard_destination_replacement` scopes:
/// the redirect applies to the stack-to-graveyard move of a spell cast through
/// it (`casting` stamps it when the spell is cast).
///
/// The field carries a zone, so only the exile destination is representable;
/// any other destination is left to the routes after this one.
pub(super) fn attach_graveyard_redirect_rider_to_prior_graveyard_cast_grant(
    defs: &mut [AbilityDefinition],
    dest: &SpellStackToGraveyardReplacement,
) -> bool {
    if !matches!(dest, SpellStackToGraveyardReplacement::Exile) {
        return false;
    }
    let Some(prev) = defs.last_mut() else {
        return false;
    };
    let Some(StaticMode::GraveyardCastPermission {
        graveyard_destination_replacement: slot @ None,
        ..
    }) = crate::parser::oracle_ir::ast::granted_graveyard_permission_mut(&mut prev.effect)
    else {
        return false;
    };
    *slot = Some(Zone::Exile);
    true
}

/// CR 614.1a + CR 608.2g: absorb an exact "a spell cast this way" destination
/// rider into the immediately preceding free-cast window. Unlike the legacy
/// "that spell" form, this rider applies independently to every spell the
/// window casts, so it belongs on `FreeCastFromZones` metadata rather than as a
/// sequential `ParentTarget` sub-ability.
pub(super) fn attach_graveyard_redirect_rider_to_prior_free_cast_from_zones(
    defs: &mut [AbilityDefinition],
    dest: SpellStackToGraveyardReplacement,
) -> bool {
    let Some(prev) = defs.last_mut() else {
        return false;
    };
    let Effect::FreeCastFromZones {
        graveyard_replacement,
        ..
    } = &mut *prev.effect
    else {
        return false;
    };
    *graveyard_replacement = Some(dest);
    true
}

/// CR 601.2f: the SUBJECT axis of a "cast this way" cost rider — which spells
/// the printed sentence scopes to. Every printed form of this class names the
/// same set (the spells cast via the immediately-preceding grant); only the
/// noun phrase and its verb agreement differ.
fn parse_cast_this_way_subject(input: &str) -> OracleResult<'_, ()> {
    let (input, _) = alt((
        tag("each spell cast this way"),
        tag("a spell cast this way"),
        tag("spells you cast this way"),
    ))
    .parse(input)?;
    // Verb agreement is an independent axis from the noun phrase — factored out
    // rather than multiplied into the subject alternatives above.
    let (input, _) = alt((tag(" costs "), tag(" cost "))).parse(input)?;
    Ok((input, ()))
}

/// CR 601.2f: the DIRECTION axis — which way the printed rider moves the total
/// cost. Reuses the existing [`CostModifyMode`] axis instead of a second
/// reduce-only rider shape.
fn parse_cast_this_way_direction(input: &str) -> OracleResult<'_, CostModifyMode> {
    alt((
        value(CostModifyMode::Raise, tag(" more to cast")),
        value(CostModifyMode::Reduce, tag(" less to cast")),
    ))
    .parse(input)
}

/// CR 601.2f: Detect a "[each/a] spell cast this way costs {N} more to cast" /
/// "spells you cast this way cost {N} less to cast" rider sentence (Lightstall
/// Inquisitor, Invasion of Gobakhan, Elite Spellbinder, Urianger Augurelt) and
/// return the cost modification. This is scoped to spells cast via the
/// immediately-preceding grant ("this way" = the just-granted exile
/// play/cast, CR 608.2c), not a global static cost change — so it folds into
/// that grant's `cast_cost_modifier`, and when no grant can carry it the
/// assembly seam refuses it (`cast_cost_modifier_without_host_gap`) rather than
/// lowering a board-wide cost change this clause never stated.
///
/// Scope note: this is the EFFECT layer. A synthetic line whose rider has no
/// host is still claimed one layer earlier by `oracle_classifier` —
/// `STATIC_CONTAINS_PATTERNS`' `"spells you cast "` entry matches the rider's
/// own subject — and lowered by the static parser to a board-wide
/// `StaticMode::ModifyCost`. No printed card takes that route (all four
/// carriers attach to a host here), and the routing predates this rider
/// grammar, so it is recorded rather than worked around from this side.
///
/// Composed over three independent axes — subject, amount, direction — so the
/// grammar covers the full cross product without enumerating it.
pub(super) fn cast_cost_modifier_rider(clause: &ClauseIr) -> Option<CastCostModifier> {
    let lower = clause
        .source
        .fragment()
        .unwrap_or_default()
        .to_ascii_lowercase();
    nom_on_lower(
        clause.source.fragment().unwrap_or_default().trim(),
        lower.trim(),
        |i| {
            let (i, _) = parse_cast_this_way_subject(i)?;
            let (i, amount) = nom_primitives::parse_mana_cost(i)?;
            let (i, mode) = parse_cast_this_way_direction(i)?;
            let (i, _) = opt(tag(".")).parse(i)?;
            eof(i)?;
            // CR 601.2f: `Minimum` is unreachable here — the direction axis only
            // produces `Raise`/`Reduce` — but the fallible constructor is still
            // the one way this type is built, so a future axis cannot bypass it.
            let modifier = CastCostModifier::new(mode, amount).map_err(|_| oracle_err(i))?;
            Ok((i, modifier))
        },
    )
    .map(|(modifier, _)| modifier)
}

fn parses_land_enters_tapped_rider(input: &str) -> bool {
    all_consuming(tag::<_, _, OracleError<'_>>(
        "each land played this way enters tapped",
    ))
    .parse(input)
    .is_ok()
}

/// CR 614.1c: Detect the "each land played this way enters tapped" rider
/// sentence (Lightstall Inquisitor) — "enters tapped" is a CR 614.1c
/// "[permanent] enters ..." replacement. Scoped to lands played via the
/// preceding `PlayFromExile` grant ("this way"), so it folds into the grant's
/// `land_enter_tapped` rather than emitting a board-wide ETB-tapped replacement.
pub(super) fn is_land_enters_tapped_rider(clause: &ClauseIr) -> bool {
    let lower = clause
        .source
        .fragment()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let trimmed = lower.trim().trim_end_matches('.').trim();
    parses_land_enters_tapped_rider(trimmed)
}

pub(super) fn scan_until_next_same_source_exile_invalidation(lower: &str) -> bool {
    nom_primitives::scan_preceded(lower, |i| {
        terminated(parse_until_next_same_source_exile_invalidation, eof).parse(i)
    })
    .is_some()
}

fn parse_until_next_same_source_exile_invalidation(input: &str) -> OracleResult<'_, ()> {
    let (input, _) = tag("until ").parse(input)?;
    let (input, _) = parse_until_source_exiles_another_card_body(input)?;
    let (input, _) = opt(tag(".")).parse(input)?;
    Ok((input, ()))
}

/// Walk the previous def and its `sub_ability` chain for a `PlayFromExile`
/// permission. The grant produced by the compound "exile … and may play that
/// card" chain (Lightstall Inquisitor) lands as a sibling def during the lower
/// loop, but a self-contained "exile …. You may play …" chain (Gonti) nests it
/// as a sub-ability — handle both so the rider absorbs in either shape.
fn find_prev_play_from_exile_permission_mut(
    defs: &mut [AbilityDefinition],
) -> Option<&mut CastingPermission> {
    fn walk(def: &mut AbilityDefinition) -> Option<&mut CastingPermission> {
        let is_pfe = matches!(
            def.effect.as_ref(),
            Effect::GrantCastingPermission {
                permission: CastingPermission::PlayFromExile { .. },
                ..
            }
        );
        if is_pfe {
            if let Effect::GrantCastingPermission { permission, .. } = def.effect.as_mut() {
                return Some(permission);
            }
        }
        def.sub_ability.as_mut().and_then(|sub| walk(sub))
    }
    defs.last_mut().and_then(walk)
}

/// CR 601.2f: Fold a "spells cast this way cost {N} more/less to cast" rider
/// into the preceding `PlayFromExile` grant's `cast_cost_modifier`.
pub(super) fn attach_cast_cost_modifier_to_previous_play_from_exile(
    defs: &mut [AbilityDefinition],
    modifier: CastCostModifier,
) -> bool {
    let Some(CastingPermission::PlayFromExile {
        cast_cost_modifier, ..
    }) = find_prev_play_from_exile_permission_mut(defs)
    else {
        return false;
    };
    if cast_cost_modifier.is_some() {
        return false;
    }
    *cast_cost_modifier = Some(modifier);
    true
}

/// CR 614.1a + CR 608.2c: Attach the redirect to the preceding cast grant.
pub(super) fn attach_graveyard_redirect_rider_to_previous_play_from_exile(
    defs: &mut [AbilityDefinition],
    destination: SpellStackToGraveyardReplacement,
) -> bool {
    let Some(CastingPermission::PlayFromExile {
        provenance: crate::types::ability::PlayFromExileProvenance::Impulse,
        graveyard_replacement,
        ..
    }) = find_prev_play_from_exile_permission_mut(defs)
    else {
        return false;
    };
    if graveyard_replacement.is_some() {
        return false;
    }
    *graveyard_replacement = Some(destination);
    true
}

/// Walk the previous def and its `sub_ability` chain for the rider slot on a
/// `CastFromZone` with a lingering driver. Mirrors
/// [`find_prev_play_from_exile_permission_mut`]: the grant lands as a sibling
/// def in the compound "exile … then you may play it" shape and as a nested
/// sub-ability in the self-contained one, and the rider must absorb either way.
fn find_prev_cast_from_zone_cost_modifier_mut(
    defs: &mut [AbilityDefinition],
) -> Option<&mut Option<CastCostModifier>> {
    fn walk(def: &mut AbilityDefinition) -> Option<&mut Option<CastCostModifier>> {
        // CR 608.2c: only the `LingeringPermission` driver reaches
        // `cast_from_zone::record_lingering_permissions`, the one site that
        // stamps the rider onto the permissions the grant creates. The
        // `DuringResolution` and `ResolutionWindow` drivers cast through
        // `initiate_cast_during_resolution` / `open_resolution_cast_window`,
        // neither of which has a slot for a cost modifier — absorbing the rider
        // there would price the spell at its unmodified cost and silently
        // report the clause as supported.
        let carries_rider = matches!(
            def.effect.as_ref(),
            Effect::CastFromZone { driver, .. } if driver.is_lingering()
        );
        if carries_rider {
            if let Effect::CastFromZone {
                cast_cost_modifier, ..
            } = def.effect.as_mut()
            {
                return Some(cast_cost_modifier);
            }
        }
        def.sub_ability.as_mut().and_then(|sub| walk(sub))
    }
    defs.last_mut().and_then(walk)
}

/// CR 601.2f + CR 608.2c: Fold a "spells cast this way cost {N} more/less to
/// cast" rider into the preceding `Effect::CastFromZone`'s `cast_cost_modifier`
/// — Urianger Augurelt's Play Arcanum ("Until end of turn, you may play cards
/// exiled with Urianger Augurelt. Spells you cast this way cost {2} less to
/// cast.").
///
/// The same rider class attaches to two hosts: a `PlayFromExile` grant
/// (Lightstall Inquisitor, Invasion of Gobakhan) and a `CastFromZone` effect
/// (this one). `CastFromZone` is tried first by the absorption block because
/// its resolver also *builds* `PlayFromExile` companions — the modifier belongs
/// on the effect that states it, and the resolver decides which of the
/// permissions it creates may carry it (CR 305.1: never the land-play half).
///
/// Returns `false` for a non-lingering driver, so the rider falls
/// through to the `PlayFromExile` host and, failing that, to the assembly
/// seam's refusal — `cast_cost_modifier_without_host_gap`, which lowers the
/// rider as `CAST_COST_MODIFIER_WITHOUT_HOST_GAP` rather than letting its
/// "spell cast this way costs …" grammar reach the generic head dispatch as a
/// bare cast instruction. The refusal, not this `false`, is what keeps an
/// unabsorbed rider honest; without it a `false` here is silently wrong rather
/// than red. See [`find_prev_cast_from_zone_cost_modifier_mut`].
pub(super) fn attach_cast_cost_modifier_to_prior_cast_from_zone(
    defs: &mut [AbilityDefinition],
    modifier: CastCostModifier,
) -> bool {
    let Some(slot) = find_prev_cast_from_zone_cost_modifier_mut(defs) else {
        return false;
    };
    if slot.is_some() {
        return false;
    }
    *slot = Some(modifier);
    true
}

/// CR 118.9 + CR 119.4: Fold a "[If you cast a spell this way,] pay
/// <ability-cost> rather than pay its mana cost" rider onto the preceding
/// `PlayFromExile` grant's `alt_ability_cost`. Mirrors
/// `attach_cast_cost_modifier_to_previous_play_from_exile` exactly: the rider
/// scopes to spells cast via the just-granted exile-play permission
/// ("this way"), not a standalone cast clause. Unlike Nashi / Xander's Pact
/// (whose whole grant is spell-only, so the rider folds onto a `CastFromZone`
/// via `attach_alt_cost_to_prior_cast_from_zone`), this class's preceding
/// clause is a plain "you may play those cards" grant that ALSO authorizes
/// land plays (Inside Information). Folding onto `alt_ability_cost` instead
/// of converting the grant to `CastFromZone` keeps that land-play authority
/// intact — the field is only ever consulted by the spell-casting cost
/// pipeline, never by the land-play path, so lands played under the same
/// grant are correctly unaffected. Called as a FALLBACK from the `AltCost`
/// modifier handler only when the `CastFromZone` attach fails to find its
/// target, so the two attach helpers together cover the full class.
pub(super) fn attach_alt_ability_cost_to_previous_play_from_exile(
    defs: &mut [AbilityDefinition],
    cost: AbilityCost,
) -> bool {
    let Some(CastingPermission::PlayFromExile {
        alt_ability_cost, ..
    }) = find_prev_play_from_exile_permission_mut(defs)
    else {
        return false;
    };
    *alt_ability_cost = Some(cost);
    true
}

/// CR 614.1c: Fold an "each land played this way enters tapped" rider into the
/// preceding `PlayFromExile` grant's `land_enter_tapped`.
pub(super) fn attach_land_enters_tapped_to_previous_play_from_exile(
    defs: &mut [AbilityDefinition],
) -> bool {
    let Some(CastingPermission::PlayFromExile {
        land_enter_tapped, ..
    }) = find_prev_play_from_exile_permission_mut(defs)
    else {
        return false;
    };
    *land_enter_tapped = EtbTapState::Tapped;
    true
}

pub(super) fn is_linked_exile_cast_bottom_cleanup(
    cast_effect: &Effect,
    cleanup_effect: &Effect,
) -> bool {
    let Effect::CastFromZone { target, .. } = cast_effect else {
        return false;
    };
    let Effect::PutAtLibraryPosition {
        target: cleanup_target,
        position,
        ..
    } = cleanup_effect
    else {
        return false;
    };
    matches!(position, LibraryPosition::Bottom)
        && (target.references_exiled_by_source() || cleanup_target.references_exiled_by_source())
}

#[cfg(test)]
mod linked_exile_cleanup_tests {
    use super::*;

    fn cast_from_zone(target: TargetFilter) -> Effect {
        Effect::CastFromZone {
            target,
            without_paying_mana_cost: false,
            mode: crate::types::ability::CardPlayMode::Cast,
            cast_transformed: false,
            alt_ability_cost: None,
            constraint: None,
            duration: None,
            driver: CastFromZoneDriver::PER_OBJECT_LINGERING,
            mana_spend_permission: None,
            additional_cost: None,
            cast_cost_modifier: None,
        }
    }

    fn bottom_cleanup() -> Effect {
        Effect::PutAtLibraryPosition {
            target: TargetFilter::Any,
            count: QuantityExpr::Fixed { value: 1 },
            position: LibraryPosition::Bottom,
            arranger: None,
        }
    }

    #[test]
    fn linked_exile_cleanup_accepts_cast_target_or_cleanup_target_exile_link() {
        let mut cleanup = bottom_cleanup();

        assert!(is_linked_exile_cast_bottom_cleanup(
            &cast_from_zone(TargetFilter::ExiledBySource),
            &cleanup
        ));
        if let Effect::PutAtLibraryPosition { ref mut target, .. } = cleanup {
            *target = TargetFilter::ExiledBySource;
        }
        assert!(is_linked_exile_cast_bottom_cleanup(
            &cast_from_zone(TargetFilter::ParentTarget),
            &cleanup
        ));
        assert!(!is_linked_exile_cast_bottom_cleanup(
            &cast_from_zone(TargetFilter::Any),
            &bottom_cleanup()
        ));
    }
}

/// True for a `TargetFilter` carrying the `IsChosenCreatureType` discriminator.
fn filter_has_chosen_creature_type(filter: &TargetFilter) -> bool {
    matches!(filter, TargetFilter::Typed(f)
        if f.properties.contains(&FilterProp::IsChosenCreatureType))
}

/// The destination gate for "put onto the battlefield instead of putting it into
/// your hand if this spell's additional cost was paid and the revealed card is
/// the chosen type" — `And{ AdditionalCostPaid, TargetMatchesFilter{chosen type} }`.
fn is_chosen_type_battlefield_gate(cond: &AbilityCondition) -> bool {
    match cond {
        AbilityCondition::And { conditions } => {
            conditions
                .iter()
                .any(|c| matches!(c, AbilityCondition::AdditionalCostPaid { .. }))
                && conditions.iter().any(|c| {
                    matches!(c, AbilityCondition::TargetMatchesFilter { filter, .. }
                        if filter_has_chosen_creature_type(filter))
                })
        }
        _ => false,
    }
}

/// CR 608.2c: Rebuild a `Search … reveal … put it into your hand … put onto the
/// battlefield instead if <cost paid> and <revealed card is the chosen type>`
/// chain into the canonical conditional-destination form the runtime's search
/// continuation evaluates: `SearchLibrary → N`, where `N` moves the found card to
/// the battlefield when its `And` gate holds and otherwise (`else_ability`) to
/// the hand, with a `Shuffle` in both branches. The lowered chain reaches this
/// function as a mangled sequence (an unconditional battlefield move, a shuffle,
/// and a trailing `And`-gated battlefield move); it is folded here rather than
/// during clause assembly because the "instead of putting it into your hand"
/// destination-swap is mid-phrase and does not reach the intra-chain instead
/// composer. Scoped to the exact chosen-creature-type gate so no other card's
/// search chain is touched.
pub(super) fn fold_search_choose_type_conditional_destination(def: &mut AbilityDefinition) {
    if !matches!(&*def.effect, Effect::SearchLibrary { .. }) {
        return;
    }
    let mut gate: Option<AbilityCondition> = None;
    let mut move_template: Option<AbilityDefinition> = None;
    let mut shuffle: Option<AbilityDefinition> = None;
    let mut cur = def.sub_ability.as_deref();
    while let Some(node) = cur {
        if move_template.is_none() && matches!(&*node.effect, Effect::ChangeZone { .. }) {
            move_template = Some(node.clone());
        }
        if shuffle.is_none() && matches!(&*node.effect, Effect::Shuffle { .. }) {
            shuffle = Some(node.clone());
        }
        if gate.is_none() {
            if let Some(cond) = &node.condition {
                if is_chosen_type_battlefield_gate(cond)
                    && matches!(
                        &*node.effect,
                        Effect::ChangeZone {
                            destination: Zone::Battlefield,
                            ..
                        }
                    )
                {
                    gate = Some(cond.clone());
                }
            }
        }
        cur = node.sub_ability.as_deref();
    }
    let (Some(gate), Some(mut move_template), Some(mut shuffle)) = (gate, move_template, shuffle)
    else {
        return;
    };
    // Strip any inherited chain wiring from the reused nodes.
    move_template.condition = None;
    move_template.else_ability = None;
    move_template.sub_ability = None;
    shuffle.condition = None;
    shuffle.else_ability = None;
    shuffle.sub_ability = None;

    let set_destination = |node: &mut AbilityDefinition, dest: Zone| {
        if let Effect::ChangeZone { destination, .. } = &mut *node.effect {
            *destination = dest;
        }
    };

    // else branch C: put the found card into hand, then shuffle.
    let mut else_hand = move_template.clone();
    set_destination(&mut else_hand, Zone::Hand);
    else_hand.sub_ability = Some(Box::new(shuffle.clone()));

    // then branch N: put the found card onto the battlefield, then shuffle,
    // gated on the And condition; else_ability is the hand branch.
    let mut then_bf = move_template;
    set_destination(&mut then_bf, Zone::Battlefield);
    then_bf.condition = Some(gate);
    then_bf.sub_ability = Some(Box::new(shuffle));
    then_bf.else_ability = Some(Box::new(else_hand));

    def.sub_ability = Some(Box::new(then_bf));
}

/// Lower a parsed `EffectChainIr` into a single root `AbilityDefinition`.
///
/// Plan 01 §6: the assembly traversal itself now lives in
/// [`super::assembly::assemble_effect_chain`]; this keeps the existing signature
/// and pure `&EffectChainIr -> AbilityDefinition` contract for all callers.
///
/// A chain whose clauses carry accepting-player bindings is assembled a second time
/// with each binding's seeded operand transplanted into its node. The seeded assembly
/// is returned only if every difference from the unseeded one is confined to the
/// positions the bindings may occupy (`accepting_bindings_confined`).
pub(crate) fn lower_effect_chain_ir(ir: &EffectChainIr) -> AbilityDefinition {
    lower_effect_chain_ir_with_provenance(ir).value
}

pub(crate) fn lower_effect_chain_ir_with_provenance(
    ir: &EffectChainIr,
) -> crate::parser::oracle_ir::history_provenance::Lowered<AbilityDefinition> {
    let unseeded = {
        let _pass = tracing::debug_span!(target: "engine::parser::binding", "assembly_attempt", pass = "unseeded").entered();
        super::assembly::assemble_effect_chain_with_provenance(ir)
    };
    if ir
        .clauses
        .iter()
        .all(|clause| clause.accepting_player_bindings.is_empty())
    {
        tracing::debug!(target: "engine::parser::binding", selected_pass = "unseeded", "assembly selected");
        return unseeded;
    }
    let mut seeded_ir = ir.clone();
    seeded_ir
        .clauses
        .iter_mut()
        .for_each(transplant_accepting_player_bindings);
    let seeded = {
        let _pass = tracing::debug_span!(target: "engine::parser::binding", "assembly_attempt", pass = "seeded").entered();
        super::assembly::assemble_effect_chain_with_provenance(&seeded_ir)
    };
    let confined = accepting_bindings_confined(&unseeded.value, &seeded.value);
    tracing::debug!(target: "engine::parser::binding", confined, selected_pass = if confined { "seeded" } else { "unseeded" }, "assembly selected");
    if confined {
        seeded
    } else {
        unseeded
    }
}

/// CR 608.2c + CR 608.2d + CR 118.12: the accepting-player seed's bindings for one
/// "any opponent / any player / any other player may" body. The player who accepts
/// performs the body, so its third-person anaphors name that player. The body is
/// parsed twice on throwaway contexts (`ChosenColorQualifierScope` rule 1), once under
/// `with_player_scope(ScopedPlayer)`, so every difference between the two parses, in
/// the returned clauses or in the contexts they leave behind, is the seed's. A
/// difference is recorded only where it sits in the direct operand
/// (`Effect::target_filter`) of a node of the clause's own chain; any other
/// difference (a condition, an amount, a nested chain, a `ChooseOneOf` branch, a
/// delayed payload, a context side channel) withholds the whole seed. The live chunk
/// context never carries the seed.
pub(super) fn accepting_player_bindings(
    text: &str,
    ctx: &ParseContext,
) -> Vec<AcceptingPlayerBinding> {
    let mut unseeded_ctx = ctx.clone_throwaway();
    let unseeded = parse_effect_clause(text, &mut unseeded_ctx);
    let mut seeded_ctx = ctx.clone_throwaway();
    let seeded = seeded_ctx.with_player_scope(ControllerRef::ScopedPlayer, |seeded_ctx| {
        parse_effect_clause(text, seeded_ctx)
    });
    if seeded_ctx != unseeded_ctx {
        return Vec::new();
    }
    operand_bindings(&unseeded, seeded).unwrap_or_default()
}

/// The seed's operand bindings between two parses of one clause: `Some` (possibly
/// empty) when the parses differ only in the direct operands of the clause's own
/// chain (node 0 = the head, node n = the n-th `sub_ability` node), `None` when they
/// differ anywhere else.
fn operand_bindings(
    unseeded: &ParsedEffectClause,
    mut seeded: ParsedEffectClause,
) -> Option<Vec<AcceptingPlayerBinding>> {
    let unseeded_nodes: Vec<&Effect> = std::iter::once(&unseeded.effect)
        .chain(
            std::iter::successors(unseeded.sub_ability.as_deref(), |def| {
                def.sub_ability.as_deref()
            })
            .map(|def| def.effect.as_ref()),
        )
        .collect();
    let mut bindings = Vec::new();
    restore_unseeded_operand(
        &mut seeded.effect,
        unseeded_nodes.first().copied(),
        0,
        &mut bindings,
    );
    let mut node = seeded.sub_ability.as_deref_mut();
    let mut index = 0;
    while let Some(def) = node {
        index += 1;
        restore_unseeded_operand(
            def.effect.as_mut(),
            unseeded_nodes.get(index).copied(),
            index,
            &mut bindings,
        );
        node = def.sub_ability.as_deref_mut();
    }
    (seeded == *unseeded).then_some(bindings)
}

/// Records a node's seeded operand when it differs from the unseeded one, and writes
/// the unseeded operand back so that only differences elsewhere remain to be compared.
/// Where the twin addresses no field (`target_filter`'s constant arms) nothing is
/// written, and the full comparison withholds.
fn restore_unseeded_operand(
    seeded: &mut Effect,
    unseeded: Option<&Effect>,
    node: usize,
    bindings: &mut Vec<AcceptingPlayerBinding>,
) {
    let (Some(seeded_operand), Some(unseeded_operand)) = (
        seeded.target_filter(),
        unseeded.and_then(Effect::target_filter),
    ) else {
        return;
    };
    if seeded_operand == unseeded_operand {
        return;
    }
    let binding = AcceptingPlayerBinding {
        node,
        unseeded: unseeded_operand.clone(),
        seeded: seeded_operand.clone(),
    };
    if let Some(operand) = seeded.target_filter_mut() {
        *operand = binding.unseeded.clone();
    }
    bindings.push(binding);
}

/// Writes each binding's seeded operand into the node it was recorded for, when that
/// node still carries the operand the unseeded parse gave it.
fn transplant_accepting_player_bindings(clause: &mut ClauseIr) {
    for binding in &clause.accepting_player_bindings {
        let Some(effect) = clause_node_effect_mut(&mut clause.parsed, binding.node) else {
            continue;
        };
        if let Some(operand) = effect
            .target_filter_mut()
            .filter(|operand| **operand == binding.unseeded)
        {
            *operand = binding.seeded.clone();
        }
    }
}

/// The effect of node `node` of a parsed clause's own chain (0 = the head).
fn clause_node_effect_mut(parsed: &mut ParsedEffectClause, node: usize) -> Option<&mut Effect> {
    let Some(depth) = node.checked_sub(1) else {
        return Some(&mut parsed.effect);
    };
    let mut def = parsed.sub_ability.as_deref_mut()?;
    for _ in 0..depth {
        def = def.sub_ability.as_deref_mut()?;
    }
    Some(def.effect.as_mut())
}

/// CR 608.2c + CR 608.2d + CR 115.10a: the seed and its timing land together. Every
/// difference between the seeded and unseeded assemblies must sit in the direct
/// operand of a `Resolution`-timed node of an accepting frame (a node with
/// `optional_for` and its `sub_ability` chain): such a node mints no stack-time slot,
/// and it resolves with the accepting player as `scoped_player`.
fn accepting_bindings_confined(unseeded: &AbilityDefinition, seeded: &AbilityDefinition) -> bool {
    let mut restored = seeded.clone();
    restore_accepting_frame_operands(&mut restored, unseeded, false);
    restored == *unseeded
}

/// Writes the unseeded node's direct operand back into every `Resolution`-timed node
/// of an accepting frame, walking the root chain through `sub_ability` links.
fn restore_accepting_frame_operands(
    seeded: &mut AbilityDefinition,
    unseeded: &AbilityDefinition,
    in_frame: bool,
) {
    let in_frame = in_frame || seeded.optional_for.is_some();
    if in_frame && matches!(seeded.target_choice_timing, TargetChoiceTiming::Resolution) {
        if let (Some(slot), Some(operand)) = (
            seeded.effect.target_filter_mut(),
            unseeded.effect.target_filter(),
        ) {
            *slot = operand.clone();
        }
    }
    if let (Some(seeded_sub), Some(unseeded_sub)) = (
        seeded.sub_ability.as_deref_mut(),
        unseeded.sub_ability.as_deref(),
    ) {
        restore_accepting_frame_operands(seeded_sub, unseeded_sub, in_frame);
    }
}

/// CR 608.2c: The anaphor `ObjectScope::OtherRevealedCard` ("the card revealed by
/// the other player") is only well-formed when its host chain contains a
/// multi-player reveal fan-out — a `RevealTop` whose ability carries a
/// `multi_target` spec (a >=2-player reveal shape). A single-subject reveal
/// provides no "other" anchor, so any OtherRevealedCard-bearing effect is rewritten
/// back to an honest `Effect::Unimplemented` gap. Predicate is `multi_target`
/// PRESENCE (not `min >= 2`) so a future "any number of target players each …"
/// host (`Some { max: None }`, `min: 0`) is not false-negatived; the runtime
/// resolved-to-<2-players case is handled separately by the by-exclusion
/// fail-closed read (→ 0). A coordinated reveal can also prove its pair with
/// the controller-and-declared-player scope shared by its crosswise consumer.
pub(super) fn gate_other_revealed_card_on_multiplayer_reveal(def: &mut AbilityDefinition) {
    if chain_has_multiplayer_reveal(def) {
        return;
    }
    rewrite_other_revealed_card_to_unimplemented(def);
}

/// The honest-gap name for a lingering cast grant whose "If you do, …" rider
/// cannot be carried to the spell cast through it.
pub(super) const CAST_RIDER_ON_LINGERING_GRANT_GAP: &str = "cast_rider_on_lingering_grant";

/// CR 614.1c + CR 122.1 + CR 613.1d: fold a "cast this way" rider into the
/// granted graveyard cast permission it follows — "You may cast a creature spell
/// from your graveyard this turn. If you do, it enters with a finality counter on
/// it and is a Vampire in addition to its other types." (The Tomb of Aclazotz).
///
/// The rider describes the spell cast through the grant, which does not exist
/// while the granting ability resolves, so left as a sub-ability it
/// would run then and act on nothing. The permission carries both halves to the
/// cast instead (`GraveyardCastPermission::{enters_with_counter,
/// enters_modifications}`), applied when the spell is cast through it.
///
/// Folds only a rider made entirely of those two instructions — at most one
/// single counter and one modification set — gated by "If you do" or by
/// nothing ("If you cast a spell this way" reads as an ungated sibling). Any
/// other tail keeps its shape.
pub(super) fn fold_cast_rider_into_graveyard_grant(def: &mut AbilityDefinition) {
    if crate::parser::oracle_ir::ast::is_graveyard_permission_grant(&def.effect) {
        if let Some(rider) = def
            .sub_ability
            .as_deref()
            .and_then(graveyard_grant_cast_rider)
        {
            if let Some(StaticMode::GraveyardCastPermission {
                enters_with_counter,
                enters_modifications,
                ..
            }) = crate::parser::oracle_ir::ast::granted_graveyard_permission_mut(&mut def.effect)
            {
                if enters_with_counter.is_none() && enters_modifications.is_empty() {
                    *enters_with_counter = rider.counter;
                    *enters_modifications = rider.modifications;
                    def.sub_ability = None;
                }
            }
        }
    }
    if let Some(sub) = def.sub_ability.as_mut() {
        fold_cast_rider_into_graveyard_grant(sub);
    }
    if let Some(els) = def.else_ability.as_mut() {
        fold_cast_rider_into_graveyard_grant(els);
    }
    for mode in def.mode_abilities.iter_mut() {
        fold_cast_rider_into_graveyard_grant(mode);
    }
}

/// The two halves of a "cast this way" rider a graveyard grant carries.
struct GraveyardGrantCastRider {
    counter: Option<crate::types::counter::CounterType>,
    modifications: crate::types::ability::PendingEntersModifications,
}

/// The rider [`fold_cast_rider_into_graveyard_grant`] folds, read off the
/// grant's sub-ability chain; `None` when the chain holds anything else.
fn graveyard_grant_cast_rider(first: &AbilityDefinition) -> Option<GraveyardGrantCastRider> {
    let gate_is_foldable = match &first.condition {
        None => true,
        Some(crate::types::ability::AbilityCondition::EffectOutcome { signal, .. }) => matches!(
            signal,
            crate::types::ability::EffectOutcomeSignal::OptionalEffectPerformed
        ),
        Some(_) => false,
    };
    if !gate_is_foldable {
        return None;
    }
    let mut rider = GraveyardGrantCastRider {
        counter: None,
        modifications: Default::default(),
    };
    let mut node = Some(first);
    let mut gate_read = false;
    while let Some(def) = node {
        // Only the first link carries the gate, read above.
        let plain_link = def.else_ability.is_none()
            && def.mode_abilities.is_empty()
            && def.cost.is_none()
            && (!gate_read || def.condition.is_none());
        gate_read = true;
        if !plain_link {
            return None;
        }
        match &*def.effect {
            Effect::AddPendingETBCounters {
                counter_type,
                count: QuantityExpr::Fixed { value: 1 },
            } if rider.counter.is_none() => rider.counter = Some(counter_type.clone()),
            Effect::AddPendingEntersModifications {
                rider: modifications,
            } if rider.modifications.is_empty() && !modifications.is_empty() => {
                rider.modifications = modifications.clone();
            }
            _ => return None,
        }
        node = def.sub_ability.as_deref();
    }
    Some(rider)
}

/// CR 608.2c + CR 611.2f: refuse a `GrantCastingPermission` whose "If you do, …" rider cannot
/// reach the spell it describes.
///
/// The two rules are the two halves of the problem. CR 608.2c: the rider is an
/// instruction of the SAME resolution as the grant, followed in printed order, so
/// it executes before any spell has been cast. CR 611.2f: an effect that modifies
/// "the next spell a player casts" does not begin immediately; it applies when that
/// spell is put on the stack. The card's rider needs the second behaviour, and this
/// grant has no channel to deliver it.
///
/// A lingering grant is exercised at a LATER priority window. But its "If you do"
/// rider — a sibling gated on `EffectOutcome(OptionalEffectPerformed)` — runs
/// during the SAME resolution as the grant, when no spell has been cast yet. So
/// the rider has nothing to act on and silently does nothing. Chiss-Goria, Forge
/// Tyrant ("You may cast an artifact spell from among them this turn. If you do,
/// it has affinity for artifacts") measured exactly that: the grant installed
/// correctly, and the chosen artifact never gained affinity — no keyword and no
/// transient effect anywhere.
///
/// Leaving that in place would make the card count as supported while part of
/// its printed text is inert. The honest outcome is to report the grant as a gap
/// until the grant can carry the rider to the cast. `PlayFromExile` has no channel
/// for that today (`cast_cost_modifier` holds only a fixed `ManaCost`, and affinity
/// is dynamic; `StaticMode::CastWithKeyword` is a battlefield static, not a
/// per-permission rider).
///
/// SCOPED TO `GrantCastingPermission`, and that is deliberate. A lingering
/// `Effect::CastFromZone` CAN carry a deferred rider: "the creature cast this
/// way enters with a finality counter on it" lowers to `AddPendingETBCounters`,
/// recorded on the permission the grant creates and bound when the spell later
/// enters. Refusing every lingering cast with a rider would sweep that in. (A
/// granted graveyard cast permission is a `GenericEffect`, not a
/// `GrantCastingPermission`, so this gate passes it;
/// `fold_cast_rider_into_graveyard_grant`, which runs after it, folds its rider
/// into the permission — The Tomb of Aclazotz.) Measured over the card-data
/// export: the only
/// `GrantCastingPermission` followed by an `OptionalEffectPerformed`-gated rider is
/// Chiss-Goria's, so this gate moves exactly one card. Should a deferred-binding
/// rider ever reach this grant, the gate refuses it — fail-closed, an honest gap
/// rather than a silent drop.
pub(super) fn refuse_cast_rider_on_lingering_grant(def: &mut AbilityDefinition) {
    let rider_is_if_you_do = def.sub_ability.as_deref().is_some_and(|sub| {
        matches!(
            sub.condition,
            Some(crate::types::ability::AbilityCondition::EffectOutcome {
                signal: crate::types::ability::EffectOutcomeSignal::OptionalEffectPerformed,
                ..
            })
        )
    });
    if rider_is_if_you_do && matches!(&*def.effect, Effect::GrantCastingPermission { .. }) {
        let fragment = def
            .description
            .clone()
            .unwrap_or_else(|| "cast grant with an \"if you do\" rider on the cast spell".into());
        *def.effect = Effect::unimplemented(CAST_RIDER_ON_LINGERING_GRANT_GAP, fragment);
    }
    if let Some(sub) = def.sub_ability.as_mut() {
        refuse_cast_rider_on_lingering_grant(sub);
    }
    if let Some(els) = def.else_ability.as_mut() {
        refuse_cast_rider_on_lingering_grant(els);
    }
    for mode in def.mode_abilities.iter_mut() {
        refuse_cast_rider_on_lingering_grant(mode);
    }
}

/// The honest-gap name for a resolution-timed zone selection that carries an
/// aggregate budget constraint no resolution-time authority enforces.
pub(super) const UNENFORCED_AGGREGATE_RESOLUTION_SELECTION_GAP: &str =
    "unenforced_aggregate_resolution_selection";

/// CR 608.2d + CR 202.3 + CR 115.1: refuse a resolution-timed `ChangeZone`
/// selection whose aggregate budget constraint has no enforcement channel.
///
/// The constraint is AGGREGATE: `TargetSelectionConstraint::TotalManaValue`
/// bounds the COMBINED mana value (CR 202.3) of the whole chosen set, so it can
/// never be folded into the per-card filter the resolution prompt is built from.
/// Its only ENFORCEMENT site is
/// `game::ability_utils::validate_target_constraints`, which runs on the
/// target-ANNOUNCEMENT paths (CR 115.1 + CR 601.2c) and on the stateless
/// legal-target enumeration; a `TargetChoiceTiming::Resolution` pick reaches
/// neither. On the resolution route, `game::effects::change_zone` builds
/// `WaitingFor::EffectZoneChoice` carrying cardinality and the zone/destination
/// parameters but no aggregate budget, and `game::engine_resolution_choices`'
/// `SelectCards` arm validates count, distinctness and set membership — neither
/// file references `target_constraints` at all. CR 608.2d's "the player can't
/// choose an option that's illegal" is therefore unenforceable for this clause:
/// at starting intensity 3, two eligible mana-value-2 creature cards satisfy the
/// per-card filter and the 0+-card cardinality while totalling 4.
///
/// Reporting such a card `supported` would claim a cap the engine cannot honor,
/// so the clause is refused until the typed constraint reaches and is enforced
/// by resolution selection. Keyed on the SHAPE — a resolution-timed `ChangeZone`
/// zone selection carrying an aggregate budget in `target_constraints` — never on
/// a card name, so every carrier of the shape stays honestly red.
///
/// `ChangeZone` alone, deliberately: it is the effect that opens the interactive
/// `EffectZoneChoice` selection this gate is about. The mass sweep
/// (`ChangeZoneAll`) selects nothing and so has no set for an aggregate budget to
/// bound, and a stack-timed `ChangeZone` is a declared target set, where
/// `validate_target_constraints` DOES enforce the cap.
pub(super) fn refuse_unenforced_aggregate_resolution_selection(def: &mut AbilityDefinition) {
    // The walk is the engine's single complete definition traversal
    // (`types/ability_visit.rs`), never a second one written here: it descends
    // `sub_ability` / `else_ability` / `mode_abilities` AND every definition an
    // effect payload carries (a delayed trigger's body, a token's abilities, a
    // granted static, a mode branch), which is the full set of definitions this
    // refusal must reach.
    //
    // The scope is deliberately the entry point's default
    // `ResolutionScope::IncludeRegisteredLater`, not `OwnResolutionOnly`: a
    // registered-later ability is still EXECUTED by this definition, so an
    // aggregate budget with no enforcement channel hiding in one is refused
    // exactly as its chain-link sibling is. Narrowing the scope would leave
    // those payloads silently claiming a cap nothing enforces.
    // `ControlFlow::Break` is the walk's early-exit channel and is unused here:
    // the refusal visits every node.
    let _ = visit_ability_def(def, &mut |node: DefinitionNodeMut<'_>| {
        if let DefinitionNodeMut::Ability(node) = node {
            let aggregate_budget_selection =
                matches!(node.target_choice_timing, TargetChoiceTiming::Resolution)
                    && matches!(&*node.effect, Effect::ChangeZone { .. })
                    && node.target_constraints.iter().any(|constraint| {
                        matches!(constraint, TargetSelectionConstraint::TotalManaValue { .. })
                    });
            if aggregate_budget_selection {
                let fragment = node.description.clone().unwrap_or_else(|| {
                    "return any number of cards with total mana value X or less".to_string()
                });
                *node.effect =
                    Effect::unimplemented(UNENFORCED_AGGREGATE_RESOLUTION_SELECTION_GAP, fragment);
            }
        }
        ControlFlow::Continue(())
    });
}

/// Find a targeted reveal fan-out or a coordinated reveal with its scoped reader.
fn chain_has_multiplayer_reveal(def: &AbilityDefinition) -> bool {
    if matches!(&*def.effect, Effect::RevealTop { .. })
        && (def.multi_target.is_some()
            || matches!(
                &def.player_scope,
                Some(PlayerFilter::AnyOf { filters })
                    if filters.as_slice() == [PlayerFilter::Controller, PlayerFilter::TargetPlayer]
            ) && def.sub_ability.as_deref().is_some_and(|reader| {
                reader.player_scope == def.player_scope
                    && effect_reads_other_revealed_card(&reader.effect)
            }))
    {
        return true;
    }
    def.sub_ability
        .as_deref()
        .is_some_and(chain_has_multiplayer_reveal)
        || def
            .else_ability
            .as_deref()
            .is_some_and(chain_has_multiplayer_reveal)
        || def.mode_abilities.iter().any(chain_has_multiplayer_reveal)
}

/// Rewrite every OtherRevealedCard-bearing effect in the chain back to an honest
/// `Effect::Unimplemented` gap. Coverage keys only on the `Unimplemented`
/// variant, so the reconstructed fragment is cosmetic; the def carries no source
/// text on a lowered `LoseLife`, so fall back to the canonical class fragment.
fn rewrite_other_revealed_card_to_unimplemented(def: &mut AbilityDefinition) {
    if effect_reads_other_revealed_card(&def.effect) {
        let fragment = def.description.clone().unwrap_or_else(|| {
            "lose life equal to the mana value of the card revealed by the other player".to_string()
        });
        // The old key was `"lose"` — the clause's first word, deliberately imitating the
        // imperative fallback's naming, which is exactly what this phase abolishes. This
        // is a stable snake_case CATEGORY key (a named producer's, not a clause-gap
        // verdict), so `ClauseGapKind::from_unimplemented_name` must NOT decode it.
        *def.effect = Effect::unimplemented("other_revealed_card_quantity", fragment);
    }
    if let Some(sub) = def.sub_ability.as_mut() {
        rewrite_other_revealed_card_to_unimplemented(sub);
    }
    if let Some(els) = def.else_ability.as_mut() {
        rewrite_other_revealed_card_to_unimplemented(els);
    }
    for mode in def.mode_abilities.iter_mut() {
        rewrite_other_revealed_card_to_unimplemented(mode);
    }
}

/// CR 608.2c: True when an effect's amount quantity reads
/// `ObjectScope::OtherRevealedCard`. The whole class today is `LoseLife`/`GainLife`
/// "… equal to the mana value of the card revealed by the other player"; extend
/// by adding the hosting effect's amount field here.
fn effect_reads_other_revealed_card(effect: &Effect) -> bool {
    match effect {
        Effect::LoseLife { amount, .. } | Effect::GainLife { amount, .. } => {
            quantity_expr_reads_other_revealed_card(amount)
        }
        _ => false,
    }
}

fn quantity_expr_reads_other_revealed_card(expr: &QuantityExpr) -> bool {
    match expr {
        QuantityExpr::Ref { qty } => quantity_ref_reads_other_revealed_card(qty),
        QuantityExpr::DivideRounded { inner, .. }
        | QuantityExpr::Multiply { inner, .. }
        | QuantityExpr::ClampMin { inner, .. }
        | QuantityExpr::Offset { inner, .. }
        | QuantityExpr::UpTo { max: inner }
        | QuantityExpr::Power {
            exponent: inner, ..
        } => quantity_expr_reads_other_revealed_card(inner),
        QuantityExpr::Sum { exprs } | QuantityExpr::Max { exprs } => {
            exprs.iter().any(quantity_expr_reads_other_revealed_card)
        }
        QuantityExpr::Difference { left, right } => {
            quantity_expr_reads_other_revealed_card(left)
                || quantity_expr_reads_other_revealed_card(right)
        }
        QuantityExpr::Fixed { .. } => false,
    }
}

fn quantity_ref_reads_other_revealed_card(qty: &QuantityRef) -> bool {
    let scope = match qty {
        QuantityRef::ObjectManaValue { scope }
        | QuantityRef::Power { scope, .. }
        | QuantityRef::BasePower { scope }
        | QuantityRef::Toughness { scope }
        | QuantityRef::ObjectColorCount { scope }
        | QuantityRef::ObjectNameWordCount { scope }
        | QuantityRef::NameStickerLetterCount {
            stickers: NameStickerSet::OnObject { scope },
            letters: _,
        }
        | QuantityRef::ObjectTypelineComponentCount { scope }
        | QuantityRef::CountersOn { scope, .. }
        | QuantityRef::ManaSymbolsInManaCost { scope, .. } => scope,
        _ => return false,
    };
    matches!(scope, ObjectScope::OtherRevealedCard)
}

/// CR 707.10f + CR 608.3f: Fold a spell-copy rider "The copy gains haste and
/// \"<quoted triggered ability>\"" (Choreographed Sparks; Nalfeshnee via its
/// trigger-execute chain) into the preceding `CopySpell.additional_modifications`.
///
/// This is NOT a chained effect: a `CopySpell` puts the copy on the STACK, and
/// it becomes a token only as it resolves (CR 707.10f / CR 608.3f). A chained
/// effect running at CopySpell resolution would act on a stack object, not the
/// resulting permanent. `additional_modifications` is the carrier that rides the
/// copy through the stack→token transition (as Ob Nixilis's RemoveSupertype
/// does) — `apply_spell_copy_modifications` stamps AddKeyword/GrantTrigger onto
/// the copy at creation. Walking the whole assembled tree makes this fire at the
/// `lower_effect_chain_ir` chokepoint for the trigger-execute form (Nalfeshnee),
/// which never passes through the activated-ability `parse_effect_chain` wrappers.
///
/// CR 611.2c deviation (Nalfeshnee): Nalfeshnee's grant is conditional ("If it's
/// a permanent spell"); that condition is dropped upstream, so the rider is
/// appended unconditionally. Practically harmless — Choreographed mode-2 targets
/// a creature spell (always a permanent); a non-permanent copy's haste is inert
/// and its granted end-step-sacrifice trigger never fires (a copy of a
/// non-permanent spell ceases to exist as it resolves, CR 707.10).
pub(super) fn fold_copy_spell_gains_haste_and_quoted_grant(def: &mut AbilityDefinition) {
    if matches!(&*def.effect, Effect::CopySpell { .. }) {
        if let Some(mut sub) = def.sub_ability.take() {
            let folded = (sub.sub_link == SubAbilityLink::SequentialSibling)
                .then(|| match sub.effect.as_ref() {
                    // allow-noncombinator: destructuring an existing Unimplemented to read its description; not a construction.
                    Effect::Unimplemented {
                        description: Some(desc),
                        ..
                    } => parse_copy_gains_haste_and_quoted_grant(desc),
                    _ => None,
                })
                .flatten();
            match folded {
                Some(mods) => {
                    if let Effect::CopySpell {
                        additional_modifications,
                        ..
                    } = &mut *def.effect
                    {
                        additional_modifications.extend(mods);
                    }
                    // Drop the folded Unimplemented, preserving any deeper chain.
                    def.sub_ability = sub.sub_ability.take();
                }
                None => def.sub_ability = Some(sub),
            }
        }
    }
    if let Some(sub) = def.sub_ability.as_mut() {
        fold_copy_spell_gains_haste_and_quoted_grant(sub);
    }
    if let Some(els) = def.else_ability.as_mut() {
        fold_copy_spell_gains_haste_and_quoted_grant(els);
    }
}

/// CR 702.10a + CR 603.1 + CR 701.21a: Decompose "[Tt]he copy gains
/// <keyword(s)> and \"<quoted triggered ability>\"" into `ContinuousModification`s
/// (the granted quoted ability here being the CR 701.21a end-step "sacrifice ~"
/// trigger), reusing the shared keyword-list and quoted-ability classifiers.
/// Returns `None` unless the text has BOTH a keyword grant and a quoted-ability
/// grant, so an unrelated "the copy ..." Unimplemented is never mis-folded.
fn parse_copy_gains_haste_and_quoted_grant(desc: &str) -> Option<Vec<ContinuousModification>> {
    let lower = desc.to_lowercase();
    let tp = TextPair::new(desc, &lower);
    // Strip the "the copy " subject (case-insensitive), leaving "gains <...>" so
    // the shared keyword-clause extractor still sees the "gains" verb.
    // allow-noncombinator: TextPair dual-string prefix strip preserving original case; fixed known subject on a pre-classified clause, not parse-branch dispatch.
    let rest = tp.strip_prefix("the copy ")?.original;
    let mut mods = crate::parser::oracle_static::parse_continuous_modifications(rest);
    let quoted = crate::parser::oracle_static::parse_quoted_ability_modifications(rest);
    if mods.is_empty() || quoted.is_empty() {
        return None;
    }
    mods.extend(quoted);
    Some(mods)
}

/// CR 608.2c + CR 613.1f: A standalone "choose a [type] card exiled with ~"
/// ability — a `ChooseFromZone` from the host's linked-exile set
/// (`ExiledBySource`) with no follow-up consumer — persists its pick as the host's
/// "last chosen card" by appending an `Effect::RememberCard` sub-ability. A choice
/// with no consumer is otherwise a no-op no real card prints; the only cards with
/// this shape feed a companion `TargetFilter::ChosenCard` grant (Koh, the Face
/// Stealer — "has all activated and triggered abilities of the last chosen card").
/// RememberCard reads the resolution chain's published pick via the
/// `TrackedSetId(0)` sentinel (`resolve_tracked_set_sentinel`).
pub(super) fn append_remember_card_to_standalone_exiled_choice(def: &mut AbilityDefinition) {
    if def.sub_ability.is_some() {
        return;
    }
    let from_linked_exile = matches!(
        &*def.effect,
        Effect::ChooseFromZone { filter: Some(f), .. } if filter_mentions_exiled_by_source(f)
    );
    if !from_linked_exile {
        return;
    }
    def.sub_ability = Some(Box::new(AbilityDefinition::new(
        AbilityKind::Spell,
        Effect::RememberCard {
            target: TargetFilter::TrackedSet {
                id: crate::types::identifiers::TrackedSetId(0),
            },
            retention: crate::types::ability::RememberRetention::Replace,
        },
    )));
}

/// CR 607.2d + CR 608.2c: A standalone battlefield-object choice head
/// (`Effect::ChooseObjectsIntoTrackedSet`) whose chain reads the pick must
/// persist it: splice an `Effect::RememberCard` between the choice head and its
/// old continuation, so the resolution chain records the chosen object on the
/// source as `ChosenAttribute::Card` — the durable form every "the chosen
/// ‹object›" reader (`TargetFilter::ChosenCard`) resolves against.
///
/// Link policy: the old continuation is MOVED under the new node unchanged, so
/// it keeps its own `sub_link` (the parser-produced `SequentialSibling`
/// included); the new `RememberCard` node is built with `AbilityDefinition::new`
/// and so is a `ContinuationStep` of the choice instruction's own resolution.
/// No link is re-stamped, so skip/decline behavior for gated or optional
/// parents is preserved by construction.
pub(super) fn ensure_remember_card_after_object_choice(def: &mut AbilityDefinition) {
    if !matches!(&*def.effect, Effect::ChooseObjectsIntoTrackedSet { .. }) {
        return;
    }
    let Some(old_sub) = def.sub_ability.take() else {
        return;
    };
    let mut remember = AbilityDefinition::new(
        AbilityKind::Spell,
        Effect::RememberCard {
            target: TargetFilter::TrackedSet {
                id: crate::types::identifiers::TrackedSetId(0),
            },
            retention: crate::types::ability::RememberRetention::Replace,
        },
    );
    remember.sub_ability = Some(old_sub);
    def.sub_ability = Some(Box::new(remember));
}

/// Recursively detect a `TargetFilter::ExiledBySource` leaf (possibly nested under
/// `And`/`Or`) — the "exiled with ~" linked-exile marker.
pub(super) fn filter_mentions_exiled_by_source(filter: &TargetFilter) -> bool {
    match filter {
        TargetFilter::ExiledBySource => true,
        TargetFilter::And { filters } | TargetFilter::Or { filters } => {
            filters.iter().any(filter_mentions_exiled_by_source)
        }
        _ => false,
    }
}

/// CR 115.1: True when a `ChangeZone` clause selects from the battlefield
/// (explicitly or by permanent-type default) rather than a private/off-BF zone.
pub(super) fn change_zone_selects_battlefield_permanent(
    origin: Option<Zone>,
    target: &TargetFilter,
) -> bool {
    if target.is_context_ref() {
        return false;
    }
    if origin.is_some_and(|zone| zone != Zone::Battlefield) {
        return false;
    }
    if let Some(zone) = target.extract_in_zone() {
        return zone == Zone::Battlefield;
    }
    let zones = target.extract_zones();
    if !zones.is_empty() {
        return zones == [Zone::Battlefield];
    }
    matches!(target, TargetFilter::Typed(_))
}

/// CR 115.10a + CR 608.2d: shared ChangeZone stack-vs-resolution classifier.
/// `fragment_lower` must be the moved-object clause / predicate only — never a
/// subject prefix like "Target player …", which would false-positive the
/// `"target "` scan and force Stack.
///
/// Used by `target_choice_timing_for_clause` (`ChangeZone` only — mass
/// `ChangeZoneAll` keeps the historical Stack default there) and by the
/// `"target player" + ChangeZone/ChangeZoneAll` TargetOnly wrap (Strategic
/// Betrayal #6505, Relic of Progenitus #6446).
pub(super) fn change_zone_target_choice_timing(
    origin: Option<Zone>,
    target: &TargetFilter,
    has_multi_target: bool,
    fragment_lower: &str,
) -> TargetChoiceTiming {
    // CR 400.1 + CR 115.10a + CR 608.2d: a target filter that names more than
    // one zone is a multi-origin population (Next of Kin's "from your hand or
    // from the command zone"). The producer deliberately leaves `origin: None`
    // because one `Zone` cannot hold the union, so the filter's own zones are
    // the authority here too; without this the clause falls through to the
    // battlefield/Stack default and the put card is treated as a stack target
    // instead of a choice announced while applying the effect.
    let target_zones = target.extract_zones();
    let off_battlefield_origin = origin.is_some_and(|zone| zone != Zone::Battlefield)
        || (has_multi_target || target_zones.len() > 1)
            && target_zones.iter().any(|zone| *zone != Zone::Battlefield);
    if off_battlefield_origin {
        // Off-BF non-"target " legs (Relic: "exiles a card from their graveyard")
        // are resolution picks; explicit "target cards …" (Memory's Journey) stay Stack.
        if nom_primitives::scan_contains(fragment_lower, "target ") {
            TargetChoiceTiming::Stack
        } else {
            TargetChoiceTiming::Resolution
        }
    } else if nom_primitives::scan_contains(fragment_lower, "target ") {
        TargetChoiceTiming::Stack
    } else if change_zone_selects_battlefield_permanent(origin, target) {
        // CR 115.1: battlefield non-targeted picks (Sothera / Strategic Betrayal
        // edict class) resolve via EffectZoneChoice after player_scope rebinding,
        // not stack targeting.
        TargetChoiceTiming::Resolution
    } else {
        TargetChoiceTiming::Stack
    }
}

#[cfg(test)]
mod r2_zone_union_timing_tests {
    use super::*;

    #[test]
    fn implicit_union_is_resolution_but_explicit_targets_and_scalar_choices_keep_timing() {
        let union = TargetFilter::Typed(TypedFilter {
            type_filters: vec![TypeFilter::Subtype("Spacecraft".into())],
            controller: Some(ControllerRef::You),
            properties: vec![FilterProp::InAnyZone {
                zones: vec![Zone::Hand, Zone::Graveyard],
            }],
        });
        assert_eq!(union.extract_zones(), vec![Zone::Hand, Zone::Graveyard]);
        assert_eq!(
            change_zone_target_choice_timing(
                None,
                &union,
                false,
                "put a spacecraft card from your hand or graveyard onto the battlefield"
            ),
            TargetChoiceTiming::Resolution
        );
        assert_eq!(
            change_zone_target_choice_timing(
                None,
                &union,
                false,
                "return target card from your hand or graveyard"
            ),
            TargetChoiceTiming::Stack
        );
        for zone in [Zone::Hand, Zone::Library, Zone::Graveyard] {
            let scalar = TargetFilter::Typed(TypedFilter {
                type_filters: vec![TypeFilter::Card],
                properties: vec![FilterProp::InZone { zone }],
                ..Default::default()
            });
            assert_eq!(
                change_zone_target_choice_timing(None, &scalar, false, "choose a card"),
                TargetChoiceTiming::Stack
            );
            assert_eq!(
                change_zone_target_choice_timing(None, &scalar, true, "choose cards"),
                TargetChoiceTiming::Resolution
            );
        }
        assert_eq!(
            change_zone_target_choice_timing(
                None,
                &TargetFilter::ParentTarget,
                false,
                "put it onto the battlefield"
            ),
            TargetChoiceTiming::Stack
        );
    }
}

pub(super) fn target_choice_timing_for_clause(clause_ir: &ClauseIr) -> TargetChoiceTiming {
    target_choice_timing_for_parsed(
        &clause_ir.parsed,
        clause_ir.source.fragment().unwrap_or_default(),
        clause_ir
            .declared_target_choice_timing
            .or_else(|| accepting_player_object_timing(clause_ir, &clause_ir.parsed.effect)),
        clause_ir.multi_target.is_some(),
        clause_ir.target_selection_mode,
    )
}

/// Whether an ability's printed clauses say "target" anywhere: a host reference
/// written as "target enchanted creature" stays targeted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PrintedTargetWord {
    Present,
    Absent,
}

impl PrintedTargetWord {
    pub(crate) fn from_clauses(clauses: &[ClauseIr]) -> Self {
        let present = clauses.iter().any(|clause| {
            nom_primitives::scan_contains(
                &clause
                    .source
                    .fragment()
                    .unwrap_or_default()
                    .to_ascii_lowercase(),
                "target ",
            )
        });
        if present {
            Self::Present
        } else {
            Self::Absent
        }
    }
}

/// CR 115.10a + CR 115.1b + CR 303.4b + CR 303.4m + CR 301.5f: "enchanted
/// creature" / "equipped creature" in an Aura's or Equipment's own instruction
/// names whatever the source is attached to. Unless the text says "target", the
/// host is affected, not targeted: it claims no announcement slot, so it never
/// "becomes the target" (ward, CR 702.21a) and shroud/hexproof can't stop the
/// instruction. The runtime binds the host as the instruction resolves
/// (`targeting::bind_resolution_attachment_hosts`).
///
/// Applied to the card's own fully composed ability (after every document
/// relation), when the host instruction heads the ability and every
/// instruction after it is a host follower (`is_parent_anaphor_follower`):
/// one that acts on that host or its controller or owner through "it", "that
/// permanent" or "that land's controller", and through nothing else (a later
/// sentence that only modifies the head, "That creature can't be
/// regenerated.", folds into the same node). CR 608.2c: those followers read
/// the host the head bound. When the head cannot act on the host (departed or
/// phased out) it does nothing; CR 608.2h: followers that read only the host's
/// controller or owner read its information (last known for a departed host),
/// and followers that need the host itself do nothing
/// (`effects::resolve_chain_body`). A chain with any other follower, one that
/// acts on its own subject or reads the host some other way (as a damage
/// source, or as a number through an object scope), keeps its stack-time
/// target, as do donor shapes ("becomes a copy of", "gains all activated
/// abilities of" the host). A host read through a filter-embedded
/// `ObjectCount { controller: ParentTargetController }` is not seen here;
/// Observed Stasis keeps its stack-time target because its follower's operand (the
/// drawing player) is not a host anaphor (`is_parent_anaphor_follower`).
pub(crate) fn convert_terminal_attachment_host_reference(
    def: &mut AbilityDefinition,
    printed: PrintedTargetWord,
) {
    if def.else_ability.is_some()
        || def.modal.is_some()
        || !def.mode_abilities.is_empty()
        || def.target_choice_timing != TargetChoiceTiming::Stack
        || def.effect.attachment_host_slot() != crate::types::ability::AttachmentHostSlot::Operand
        || !std::iter::successors(def.sub_ability.as_deref(), |node| {
            node.sub_ability.as_deref()
        })
        .all(is_parent_anaphor_follower)
    {
        return;
    }
    if printed == PrintedTargetWord::Absent
        && def
            .effect
            .target_filter()
            .is_some_and(TargetFilter::contains_source_attachment_host)
    {
        def.target_choice_timing = TargetChoiceTiming::Resolution;
    }
}

/// CR 608.2c: a node after a host instruction that announces no choice of its
/// own and names exactly the host — "it" / "that permanent" (`ParentTarget`),
/// "its controller" / "that land's controller" (`ParentTargetController`) or
/// "its owner" (`ParentTargetOwner`) — in its operand slot and in every slot
/// `effect_parent_ref_slots` surfaces, and reads no object some other way
/// (`reads_object_beyond_slots`).
fn is_parent_anaphor_follower(node: &AbilityDefinition) -> bool {
    node.else_ability.is_none()
        && node.modal.is_none()
        && node.mode_abilities.is_empty()
        && node.target_choice_timing == TargetChoiceTiming::Stack
        && node.effect.target_filter().is_some_and(is_host_anaphor)
        && crate::types::ability::effect_parent_ref_slots(&node.effect)
            .into_iter()
            .all(is_host_anaphor)
        && !reads_object_beyond_slots(node)
}

/// CR 120.1 + CR 608.2c + CR 608.2h: whether a node reads an object other than
/// through its object slots: as the source of the damage it deals ("It deals
/// damage equal to its power to its controller": the object that deals damage
/// is its source), or as a number in its effect or its condition that reads an
/// object the chain's targets supply ("equal to its power", "where X is its
/// mana value", "equal to that creature's power"). The host binding fills only
/// the node's slots, so such a node keeps its stack-time target.
fn reads_object_beyond_slots(node: &AbilityDefinition) -> bool {
    if matches!(
        *node.effect,
        Effect::DealDamage {
            damage_source: Some(_),
            ..
        }
    ) {
        return true;
    }
    let mut reads = false;
    node.effect.for_each_quantity_expr(&mut |quantity| {
        reads |= quantity_reads_chain_target_object(quantity);
    });
    reads
        || node.condition.as_ref().is_some_and(|condition| {
            condition.any_quantity_expr(&quantity_reads_chain_target_object)
        })
}

/// Whether `quantity` reads an object through a scope that the chain's targets,
/// or the object an earlier instruction handed the chain, can supply
/// (`object_scope_reads_chain_target`), or through a target slot of its own.
fn quantity_reads_chain_target_object(quantity: &QuantityExpr) -> bool {
    quantity.any_ref(&mut |qty| {
        crate::types::ability::quantity_ref_target_slot_spec(qty).is_some()
            || match crate::types::ability::quantity_ref_object_scope_read(qty) {
                crate::types::ability::ObjectScopeRead::ObjectInformation(scope)
                | crate::types::ability::ObjectScopeRead::CounterCount(scope) => {
                    object_scope_reads_chain_target(scope)
                }
                crate::types::ability::ObjectScopeRead::Unscoped => false,
            }
    })
}

/// CR 115.1 + CR 608.2c: the object scopes that resolve to the ability's
/// first object target, its recipient, its chain root's target or the object
/// an earlier instruction referred to. The source, event, batch, exile-pile and
/// fixed-object scopes name something else.
fn object_scope_reads_chain_target(scope: ObjectScope) -> bool {
    match scope {
        ObjectScope::Target
        | ObjectScope::Recipient
        | ObjectScope::Anaphoric
        | ObjectScope::Demonstrative
        | ObjectScope::ChainRootTarget => true,
        ObjectScope::Source
        | ObjectScope::EventSource
        | ObjectScope::EventTarget
        | ObjectScope::CostPaidObject
        | ObjectScope::AmassedArmy
        | ObjectScope::OtherRevealedCard
        | ObjectScope::OwnedLinkedExileCard
        | ObjectScope::BatchSource
        | ObjectScope::RingBearer
        | ObjectScope::GrantingObject
        | ObjectScope::SpecificObject { .. } => false,
    }
}

fn is_host_anaphor(filter: &TargetFilter) -> bool {
    matches!(
        filter,
        TargetFilter::ParentTarget
            | TargetFilter::ParentTargetController
            | TargetFilter::ParentTargetOwner
    )
}

/// CR 115.10a + CR 608.2d: the timing of one node of the clause's own sub chain
/// (`clause_ir.parsed.sub_ability`, whichever clause parser built it): the
/// accepting-player predicate the head uses, else the node's own timing.
pub(super) fn target_choice_timing_for_clause_sub(
    clause_ir: &ClauseIr,
    sub: &AbilityDefinition,
) -> TargetChoiceTiming {
    accepting_player_object_timing(clause_ir, &sub.effect).unwrap_or(sub.target_choice_timing)
}

/// The clause's own sub chain with every node timed by
/// `target_choice_timing_for_clause_sub` (assembly's single materialization).
pub(super) fn timed_clause_sub_chain(clause_ir: &ClauseIr) -> Option<Box<AbilityDefinition>> {
    let mut chain = clause_ir.parsed.sub_ability.clone();
    let mut node = chain.as_deref_mut();
    while let Some(def) = node {
        def.target_choice_timing = target_choice_timing_for_clause_sub(clause_ir, def);
        node = def.sub_ability.as_deref_mut();
    }
    chain
}

/// CR 115.10a + CR 608.2d: an accepting-player body ("any opponent may tap an
/// untapped creature they control") whose object is described, not called a
/// "target" in the clause's printed text (`PrintedTargetWord`), declares no
/// target: the player who accepts chooses the object while the ability
/// resolves. A determined object ("them", "that card") or a player is not a
/// choice of that kind and is not re-timed.
fn accepting_player_object_timing(
    clause_ir: &ClauseIr,
    effect: &Effect,
) -> Option<TargetChoiceTiming> {
    (clause_ir.opponent_may_scope.is_some()
        && effect
            .target_filter()
            .is_some_and(|filter| !filter.is_context_ref() && !filter.denotes_player_target())
        && PrintedTargetWord::from_clauses(std::slice::from_ref(clause_ir))
            == PrintedTargetWord::Absent)
        .then_some(TargetChoiceTiming::Resolution)
}

/// The clause's target-choice timing from its parsed effect and printed fragment; the
/// compound splitter's continuation has no `ClauseIr` of its own.
pub(super) fn target_choice_timing_for_parsed(
    parsed: &ParsedEffectClause,
    fragment: &str,
    declared: Option<TargetChoiceTiming>,
    clause_multi_target: bool,
    selection: TargetSelectionMode,
) -> TargetChoiceTiming {
    // CR 115.10a + CR 701.41a: a producer that expanded a keyword-action
    // SHORTHAND into a targeted effect already knows the answer the ladder below
    // is trying to infer, so its declaration wins outright. The ladder decides by
    // scanning this clause's PRINTED fragment for the literal word "target";
    // that scan is correct for printed prose and structurally blind to a
    // shorthand, whose printed fragment is not the ability's rules text
    // ("support 2" has no "target"; CR 701.41a defines it to mean "… up to two
    // other target creatures"). Checked FIRST rather than as a fallback: every
    // arm below can return early, so a later check would be unreachable for
    // exactly the shapes that need it — and ahead of the shared `lower` binding,
    // which this path never reads.
    if let Some(timing) = declared {
        return timing;
    }
    // CR 115.1d: the "is this a target?" decisions below read the clause's
    // printed text, so its lowercased fragment is computed once and shared.
    let lower = fragment.to_ascii_lowercase();
    let has_untargeted_resolution_choice = match &parsed.effect {
        // CR 115.10a + CR 608.2d: a described sticker recipient is chosen
        // during this instruction, independently of later printed targets.
        Effect::PutSticker { target, .. } if !target.is_context_ref() => true,
        // CR 115.1d + CR 608.2d: an Attach instruction whose ATTACHMENT operand
        // is itself an untargeted choice ("attach an Equipment", "cast that
        // card") resolves that choice while the effect resolves; its explicit
        // "target" counterpart stays stack-time via the shared guard below.
        Effect::Attach { attachment, .. } if !attachment.is_context_ref() => true,
        // CR 115.1d + CR 608.2d: HOST-side described choice — the attachment role
        // already resolves without a player choice (a context reference: the source,
        // the moved card, the gained-control object) and the host is a described
        // battlefield object that would otherwise claim a declared slot. The printed
        // verb guard below is what keeps keyword-generated Equip/Fortify/Reconfigure
        // clauses at Stack: their fragment is the keyword line ("Equip {3}") with no
        // "attach " verb — measured: 730 cards match the non-text conjuncts, 660 of
        // them keyword-generated, and the four committed oracle_ir snapshot cards
        // (short_sword, abraxas_named_equip, conformer_shuriken, batterskull) all
        // carry fragment "Equip {N}". Without this conjunct a blanket admission
        // re-times ≈720 corpus cards and changes those four committed snapshots.
        // This arm also subsumes the removed ParentTarget + ZoneChangedThisWay shape:
        // armored skyhunter / gilgamesh / vault 101 keep Resolution here, while
        // adaptive armorer / masterpiece vault keep Stack via the shared "target "
        // guard below (their printed clause says "target creature you control"), and
        // the invincible iron man (a ParentTarget host) matches neither arm.
        //
        // PLURAL-ANAPHOR BOUNDARY: a plural attachment anaphor ("attach
        // them/those …") never reaches this arm — `parse_utility_imperative_ast`'s
        // explicit-targeted arm lowers it to
        // `Effect::unimplemented("plural_attachment_anaphor")` before any
        // `Effect::Attach` exists. Every measured plural-anaphor attachment
        // clause THAT REACHES THE EFFECT PARSER (Fumble, Helm of Kaldra) lowers
        // through that arm; Outfitted Jouster's tail is handled by its conjure
        // clause (`try_parse_conjure`), which builds the `Attach` over the
        // determined `LastCreated` set itself, so it never reaches this arm. The
        // sibling fallback arms cannot match a plural anaphor phrase either: the
        // token arm lists only singular anaphors and the Cass/Zack-Fair arm
        // requires the literal `equipment that was/were attached to`. The
        // promoted arm below is therefore total over `Effect::Attach`. A
        // SINGLE-operand anaphor ("it", "this Equipment") names a determined
        // operand and stays promoted.
        Effect::Attach {
            attachment,
            target,
            selection: _,
        } if attachment.is_context_ref()
            && crate::types::ability::attach_host_filter_needs_target_slot(target)
            && target.denotes_battlefield_objects()
            && nom_primitives::scan_contains(&lower, "attach ") =>
        {
            true
        }
        Effect::CastFromZone { .. } => true,
        _ => false,
    };
    if has_untargeted_resolution_choice {
        // CR 115.10a + CR 608.2d: "attach an Equipment" and "cast that card"
        // choose an untargeted object while resolving. Their explicit "target"
        // counterparts remain stack-time choices.
        if !nom_primitives::scan_contains(&lower, "target ") {
            return TargetChoiceTiming::Resolution;
        }
    }
    if let Effect::ChooseCounterKind { target, .. } = &parsed.effect {
        // CR 115.1 + CR 608.2d: "choose a counter on a permanent you
        // control" is an untargeted choice made while the ability resolves.
        // Context references are already bound and need no selection slot.
        if !nom_primitives::scan_contains(&lower, "target ") && !target.is_context_ref() {
            return TargetChoiceTiming::Resolution;
        }
    }
    if let Effect::PutCounter { target, .. } = &parsed.effect {
        // CR 115.10a: an object is a target only if the text uses the literal
        // word "target"; CR 608.2d: an untargeted choice is made "while
        // applying the effect" (at resolution), not at announcement. Was
        // previously scoped to `contains_source_attachment_host()` alone
        // (Equipped/Enchanted-host counters, e.g. "put a loyalty counter on
        // the equipped creature" — deterministic, no player choice). Widened
        // to every untargeted `PutCounter` recipient that isn't already a
        // deterministic `is_context_ref()` shape (SelfRef/ParentTarget/None/…,
        // which resolve automatically regardless of timing) — this is the
        // same generalization `MultiplyCounter` below already applies. Covers
        // "put a keyword counter on any creature you control" (Kathril,
        // Aspect Warper, issue #6321/#6533): each independent instruction in a
        // replicated keyword-counter chain must offer its own untargeted
        // choice at ITS OWN resolution (CR 608.2d), not inherit one shared
        // choice made once when the whole ability went on the stack.
        if !nom_primitives::scan_contains(&lower, "target ") && !target.is_context_ref() {
            return TargetChoiceTiming::Resolution;
        }
    }
    // CR 115.10a + CR 608.2d: an untargeted DESCRIBED damage recipient ("a
    // creature or player", "another creature you control") is not announced when
    // the ability goes on the stack — only a thing identified by the word "target"
    // is a target — it is chosen while the damage is applied. The shape question
    // ("is this a described population the controller chooses from?") is the
    // resolver's own predicate, so what is timed for resolution here is exactly
    // what the resolver prompts for. Excluded and left on their existing readings:
    // anything the text says "target" about (the same printed-fragment scan as
    // every arm above), a divided or multi-target announcement, a damage source
    // other than the ability's own (a targets-positional referent, or the triggering event's source), and a selection the game makes
    // rather than the controller ("chosen at random": CR 101.1, the card's own
    // words override the controller's default choice).
    if let Effect::DealDamage {
        damage_source: None,
        target,
        ..
    } = &parsed.effect
    {
        if selection == TargetSelectionMode::Chosen
            && !clause_multi_target
            && parsed.multi_target.is_none()
            && parsed.distribute.is_none()
            && !nom_primitives::scan_contains(&lower, "target ")
            && crate::types::ability::names_resolution_chosen_recipient(target)
        {
            return TargetChoiceTiming::Resolution;
        }
    }
    // CR 701.10e + CR 115.10a + CR 608.2d: the untyped counter-multiplication
    // ("double the number of each kind of counter on <recipient>") names its
    // recipient by DESCRIPTION unless the text uses the literal word "target".
    // A described recipient is chosen while the effect is applied, so no
    // cast/trigger-time target slot is built (`ability_utils::
    // collect_target_slots_inner` is gated on `TargetChoiceTiming::Stack`).
    //
    // `!target.is_context_ref()` mirrors the `PutCounter` arm above: a
    // deterministic anaphor (`SelfRef` / `TriggeringSource` / `ParentTarget`)
    // resolves automatically regardless of timing, so re-timing it buys nothing
    // and would only churn behavior. This is deliberately a SEPARATE arm from the
    // `MultiplyCounter` one below rather than a shared
    // `is_counter_multiplication()` arm: `MultiplyCounter` has always omitted the
    // conjunct, and adding it there would flip THIRTY-ONE shipping cards from
    // `Resolution` to `Stack` for no behavioral gain, across all FOUR anaphor
    // classes. Census measured over the full generated corpus by the DEFINITION
    // of the conjunct — every `MultiplyCounter` whose recipient satisfies
    // `TargetFilter::is_context_ref()`, not a hand-picked list of variants; all
    // 31 are `Resolution` today. Not measured over the committed test fixture,
    // which contains only a fraction of them:
    //   * `SelfRef` (14)          — Primordial Hydra, Level Up, Lily Bowen (Raging
    //                               Grandma), Voracious Hydra, Solarion, Mossborn
    //                               Hydra, Dragonsguard Elite, Evolution Vat,
    //                               Elvish Vatkeeper, Ascendant Acolyte, Big Mother
    //                               Mouser, Paradox Zone, Sisterhood of Karn,
    //                               The Millennium Calendar
    //   * `TriggeringSource` (5)  — Aragorn (Hornburg Hero), Fractal Harness,
    //                               Byrke (Long Ear of the Law), Seismic Tutelage,
    //                               Sword of Hours
    //   * `TrackedSet` (2)        — Biogenic Upgrade, Omnivorous Flytrap
    //                               ("distribute N +1/+1 counters among … target
    //                               creatures, then double the number of +1/+1
    //                               counters on each of THOSE creatures" — the
    //                               recipient is the distributed-among set, which
    //                               `is_context_ref()` covers and a variant-name
    //                               census would miss)
    //   * `ParentTarget` (10)     — Scythecat Cub, Turtle Van, Fangs of Kalonia,
    //                               Growth Curve, Invigorating Surge, Sage of the
    //                               Fang, Sazh Katzroy, Solidarity of Heroes,
    //                               Study the Classics, Visions of Dominance
    //                               (chained sub-abilities whose recipient is the
    //                               PARENT clause's chosen target; a `Stack`-timed
    //                               `ParentTarget` would ask
    //                               `collect_target_slots_inner` to build a
    //                               player-chosen slot for an anaphor with no
    //                               chooser)
    // Sibling parity means each variant gets the rule that is right for it, not
    // that a working arm is retro-fitted. `counter.rs`'s anaphor pin holds all
    // four classes at `Resolution`; regenerate the census from the corpus rather
    // than trusting this card list after a parser change.
    if let Effect::Double {
        target_kind: crate::types::ability::DoubleTarget::Counters { .. },
        target,
    } = &parsed.effect
    {
        if !nom_primitives::scan_contains(&lower, "target ") && !target.is_context_ref() {
            return TargetChoiceTiming::Resolution;
        }
    }
    if matches!(parsed.effect, Effect::MultiplyCounter { .. })
        && !nom_primitives::scan_contains(&lower, "target ")
    {
        return TargetChoiceTiming::Resolution;
    }
    // CR 701.26a/b: only single-target tap/untap (legacy `Tap`/`Untap`) takes
    // the resolution-timing branch; the mass scope never declares multi-target.
    if matches!(
        parsed.effect,
        Effect::SetTapState {
            scope: EffectScope::Single,
            ..
        }
    ) && clause_multi_target
        && !nom_primitives::scan_contains(&lower, "target ")
    {
        return TargetChoiceTiming::Resolution;
    }

    // CR 115.10a + CR 608.2d: a `ChooseOneOf` whose every branch was ALREADY
    // stamped `Resolution` (by the producer that built it — the shared-
    // recipient counter-choice reader's untargeted-recipient path, currently
    // the only stamper) is a choice made entirely while the effect resolves —
    // no cast-time slot for the outer wrapper either.
    //
    // Deliberately keyed on the branch's OWN `target_choice_timing`, not on
    // `TargetFilter::is_context_ref()`: a `TypedFilter` can equally represent
    // a literal "target creature" (kept `Stack` elsewhere in this file only
    // because the shared-recipient reader retargets it to `ParentTarget`
    // before it gets here) or a described, untargeted recipient — the filter
    // SHAPE alone cannot tell those apart, so a structural
    // `!target.is_context_ref()` check here would misclassify any OTHER
    // `Effect::ChooseOneOf` producer (present or future) whose branches carry
    // an unretargeted `Typed` filter for a genuinely literal target (e.g. an
    // independently-parsed "A or B" inline choice — `try_parse_choose_one_of_
    // inline` — never runs the shared-recipient lift/retarget pass at all).
    // The `target_choice_timing == Resolution` stamp is authoritative
    // precisely because nothing else ever writes it onto a `PutCounter`
    // branch def today (`ability_definition_from_clause` does not propagate
    // it, so every other producer's branches default to `Stack`); this arm
    // therefore only ever CARRIES that upstream decision into the wrapper,
    // never re-derives its own. Also gated on `Effect::PutCounter` so a
    // hypothetical future stamp on some other branch effect kind does not
    // silently widen this arm.
    //
    // A `scan_contains(fragment, "target ")` re-check on `clause_ir.source` is
    // deliberately NOT used either: a `ChooseOneOf` clause synthesized by the
    // shared-recipient reader has no distinct parse span of its own
    // (`ParsedEffectClause` carries no `source` field), so its fragment
    // resolves to the enclosing chunk / whole line ("Destroy **target**
    // artifact.") — a fragment key here would wrongly suppress the arm and
    // leave Dismantle's recipient a cast-time slot with no legal artifact,
    // i.e. uncastable.
    //
    // Every shipping `ChooseOneOf`-of-`PutCounter` card (dwarven armorer,
    // elspeth resplendent, invoke the ancients, owen grady, vivien monsters'
    // advocate) is produced by the retarget-then-lift path, so none of their
    // branches is ever stamped `Resolution` — `.all()` fails for all of them
    // and they keep `Stack` unchanged.
    if let Effect::ChooseOneOf { branches, .. } = &parsed.effect {
        let all_branches_choose_recipient_at_resolution = !branches.is_empty()
            && branches.iter().all(|branch| {
                branch.target_choice_timing == TargetChoiceTiming::Resolution
                    && matches!(&*branch.effect, Effect::PutCounter { .. })
            });
        if all_branches_choose_recipient_at_resolution {
            return TargetChoiceTiming::Resolution;
        }
    }

    // Mass `ChangeZoneAll` stays Stack here (pre-#6446). The TargetOnly wrap
    // may still stamp Resolution on ChangeZoneAll resolution-picks via the
    // shared helper; clause-IR timing must not silently reclassify every
    // off-BF mass move (Bomat Courier / Jace −12 snapshot regressions).
    let Effect::ChangeZone { origin, target, .. } = &parsed.effect else {
        return TargetChoiceTiming::Stack;
    };
    let has_multi_target = clause_multi_target || parsed.multi_target.is_some();
    change_zone_target_choice_timing(*origin, target, has_multi_target, &lower)
}

/// CR 303.4f: Aura entering by non-spell means — controller chooses the enchanted object.
/// CR 301.5b: Equipment entering attached via "put onto the battlefield attached to" wiring.
/// CR 603.7d + CR 603.7e: a delayed trigger retains its creating source/controller.
/// CR 608.2c: Bare "it" anaphor in a later clause binds to the typed referent of an earlier clause.
///
/// Walk the chain and set `forward_result: true` on every `Dig`/`ChangeZone`
/// whose `destination` is `Battlefield` and whose chained sub-ability anchors
/// on the just-moved card. Two anchor shapes are recognized:
///
/// 1. `Attach` sub with a `ZoneChangedThisWay` condition — the Oracle text
///    said "If a[n] [type] is/was put onto the battlefield this way,
///    [attach it]" (Armored Skyhunter, Stonehewer Giant). The just-moved
///    card becomes the attaching object.
/// 2. A non-Attach sub that needs a `ParentTarget` referent, or an embedded
///    generic-grant/duplicate operand that names the just-moved card. Emperor
///    of Bones' "It gains haste. Sacrifice it at the beginning of the next end
///    step" keeps that returned-object context separate from the ability source.
///    A primary `SelfRef` alone names the original source and does not enable
///    this result forwarding.
///
/// Recurses through nested sub-abilities so chains of arbitrary depth
/// (e.g. Skyhunter's Dig → Attach → PutAtLibraryPosition) are covered.
/// CR 122.1 + CR 614.1c: "If a Hero enters this way, it enters with an
/// additional +1/+1 counter on it" riders on a parent battlefield zone change
/// are entry replacement properties, not post-move `PutCounter` subs.
/// CR 608.2c + CR 611.2c: the two-target fight class — "Choose target creature
/// you control and target creature you don't control. … [buff the you-control
/// creature]. Then those creatures fight each other." (Malamet Battle Glyph,
/// Longstalk Brawl, Duel for Dominance, Tail Swipe, Joust, Blizzard Brawl, #4751).
/// Chain descent propagates only the most-recent (opponent) target to later
/// nodes, so the buff's back-reference to "the creature you control" — and any
/// entered-this-turn condition subject — would bind the OPPONENT's creature (or,
/// for `Pump`/`GenericEffect`, an unscoped whole-board target). When the chain
/// declares >= 2 `TargetOnly` object slots, re-key the buff to
/// `ParentTargetSlot { index: 0 }` (the first-declared you-control creature —
/// `try_parse_two_targets` emits it first) and bind a `PutCounter`'s
/// `TargetMatchesFilter` condition to the same slot 0. Covers every buff shape
/// the class uses: `PutCounter{ParentTarget}` (counter cards),
/// `Pump{Any|ParentTarget}` (Tail Swipe / Joust), and a SelfRef-affected
/// `GenericEffect{target:None}` (Blizzard's "gets +N/+M and gains <keyword>").
/// Longstalk's `AdditionalCostPaid` and Duel's count gate are not
/// `TargetMatchesFilter`, so their conditions stay node-local. The reciprocal
/// "those creatures fight each other" object is `ParentTarget` by design
/// (`parse_fight_target`), so the fight itself needs no rekey.
pub(super) fn rewrite_two_target_counter_chain(def: &mut AbilityDefinition) {
    // CR 611.2c + CR 701.14a: gate on the class's ACTUAL signature — a chain that
    // both declares >= 2 typed target slots AND contains an `Effect::Fight`. The
    // slot count alone is a proxy for "two-target declaration"; it says nothing
    // about a fight, so on its own it would let the widened `Pump`/`GenericEffect`
    // rekey fire on any future >= 2-target chain that happens to route an unscoped
    // buff here. Requiring the `Fight` node makes the guard encode the two-target
    // FIGHT class the function is named for, so the rekey is safe by construction
    // rather than by the current pool happening not to trip it (matthewevans
    // review, #4751). All six class cards (Malamet Battle Glyph, Longstalk Brawl,
    // Duel for Dominance, Tail Swipe, Joust, Blizzard Brawl) carry "those
    // creatures fight each other" as a later node in the same chain.
    if count_typed_target_only_slots(def) >= 2 && chain_contains_fight(def) {
        rekey_counter_slot_in_chain(def);
    }
}

/// True if this definition or any node reachable through its `sub_ability` /
/// `else_ability` chain is an `Effect::Fight` (CR 701.14a). The two-target fight
/// class always emits the fight as a later node in the same chain, so a linear
/// descent suffices.
fn chain_contains_fight(def: &AbilityDefinition) -> bool {
    matches!(&*def.effect, Effect::Fight { .. })
        || def.sub_ability.as_deref().is_some_and(chain_contains_fight)
        || def
            .else_ability
            .as_deref()
            .is_some_and(chain_contains_fight)
}

fn count_typed_target_only_slots(def: &AbilityDefinition) -> usize {
    let here = usize::from(matches!(
        &*def.effect,
        Effect::TargetOnly {
            target: TargetFilter::Typed(_)
        }
    ));
    here + def
        .sub_ability
        .as_deref()
        .map_or(0, count_typed_target_only_slots)
        + def
            .else_ability
            .as_deref()
            .map_or(0, count_typed_target_only_slots)
}

fn rekey_counter_slot_in_chain(def: &mut AbilityDefinition) {
    let rekeyed = match &mut *def.effect {
        // CR 608.2c: "put a +1/+1 counter on [the you-control creature]" — the
        // `ParentTarget`/"it" anaphor must bind slot 0 (Malamet / Longstalk /
        // Duel), not the most-recent opponent target.
        Effect::PutCounter { target, .. } if matches!(target, TargetFilter::ParentTarget) => {
            *target = TargetFilter::ParentTargetSlot { index: 0 };
            true
        }
        // CR 611.2c + CR 608.2c: "the creature you control gets +N/+N" — the
        // definite back-reference (Tail Swipe / Joust / Blizzard Brawl, #4751)
        // resolves to slot 0 (the first-declared you-control creature), not the
        // whole battlefield. Only the two-target fight chain routes a `Pump`
        // through here (guarded by `count_typed_target_only_slots >= 2`), where an
        // unscoped `Any`/`ParentTarget` target is always that back-reference.
        Effect::Pump { target, .. }
            if matches!(target, TargetFilter::Any | TargetFilter::ParentTarget) =>
        {
            *target = TargetFilter::ParentTargetSlot { index: 0 };
            true
        }
        // CR 611.2c + CR 613: "the creature you control gets +N/+M and gains
        // <keyword>" lowers to a `GenericEffect` whose per-target static applies
        // to `SelfRef` (the effect's own target). Blizzard Brawl leaves that
        // target unwired (`None`); bind it to slot 0 so the buff lands on the
        // first-declared you-control creature, not nowhere. Guarded on a
        // SelfRef-affected static so a global anthem (`affected: Typed(...)`,
        // `target: None`) is never captured.
        Effect::GenericEffect {
            target,
            static_abilities,
            ..
        } if target.is_none()
            && static_abilities
                .iter()
                .any(|s| matches!(s.affected, Some(TargetFilter::SelfRef))) =>
        {
            *target = Some(TargetFilter::ParentTargetSlot { index: 0 });
            true
        }
        _ => false,
    };
    if rekeyed {
        // CR 608.2c: the counter node's own condition ("if the creature you
        // control entered this turn") must test slot 0, not this node's
        // most-recent (opponent) local target.
        if let Some(AbilityCondition::TargetMatchesFilter { subject_slot, .. }) =
            def.condition.as_mut()
        {
            *subject_slot = Some(0);
        }
    }
    if let Some(sub) = def.sub_ability.as_mut() {
        rekey_counter_slot_in_chain(sub);
    }
    if let Some(els) = def.else_ability.as_mut() {
        rekey_counter_slot_in_chain(els);
    }
}

/// CR 608.2c + CR 614.1c + CR 122.6: the one producer/condition shape under which an
/// "… enters this way" entry-counter rider folds into its mover: the nearest
/// preceding instruction moves an object onto the battlefield, and the rider is
/// gated on an object entering this way. Shared by the fold below and the
/// chain-ladder rider dispatch, so the two cannot disagree about which riders
/// have a producer.
fn battlefield_entry_counter_slot(
    effect: &mut Effect,
) -> Option<&mut Vec<(TargetFilter, CounterType, QuantityExpr)>> {
    match effect {
        Effect::ChangeZone {
            destination: Zone::Battlefield,
            conditional_enter_with_counters,
            ..
        } => Some(conditional_enter_with_counters),
        Effect::CreateDelayedTrigger { effect, .. } => match effect.effect.as_mut() {
            Effect::ChangeZoneAll {
                destination: Zone::Battlefield,
                conditional_enter_with_counters,
                ..
            } => Some(conditional_enter_with_counters),
            _ => None,
        },
        _ => None,
    }
}

fn effect_moves_to_battlefield(effect: &Effect) -> bool {
    match effect {
        Effect::ChangeZone {
            destination: Zone::Battlefield,
            ..
        } => true,
        Effect::CreateDelayedTrigger { effect, .. } => matches!(
            effect.effect.as_ref(),
            Effect::ChangeZoneAll {
                destination: Zone::Battlefield,
                ..
            }
        ),
        _ => false,
    }
}

pub(super) fn entry_rider_folds_into(prior: &Effect, cond: &AbilityCondition) -> bool {
    effect_moves_to_battlefield(prior)
        && matches!(
            cond,
            AbilityCondition::ZoneChangedThisWay {
                destination: None | Some(Zone::Battlefield),
                arrival_controller: None,
                ..
            }
        )
}

pub(super) fn fold_enters_this_way_counter_rider(def: &mut AbilityDefinition) {
    let parent_moves_to_battlefield = effect_moves_to_battlefield(&def.effect)
        || matches!(
            *def.effect,
            Effect::Dig {
                destination: Some(Zone::Battlefield),
                ..
            }
        );
    if !parent_moves_to_battlefield {
        if let Some(sub) = def.sub_ability.as_mut() {
            fold_enters_this_way_counter_rider(sub);
        }
        if let Some(else_branch) = def.else_ability.as_mut() {
            fold_enters_this_way_counter_rider(else_branch);
        }
        return;
    }

    let Some(mut rider) = def.sub_ability.take() else {
        return;
    };

    // CR 122.6: counters given as an object enters the battlefield use the
    // same entry-counter representation as counters put on a battlefield object.
    // Only the shared producer/condition shape folds (`entry_rider_folds_into`);
    // a `Dig` parent, other named destinations and non-this-way conditions
    // remain standalone riders.
    let mut entries = Vec::new();
    loop {
        let Some(condition @ AbilityCondition::ZoneChangedThisWay { filter, .. }) =
            rider.condition.as_ref()
        else {
            if entries.is_empty() {
                def.sub_ability = Some(rider);
                fold_enters_this_way_counter_rider(def.sub_ability.as_mut().unwrap());
                return;
            }
            def.sub_ability = Some(rider);
            break;
        };
        let Effect::PutCounter {
            counter_type,
            count,
            target: TargetFilter::ParentTarget,
        } = &*rider.effect
        else {
            if entries.is_empty() {
                def.sub_ability = Some(rider);
                fold_enters_this_way_counter_rider(def.sub_ability.as_mut().unwrap());
                return;
            }
            def.sub_ability = Some(rider);
            break;
        };
        if !entry_rider_folds_into(&def.effect, condition) {
            if entries.is_empty() {
                def.sub_ability = Some(rider);
                fold_enters_this_way_counter_rider(def.sub_ability.as_mut().unwrap());
                return;
            }
            def.sub_ability = Some(rider);
            break;
        }
        entries.push((filter.clone(), counter_type.clone(), count.clone()));
        let Some(next) = rider.sub_ability.take() else {
            break;
        };
        rider = next;
    }

    if let Some(slot) = battlefield_entry_counter_slot(&mut def.effect) {
        entries.reverse();
        slot.extend(entries);
    }
    if let Some(sub) = def.sub_ability.as_mut() {
        fold_enters_this_way_counter_rider(sub);
    }
}

/// CR 608.2c + CR 701.9a + CR 701.21a + CR 701.25a: Rebind the parser's generic
/// bare-pronoun default (`TargetFilter::ParentTarget` — no chosen target and no
/// clearer antecedent reached the clause parser, per `resolve_pronoun_target`'s
/// fallthrough arm) to the moved object (`TargetFilter::LastZoneChanged`) in a
/// sub-ability gated by a discard/sacrifice/surveil-this-way reflexive
/// condition (`AbilityCondition::ZoneChangedThisWay { .. }`) whose PARENT
/// effect is the `Discard`/`Sacrifice`/`Surveil` that created the reflexive
/// gate. See `reflexive_gate_destination_matches_parent` for the per-parent
/// `destination` shape each of the three verbs requires.
///
/// Neither `Effect::Discard.target` (the ACTING PLAYER), `Effect::Sacrifice
/// .target` (the ELIGIBILITY filter for what may be sacrificed), nor
/// `Effect::Surveil.target` (WHO surveils) names the specific card/permanent
/// that actually moved — that object is known only once the move resolves
/// (`state.last_zone_changed_ids`). This is why the sibling battlefield-entry
/// "this way" class (`fold_enters_this_way_counter_rider`,
/// `destination: Some(Zone::Battlefield)`) stays on `TargetFilter::ParentTarget`
/// for its own gated riders: "you put an artifact onto the battlefield this
/// way" IS itself the parent effect's declared target (Oviya, Automech
/// Artisan's "put an artifact card from your hand onto the battlefield"
/// already names that artifact), so a bare pronoun in ITS gated body correctly
/// resolves to `ParentTarget` — there is no equivalent declared target for a
/// discard/sacrifice parent, so the SAME parser default is wrong here and must
/// be corrected.
///
/// MUST run before `oracle_trigger::lower_trigger_ir`'s later
/// `lift_parent_target_to_triggering_source_in_ability` pass, which — for
/// event-source-bearing trigger modes including `TriggerMode::ChangesZone`
/// (self-ETB triggers) — blindly rewrites any remaining top-level
/// `ParentTarget` on a `ChangeZone`/`Sacrifice`/`CopyTokenOf` effect to
/// `TriggeringSource` (correct for a *direct* "whenever you discard a card,
/// exile it" trigger, where `ParentTarget` names the discarded card, but wrong
/// here: it would rebind to the ETB SOURCE — Silvan Reveler itself, already on
/// the battlefield — not the discarded card several sub-abilities deep). This
/// pass runs during `assemble_effect_chain` (`oracle_effect::lower_effect_chain_ir`
/// → `oracle_effect::assembly::assemble_effect_chain`), which
/// `lower_trigger_effect_chain` calls to build `execute` BEFORE
/// `lower_trigger_ir` applies that later lift — so once this pass has already
/// rebound the target to `LastZoneChanged`, the later pass's own
/// `matches!(target, TargetFilter::ParentTarget)` guard no longer matches and
/// leaves it alone.
///
/// Runs as a POST-HOC rewrite over the fully assembled ability tree —
/// mirroring the sibling `rebind_triggering_source_to_parent_target`
/// (`oracle_effect/mod.rs`, gated on a self-referential disjunctive delayed
/// trigger) — rather than as parse-time `ParseContext::object_pronoun_ref`
/// threading, since the clause dispatcher's many candidate-recognizer paths
/// do not reliably carry a per-chunk context pin this deep (each candidate
/// may re-derive its own target parse via the context-free `parse_target`
/// wrapper). Walking parent/child adjacency on the assembled tree is exact
/// regardless of which internal recognizer produced the child's effect.
///
/// Silvan Reveler (issue #8122): "When this creature enters, draw a card,
/// then discard a card. If you discard a land card this way, put it from
/// your graveyard onto the battlefield tapped." Without this rewrite, "it"
/// resolves to `TriggeringSource` (Silvan Reveler itself, already on the
/// battlefield), so the land never leaves the graveyard.
///
/// Chandra, Chill of Compliance: "Surveil 1. If you put a noncreature,
/// nonland card into your graveyard this way, put that card into your hand."
/// (Enlightened Confidant shares the shape.) Without this rewrite, "that
/// card" resolves to bare `ParentTarget`, which names nothing — `Surveil`
/// declares no card-shaped target of its own (`Effect::Surveil.target` is WHO
/// surveils, a player) — so the card silently stays in the graveyard.
///
/// SCOPE — narrowed to `Effect::ChangeZone`'s own `target` field only (#8250
/// review): `TargetFilter::ParentTarget` is not exclusive to "no antecedent
/// reached the parser" — it is also the standing representation for "this
/// ability's own separately-declared target" wherever that target is chosen
/// once for the whole ability chain per CR 601.2c/603.3d (a fresh "target
/// player or planeswalker"/"target creature or planeswalker" nested inside a
/// discard/sacrifice-this-way rider carries `ParentTarget` on ITS OWN
/// `DealDamage.target` field for exactly that reason). Cragganwick Cremator
/// ("...this creature deals damage equal to that card's power to target
/// player or planeswalker") and Narset of the Ancient Way's -2 ("...Narset
/// deals damage equal to that card's mana value to target creature or
/// planeswalker") both parse to `DealDamage { target: ParentTarget, .. }`
/// under the very same `ZoneChangedThisWay { destination: None, .. }` gate as
/// Silvan Reveler's `ChangeZone` — confirmed against `parse_effect_chain`'s
/// output before this pass runs. A blanket `each_target_filter_mut` walk over
/// `sub.effect` cannot distinguish "the bare moved-object pronoun" from "this
/// effect's own freshly-chosen target that merely happens to reuse the
/// `ParentTarget` sentinel", and previously rewrote both, redirecting
/// Cragganwick's and Narset's damage to the discarded/exiled card instead of
/// the chosen recipient. Only `Effect::ChangeZone` — the effect class that
/// literally moves the referenced object, matching "put it"/"return it"/
/// "exile it" phrasing (CR 400.7 moved-object identity) — is targeted here;
/// a `DealDamage` (or any other effect) sibling in the same gated rider is
/// left untouched, preserving its own independently-resolved target.
pub(super) fn rebind_zone_changed_this_way_pronoun_to_moved_object(def: &mut AbilityDefinition) {
    // Computed up front (before borrowing `def.sub_ability` below) purely to
    // keep the two borrows disjoint and obviously so — see
    // `ReflexiveGateParent`'s doc comment for what each variant requires of
    // the paired `ZoneChangedThisWay.destination`.
    let parent_kind = ReflexiveGateParent::from_effect(&def.effect);
    if let Some(sub) = def.sub_ability.as_deref_mut() {
        let gate_destination = match &sub.condition {
            Some(AbilityCondition::ZoneChangedThisWay { destination, .. }) => Some(*destination),
            _ => None,
        };
        if let Some(destination) = gate_destination {
            if parent_kind.destination_matches(destination) {
                // Narrow to `ChangeZone`'s own target field — see the SCOPE
                // note above. Do NOT widen to `each_target_filter_mut`: that
                // walker also visits `DealDamage`/`Discard`/`Mill`/etc.
                // targets that may independently and correctly carry
                // `ParentTarget` for their own declared target.
                if let Effect::ChangeZone { target, .. } = sub.effect.as_mut() {
                    if *target == TargetFilter::ParentTarget {
                        *target = TargetFilter::LastZoneChanged;
                    }
                }
            }
        }
    }
    if let Some(sub) = def.sub_ability.as_deref_mut() {
        rebind_zone_changed_this_way_pronoun_to_moved_object(sub);
    }
    if let Some(els) = def.else_ability.as_deref_mut() {
        rebind_zone_changed_this_way_pronoun_to_moved_object(els);
    }
}

/// CR 608.2c + CR 607.2a: in "[exile it]. If a creature is put into exile this
/// way, return each other card exiled with ~" (Mysterious Limousine) and
/// "[exile it]. If you do, return each other card exiled with this artifact"
/// (Mimic Vat), "other" means other than the card(s) the exile instruction just
/// moved, so the `And` of the linked pile gains an explicit
/// `Not { LastZoneChanged }` leg (the ledger of the instruction just performed)
/// instead of the pile reader consulting that ledger. Whatever gates the
/// return, and whichever exile instruction precedes it (`chain_clause_is_exile_producer`:
/// Duplicity's and Moonring Mirror's "exile all cards from your hand" included), the
/// sub-ability that follows it directly carries it.
pub(super) fn exclude_this_way_cards_from_other_linked_pile(def: &mut AbilityDefinition) {
    let parent_exiles = super::chain_clause_is_exile_producer(def.effect.as_ref());
    if parent_exiles {
        if let Some(Effect::ChangeZoneAll {
            target: TargetFilter::And { filters },
            ..
        }) = def
            .sub_ability
            .as_deref_mut()
            .map(|sub| sub.effect.as_mut())
        {
            let pile_is_linked_exile = filters
                .iter()
                .any(TargetFilter::references_exiled_by_source);
            let pile_says_other = filters
                .iter()
                .any(|leg| filter_contains_filter_prop(leg, &|prop| *prop == FilterProp::Another));
            let pile_already_excludes = filters.iter().any(|leg| {
                matches!(
                    leg,
                    TargetFilter::Not { filter }
                        if matches!(filter.as_ref(), TargetFilter::LastZoneChanged)
                )
            });
            if pile_is_linked_exile && pile_says_other && !pile_already_excludes {
                filters.push(TargetFilter::Not {
                    filter: Box::new(TargetFilter::LastZoneChanged),
                });
            }
        }
    }
    if let Some(sub) = def.sub_ability.as_deref_mut() {
        exclude_this_way_cards_from_other_linked_pile(sub);
    }
    if let Some(els) = def.else_ability.as_deref_mut() {
        exclude_this_way_cards_from_other_linked_pile(els);
    }
}

/// CR 608.2c: rebind a bare "it" body that names the single card a preceding
/// library→zone move just changed. The body lowered to
/// `TargetFilter::ParentTarget`, which a `Mill` head cannot resolve — it
/// declares no object target — so the sentinel becomes the moved-card referent
/// (`LastZoneChanged`).
fn rebind_parent_target_to_moved_card(def: &mut AbilityDefinition) {
    if let Effect::ChangeZone { target, .. } = def.effect.as_mut() {
        if *target == TargetFilter::ParentTarget {
            *target = TargetFilter::LastZoneChanged;
        }
    }
}

/// CR 608.2c: A leading "If it's a [type] card, …" rider on a single-card
/// library-edge move names the card that move just took. The clause parser lowers the body's bare
/// "it" to the generic `TargetFilter::ParentTarget` fallback, but `Mill`
/// declares no object target, so `ParentTarget` names nothing and the body
/// silently no-ops. Rebind it to `TargetFilter::LastZoneChanged` — the same
/// referent `RevealedHasCardType` itself reads after a move — so "…, put it onto
/// the battlefield" (Grenzo, Dungeon Warden) acts on the moved card.
///
/// Gated on `Fixed(1)`: with any other count the condition still checks the
/// first moved card while "it" would name a population, so a multi-card move
/// remains an honest gap instead of moving an arbitrary member.
pub(super) fn rebind_revealed_card_type_pronoun_to_moved_object(def: &mut AbilityDefinition) {
    let parent_mills_one_card = matches!(
        &*def.effect,
        Effect::Mill {
            count: QuantityExpr::Fixed { value: 1 },
            ..
        }
    );
    if parent_mills_one_card {
        if let Some(sub) = def.sub_ability.as_deref_mut() {
            if matches!(
                sub.condition.as_ref(),
                Some(AbilityCondition::RevealedHasCardType { .. })
            ) {
                rebind_parent_target_to_moved_card(sub);
                // CR 608.2c: the gate's "Otherwise" branch names the same
                // just-moved card ("Otherwise, put it into your hand"), and a
                // `Mill` head declares no object target for its bare "it".
                if let Some(otherwise) = sub.else_ability.as_deref_mut() {
                    rebind_parent_target_to_moved_card(otherwise);
                }
            }
        }
    }
    if let Some(sub) = def.sub_ability.as_deref_mut() {
        rebind_revealed_card_type_pronoun_to_moved_object(sub);
    }
    if let Some(els) = def.else_ability.as_deref_mut() {
        rebind_revealed_card_type_pronoun_to_moved_object(els);
    }
}

/// Which reflexive-gate-producing verb (if any) `def.effect` is, for
/// `rebind_zone_changed_this_way_pronoun_to_moved_object`'s parent/gate
/// pairing check. Discard and Sacrifice are cause-bound — CR 701.9a makes the
/// graveyard inherent to "discard", CR 701.21a inherent to "sacrifice" — so
/// their gates parse with `destination: None`
/// (`parse_you_discard_this_way_clause` / `parse_you_sacrifice_this_way_clause`).
/// Surveil's gate is destination-bound — CR 701.25a: the surveilled card's
/// fate is a genuine graveyard-or-library choice, not implied by the verb —
/// so it parses with `destination: Some(Zone::Graveyard)`
/// (`parse_you_put_into_graveyard_this_way_clause`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum ReflexiveGateParent {
    DiscardOrSacrifice,
    Surveil,
    Other,
}

impl ReflexiveGateParent {
    /// Exhaustive over `Effect` on purpose (#8319 review): a bare `_ =>
    /// Self::Other` would silently swallow a future reflexive-gate-producing
    /// verb (the next "discard/sacrifice/surveil-shaped" addition) into
    /// `Other`, skipping the rebind above with no compile-time signal.
    /// Enumerating every non-reflexive-gate variant here means adding a new
    /// `Effect` variant is a non-event UNLESS it belongs on the
    /// `DiscardOrSacrifice`/`Surveil` side, in which case the match stops
    /// compiling until it is placed correctly.
    fn from_effect(effect: &Effect) -> Self {
        match effect {
            Effect::Discard { .. } | Effect::Sacrifice { .. } => Self::DiscardOrSacrifice,
            Effect::Surveil { .. } => Self::Surveil,
            Effect::StartYourEngines { .. }
            | Effect::ChangeSpeed { .. }
            | Effect::DealDamage { .. }
            | Effect::ApplyPostReplacementDamage { .. }
            | Effect::ResumeDamageBatch { .. }
            | Effect::EachDealsDamageEqualToPower { .. }
            | Effect::EachSourceDealsDamage { .. }
            | Effect::Draw { .. }
            | Effect::Pump { .. }
            | Effect::PairWith { .. }
            | Effect::Destroy { .. }
            | Effect::Regenerate { .. }
            | Effect::RemoveAllDamage { .. }
            | Effect::Counter { .. }
            | Effect::CounterAll { .. }
            | Effect::Token { .. }
            | Effect::GainLife { .. }
            | Effect::LoseLife { .. }
            | Effect::SetTapState { .. }
            | Effect::RemoveCounter { .. }
            | Effect::DiscardCard { .. }
            | Effect::Mill { .. }
            | Effect::Scry { .. }
            | Effect::PumpAll { .. }
            | Effect::DamageAll { .. }
            | Effect::DamageEachPlayer { .. }
            | Effect::DestroyAll { .. }
            | Effect::ChangeZone { .. }
            | Effect::ChangeZoneAll { .. }
            | Effect::Dig { .. }
            | Effect::GainControl { .. }
            | Effect::GainControlAll { .. }
            | Effect::ControlNextTurn { .. }
            | Effect::Attach { .. }
            | Effect::UnattachAll { .. }
            | Effect::Fight { .. }
            | Effect::Bounce { .. }
            | Effect::BounceAll { .. }
            | Effect::Explore
            | Effect::ExploreAll { .. }
            | Effect::Investigate
            | Effect::Tribute { .. }
            | Effect::TimeTravel
            | Effect::BecomeMonarch { .. }
            | Effect::NoOp
            | Effect::Proliferate
            | Effect::ProliferateTarget { .. }
            | Effect::Populate
            | Effect::Clash
            | Effect::Behold { .. }
            | Effect::EndTheTurn
            | Effect::EndCombatPhase
            | Effect::Vote { .. }
            | Effect::ExileTopCardContest { .. }
            | Effect::SeparateIntoPiles { .. }
            | Effect::SwitchPT { .. }
            | Effect::CopySpell { .. }
            | Effect::EpicCopy { .. }
            | Effect::CastCopyOfCard { .. }
            | Effect::CopyTokenOf { .. }
            | Effect::CreateTokenCopyFromPool { .. }
            | Effect::Myriad
            | Effect::Encore
            | Effect::CombineHost { .. }
            | Effect::ChooseAugmentAndCombineWithHost { .. }
            | Effect::Meld { .. }
            | Effect::ExileHaunting { .. }
            | Effect::HideawayConceal { .. }
            | Effect::CopyTokenBlockingAttacker { .. }
            | Effect::BecomeCopy { .. }
            | Effect::ChoosePermanent { .. }
            | Effect::GainActivatedAbilitiesOfTarget { .. }
            | Effect::ChooseCard { .. }
            | Effect::PutCounter { .. }
            | Effect::ChooseCounterKind { .. }
            | Effect::PutChosenCounter { .. }
            | Effect::PutCounterAll { .. }
            | Effect::MultiplyCounter { .. }
            | Effect::ChooseCounterAdjustment { .. }
            | Effect::DoublePT { .. }
            | Effect::DoublePTAll { .. }
            | Effect::MoveCounters { .. }
            | Effect::ReproduceEventCounters { .. }
            | Effect::Animate { .. }
            | Effect::ReturnAsAura { .. }
            | Effect::RegisterBending { .. }
            | Effect::GenericEffect { .. }
            | Effect::Cleanup { .. }
            | Effect::Mana { .. }
            | Effect::Shuffle { .. }
            | Effect::Transform { .. }
            | Effect::FlipPermanent { .. }
            | Effect::SearchLibrary { .. }
            | Effect::SearchOutsideGame { .. }
            | Effect::OpenBoosterPack { .. }
            | Effect::RevealHand { .. }
            | Effect::RevealFromHand { .. }
            | Effect::Reveal { .. }
            | Effect::RevealChosenNumbers { .. }
            | Effect::RevealTop { .. }
            | Effect::ExileTop { .. }
            | Effect::ExileFaceDownPile { .. }
            | Effect::TargetOnly { .. }
            | Effect::Choose { .. }
            | Effect::OpponentGuess { .. }
            | Effect::SwapChosenLabels { .. }
            | Effect::ChooseDamageSource { .. }
            | Effect::Suspect { .. }
            | Effect::Unsuspect { .. }
            | Effect::Connive { .. }
            | Effect::PhaseOut { .. }
            | Effect::PhaseIn { .. }
            | Effect::ForceBlock { .. }
            | Effect::ForceAttack { .. }
            | Effect::SolveCase
            | Effect::BecomePrepared { .. }
            | Effect::BecomeUnprepared { .. }
            | Effect::BecomeSaddled { .. }
            | Effect::SetClassLevel { .. }
            | Effect::CreateDelayedTrigger { .. }
            | Effect::CreateBoon { .. }
            | Effect::AddTargetReplacement { .. }
            | Effect::AddRestriction { .. }
            | Effect::ReduceNextSpellCost { .. }
            | Effect::GrantNextSpellAbility { .. }
            | Effect::AddPendingETBCounters { .. }
            | Effect::AddPendingEntersModifications { .. }
            | Effect::CreateEmblem { .. }
            | Effect::PayCost { .. }
            | Effect::CastFromZone { .. }
            | Effect::FreeCastFromZones { .. }
            | Effect::ExileResolvingSpellInsteadOfGraveyard { .. }
            | Effect::PreventDamage { .. }
            | Effect::CreateDamageReplacement { .. }
            | Effect::CreateDrawReplacement { .. }
            | Effect::CreatePlaneswalkReplacement { .. }
            | Effect::LoseTheGame { .. }
            | Effect::WinTheGame { .. }
            | Effect::RollDie { .. }
            | Effect::FlipCoins { .. }
            | Effect::RingTemptsYou
            | Effect::VentureIntoDungeon
            | Effect::VentureInto { .. }
            | Effect::TakeTheInitiative
            | Effect::ArrangeLibraryTop { .. }
            | Effect::ArrangePlanarDeckTop { .. }
            | Effect::Planeswalk
            | Effect::AbandonScheme
            | Effect::SetSchemeInMotion { .. }
            | Effect::ChaosEnsues
            | Effect::ReverseTurnOrder
            | Effect::RedistributeLifeTotals
            | Effect::OpenAttractions { .. }
            | Effect::RollToVisitAttractions
            | Effect::AssembleContraptions { .. }
            | Effect::AssembleContraptionsFromRollDifference
            | Effect::CrankContraptions { .. }
            | Effect::ReassembleContraption { .. }
            | Effect::AssembleContraptionOnSprocket { .. }
            | Effect::ReassembleContraptionOnSprocket { .. }
            | Effect::PutSticker { .. }
            | Effect::ApplySticker { .. }
            | Effect::ProcessRadCounters
            | Effect::GrantCastingPermission { .. }
            | Effect::ChooseFromZone { .. }
            | Effect::RememberCard { .. }
            | Effect::NoteManaSpent
            | Effect::NoteNumber { .. }
            | Effect::ForEachCategory { .. }
            | Effect::ChooseObjectsIntoTrackedSet { .. }
            | Effect::ChooseAndSacrificeRest { .. }
            | Effect::EachPlayerCopyChosen { .. }
            | Effect::Exploit { .. }
            | Effect::GainEnergy { .. }
            | Effect::GivePlayerCounter { .. }
            | Effect::LoseAllPlayerCounters { .. }
            | Effect::ExileFromTopUntil { .. }
            | Effect::RevealUntil { .. }
            | Effect::Discover { .. }
            | Effect::PhysicalContest { .. }
            | Effect::Heist { .. }
            | Effect::HeistExile
            | Effect::Cascade
            | Effect::Ripple { .. }
            | Effect::MiracleCast { .. }
            | Effect::MadnessCast { .. }
            | Effect::PutAtLibraryPosition { .. }
            | Effect::ChooseDrawnThisTurnPayOrTopdeck { .. }
            | Effect::PutOnTopOrBottom { .. }
            | Effect::GiftDelivery { .. }
            | Effect::Goad { .. }
            | Effect::GoadAll { .. }
            | Effect::Detain { .. }
            | Effect::SetRoomDoorLock { .. }
            | Effect::ExchangeControl { .. }
            | Effect::ChangeTargets { .. }
            | Effect::Manifest { .. }
            | Effect::ManifestDread
            | Effect::Cloak { .. }
            | Effect::TurnFaceUp { .. }
            | Effect::TurnFaceDown { .. }
            | Effect::ExtraTurn { .. }
            | Effect::GrantExtraLoyaltyActivations { .. }
            | Effect::SkipNextTurn { .. }
            | Effect::SkipNextStep { .. }
            | Effect::AdditionalPhase { .. }
            | Effect::Double { .. }
            | Effect::ModifyAnnouncedX { .. }
            | Effect::RuntimeHandled { .. }
            | Effect::Incubate { .. }
            | Effect::Amass { .. }
            | Effect::EmpowerJace { .. }
            | Effect::Monstrosity { .. }
            | Effect::Specialize
            | Effect::Renown { .. }
            | Effect::Bolster { .. }
            | Effect::Adapt { .. }
            | Effect::Learn
            | Effect::Forage
            | Effect::CompletePlayerAction { .. }
            | Effect::Harness
            | Effect::CollectEvidence { .. }
            | Effect::Endure { .. }
            | Effect::BlightEffect { .. }
            | Effect::Seek { .. }
            | Effect::SetLifeTotal { .. }
            | Effect::ExchangeLifeWithStat { .. }
            | Effect::ExchangeLifeTotals { .. }
            | Effect::SetDayNight { .. }
            | Effect::GiveControl { .. }
            | Effect::RemoveFromCombat { .. }
            | Effect::BecomeBlocked { .. }
            | Effect::ReselectAttackTarget { .. }
            | Effect::Conjure { .. }
            | Effect::CreateCardCopyByName { .. }
            | Effect::ApplyPerpetual { .. }
            | Effect::Intensify { .. }
            | Effect::DraftFromSpellbook { .. }
            | Effect::ChooseOneOf { .. }
            | Effect::HordePlayCard { .. } => Self::Other,
            Effect::Unimplemented { .. } => Self::Other,
        }
    }

    /// Whether a `ZoneChangedThisWay.destination` value is the shape THIS
    /// parent's own grammar produces — a mismatch (e.g. `DiscardOrSacrifice`
    /// paired with `Some(Zone::Battlefield)`) cannot occur from this parser's
    /// own output but guards against a future reflexive-gate producer being
    /// added without updating this match; the pronoun is then left alone for
    /// another pass (or `swallow_check`) to handle.
    fn destination_matches(self, destination: Option<crate::types::zones::Zone>) -> bool {
        match self {
            Self::DiscardOrSacrifice => destination.is_none(),
            Self::Surveil => destination == Some(crate::types::zones::Zone::Graveyard),
            Self::Other => false,
        }
    }
}

/// CR 603.7a + CR 608.2c + CR 702.170c: fold the "If you do, ..." continuation
/// of an "exile [the resolving spell] instead of putting it into [a/your]
/// graveyard as it resolves" clause into the carrier effect's typed `on_exile`
/// rider (`ExiledSpellRider`). Two members:
///   - Feather, the Redeemed: "return it to your hand at the beginning of the
///     next end step" → `ReturnTo { Hand, AtNextPhase { End } }`.
///   - Lilah, Undefeated Slickshot: "it becomes plotted" → `BecomePlotted`.
///
/// The generic at-trigger-resolution lowering is wrong for this class: per
/// CR 603.7a a consequence created "as the result of a replacement effect being
/// applied" exists only once the replacement is APPLIED — i.e. when the spell
/// actually lands in exile during its own stack resolution — not when the
/// trigger resolves. Leaving Feather's `CreateDelayedTrigger` (or Lilah's
/// `GrantCastingPermission { Plotted }`) as an ordinary chained effect would
/// apply it to a spell that was later countered in response (the replacement
/// never applied). The rider routes through the per-object marker so the stack
/// router applies the consequence at replacement-application time.
///
/// Deliberately conservative: any structural mismatch leaves the sub-ability
/// unfolded, so `swallow_check` keeps flagging unrepresented text instead of
/// silently dropping it.
pub(super) fn fold_exile_resolving_rider(def: &mut AbilityDefinition) {
    if matches!(
        *def.effect,
        Effect::ExileResolvingSpellInsteadOfGraveyard { .. }
    ) {
        if let Some(sub) = def.sub_ability.take() {
            if let Some(rider) = detect_exile_resolving_rider(&sub) {
                if let Effect::ExileResolvingSpellInsteadOfGraveyard { on_exile } = &mut *def.effect
                {
                    *on_exile = Some(rider);
                }
                // The continuation is fully represented by the typed rider —
                // consume the sub.
            } else {
                def.sub_ability = Some(sub);
            }
        }
    }
    if let Some(sub) = def.sub_ability.as_mut() {
        fold_exile_resolving_rider(sub);
    }
    if let Some(else_branch) = def.else_ability.as_mut() {
        fold_exile_resolving_rider(else_branch);
    }
}

/// CR 603.7a + CR 702.170c: classify the exile-instead continuation sub-ability
/// into its typed rider, or `None` if it is not a recognized consequence. The
/// per-member matchers stay conservative so unrecognized text is left unfolded
/// for `swallow_check` to flag.
fn detect_exile_resolving_rider(sub: &AbilityDefinition) -> Option<ExiledSpellRider> {
    if is_exile_resolving_return_rider(sub) {
        // CR 603.7a: Feather's return axes — owner's hand, at the beginning of
        // the next end step.
        return Some(ExiledSpellRider::ReturnTo {
            destination: Zone::Hand,
            timing: DelayedTriggerCondition::AtNextPhase { phase: Phase::End },
        });
    }
    if is_exile_resolving_plotted_rider(sub) {
        // CR 702.170c: Lilah's "it becomes plotted".
        return Some(ExiledSpellRider::BecomePlotted);
    }
    None
}

/// Structural match for Lilah's plotted rider: an optionally "if you do"-gated
/// `GrantCastingPermission { Plotted }` on the resolving spell (the
/// `ParentTarget`/`SelfRef` anaphor), granting to the card's owner.
///
/// CR 608.2c: the "if you do" back-reference is absorbed by the plotted-grant
/// continuation grammar (see `parse_becomes_plotted_continuation`), so the
/// grant may carry either no condition or a duplicate optional-effect-performed
/// gate — but never an independent game-state condition, which would make the
/// plot genuinely conditional and wrong to fold to an unconditional rider.
fn is_exile_resolving_plotted_rider(sub: &AbilityDefinition) -> bool {
    if !sub
        .condition
        .as_ref()
        .is_none_or(AbilityCondition::is_optional_effect_performed)
    {
        return false;
    }
    if sub.sub_ability.is_some() || sub.else_ability.is_some() {
        return false;
    }
    matches!(
        &*sub.effect,
        Effect::GrantCastingPermission {
            permission: CastingPermission::Plotted { .. },
            target: TargetFilter::ParentTarget | TargetFilter::SelfRef,
            grantee: PermissionGrantee::ObjectOwner,
        }
    )
}

/// Structural match for the return rider: an "if you do"-gated
/// `CreateDelayedTrigger` at the next end step whose sole body returns the
/// resolving spell (the `ParentTarget`/`SelfRef` anaphor) to its owner's hand.
fn is_exile_resolving_return_rider(sub: &AbilityDefinition) -> bool {
    // CR 608.2c: "If you do" — the optional-effect-performed gate on the rider.
    if !sub
        .condition
        .as_ref()
        .is_some_and(AbilityCondition::is_optional_effect_performed)
    {
        return false;
    }
    if sub.sub_ability.is_some() || sub.else_ability.is_some() {
        return false;
    }
    let Effect::CreateDelayedTrigger {
        condition,
        effect: inner,
        uses_tracked_set,
    } = &*sub.effect
    else {
        return false;
    };
    if *uses_tracked_set {
        return false;
    }
    // CR 603.7a: "at the beginning of the next end step".
    if !matches!(
        condition,
        DelayedTriggerCondition::AtNextPhase { phase: Phase::End }
    ) {
        return false;
    }
    // CR 603.7a: the fold produces an UNCONDITIONAL return — a delayed-trigger
    // body carrying its own condition, else-branch, or continuation would be
    // silently promoted to unconditional if folded, so bail. One tolerated
    // exception: the assembly-pass wrapper lift CLONES (not moves) the outer
    // "if you do" gate, so the inner body legitimately carries a duplicate
    // `is_optional_effect_performed` condition — already enforced on the sub
    // above, hence unconditional once folded.
    if inner.sub_ability.is_some() || inner.else_ability.is_some() {
        return false;
    }
    if !inner
        .condition
        .as_ref()
        .is_none_or(AbilityCondition::is_optional_effect_performed)
    {
        return false;
    }
    // "return it to your hand" — the anaphoric return-to-hand of the spell.
    matches!(
        &*inner.effect,
        Effect::Bounce {
            target: TargetFilter::ParentTarget | TargetFilter::SelfRef,
            destination: None | Some(Zone::Hand),
            ..
        }
    )
}

pub(super) fn rewire_result_anchored_subchain(def: &mut AbilityDefinition) {
    if let Some(sub) = def.sub_ability.as_mut() {
        let sub_is_attach_with_zone_changed_cond = matches!(*sub.effect, Effect::Attach { .. })
            && sub
                .condition
                .as_ref()
                .and_then(AbilityCondition::zone_changed_this_way_head)
                .is_some();
        let parent_moves_to_battlefield = matches!(
            *def.effect,
            Effect::Dig {
                destination: Some(Zone::Battlefield),
                ..
            } | Effect::ChangeZone {
                destination: Zone::Battlefield,
                ..
            } | Effect::Conjure {
                destination: Zone::Battlefield,
                ..
            }
        );
        let attach_anaphor_names_moved_card = parent_moves_to_battlefield
            && rebind_attach_attachment_to_forwarded_source_if_anaphor_names_moved_card(
                &mut sub.effect,
            );
        let mass_move_feeds_entry_rider = matches!(
            *def.effect,
            Effect::ChangeZoneAll {
                destination: Zone::Battlefield,
                ..
            }
        ) && sub.entry_onset == ContinuousEffectOnset::WithEntry
            && matches!(&*sub.effect, Effect::GenericEffect { target: None, .. })
            && super::effect_is_parent_target_carrier(&sub.effect);
        if mass_move_feeds_entry_rider
            || (parent_moves_to_battlefield
                && (sub_is_attach_with_zone_changed_cond
                    || attach_anaphor_names_moved_card
                    || sub_targets_moved_card(sub)))
        {
            def.forward_result = true;
        }
    }
    if let Some(sub) = def.sub_ability.as_mut() {
        rewire_result_anchored_subchain(sub);
    }
    if let Some(else_branch) = def.else_ability.as_mut() {
        rewire_result_anchored_subchain(else_branch);
    }
}

/// CR 400.7j + CR 608.2c + CR 701.3a: the attachment operand in
/// "<move a card to the battlefield>, then attach it to <referent>" names
/// the moved card. This legacy `SelfRef` attachment encoding is recognized
/// by `change_zone::resolve_forward_result_search_attach_host` when stamping
/// the entry's host; it does not turn a primary source-naming host into the
/// returned object.
///
/// `LastCreated` proves that the host is a separately created token. Equal
/// attachment/host anaphors instead require disambiguation before entry:
/// self-attachment is prohibited by CR 301.5c, CR 301.6, CR 303.4d and CR 701.3b.
///
/// Caller-gated on a public-zone battlefield entry. Applying this rewrite
/// without that producer would misread searched Equipment and equal-operand
/// `GainControl`/`CopyTokenOf` instructions that have no moved-card referent.
pub(super) fn rebind_attach_attachment_to_forwarded_source_if_anaphor_names_moved_card(
    effect: &mut Effect,
) -> bool {
    let Effect::Attach {
        attachment, target, ..
    } = effect
    else {
        return false;
    };
    // Hoisted so the operand-identity test below can never fire for a
    // `SelfRef`/`SelfRef` pair (Nim Deathmantle, Boonweaver Giant, Hakim,
    // Light-Paws, Magnetic Snuffler, Runed Crown).
    if !matches!(
        attachment,
        TargetFilter::ParentTarget | TargetFilter::TriggeringSource
    ) {
        return false;
    }
    if matches!(target, TargetFilter::LastCreated) || *target == *attachment {
        *attachment = TargetFilter::SelfRef;
        return true;
    }
    false
}

/// CR 400.7j + CR 608.2c: True when a sub-ability needs the just-moved
/// object's forwarded referent, rather than the printed source's identity.
///
/// `ParentTarget` reads the moved object even when its producer selected a
/// described population without an announced target. A primary `SelfRef`
/// names the original source and does not by itself request forwarding.
///
/// Legacy immediate generic grants and duplicate operands still encode the
/// moved-card anaphor with embedded `SelfRef`; their specific binding rules
/// handle that role separately from a primary source filter. Walk those
/// operands, delayed-trigger bodies, and nested continuation/else links.
fn sub_targets_moved_card(sub: &AbilityDefinition) -> bool {
    if matches!(sub.effect.target_filter(), Some(TargetFilter::ParentTarget)) {
        return true;
    }
    if let Effect::Conjure { cards, .. } = &*sub.effect {
        if cards.iter().any(|card| {
            matches!(
                &card.source,
                ConjureSource::Duplicate {
                    duplicate_of: TargetFilter::ParentTarget | TargetFilter::SelfRef,
                }
            )
        }) {
            return true;
        }
    }
    if let Effect::GenericEffect {
        static_abilities, ..
    } = &*sub.effect
    {
        if static_abilities.iter().any(|s| {
            matches!(
                s.affected.as_ref(),
                Some(TargetFilter::SelfRef | TargetFilter::ParentTarget)
            )
        }) {
            return true;
        }
    }
    if let Effect::CreateDelayedTrigger { effect, .. } = &*sub.effect {
        if sub_targets_moved_card(effect) {
            return true;
        }
    }
    if let Some(nested) = sub.sub_ability.as_ref() {
        if sub_targets_moved_card(nested) {
            return true;
        }
    }
    if let Some(else_branch) = sub.else_ability.as_ref() {
        if sub_targets_moved_card(else_branch) {
            return true;
        }
    }
    false
}

/// CR 111.1 + CR 608.2c: Resolve "create [N] of those tokens [instead]"
/// anaphoric clauses. The clause refers back to the previous def's token
/// creation effect (either `Token` or `CopyTokenOf`) and reproduces it with
/// a new count. We walk `defs` looking for an `Unimplemented` clause whose
/// description matches the anaphor, and rewrite its effect as a clone of the
/// previous def's effect with the parsed count.
pub(super) fn resolve_those_tokens_anaphors(defs: &mut [AbilityDefinition]) {
    // CR 608.2c: an "Otherwise, create one of those tokens" branch names the
    // tokens of the instruction it is the alternative to.
    for def in defs.iter_mut() {
        if let Some(else_def) = def.else_ability.as_deref_mut() {
            rewrite_those_tokens_from_antecedent(&mut else_def.effect, &def.effect);
        }
    }
    for i in 1..defs.len() {
        let (prev_rest, cur_rest) = defs.split_at_mut(i);
        let prev = &prev_rest[i - 1];
        let cur = &mut cur_rest[0];
        rewrite_those_tokens_from_antecedent(&mut cur.effect, &prev.effect);
    }
}

/// CR 608.2c: a typed "those <type>" anaphor names its nearest antecedent. When
/// the previous instruction reads the chain set restricted to one "this way"
/// action ("Each Wolf tapped this way deals damage ..."), a following "those
/// Wolves" names those same members, so it reads the same action. A mass tap
/// selects members it leaves unchanged too (CR 701.26a), so the bare set is
/// wider than its "tapped this way" members (Master of the Wild Hunt).
pub(super) fn inherit_this_way_cause_from_antecedent(defs: &mut [AbilityDefinition]) {
    for i in 1..defs.len() {
        let Some((antecedent_id, cause)) = this_way_operand(&defs[i - 1].effect) else {
            continue;
        };
        if let Some(TargetFilter::TrackedSetFiltered {
            id,
            caused_by: caused_by @ None,
            ..
        }) = defs[i].effect.target_filter_mut()
        {
            if *id == antecedent_id {
                *caused_by = Some(cause);
            }
        }
    }
}

/// The chain-set operand an instruction acts on or from, when it is restricted
/// to one "this way" action.
fn this_way_operand(
    effect: &Effect,
) -> Option<(
    crate::types::identifiers::TrackedSetId,
    crate::types::ability::ThisWayCause,
)> {
    let operand = match effect {
        Effect::EachSourceDealsDamage { sources, .. } => sources,
        other => other.target_filter()?,
    };
    match operand {
        TargetFilter::TrackedSetFiltered {
            id,
            caused_by: Some(cause),
            ..
        } => Some((*id, *cause)),
        _ => None,
    }
}

/// CR 701.60a + CR 608.2c: Resolve the plural population anaphor in
/// "[mass P/T modification to a population]. ... they're no longer suspected"
/// (Eliminate the Impossible: "Creatures your opponents control get -2/-0 ...
/// they're no longer suspected"). The un-suspect body parses to
/// `Unsuspect { ParentTarget, Single }` because "they"/"them" is anaphoric, but
/// the antecedent is a non-targeting `PumpAll` *population* — not an announced
/// target — so `ParentTarget` resolves to nothing. Rebind the un-suspect to the
/// preceding `PumpAll`'s population filter with `All` scope (CR 701.60a removes
/// the designation from every matching permanent). Applying Unsuspect to a
/// non-suspected creature is a no-op, so the redundant "if any of them are
/// suspected" gate the card prints needs no separate condition.
pub(super) fn resolve_populated_unsuspect_anaphors(defs: &mut [AbilityDefinition]) {
    for i in 1..defs.len() {
        let population = match &*defs[i - 1].effect {
            Effect::PumpAll { target, .. } if !matches!(target, TargetFilter::None) => {
                target.clone()
            }
            _ => continue,
        };
        if let Effect::Unsuspect { target, scope } = &mut *defs[i].effect {
            if matches!(target, TargetFilter::ParentTarget) && matches!(scope, EffectScope::Single)
            {
                // CR 701.60a: un-designate every member of the antecedent
                // population.
                *target = population.clone();
                *scope = EffectScope::All;
                // CR 608.2c: represent the printed "if any of them are suspected"
                // gate as an existential over the population restricted to the
                // suspected status. Redundant with the un-suspect no-op, but it
                // makes the condition explicit (and rules-faithful) rather than
                // dropped. `defs[i]` carries no prior condition (the anaphor body
                // parsed conditionless), so this is a pure add.
                if defs[i].condition.is_none() {
                    let mut suspected = population;
                    if let TargetFilter::Typed(typed) = &mut suspected {
                        typed.properties.push(FilterProp::Suspected);
                    }
                    defs[i].condition = Some(AbilityCondition::QuantityCheck {
                        lhs: QuantityExpr::Ref {
                            qty: QuantityRef::ObjectCount { filter: suspected },
                        },
                        comparator: Comparator::GE,
                        rhs: QuantityExpr::Fixed { value: 1 },
                    });
                }
            }
        }
    }
}

/// CR 111.1 + CR 707.10: If `cur` is an `Unimplemented` "create N of those
/// tokens" anaphor, rewrite it as a clone of the `antecedent` token-creation
/// effect with count set to N; if it is "create that token and <token>", as the
/// antecedent creation with those members added. No-op when the shapes don't match.
///
/// `pub(crate)` (rather than `pub(super)`) so `oracle::apply_self_replacement_override`
/// — a sibling module OUTSIDE `oracle_effect` — can call this same single
/// authority. That binder folds a CR 614.15 cross-line ability-word override
/// ("Fateful hour — If you have 5 or less life, create five of those tokens
/// instead.") into the preceding ability AFTER this module's own
/// `resolve_those_tokens_anaphors` pass has already run over the override's
/// isolated one-ability `defs` slice (which has no antecedent to see, because
/// the base "Create two ... tokens." clause is a separate document item until
/// the binder stitches them together). Without a second call here, the
/// override's effect is left as the raw `Unimplemented` placeholder and the
/// "instead" swap never produces a real token count (Gather the Townsfolk).
pub(crate) fn rewrite_those_tokens_from_antecedent(cur: &mut Effect, antecedent: &Effect) {
    if let Some(members) = match_create_that_token_and_members(cur) {
        // CR 111.1 + CR 608.2c: "create that token and a Treasure token" restates
        // the replaced creation and adds members to the same instruction.
        if let Effect::Token {
            additional_members, ..
        } = antecedent
        {
            let mut restated = antecedent.clone();
            if let Effect::Token {
                additional_members: restated_members,
                ..
            } = &mut restated
            {
                *restated_members = additional_members.iter().cloned().chain(members).collect();
            }
            *cur = restated;
        }
        return;
    }
    let Some(count) = match_create_of_those_tokens(cur) else {
        return;
    };
    let new_effect = match antecedent {
        Effect::CopyTokenOf {
            target,
            owner,
            enters_attacking,
            attack_destination,
            tapped,
            extra_keywords,
            additional_modifications,
            ..
        } => Some(Effect::CopyTokenOf {
            target: target.clone(),
            owner: owner.clone(),
            source_filter: None,
            enters_attacking: *enters_attacking,
            attack_destination: attack_destination.clone(),
            tapped: *tapped,
            count: count.clone(),
            extra_keywords: extra_keywords.clone(),
            additional_modifications: additional_modifications.clone(),
        }),
        Effect::Token {
            name,
            power,
            toughness,
            types,
            colors,
            keywords,
            tapped,
            owner,
            attach_to,
            enters_attacking,
            attack_destination,
            enters_blocking,
            supertypes,
            static_abilities,
            enter_with_counters,
            ..
        } => Some(Effect::Token {
            name: name.clone(),
            power: power.clone(),
            toughness: toughness.clone(),
            types: types.clone(),
            colors: colors.clone(),
            keywords: keywords.clone(),
            tapped: *tapped,
            count: count.clone(),
            owner: owner.clone(),
            attach_to: attach_to.clone(),
            enters_attacking: *enters_attacking,
            attack_destination: attack_destination.clone(),
            enters_blocking: enters_blocking.clone(),
            supertypes: supertypes.clone(),
            static_abilities: static_abilities.clone(),
            enter_with_counters: enter_with_counters.clone(),
            additional_members: Vec::new(),
        }),
        _ => None,
    };
    if let Some(effect) = new_effect {
        *cur = effect;
    }
}

pub(super) fn rewrite_counter_instead_target_from_antecedent(
    cur: &mut Effect,
    antecedent: &Effect,
) -> bool {
    let Effect::PutCounter {
        target: current_target,
        ..
    } = cur
    else {
        return false;
    };
    if !matches!(current_target, TargetFilter::SelfRef) {
        return false;
    }
    // CR 608.2c + CR 115.1: an instead clause later in the same instruction
    // reuses the original chosen target rather than announcing a new target.
    // Existing attachment-host case — only when the antecedent is itself a `PutCounter`.
    // Preserved verbatim (clone the host filter) so attachment-host cards stay byte-identical.
    if let Effect::PutCounter {
        target: antecedent_target,
        ..
    } = antecedent
    {
        if antecedent_target.contains_source_attachment_host() {
            *current_target = antecedent_target.clone();
            return true;
        }
        match antecedent_target {
            // A printed target is selected once for the root instruction; the
            // override must inherit that selection rather than open a new slot.
            TargetFilter::Typed(_) => *current_target = TargetFilter::ParentTarget,
            // Event and parent anaphors already identify the antecedent object
            // at resolution. Reuse the same reference for a bare "it" override.
            TargetFilter::ParentTarget
            | TargetFilter::ParentTargetSlot { .. }
            | TargetFilter::TriggeringSource => *current_target = antecedent_target.clone(),
            _ => return false,
        }
        return true;
    }
    // FIX A′ — CR 608.2c: an instead-override "Put a +1/+1 counter on it" whose antecedent
    // is a typed-targeted non-counter clause (Throw from the Saddle's "Target creature you
    // control gets +1/+1") anaphors that chosen target (Target1). Bind the override's
    // `SelfRef` counter to `ParentTarget` — a reference to the parent ability's chosen
    // object — NOT a clone of the antecedent's `Typed` filter (which would announce a fresh
    // target). Scoped to `PutCounter{SelfRef}`; demonstrative overrides ("on that creature")
    // are already `ParentTarget` and never reach here.
    if has_typed_target(antecedent) {
        *current_target = TargetFilter::ParentTarget;
        return true;
    }
    false
}

/// CR 111.1 + CR 608.2c: the members an `Unimplemented` "create that token and
/// <token>[ and <token>]" anaphor adds to the creation it restates (Mr. House,
/// President and CEO: "instead create that token and a Treasure token"). `None`
/// unless every added member parses as a token.
fn match_create_that_token_and_members(effect: &Effect) -> Option<Vec<TokenCreationMember>> {
    let text = effect.unimplemented_description()?;
    let lower = text.to_lowercase();
    let (_, rest) = nom_on_lower(text, &lower, |i| {
        value((), (tag("create that token"), tag(" and "))).parse(i)
    })?;
    let rest = rest.trim().trim_end_matches('.');
    let rest_lower = rest.to_lowercase();
    let mut ctx = ParseContext::default();
    match super::split_create_token_sequence(TextPair::new(rest, &rest_lower)) {
        Some(items) => items
            .into_iter()
            .map(|(original, lower)| {
                super::token::parse_token_creation_member(original, lower, &mut ctx)
            })
            .collect(),
        None => super::token::parse_token_creation_member(rest, &rest_lower, &mut ctx)
            .map(|member| vec![member]),
    }
}

/// Match an `Unimplemented` effect whose description is
/// "create <N> of those tokens" (optionally with a trailing modifier like
/// "that are tapped and attacking" or "instead"). Returns the parsed count.
pub(super) fn match_create_of_those_tokens(effect: &Effect) -> Option<QuantityExpr> {
    // The discriminator is the `tag("create ")` + count/anaphor parse below, read off the
    // recorded description; the gap's name is the parser's verdict on which sub-grammar
    // refused the clause and is not a stable key for this rewrite.
    let text = effect.unimplemented_description()?;
    let lower = text.to_lowercase();
    let (_, rest) = nom_on_lower(text, &lower, |i| value((), tag("create ")).parse(i))?;
    let rest_lower = rest.to_lowercase();
    let (count, after) = if let Some((_, after)) =
        nom_on_lower(rest, &rest_lower, |i| value((), tag("x ")).parse(i))
    {
        (
            QuantityExpr::Ref {
                qty: QuantityRef::Variable {
                    name: "X".to_string(),
                },
            },
            after,
        )
    } else {
        let (count, after) = crate::parser::oracle_util::parse_number(rest)?;
        (
            QuantityExpr::Fixed {
                value: count as i32,
            },
            after,
        )
    };
    let after = after.trim_start();
    let after_lower = after.to_lowercase();
    let (_, tail) = nom_on_lower(after, &after_lower, |i| {
        value((), tag("of those tokens")).parse(i)
    })?;
    // CR 107.3 / CR 107.3c: when the count is the placeholder X and a trailing
    // ", where X is <expr>" clause defines it, the value of X is defined by the
    // card's own text — bind the count to that clause (e.g. Adipose Offspring's
    // "the sacrificed creature's toughness" → Toughness { CostPaidObject }, The
    // Final Days' "the number of creature cards in your graveyard") rather than
    // to any {X} in the spell's mana cost. Absent the clause, X falls back to
    // the spell's announced {X} (Starnheim Unleashed, Conqueror's Pledge).
    if matches!(
        count,
        QuantityExpr::Ref {
            qty: QuantityRef::Variable { .. }
        }
    ) {
        if let Some(bound) = parse_trailing_where_x_quantity(tail) {
            return Some(bound);
        }
    }
    // Accept end, or a comma/whitespace-prefixed modifier.
    if tail.is_empty() || matches!(tail.chars().next(), Some(' ' | ',' | '.')) {
        Some(count)
    } else {
        None
    }
}

/// CR 107.3c: parse a trailing ", where X is <quantity>" clause into the bound
/// `QuantityExpr` it defines, reusing the shared quantity combinators. Returns
/// `None` when the tail carries no such clause (the count then keeps its prior
/// reading). Event-context quantities ("the sacrificed creature's toughness")
/// are tried before the general CDA quantities so cost-paid-object possessives
/// bind to `ObjectScope::CostPaidObject`.
fn parse_trailing_where_x_quantity(tail: &str) -> Option<QuantityExpr> {
    let lower = tail.to_lowercase();
    // Optional leading separator (", " / " ") then the defining clause keyword,
    // all dispatched via nom combinators.
    let (_, rest) = nom_on_lower(tail, &lower, |i| {
        value((), (opt(tag(",")), multispace0, tag("where x is "))).parse(i)
    })?;
    // Structural trailing-period cleanup on the already clause-delimited
    // quantity text before delegating to the quantity combinators (mirrors
    // `parse_where_x_quantity_expression`).
    let expr = rest.trim().trim_end_matches('.').trim(); // allow-noncombinator: punctuation cleanup, not dispatch
    if expr.is_empty() {
        return None;
    }
    parse_event_context_quantity(expr).or_else(|| parse_cda_quantity(expr))
}

/// CR 611.2a/c + CR 603.7c + CR 111.2 + CR 707.2 + CR 701.36a: Rewrite token
/// anaphors following a token-creating effect.
///
/// Two rewrites, both scoped to defs whose chain contains a prior token
/// creator (`Populate`, `CopyTokenOf`, `Token`):
///
/// 1. `Effect::Unimplemented { description: "<anaphor> <mod>" }`
///    → `GenericEffect { target: Some(LastCreated), static_abilities: [...],
///    duration: Some(Permanent) }` where the modifications are parsed from the
///    verb phrase ("gains haste" / "gets +1/+1" / …). Explicit printed
///    durations are preserved.
///    Recognized anaphor prefixes (longest-first to disambiguate):
///    "the token created this way " / "the tokens created this way "
///    (populate-specific qualifier) and the plain forms "this token " /
///    "that token " / "the token " (covers Pietra, Inalla, and similar
///    token-creators that follow with a generic pronoun rather than the
///    populate-specific phrasing).
///
/// 2. Inside a `CreateDelayedTrigger` whose inner effect references the
///    created token via `TargetFilter::ParentTarget` (currently the
///    imperative parser's "it" / "that creature" default), rewrite that
///    target to `TargetFilter::LastCreated`. At delayed-trigger creation
///    time, `delayed_trigger::resolve` snapshots
///    `state.last_created_token_ids` into the delayed ability's targets.
///
/// A def whose `repeat_for` iterates a published population
/// ([`QuantityExpr::iterates_published_population`]: "For each of those
/// tokens, … attached to it") is skipped whole, its sub chain included: its
/// object pronoun names the iteration's member, bound per iteration by the
/// repeat driver, not the last token created (CR 608.2c). The skip is per def,
/// so a def after the consumer is still rewritten.
pub(super) fn resolve_populated_token_anaphors(defs: &mut [AbilityDefinition]) {
    for i in 0..defs.len() {
        // CR 608.2c: inside a "for each of <population>" instruction the object
        // pronoun names the iteration's member, bound by the repeat driver, never
        // the last token created; this pass exists for the `LastCreated` referent
        // only, so a published-population consumer is left whole (its sub chain
        // included).
        if defs[i]
            .repeat_for
            .as_ref()
            .is_some_and(QuantityExpr::iterates_published_population)
        {
            continue;
        }
        let Some(nearest_creator) = defs[..i].iter().rev().find_map(|d| {
            if is_token_creating_effect(&d.effect) {
                return Some(d.effect.as_ref());
            }
            chosen_card_copy(&d.effect, d.sub_ability.as_deref())
        }) else {
            continue;
        };
        let token_is_attachable = token_creator_is_attachable(nearest_creator);
        rewrite_populated_anaphor_in_def(&mut defs[i], token_is_attachable);
    }
}

/// A resolution choice immediately consumed by a token copy leaves the token
/// as the referent for the next instruction (CR 608.2c).
pub(super) fn chosen_card_copy<'a>(
    effect: &Effect,
    next: Option<&'a AbilityDefinition>,
) -> Option<&'a Effect> {
    if !matches!(effect, Effect::ChooseFromZone { .. }) {
        return None;
    }
    next.map(|d| d.effect.as_ref()).filter(|e| {
        matches!(
            e,
            Effect::CopyTokenOf {
                target: TargetFilter::ParentTarget,
                ..
            }
        )
    })
}

/// CR 603.7c + CR 608.2c: Resolve the count-less plural sacrifice only
/// after assembly has enough context to identify its producing clause.
pub(super) fn bind_plural_sacrifice(
    def: &mut AbilityDefinition,
    prior_defs: &[AbilityDefinition],
    referent: Option<&crate::parser::oracle_target::AnaphorNoun>,
    terminal: bool,
) {
    use crate::parser::oracle_target::AnaphorNoun;

    let simple = |node: &AbilityDefinition| {
        node.sub_ability.is_none()
            && node.else_ability.is_none()
            && node.repeat_for.is_none()
            && node.repeat_until.is_none()
            && node.mode_abilities.is_empty()
            && node.modal.is_none()
            && node.condition.is_none()
            && node.unless_pay.is_none()
            && node.player_scope.is_none()
            && !node.optional
    };
    let names_pumped_group = |producer: &AbilityDefinition| {
        let Effect::PumpAll { target, .. } = producer.effect.as_ref() else {
            return false;
        };
        match referent {
            None | Some(AnaphorNoun::Type(TypeFilter::Permanent)) => true,
            Some(AnaphorNoun::Type(TypeFilter::Creature)) => {
                target_filter_has_demonstrative_type(target, DemonstrativeNoun::Creature)
            }
            Some(AnaphorNoun::Token | AnaphorNoun::Type(_)) => false,
        }
    };
    let terminal_pump_cleanup = terminal
        && simple(def)
        && matches!(prior_defs, [producer] if simple(producer) && names_pumped_group(producer));
    let Effect::CreateDelayedTrigger {
        effect,
        uses_tracked_set,
        condition,
    } = def.effect.as_mut()
    else {
        return;
    };
    let simple_payload = simple(effect);
    let Effect::Sacrifice { target, count, .. } = effect.effect.as_mut() else {
        return;
    };
    if !matches!(
        count,
        crate::types::ability::SacrificeSelection::Count(QuantityExpr::Fixed { value: 1 })
    ) {
        return;
    }
    // CR 611.2c + CR 608.2c: the later instruction names the permanents
    // affected when the pump began. Request and consume the same publication.
    if terminal_pump_cleanup
        && simple_payload
        && matches!(
            condition,
            DelayedTriggerCondition::AtNextPhase { .. }
                | DelayedTriggerCondition::AtNextPhaseForPlayer { .. }
        )
        && matches!(
            target,
            TargetFilter::TrackedSet {
                id: crate::types::identifiers::TrackedSetId(0)
            }
        )
    {
        *count = crate::types::ability::SacrificeSelection::EntireReferent;
        def.effect.refresh_delayed_creation_demand(None);
        return;
    }
    // LastCreated and tracked-set anaphors can see different publications.
    // Stop at the nearest potential antecedent before checking whether its
    // producer is admitted for whole-cohort cleanup.
    let nested_creator = prior_defs.last().and_then(|previous| {
        use crate::types::ability::NestedDefinitionEdge;

        // The AST's exhaustive walk classifies every Effect's nested definitions.
        let mut creator = None;
        previous
            .effect
            .for_each_nested_definition(&mut |edge, producer| match edge {
                NestedDefinitionEdge::CreateDelayedTriggerEffect => {
                    if matches!(
                        previous.effect.as_ref(),
                        Effect::CreateDelayedTrigger {
                            condition: DelayedTriggerCondition::WheneverEvent { .. },
                            ..
                        }
                    ) {
                        creator = Some(producer.effect.as_ref());
                    }
                }
                NestedDefinitionEdge::VotePerChoice
                | NestedDefinitionEdge::VoteObjectOutcome
                | NestedDefinitionEdge::SeparateIntoPilesChosen
                | NestedDefinitionEdge::SeparateIntoPilesUnchosen
                | NestedDefinitionEdge::ExileTopCardContestWinner
                | NestedDefinitionEdge::RevealFromHandOnDecline
                | NestedDefinitionEdge::CreateDrawReplacementEffect
                | NestedDefinitionEdge::CreateBoonTrigger
                | NestedDefinitionEdge::RollDieResult
                | NestedDefinitionEdge::FlipCoinsWin
                | NestedDefinitionEdge::FlipCoinsLose
                | NestedDefinitionEdge::ChooseOneOfBranch => {}
            });
        creator
    });
    let nearest_producer = nested_creator.or_else(|| {
        prior_defs
            .iter()
            .rev()
            .map(|def| def.effect.as_ref())
            .find(|effect| {
                publishes_chain_created_referent(effect)
                    || super::publishes_aggregate_set_from_resolution(effect)
                    || matches!(
                        effect,
                        Effect::PumpAll { .. }
                            | Effect::TargetOnly { .. }
                            | Effect::ChooseObjectsIntoTrackedSet { .. }
                            | Effect::Unimplemented { .. }
                    )
            })
    });
    let Some(producer) = nearest_producer else {
        return;
    };
    // CR 603.7c: a folded named copy batch publishes the entire committed
    // cohort through LastCreated, which pins its incarnations at installation.
    if *uses_tracked_set
        && nested_creator.is_none()
        && matches!(
            producer,
            Effect::CopyTokenOf {
                attack_destination: crate::types::ability::TokenAttackDestination::EachPlayer { .. },
                ..
            }
        )
        && matches!(target, TargetFilter::TrackedSet { .. })
    {
        *target = TargetFilter::LastCreated;
        *count = crate::types::ability::SacrificeSelection::EntireReferent;
        def.effect.refresh_delayed_creation_demand(None);
        return;
    }
    // Populate and other copy batches routed through a tracked set are outside
    // the admitted cleanup class.
    if matches!(target, TargetFilter::TrackedSet { .. }) {
        if *uses_tracked_set
            && matches!(producer, Effect::Token { .. })
            && nested_creator.is_none()
            && prior_defs
                .iter()
                .filter(|def| super::publishes_aggregate_set_from_resolution(&def.effect))
                .count()
                == 1
        {
            *count = crate::types::ability::SacrificeSelection::EntireReferent;
        }
        return;
    }
    if !matches!(producer, Effect::Token { .. } | Effect::CopyTokenOf { .. }) {
        return;
    }

    // Use the ordinary post-token operand rewrite, or the per-attack cleanup
    // fold when assembly is about to move this cleanup under its producer.
    rewrite_parent_target_to_last_created(&mut effect.effect, false);
    if nested_creator.is_none() {
        rewrite_delayed_cleanup_self_ref_to_last_created(&mut effect.effect);
    }
    if let Effect::Sacrifice {
        target: TargetFilter::LastCreated,
        count,
        ..
    } = effect.effect.as_mut()
    {
        *count = crate::types::ability::SacrificeSelection::EntireReferent;
    }
}

/// CR 111.1: is this a token-creation effect? The authority is
/// [`Effect::is_token_creator`]; this name is kept for the parser's callers.
pub(super) fn is_token_creating_effect(effect: &Effect) -> bool {
    effect.is_token_creator()
}

/// CR 608.2c: does this clause publish the created referent a later same-chain
/// anaphor names? The authority (and its rationale) is
/// [`Effect::publishes_created_referent`]; this name is kept for the parser's callers.
pub(crate) fn publishes_chain_created_referent(effect: &Effect) -> bool {
    effect.publishes_created_referent()
}

/// The Oracle sentence the card-copy fold hands back to the gap authority when
/// no card-name choice reaches it — the same clause the parser would otherwise
/// have left unparsed.
const CARD_COPY_BY_NAME_CLAUSE: &str = "Create a copy of the card with the chosen name";

/// CR 201.4 + coverage honesty: a "create a copy of the card with the chosen
/// name" clause whose chain never made a card-name CHOICE has no name to read, so
/// it would resolve as a silent no-op — and its clause would count as parsed and
/// could flip the whole card to `supported` in `cargo coverage` while doing
/// nothing.
///
/// Measured over the corpus: Svega, the Unconventional names its domain by
/// planeswalker type ("Choose an Elspeth, Teferi, Liliana, Chandra, or Garruk
/// planeswalker card name with mana value X"), which no card-name phrase-table
/// arm claims. Its copy clause is therefore returned to `Unimplemented`, keeping
/// the card honestly unsupported until that domain has a parse of its own.
fn unimplement_card_copy_without_a_name_choice(defs: &mut [AbilityDefinition]) {
    let mut chain_chose_a_name = false;
    for def in defs.iter_mut() {
        let orphan_copy = match &*def.effect {
            Effect::Choose {
                choice_type: ChoiceType::CardName { .. },
                ..
            } => {
                chain_chose_a_name = true;
                false
            }
            Effect::CreateCardCopyByName { name: None, .. } => !chain_chose_a_name,
            _ => false,
        };
        if orphan_copy {
            // Through the single gap authority, never a hand-built literal: it is
            // what names the verdict on the wire (`gap_diagnosis`), and Gate A
            // forbids the literal precisely so this stays one seam.
            *def.effect = clause_gap_unimplemented(CARD_COPY_BY_NAME_CLAUSE);
        }
    }
}

/// CR 707.12 + CR 608.2g: bind "You may cast the copy." to the copy the chain
/// just created (CR 707.13), and cast it WHILE the ability is still resolving.
///
/// Two rewrites, both forced by the same fact — the copy exists only inside this
/// resolution.
///
/// The target: `try_parse_cast_effect` lowers every anaphoric cast object — "the
/// copy" included — to `TargetFilter::ParentTarget`, which resolves against the
/// resolving ability's DECLARED targets. Garth One-Eye's activated ability
/// declares none, so the permission would bind to nothing.
/// `TargetFilter::LastCreated` is the referent the creating resolver actually
/// publishes (`state.last_created_token_ids`).
///
/// The driver: the parser's default is `LingeringPermission` — grant the
/// permission and let the controller cast at a later priority window. There is no
/// later window for this object: CR 704.5e removes the uncast copy at the very
/// next state-based check, the first thing that happens after the resolution
/// ends. `DuringResolution` is CR 608.2g — cast the card as the granting ability
/// resolves — which is also what the printed reminder means by "You still pay
/// its costs": a real, paid cast, not a free recast.
///
/// Keyed on `CreateCardCopyByName` specifically, not on the broader
/// `publishes_chain_created_referent`: `CopySpell` + `CastFromZone{ParentTarget}`
/// is the pair `fold_cast_copy_of_card_defs` fuses into `Effect::CastCopyOfCard`
/// (Mizzix's Mastery), and rewriting either field would take the fold's input
/// away. Only the new effect is touched, so no existing card can change shape.
pub(super) fn bind_cast_of_created_card_copy(defs: &mut [AbilityDefinition]) {
    unimplement_card_copy_without_a_name_choice(defs);
    // The most recent referent publisher before the current clause decides what
    // a "the copy" anaphor names.
    let mut creator_is_card_copy = false;
    for def in defs.iter_mut() {
        if creator_is_card_copy {
            // Only a cast of "the copy" (the anaphor lowered to `ParentTarget`) is
            // rebound; a cast clause naming anything else keeps its own shape.
            if let Effect::CastFromZone { target, driver, .. } = &mut *def.effect {
                if matches!(target, TargetFilter::ParentTarget) {
                    *target = TargetFilter::LastCreated;
                    // Only the default per-object grant becomes an immediate cast.
                    if matches!(
                        driver,
                        CastFromZoneDriver::LingeringPermission {
                            budget: LingeringCastBudget::PerObject,
                        }
                    ) {
                        *driver = CastFromZoneDriver::DuringResolution;
                    }
                }
            }
        }
        if publishes_chain_created_referent(&def.effect) {
            creator_is_card_copy = matches!(*def.effect, Effect::CreateCardCopyByName { .. });
        }
    }
}

/// CR 603.12 + CR 609.3: Re-link a clause that READS the just-created-token
/// referent published by a clause under an AFFIRMATIVE reflexive gate.
///
/// A reflexive gate ("When you do", "If you do") means the antecedent may not
/// have happened, in which case its clause created no token. A following clause
/// whose only subject is that token ("Put a +1/+1 counter on that token") is
/// then not the next independent instruction (CR 608.2c) — it is an instruction
/// that can do nothing at all (CR 609.3: an effect does only as much as
/// possible). Tagging it `SequentialSibling` makes the resolver's
/// condition-false descent resolve it anyway, and `TargetFilter::LastCreated`
/// resolves against `state.last_created_token_ids`, a GAME-LIFETIME ledger that
/// is never cleared at a resolution boundary — so it would bind a token from an
/// EARLIER resolution.
///
/// Re-linking to `ContinuationStep` makes the clause a resolution step of the
/// instruction it is already attached to — and `gated_instruction_reaches`
/// restricts the pass to the case where that instruction is the gated
/// publisher's own, which is what the printed text means: it resolves when the
/// gate is true and is skipped when it is false. Because the whole clause moves,
/// every referent-reading position inside it moves with it — there is no
/// per-effect read-position list to keep in sync.
///
/// Deliberately narrow: only a clause that reads the referent the gated clause
/// PUBLISHES, and that is not separated from it by an independent instruction,
/// is re-linked. A genuinely independent tail after a reflexive gate still
/// resolves (Springheart Nantuko's "If you didn't create a token this way"
/// complement; Scion of the Ur-Dragon's "Then shuffle", CR 701.23 + CR 701.24;
/// Localized Destruction's "Destroy all creatures").
///
/// This pass and the referent walk that seeds the binding
/// (`parser::oracle_effect::chain_prior_referent_is_created_token`) are two
/// halves of one rule and must not diverge: the walk predicts THIS pass's
/// acceptance before assembly, from the same two authorities —
/// `oracle_ir::ast::sub_link_after_boundary` and
/// [`instruction_spine_is_continuation`] — so a seed cannot land on a shape this
/// pass declines for a reason either authority can see. Widening either half
/// without the other re-opens the stale-`LastCreated` bind. The prediction's
/// blind spot (assembly-time `SequentialSibling` minters) is enumerated on
/// [`instruction_spine_is_continuation`].
///
/// The producer half is [`publishes_chain_created_referent`] — the SAME
/// predicate `chain_prior_referent_is_created_token` seeds `LastCreated` from,
/// and the same one `clone_would_transplant_gated_referent` re-asks. Three
/// passes, one question: a producer that can seed the referent must also be
/// able to relink its consumer, or a gated face-down producer seeds
/// `LastCreated` and then leaves the consumer a `SequentialSibling` that reads
/// the game-lifetime ledger when the gate is false.
pub(super) fn relink_gated_token_referent_consumers(defs: &mut [AbilityDefinition]) {
    for i in 0..defs.len() {
        let Some(publisher) = defs[..i]
            .iter()
            .rposition(|d| publishes_chain_created_referent(&d.effect))
        else {
            continue;
        };
        // CR 603.12 + CR 603.4 + CR 609.3: a root `WhenYouDo` marker identifies
        // the separately-created reflexive trigger even when its flat `And`
        // also carries an intervening-if guard; a referent consumer stays
        // inside that trigger so it cannot read a stale created object when the
        // guarded publisher did nothing.
        if !defs[publisher].condition.as_ref().is_some_and(|condition| {
            condition.has_when_you_do_marker() || condition.is_affirmative_reflexive_gate()
        }) {
            continue;
        }
        if !gated_instruction_reaches(&defs[publisher..i]) {
            continue;
        }
        if defs[i].sub_link == SubAbilityLink::SequentialSibling
            && ability_reads_last_created(&defs[i])
        {
            defs[i].sub_link = SubAbilityLink::ContinuationStep;
        }
    }
}

/// CR 608.2c + CR 609.3: Re-link the clause that acts on the set a GATED
/// zone-choice just published, so it is skipped together with its gate.
///
/// "If this spell was cast from exile, for each opponent, choose an artifact or
/// land that player controls. Destroy the chosen permanents." (Ultimate Magic:
/// Meteor). When the condition is false nothing is chosen, so "the chosen
/// permanents" is empty and the destroy can do nothing. Left a
/// `SequentialSibling`, the resolver's condition-false descent resolves it
/// anyway, and its `TrackedSet(0)` sentinel then binds whatever set the chain
/// published before the gate — for Meteor, the creatures its own damage step
/// dealt damage to (a set published because the gated choice below it reads the
/// tracked set) — and destroys them.
///
/// Mirrors [`relink_gated_token_referent_consumers`], narrowed to exactly the
/// shape the hazard was established for and the only one the per-opponent
/// reader rule admits: the IMMEDIATELY preceding definition is a conditional
/// `ChooseFromZone { zone_owner: Each(Opponents), zone: Battlefield }`, the
/// candidate is `DestroyAll` over the bare `TrackedSet(0)` sentinel, and
/// [`gated_instruction_reaches`] holds. Every other gated choice keeps its
/// existing linkage.
pub(super) fn relink_gated_tracked_set_consumers(defs: &mut [AbilityDefinition]) {
    for i in 1..defs.len() {
        let publisher = &defs[i - 1];
        if !matches!(
            &*publisher.effect,
            Effect::ChooseFromZone {
                zone_owner: crate::types::ability::ZoneOwner::Each(
                    crate::types::ability::PerPlayerScope::Opponents
                ),
                zone: Zone::Battlefield,
                ..
            }
        ) || publisher.condition.is_none()
        {
            continue;
        }
        if !gated_instruction_reaches(&defs[i - 1..i]) {
            continue;
        }
        if defs[i].sub_link == SubAbilityLink::SequentialSibling
            && matches!(
                &*defs[i].effect,
                Effect::DestroyAll {
                    target: TargetFilter::TrackedSet {
                        id: crate::types::identifiers::TrackedSetId(0)
                    },
                    ..
                }
            )
        {
            defs[i].sub_link = SubAbilityLink::ContinuationStep;
        }
    }
}

/// CR 608.2c: Is the clause following `slice` still inside the gated
/// publisher's own instruction?
///
/// `slice[0]` is the gated publisher; the remaining entries are the clauses
/// between it and the candidate consumer. `sub_link` describes the link to the
/// IMMEDIATELY preceding node, not to the publisher, and the resolver's
/// condition-false descent (`game::effects::resolve_ability_chain`) walks
/// `sub_ability` from the gated node and resolves the FIRST node whose
/// `sub_link` is `SequentialSibling` — together with that node's entire
/// sub-chain. So re-tagging a consumer that sits behind an intervening
/// `SequentialSibling` would only make it a continuation step of THAT sibling:
/// the descent selects the sibling and resolves the consumer anyway, changing
/// the link for nothing. Requiring an unbroken continuation path is what makes
/// the re-tag mean what `SubAbilityLink::ContinuationStep` says it means.
///
/// Each node's own within-clause spine is checked too, via
/// [`instruction_spine_is_continuation`], because the chain assembler appends the
/// next clause to the DEEPEST `sub_ability`, so an internal `SequentialSibling`
/// rider also sits on the descent path.
fn gated_instruction_reaches(slice: &[AbilityDefinition]) -> bool {
    slice.iter().enumerate().all(|(idx, def)| {
        (idx == 0 || def.sub_link == SubAbilityLink::ContinuationStep)
            && instruction_spine_is_continuation(def)
    })
}

/// CR 608.2c: Is every node of this definition's own within-clause spine a
/// `ContinuationStep`?
///
/// Shared by the two passes that must agree on "an unbroken continuation path
/// runs from the gated publisher to the consumer": `gated_instruction_reaches`
/// (above, over assembled `AbilityDefinition`s) and the referent walk
/// `parser::oracle_effect::chain_prior_referent_is_created_token` (over
/// `ClauseIr::parsed.sub_ability`, which is the same `AbilityDefinition` spine
/// before assembly appends the following clause to its deepest node).
///
/// Not vacuous even though no shipped card exercises it today: PARSE-TIME
/// builders mint an internal `SequentialSibling` rider directly and hand it back
/// inside a `ParsedEffectClause` — [`try_parse_bidirectional_prevent`] here and
/// `oracle_effect::mod::try_parse_exile_play_grant_with_play_prohibition` — so
/// such a spine can reach both callers.
///
/// SCOPE, stated so the seeder's use of it is not read as a proof: this sees the
/// parse-time spine only. Three ASSEMBLY-time sites mint a `SequentialSibling`
/// that no `ClauseIr` carries and that the referent walk therefore cannot
/// predict. Each would make `gated_instruction_reaches` stricter than the walk
/// predicted, i.e. leave a `LastCreated` bind the re-link does not protect:
///
/// * [`attach_graveyard_redirect_rider_to_prior_cast_from_zone`] and
///   `absorb_last_created_riders` — each needs an `Effect::CastFromZone` /
///   `Effect::FlipCoins` antecedent, and the second MOVES its rider inside the
///   coin effect, off the top level entirely.
/// * `oracle_effect::mod::attach_repeat_process_keywords`, which pushes cloned
///   TOP-LEVEL siblings rather than a within-clause rider, and clones the
///   template's target VERBATIM. Closed at its binding site: `assembly.rs`
///   declines the binding when [`clone_would_transplant_gated_referent`] holds,
///   and that predicate decides by running THIS pass over the def vector the
///   clone would land in. So every clone that exists is one this pass either
///   re-tagged onto the gated instruction's continuation path or found honest
///   on its own (self-gated, or reading no gated referent at all).
///
/// The backstop for all three is the invariant "no `SequentialSibling` node
/// reads `TargetFilter::LastCreated`". Two tests carry it, and NEITHER is a
/// corpus sweep — read them for what they cover before relying on them:
/// `bbfu9_no_stale_last_created_bind` asserts it over a FROZEN list of the 20
/// cards whose AST this change moved, embedded verbatim (it cannot see a card
/// that acquires the shape later), and
/// `repeat_process_directive_never_joins_a_continuation_path` asserts it over
/// the repeat-process grammar's own fixtures.
pub(super) fn instruction_spine_is_continuation(def: &AbilityDefinition) -> bool {
    let mut cursor = def.sub_ability.as_deref();
    while let Some(node) = cursor {
        if node.sub_link != SubAbilityLink::ContinuationStep {
            return false;
        }
        cursor = node.sub_ability.as_deref();
    }
    true
}

/// CR 111.1: Does this ability (or anything nested inside it) read the
/// just-created-token referent `TargetFilter::LastCreated`? Walks the whole
/// definition — target filter (including composite wrappers), `GenericEffect`
/// grant recipients, a `CreateDelayedTrigger`'s inner definition, modal modes,
/// and the within-clause sub/else chain — so the answer does not depend on an
/// enumeration of which `Effect` variants can carry the referent.
fn ability_reads_last_created(def: &AbilityDefinition) -> bool {
    fn filter_reads(filter: &TargetFilter) -> bool {
        match filter {
            TargetFilter::LastCreated => true,
            TargetFilter::And { filters } | TargetFilter::Or { filters } => {
                filters.iter().any(filter_reads)
            }
            TargetFilter::Not { filter } | TargetFilter::TrackedSetFiltered { filter, .. } => {
                filter_reads(filter)
            }
            TargetFilter::ChosenDamageSource { filter } => {
                filter.as_deref().is_some_and(filter_reads)
            }
            TargetFilter::None
            | TargetFilter::Any
            | TargetFilter::Player
            | TargetFilter::Controller
            | TargetFilter::SourceController
            | TargetFilter::ControllerAndControlledPermanents { .. }
            | TargetFilter::Opponent
            | TargetFilter::SelfRef
            | TargetFilter::GrantingObject { .. }
            | TargetFilter::SourceOrPaired
            | TargetFilter::Typed(..)
            | TargetFilter::StackAbility { .. }
            | TargetFilter::StackSpell
            | TargetFilter::SpecificObject { .. }
            | TargetFilter::SpecificPlayer { .. }
            | TargetFilter::PlayerWhoChoseLabel { .. }
            | TargetFilter::PlayerMatching { .. }
            | TargetFilter::Neighbor { .. }
            | TargetFilter::ScopedPlayer
            | TargetFilter::AttachedTo
            | TargetFilter::LastRevealed
            | TargetFilter::LastZoneChanged
            | TargetFilter::CostPaidObject
            | TargetFilter::AmassedArmy
            | TargetFilter::ChosenCard
            | TargetFilter::TrackedSet { .. }
            | TargetFilter::ChoiceAssignment { .. }
            | TargetFilter::ExiledBySource
            | TargetFilter::ExiledCardByIndex { .. }
            | TargetFilter::TriggeringSpellController
            | TargetFilter::TriggeringSpellOwner
            | TargetFilter::TriggeringPlayer
            | TargetFilter::TriggeringSource
            | TargetFilter::CastingSpell
            | TargetFilter::EventTarget
            | TargetFilter::TriggeringSourceController
            | TargetFilter::EventTargetController
            | TargetFilter::ParentTarget
            | TargetFilter::ParentTargetSlot { .. }
            | TargetFilter::DeclaredPlayer { .. }
            | TargetFilter::ParentTargetController
            | TargetFilter::ParentTargetOwner
            // CR 108.3 + CR 508.1d: per-member owner anchor — never the
            // last-created reader this classifier looks for.
            | TargetFilter::AffectedObjectOwner
            | TargetFilter::SourceChosenPlayer
            | TargetFilter::OriginalController
            | TargetFilter::OriginalSource
            | TargetFilter::PostReplacementSourceController
            | TargetFilter::PostReplacementDamageSource
            | TargetFilter::PostReplacementDamageTarget
            | TargetFilter::PostReplacementDamageTargetOwner
            | TargetFilter::DefendingPlayer { .. }
            | TargetFilter::AttackedPlayerOrPlaneswalker
            | TargetFilter::HasChosenName
            | TargetFilter::Named { .. }
            | TargetFilter::Owner
            | TargetFilter::AllPlayers => false,
        }
    }
    if def.effect.target_filter().is_some_and(filter_reads) {
        return true;
    }
    match &*def.effect {
        Effect::CreateDelayedTrigger { effect, .. } if ability_reads_last_created(effect) => {
            return true;
        }
        Effect::GenericEffect {
            static_abilities, ..
        } if static_abilities
            .iter()
            .any(|s| s.affected.as_ref().is_some_and(filter_reads)) =>
        {
            return true;
        }
        _ => {}
    }
    def.sub_ability
        .as_deref()
        .is_some_and(ability_reads_last_created)
        || def
            .else_ability
            .as_deref()
            .is_some_and(ability_reads_last_created)
        || def.mode_abilities.iter().any(ability_reads_last_created)
}

/// CR 607.2d: Does this filter tree contain the remembered-object reader
/// `TargetFilter::ChosenCard`? Exhaustive (mirrors `filter_reads` above) so a
/// new composite variant stops this function compiling until its reader
/// semantics are stated.
pub(super) fn filter_tree_has_chosen_card(filter: &TargetFilter) -> bool {
    match filter {
        TargetFilter::ChosenCard => true,
        TargetFilter::And { filters } | TargetFilter::Or { filters } => {
            filters.iter().any(filter_tree_has_chosen_card)
        }
        TargetFilter::Not { filter } | TargetFilter::TrackedSetFiltered { filter, .. } => {
            filter_tree_has_chosen_card(filter)
        }
        TargetFilter::ChosenDamageSource { filter } => {
            filter.as_deref().is_some_and(filter_tree_has_chosen_card)
        }
        TargetFilter::None
        | TargetFilter::Any
        | TargetFilter::Player
        | TargetFilter::Controller
        | TargetFilter::SourceController
        | TargetFilter::ControllerAndControlledPermanents { .. }
        | TargetFilter::Opponent
        | TargetFilter::SelfRef
        | TargetFilter::GrantingObject { .. }
        | TargetFilter::SourceOrPaired
        | TargetFilter::Typed(..)
        | TargetFilter::StackAbility { .. }
        | TargetFilter::StackSpell
        | TargetFilter::SpecificObject { .. }
        | TargetFilter::SpecificPlayer { .. }
        | TargetFilter::PlayerWhoChoseLabel { .. }
        | TargetFilter::PlayerMatching { .. }
        | TargetFilter::Neighbor { .. }
        | TargetFilter::ScopedPlayer
        | TargetFilter::AttachedTo
        | TargetFilter::LastCreated
        | TargetFilter::LastRevealed
        | TargetFilter::LastZoneChanged
        | TargetFilter::CostPaidObject
        | TargetFilter::AmassedArmy
        | TargetFilter::TrackedSet { .. }
        | TargetFilter::ChoiceAssignment { .. }
        | TargetFilter::ExiledBySource
        | TargetFilter::ExiledCardByIndex { .. }
        | TargetFilter::TriggeringSpellController
        | TargetFilter::TriggeringSpellOwner
        | TargetFilter::TriggeringPlayer
        | TargetFilter::TriggeringSource
        | TargetFilter::CastingSpell
        | TargetFilter::EventTarget
        | TargetFilter::TriggeringSourceController
        | TargetFilter::EventTargetController
        | TargetFilter::ParentTarget
        | TargetFilter::ParentTargetSlot { .. }
        | TargetFilter::DeclaredPlayer { .. }
        | TargetFilter::ParentTargetController
        | TargetFilter::ParentTargetOwner
        // CR 108.3 + CR 508.1d: per-member owner anchor — never the
        // chosen-card reader this classifier looks for.
        | TargetFilter::AffectedObjectOwner
        | TargetFilter::SourceChosenPlayer
        | TargetFilter::OriginalController
        | TargetFilter::OriginalSource
        | TargetFilter::PostReplacementSourceController
        | TargetFilter::PostReplacementDamageSource
        | TargetFilter::PostReplacementDamageTarget
        | TargetFilter::PostReplacementDamageTargetOwner
        | TargetFilter::DefendingPlayer { .. }
        | TargetFilter::AttackedPlayerOrPlaneswalker
        | TargetFilter::HasChosenName
        | TargetFilter::Named { .. }
        | TargetFilter::Owner
        | TargetFilter::AllPlayers => false,
    }
}

/// CR 607.2d: Does this effect (or anything nested inside it) read the
/// remembered-object reader `TargetFilter::ChosenCard`?
///
/// `Effect::target_filter()` surfaces the reader for the single-slot family
/// (Pump, Destroy, GainControl, …), but returns `None` for the population
/// family — `PumpAll` (the Zenos witness), `PutCounterAll`, `ChangeZoneAll`,
/// `DestroyAll`, `BounceAll`, `CounterAll`, `GainControlAll`, `GoadAll`,
/// `DamageAll`, `DoublePTAll`, `ExploreAll`, `FreeCastFromZones`,
/// `SeparateIntoPiles` — so those carry explicit arms here, mirroring
/// `patch_population_head_tap_anaphor::is_population_publisher`. A missed
/// reader is fail-closed: Gate B keeps today's parse rather than splicing.
fn effect_mentions_chosen_card(effect: &Effect) -> bool {
    if effect
        .target_filter()
        .is_some_and(filter_tree_has_chosen_card)
    {
        return true;
    }
    match effect {
        Effect::PumpAll { target, .. }
        | Effect::PutCounterAll { target, .. }
        | Effect::ChangeZoneAll { target, .. }
        | Effect::DestroyAll { target, .. }
        | Effect::BounceAll { target, .. }
        | Effect::CounterAll { target, .. }
        | Effect::GainControlAll { target, .. }
        | Effect::GoadAll { target, .. }
        | Effect::DamageAll { target, .. }
        | Effect::DoublePTAll { target, .. } => filter_tree_has_chosen_card(target),
        Effect::ExploreAll { filter } => filter_tree_has_chosen_card(filter),
        Effect::FreeCastFromZones { filter, .. } => filter_tree_has_chosen_card(filter),
        Effect::SeparateIntoPiles { object_filter, .. } => {
            filter_tree_has_chosen_card(object_filter)
        }
        Effect::GenericEffect {
            static_abilities,
            target,
            ..
        } => {
            target.as_ref().is_some_and(filter_tree_has_chosen_card)
                || static_abilities
                    .iter()
                    .any(|s| s.affected.as_ref().is_some_and(filter_tree_has_chosen_card))
        }
        Effect::CreateDelayedTrigger { effect, .. } => chain_references_chosen_card(effect),
        _ => false,
    }
}

/// CR 607.2d + CR 608.2c: Does this ability (or anything nested inside it —
/// within-clause sub/else chain, modal modes, delayed-trigger payloads) read
/// the remembered-object reader? The semantic authority Gate B uses to decide
/// whether a standalone battlefield-object choice must persist its pick.
pub(super) fn chain_references_chosen_card(def: &AbilityDefinition) -> bool {
    effect_mentions_chosen_card(&def.effect)
        || def
            .sub_ability
            .as_deref()
            .is_some_and(chain_references_chosen_card)
        || def
            .else_ability
            .as_deref()
            .is_some_and(chain_references_chosen_card)
        || def.mode_abilities.iter().any(chain_references_chosen_card)
}

/// CR 603.12: Would replicating `defs[template]` at the TAIL of `defs`
/// transplant a gated publisher's just-created-token referent to a slot the
/// resolver can reach without that token?
///
/// `oracle_effect::mod::attach_repeat_process_keywords` ("Repeat this process
/// for …") clones its template VERBATIM — target included — and pushes the
/// clones at the end of `defs`. That is position-independent unless the template
/// reads `TargetFilter::LastCreated`, which is a CHAIN-CONTEXT referent:
/// [`relink_gated_token_referent_consumers`] keeps such a read honest only while
/// an unbroken continuation path runs from the gated clause that published it,
/// and a clone landing off that path keeps `SubAbilityLink::SequentialSibling`.
/// The resolver's condition-false descent then resolves the clone anyway, and
/// `state.last_created_token_ids` is a game-lifetime ledger — so on a false gate
/// it binds a token from an EARLIER resolution.
///
/// Two early returns bound the question, and neither is a guess about position:
///
/// * a template that reads no `LastCreated` carries no chain-context referent at
///   all — nothing to transplant, wherever the clone lands;
/// * an UNGATED nearest publisher creates its token unconditionally during this
///   resolution, so the read is live at any position — that is BASE behaviour
///   and not a hazard.
///
/// The remaining question — "is the clone honest where it lands?" — is not
/// re-derived here. It is ASKED, by building the def
/// [`super::attach_repeat_process_keywords`] will push
/// ([`super::repeat_process_clone_shape`], the shared authority for that shape)
/// and running [`relink_gated_token_referent_consumers`] over the result. The
/// clone is honest if either answer comes back yes:
///
/// * the re-link re-tags it `ContinuationStep`, so it is a resolution step of
///   the gated instruction and the condition-false descent never selects it; or
/// * it is SELF-GATED — [`AbilityDefinition::is_self_gated_reflexive`] — so the
///   descent's own false-condition skip drops it wherever it sits.
///
/// Running the pass rather than predicting it is what makes the answer exact.
/// The prediction has to model the pass's ORDER (the template is re-tagged
/// before the clone is examined, so a `Sentence`-joined template that is still
/// `SequentialSibling` at this point must be treated as if it were not) and the
/// pass's choice of publisher for the clone (a LATER token creator becomes the
/// clone's own nearest publisher). Both were hand-modelled before and both are
/// now simply what the pass does.
///
/// The probe is not byte-for-byte the finished chain, in two ways, and neither
/// changes the answer — measured on purpose-built fixtures, not argued:
///
/// * the probe DEF: the clone the caller actually pushes differs only in its
///   `counter_type` and in keyword payloads rewritten inside `QuantityCheck` /
///   `TargetHasKeywordInstead` / `SourceLacksKeyword`
///   (`super::rewrite_ability_condition_keyword`) — no field either answer reads.
/// * the probe VECTOR: later passes APPEND defs after this binding runs, so the
///   vector here is a PREFIX of the finished chain (a fixture ending "… Repeat
///   this process for first strike. Then create a Soldier token." is examined at
///   4 defs and finishes at 6), and the caller pushes one clone per listed
///   keyword where this pushes one. Both are benign: the re-link's verdict for a
///   node is a function of the defs BEFORE it, which appends leave index-stable,
///   and every clone is a copy of the same template landing consecutively on the
///   same path — two-keyword fixtures emit or decline both clones together,
///   never split.
pub(super) fn clone_would_transplant_gated_referent(
    defs: &[AbilityDefinition],
    template: usize,
) -> bool {
    if !ability_reads_last_created(&defs[template]) {
        return false;
    }
    let Some(publisher) = defs[..template]
        .iter()
        .rposition(|d| publishes_chain_created_referent(&d.effect))
    else {
        return false;
    };
    // CR 603.12 + CR 603.4 + CR 609.3: use the same guarded-reflexive
    // classification as the production re-link pass before deciding whether a
    // clone would move a referent consumer outside the trigger that created it
    // and let it act on a stale created object.
    if !defs[publisher].condition.as_ref().is_some_and(|condition| {
        condition.has_when_you_do_marker() || condition.is_affirmative_reflexive_gate()
    }) {
        return false;
    }
    let mut probe = defs.to_vec();
    probe.push(super::repeat_process_clone_shape(&defs[template]));
    relink_gated_token_referent_consumers(&mut probe);
    let landed = probe.last().expect("pushed just above");
    landed.sub_link == SubAbilityLink::SequentialSibling && !landed.is_self_gated_reflexive()
}

/// CR 301.5 + CR 303.4: True when the nearest preceding token creator makes
/// an Equipment or Aura token. Used to prefer the `attachment` slot for the
/// post-token anaphor rewrite (`rewrite_parent_target_to_last_created`): in
/// U.S.Agent, John Walker's "create ... Equipment ... token ... Attach it to
/// ~", the created token is the attachment. If that slot is explicit, the
/// target-side anaphor remains eligible for the normal fallback rewrite.
fn token_creator_is_attachable(effect: &Effect) -> bool {
    matches!(
        effect,
        Effect::Token { types, .. }
            if types.iter().any(|t| t.eq_ignore_ascii_case("Equipment") || t.eq_ignore_ascii_case("Aura"))
    )
}

/// True for the misbound recipient of a post-token-creation grant: the bare
/// pronoun "it" (`SelfRef`, the imperative default) or the plural "those
/// tokens" (`TrackedSet` sentinel `id 0`, which the plural-anaphor path emits
/// assuming a published set). Neither is correct after a token creator, which
/// publishes `last_created_token_ids` (→ `LastCreated`), not a tracked set —
/// so both must be rebound. A concretely-numbered `TrackedSet` (a real prior
/// published set) is left untouched.
fn is_post_token_misbound_grant_recipient(filter: &TargetFilter) -> bool {
    matches!(
        filter,
        TargetFilter::SelfRef
            | TargetFilter::TrackedSet {
                id: crate::types::identifiers::TrackedSetId(0),
            }
    )
}

/// Rebind a `GenericEffect` grant's misbound recipient(s) to `LastCreated`.
/// Handles both the singular bare-"it" (`SelfRef`) grant ("create a token …
/// It gains haste") and the plural "those tokens gain haste" grant whose
/// recipient the plural-anaphor path defaulted to the `TrackedSet(0)` sentinel
/// (Mirror March #5966). No-op for any other effect, and for grants that
/// already name a concrete recipient — only the source-defaulted references are
/// the misbound anaphor.
fn rebind_self_ref_grant_to_last_created(effect: &mut Effect) {
    let Effect::GenericEffect {
        static_abilities,
        target,
        duration,
        ..
    } = effect
    else {
        return;
    };
    let mut rebound = false;
    for static_def in static_abilities.iter_mut() {
        if static_def
            .affected
            .as_ref()
            .is_some_and(is_post_token_misbound_grant_recipient)
        {
            static_def.affected = Some(TargetFilter::LastCreated);
            rebound = true;
        }
    }
    if rebound
        && (target.is_none()
            || target
                .as_ref()
                .is_some_and(is_post_token_misbound_grant_recipient))
    {
        *target = Some(TargetFilter::LastCreated);
    }
    if rebound && duration.is_none() {
        *duration = Some(Duration::Permanent);
    }
}

/// Walk an ability definition, rewriting the populated-token anaphor at
/// whichever level it appears. Recurses into `CreateDelayedTrigger.effect` so
/// the "sacrifice it" pattern inside a delayed trigger also rewrites.
fn rewrite_populated_anaphor_in_def(def: &mut AbilityDefinition, token_is_attachable: bool) {
    if let Some((new_effect, onset)) =
        rewrite_token_anaphor_with_onset(&def.effect, def.duration.clone())
    {
        *def.effect = new_effect;
        def.duration = None;
        // CR 611.2e + CR 111.3: the rewritten node is an instruction of this chain, so it
        // carries the onset its verb phrase states — "The tokens have \"…\"" defines the
        // tokens as they enter; "The token gains haste" applies after they are on the
        // battlefield.
        def.entry_onset = onset;
        return;
    }

    rewrite_populated_anaphor_in_effect(&mut def.effect, token_is_attachable);
    // CR 608.2c + CR 701.36a: recurse into sub_ability chains so anaphoric
    // rewrites apply to sibling followups (Fractal Harness PutCounter/Attach).
    if let Some(sub) = def.sub_ability.as_mut() {
        rewrite_populated_anaphor_in_def(sub, token_is_attachable);
    }
}

/// CR 111.3 + CR 702.6a: Intrinsic token statics (Equipment tokens with Equip,
/// Urza's Saga Construct-style explicit permanent grants) belong on the token's
/// own `static_abilities`. Transient resolution-time grants — keyword pumps and
/// `GrantTrigger` installs such as Rite of the Raging Storm (#3297) — must
/// remain sibling `GenericEffect`s targeting `LastCreated`.
/// CR 111.3 + CR 608.2c: the caller offers only a grant stamped
/// `ContinuousEffectOnset::WithEntry` (a clause with an "is"/"has" conjunct,
/// which defines the token). A grant classified `WhenFollowed` remains a
/// separate instruction.
fn token_it_has_grant_should_fold_into_statics(
    token_effect: &Effect,
    static_abilities: &[StaticDefinition],
    duration: &Option<Duration>,
) -> bool {
    if static_abilities.iter().any(|static_def| {
        static_def
            .modifications
            .iter()
            .any(|m| matches!(m, ContinuousModification::GrantTrigger { .. }))
    }) {
        return false;
    }

    if matches!(duration, Some(Duration::Permanent)) {
        return true;
    }

    matches!(
        token_effect,
        Effect::Token { types, .. }
            if types
                .iter()
                .any(|t| t.eq_ignore_ascii_case("equipment"))
    )
}

pub(super) fn fold_token_it_has_grants_into_token_statics(def: &mut AbilityDefinition) {
    if !matches!(&*def.effect, Effect::Token { .. }) {
        return;
    }
    let Some(grant_box) = def.sub_ability.take() else {
        return;
    };
    let grant = *grant_box;
    // CR 111.3 + CR 608.2c: only text that defines the token folds into it. A
    // grant classified `WhenFollowed` ("It becomes a 2/1 artifact creature and gains
    // flying", Vv'viza, Orbital Overseer; "They gain haste", Chandra, Acolyte of
    // Flame) remains a separate instruction that changes the token after it has
    // entered.
    if grant.sub_link != SubAbilityLink::SequentialSibling
        || grant.entry_onset != ContinuousEffectOnset::WithEntry
    {
        def.sub_ability = Some(Box::new(grant));
        return;
    }
    // CR 116.2c: `end_cost: None` is a REQUIREMENT of the fold, not a wildcard.
    // Folding a grant's statics into the token clause would discard the grant's
    // own effect node — and with it any pay-to-end permission riding on it. A
    // grant that carries one falls to the non-folding branch below, keeping the
    // permission attached to the effect that installs it.
    let Effect::GenericEffect {
        static_abilities,
        duration,
        target,
        end_cost: None,
    } = grant.effect.as_ref()
    else {
        def.sub_ability = Some(Box::new(grant));
        return;
    };
    let token_scoped = target.as_ref().is_none_or(|t| {
        matches!(
            t,
            TargetFilter::LastCreated | TargetFilter::ParentTarget | TargetFilter::SelfRef
        )
    });
    if !token_scoped
        || !token_it_has_grant_should_fold_into_statics(
            def.effect.as_ref(),
            static_abilities,
            duration,
        )
    {
        def.sub_ability = Some(Box::new(grant));
        return;
    }

    if let Effect::Token {
        static_abilities: token_statics,
        ..
    } = &mut *def.effect
    {
        for mut static_def in static_abilities.clone() {
            if matches!(
                static_def.affected,
                Some(
                    TargetFilter::LastCreated | TargetFilter::ParentTarget | TargetFilter::SelfRef
                )
            ) {
                static_def.affected = Some(TargetFilter::SelfRef);
            }
            token_statics.push(static_def);
        }
    }

    def.sub_ability = grant.sub_ability;
}

/// Walk an effect, rewriting the populated-token anaphor at whichever level
/// it appears. Recurses into `CreateDelayedTrigger.effect` so the "sacrifice
/// it" pattern inside a delayed trigger also rewrites.
fn rewrite_populated_anaphor_in_effect(effect: &mut Effect, token_is_attachable: bool) {
    // Case 1: bare Unimplemented anaphor at the top level (e.g., "the token
    // created this way gains haste").
    if let Some(new_effect) = rewrite_token_created_this_way_unimplemented(effect, None) {
        *effect = new_effect;
        return;
    }

    // Case 2: CreateDelayedTrigger whose inner ability references the token
    // via ParentTarget. Rewrite to LastCreated and recurse into the inner
    // effect for any nested anaphors.
    if let Effect::CreateDelayedTrigger {
        condition,
        effect: inner,
        ..
    } = effect
    {
        // CR 701.66a + CR 603.7c: earthbend's delayed return ("When that land
        // dies or is put into exile, return it …") already names the land
        // that changed zones through `TriggeringSource`, the zone-change
        // event's subject. That binding is not an anaphor for a token this
        // chain created (Bumi's Feast Lecture: "Create a Food token. Then
        // earthbend X"), so the post-token rebind must preserve it.
        if matches!(
            condition,
            DelayedTriggerCondition::WhenDies { .. }
                | DelayedTriggerCondition::WhenDiesOrExiled { .. }
                | DelayedTriggerCondition::WhenLeavesPlayFiltered { .. }
                | DelayedTriggerCondition::WhenLeavesPlay { .. }
        ) {
            return;
        }
        rewrite_parent_target_to_last_created(&mut inner.effect, token_is_attachable);
        // CR 603.7c + CR 608.2c (issue #4601): a PHASE-triggered token-copier
        // (Mishra, Eminent One — "At the beginning of combat on your turn,
        // create a token …, Sacrifice it at the beginning of the next end step")
        // has no triggering object, so the bare-"it" delayed cleanup lowers to
        // `SelfRef` (the source) rather than `ParentTarget`/`TriggeringSource`.
        // In this gated post-token scope the antecedent is the created token.
        rewrite_delayed_cleanup_self_ref_to_last_created(&mut inner.effect);
        rewrite_populated_anaphor_in_effect(&mut inner.effect, token_is_attachable);
    }

    // Case 3: a bare "it gains/gets X" grant that parsed to a `GenericEffect`
    // targeting `SelfRef` (the imperative parser's default for the bare pronoun
    // "it") — directly after a token-creating effect, "it" is the created token
    // (God-Pharaoh's Gift: "create a token … It gains haste"). Rebind to the
    // just-created token.
    rebind_self_ref_grant_to_last_created(effect);

    // Case 4 (CR 301.5b + CR 122.6a): imperative followups like Fractal Harness's
    // "attach this Equipment to it" parse "it" as ParentTarget (Self-ETB trigger
    // subject). After a token creator in the same chain, rewrite to LastCreated —
    // on the `attachment` slot when the created token is itself an Equipment/Aura
    // (U.S.Agent, John Walker: "Attach it to ~"), or the `target` slot otherwise.
    rewrite_parent_target_to_last_created(effect, token_is_attachable);
}

/// If `effect` is `Unimplemented { description: "<anaphor> <verb-phrase>" }`,
/// try to parse the verb phrase as a continuous modification set and return
/// a replacement `GenericEffect`. Returns `None` when the shape doesn't
/// match so the caller leaves the effect untouched.
///
/// CR 611.2c + CR 603.7c: Recognized anaphor prefixes resolve to the
/// just-created token via `TargetFilter::LastCreated`. The longer
/// populate-specific phrases ("the token(s) created this way ") MUST be
/// tried before the plain "the token " prefix to avoid the latter
/// shadowing the qualified forms when both could match.
pub(crate) fn rewrite_token_created_this_way_unimplemented(
    effect: &Effect,
    clause_duration: Option<Duration>,
) -> Option<Effect> {
    rewrite_token_anaphor_with_onset(effect, clause_duration).map(|(effect, _)| effect)
}

/// [`rewrite_token_created_this_way_unimplemented`], also returning the CR 611.2e onset the
/// anaphor's verb phrase states, read by the subject-predicate authority
/// [`subject::predicate_onset`].
fn rewrite_token_anaphor_with_onset(
    effect: &Effect,
    clause_duration: Option<Duration>,
) -> Option<(Effect, ContinuousEffectOnset)> {
    let Effect::Unimplemented { description, .. } = effect else {
        return None;
    };
    let text = description.as_deref()?;
    let lower = text.to_lowercase();
    // Anaphor prefixes — longest-first so "the token created this way "
    // wins over the bare "the token " when both could match. Plain forms
    // ("this/that/the token ") cover token-creators (Pietra, Inalla,
    // Ghired) that refer to the just-created token without the
    // populate-specific qualifier.
    let mut anaphor = alt((
        tag::<&str, &str, ()>("the token created this way "),
        tag("the tokens created this way "),
        tag("this token "),
        tag("that token "),
        tag("the tokens "),
        tag("the token "),
    ));
    let (rest, _matched) = anaphor.parse(lower.as_str()).ok()?;
    let (mod_text, duration) = strip_trailing_duration(rest.trim());
    let mods = crate::parser::oracle_static::parse_continuous_modifications(mod_text);
    if mods.is_empty() {
        return None;
    }
    let static_def = StaticDefinition::continuous()
        .affected(TargetFilter::LastCreated)
        .modifications(mods)
        .description(text.to_string());
    let effect = Effect::GenericEffect {
        static_abilities: vec![static_def],
        duration: duration.or(clause_duration).or(Some(Duration::Permanent)),
        target: Some(TargetFilter::LastCreated),
        end_cost: None,
    };
    Some((effect, subject::predicate_onset(rest.trim())))
}

/// CR 608.2c + CR 701.20: True when this effect publishes a revealed or
/// zone-changed subject at resolution — i.e. it populates the
/// `last_revealed_ids` / `last_zone_changed_ids` trackers that
/// `AbilityCondition::RevealedHasCardType` reads. When a prior clause in a
/// chain is such a publisher, a following "if it's a [type]" gate refers to
/// THAT card (Goblin Guide: reveal-then-conditional-recall), so the
/// `RevealedHasCardType` reading is correct and must not be rewritten to a
/// `TargetMatchesFilter` parent-target reading. Reveal-class effects populate
/// `last_revealed_ids` directly; zone-change-class effects emit `ZoneChanged`
/// events that populate `last_zone_changed_ids`.
pub(super) fn effect_publishes_revealed_subject(effect: &Effect) -> bool {
    matches!(
        effect,
        // Reveal-class (populate last_revealed_ids).
        Effect::Reveal { .. }
            | Effect::RevealTop { .. }
            | Effect::RevealHand { .. }
            | Effect::Dig { .. }
            | Effect::ExileFromTopUntil { .. }
            | Effect::Clash
            | Effect::TurnFaceUp { .. }
            // CR 701.20a: only a search that actually reveals publishes this subject.
            | Effect::SearchLibrary { reveal: true, .. }
            // Zone-change-class (emit ZoneChanged → last_zone_changed_ids).
            | Effect::ChangeZone { .. }
            | Effect::ChangeZoneAll { .. }
            | Effect::ExileTop { .. }
            | Effect::Mill { .. }
    )
}

/// Rewrite any `TargetFilter::ParentTarget` sitting in the target slot of
/// an effect to `TargetFilter::LastCreated`. This is the runtime bridge for
/// "sacrifice it at the beginning of the next end step" (Determined
/// Iteration) and related delayed-trigger anaphors: the imperative parser
/// emits ParentTarget for bare "it", but in the populate context the
/// antecedent is the newly created token, not a parent ability's target.
///
/// CR 608.2k: Scope is narrow — this runs only inside the inner effect of a
/// `CreateDelayedTrigger` whose enclosing chain contains a token-creating
/// effect. Within that scope, `ParentTarget` reflects the imperative
/// parser's bare-pronoun fallback ("sacrifice it" / "exile it" / …) rather
/// than a real parent target slot, so rewriting to `LastCreated` is safe.
/// `ChangeZone` is included because Inalla-style "Exile it at the beginning
/// of the next end step" lowers to `ChangeZone { destination: Exile,
/// target: ParentTarget }`.
fn definition_contains_choose_damage_source(def: &AbilityDefinition) -> bool {
    if matches!(&*def.effect, Effect::ChooseDamageSource { .. }) {
        return true;
    }
    def.sub_ability
        .as_deref()
        .is_some_and(definition_contains_choose_damage_source)
        || def
            .else_ability
            .as_deref()
            .is_some_and(definition_contains_choose_damage_source)
}

/// CR 609.7a + CR 608.2c (#5601): A resolution chain that chose a damage source
/// but whose head `Effect::ChooseDamageSource` was flattened away during
/// lowering still leaves a bound `ChosenDamageSource` anaphor in whichever
/// branch spelled the source out. Desperate Gambit ("Choose a source you
/// control and flip a coin. … the next time *that source* would deal damage …,
/// it deals double … . … the next time *it* would deal damage …, prevent that
/// damage.") lowers the head choice to a bare target selection, so the win
/// branch's `CreateDamageReplacement { source_filter: ChosenDamageSource }` is
/// the only surviving marker of the chosen-source context. That surviving
/// binding is the signal that a *sibling* bare-"it" prevention/replacement in
/// the SAME chain co-refers with the chosen source (the two "it"s share one
/// antecedent, CR 608.2c) and must be threaded too. Detecting it lets the
/// existing `SelfRef` → `ChosenDamageSource` rewrite fire even though the head
/// no longer matches [`definition_contains_choose_damage_source`].
fn definition_contains_chosen_damage_source_binding(def: &AbilityDefinition) -> bool {
    fn effect_binds_chosen(effect: &Effect) -> bool {
        match effect {
            Effect::CreateDamageReplacement { source_filter, .. } => {
                matches!(source_filter, Some(TargetFilter::ChosenDamageSource { .. }))
            }
            Effect::PreventDamage {
                damage_source_filter,
                ..
            } => matches!(
                damage_source_filter,
                Some(TargetFilter::ChosenDamageSource { .. })
            ),
            // Branch recursion is mode-agnostic (single, N and until-loss runs).
            Effect::FlipCoins {
                win_effect,
                lose_effect,
                ..
            } => {
                win_effect
                    .as_deref()
                    .is_some_and(definition_contains_chosen_damage_source_binding)
                    || lose_effect
                        .as_deref()
                        .is_some_and(definition_contains_chosen_damage_source_binding)
            }
            _ => false,
        }
    }
    effect_binds_chosen(&def.effect)
        || def
            .sub_ability
            .as_deref()
            .is_some_and(definition_contains_chosen_damage_source_binding)
        || def
            .else_ability
            .as_deref()
            .is_some_and(definition_contains_chosen_damage_source_binding)
}

/// CR 609.7a + CR 608.2c: When a resolution chain begins with
/// `ChooseDamageSource`, bare "it" in a coin-flip one-shot prevention branch
/// co-refers with the chosen source — rewrite `SelfRef` to `ChosenDamageSource`.
fn rewrite_oneshot_selfref_to_chosen_in_effect(effect: &mut Effect) {
    match effect {
        Effect::PreventDamage {
            damage_source_filter,
            ..
        } if matches!(damage_source_filter, Some(TargetFilter::SelfRef)) => {
            *damage_source_filter = Some(TargetFilter::ChosenDamageSource { filter: None });
        }
        Effect::CreateDamageReplacement { source_filter, .. }
            if matches!(source_filter, Some(TargetFilter::SelfRef)) =>
        {
            *source_filter = Some(TargetFilter::ChosenDamageSource { filter: None });
        }
        // Branch recursion is mode-agnostic (single, N and until-loss runs).
        Effect::FlipCoins {
            win_effect,
            lose_effect,
            ..
        } => {
            if let Some(win) = win_effect.as_deref_mut() {
                rewrite_oneshot_selfref_to_chosen_in_def(win);
            }
            if let Some(lose) = lose_effect.as_deref_mut() {
                rewrite_oneshot_selfref_to_chosen_in_def(lose);
            }
        }
        _ => {}
    }
}

fn rewrite_oneshot_selfref_to_chosen_in_def(def: &mut AbilityDefinition) {
    rewrite_oneshot_selfref_to_chosen_in_effect(&mut def.effect);
    if let Some(sub) = def.sub_ability.as_deref_mut() {
        rewrite_oneshot_selfref_to_chosen_in_def(sub);
    }
    if let Some(else_def) = def.else_ability.as_deref_mut() {
        rewrite_oneshot_selfref_to_chosen_in_def(else_def);
    }
}

pub(super) fn thread_chosen_damage_source_into_oneshot_effects(defs: &mut [AbilityDefinition]) {
    // CR 609.7a (#5601): fire when either the head `ChooseDamageSource` survives
    // OR a `ChosenDamageSource` anaphor was already bound in a branch (the head
    // was flattened during lowering, Desperate Gambit) — both prove the chain
    // chose a damage source, so a sibling bare-"it" `SelfRef` must be threaded.
    if !defs.iter().any(|def| {
        definition_contains_choose_damage_source(def)
            || definition_contains_chosen_damage_source_binding(def)
    }) {
        return;
    }
    for def in defs.iter_mut() {
        rewrite_oneshot_selfref_to_chosen_in_effect(&mut def.effect);
        if let Some(sub) = def.sub_ability.as_deref_mut() {
            rewrite_oneshot_selfref_to_chosen_in_def(sub);
        }
        if let Some(else_def) = def.else_ability.as_deref_mut() {
            rewrite_oneshot_selfref_to_chosen_in_def(else_def);
        }
    }
}

pub(super) fn rewrite_parent_target_to_last_created(
    effect: &mut Effect,
    token_is_attachable: bool,
) {
    match effect {
        Effect::GenericEffect {
            static_abilities,
            target,
            duration,
            ..
        } => {
            // CR 608.2c + CR 611.2c: In token-creator followups ("that token
            // gains haste"), the GenericEffect's application authority is the
            // just-created token set, not the parent copied/source object.
            // Rewrite both possible application slots because the runtime
            // intentionally prefers a StaticDefinition's inherited `affected`
            // reference over the outer GenericEffect target.
            let mut rebound = false;
            for static_def in static_abilities {
                if matches!(
                    static_def.affected,
                    Some(
                        TargetFilter::ParentTarget
                            | TargetFilter::SelfRef
                            | TargetFilter::TriggeringSource
                            | TargetFilter::LastCreated
                    )
                ) {
                    static_def.affected = Some(TargetFilter::LastCreated);
                    rebound = true;
                }
            }
            if matches!(
                target,
                Some(
                    TargetFilter::ParentTarget
                        | TargetFilter::SelfRef
                        | TargetFilter::TriggeringSource
                        | TargetFilter::LastCreated
                )
            ) {
                *target = Some(TargetFilter::LastCreated);
                rebound = true;
            } else if rebound && target.is_none() {
                *target = Some(TargetFilter::LastCreated);
            }
            if rebound && duration.is_none() {
                *duration = Some(Duration::Permanent);
            }
        }
        Effect::Attach {
            attachment,
            target,
            selection: _,
        } => {
            if token_is_attachable
                && matches!(
                    attachment,
                    TargetFilter::ParentTarget | TargetFilter::TriggeringSource
                )
            {
                // CR 301.5 + CR 303.4: the just-created token is itself an
                // Equipment/Aura, and the attachment slot is the anaphor in
                // U.S.Agent's "Attach it to ~". Rebind that slot and leave the
                // explicit host alone.
                *attachment = TargetFilter::LastCreated;
            } else if matches!(
                target,
                TargetFilter::SelfRef | TargetFilter::ParentTarget | TargetFilter::TriggeringSource
            ) {
                // CR 608.2c + CR 301.5b: after a token creator, "attach this
                // Equipment to it" may have resolved the host pronoun through
                // the source-default `SelfRef` path before this gated
                // post-token pass.
                *target = TargetFilter::LastCreated;
            }
        }
        Effect::Sacrifice { target, .. }
        | Effect::Destroy { target, .. }
        | Effect::Bounce { target, .. }
        // CR 701.26a/b: only single-target tap/untap carries a rewritable target.
        | Effect::SetTapState {
            scope: EffectScope::Single,
            target,
            ..
        }
        | Effect::Pump { target, .. }
        // CR 603.7c + CR 608.2c (issue #4601 review): a delayed cleanup that
        // puts the temporary token on top/bottom of a library ("… put it on the
        // bottom of its owner's library at the beginning of the next end step")
        // lowers its bare-"it" to `ParentTarget`/`TriggeringSource` just like the
        // other move/cleanup forms — rebind to the created token.
        | Effect::PutAtLibraryPosition { target, .. } => {
            // CR 603.7c + CR 608.2c: inside an ETB-triggered token-copier (e.g.
            // Flameshadow Conjuring / Inalla: "create a token that's a copy of
            // that creature. … Exile it at the beginning of the next end step"),
            // the trigger sets the effect's subject to the *entering* creature,
            // so the bare-"it" pronoun lowers to `TriggeringSource` rather than
            // `ParentTarget`. In this gated post-token scope the antecedent of
            // "it"/"that token" is the newly created token, so both fallback
            // anaphors rewrite to `LastCreated`. (The `CopyTokenOf` copy source
            // is structurally absent from these arms, so it stays
            // `TriggeringSource` — the token is still a copy of the entering
            // creature.)
            if matches!(
                target,
                TargetFilter::ParentTarget | TargetFilter::TriggeringSource
            ) {
                *target = TargetFilter::LastCreated;
            }
        }
        Effect::ChangeZone { target, origin, .. }
            if matches!(
                target,
                TargetFilter::ParentTarget | TargetFilter::TriggeringSource
            ) =>
        {
            // CR 603.7c: In the gated post-token scope, singular "it"/"that
            // token" anaphors refer to the one just-created token and must
            // still be on the battlefield at cleanup — bind `LastCreated`.
            // Plural "those tokens" is already rewritten to `TrackedSet` by
            // `rewrite_parent_targets_to_tracked_set` (Saheeli -7, Twinflame);
            // do not stomp it here — `LastCreated` only snapshots the last
            // token in a multi-token batch (issue #5972).
            rewrite_change_zone_cleanup_to_last_created(target, origin);
        }
        Effect::ChangeZone {
            target: TargetFilter::TrackedSet { .. },
            origin,
            ..
        } => {
            // CR 603.7c: plural token cleanup stays on `TrackedSet`; stamp the
            // battlefield as the expected origin at firing time (issue #5972).
            origin.get_or_insert(Zone::Battlefield);
        }
        _ => {}
    }
}

/// CR 603.7c + CR 608.2c (issue #4601): the `SelfRef` companion to
/// [`rewrite_parent_target_to_last_created`], for the inner effect of a
/// `CreateDelayedTrigger` in the gated post-token-creator scope. A PHASE-
/// triggered token-copier ("At the beginning of combat on your turn, create a
/// token …, Sacrifice it at the beginning of the next end step" — Mishra,
/// Eminent One) has no triggering object, so the imperative parser lowers the
/// bare-"it" delayed cleanup to `SelfRef` (the source) instead of
/// `ParentTarget`/`TriggeringSource`. The antecedent is still the just-created
/// token, so rebind to `LastCreated`.
///
/// Scope is deliberately limited to the **destructive cleanup** effects that
/// remove/move the temporary token (`Sacrifice`/`Destroy`/`Bounce`/
/// `ChangeZone`/`PutAtLibraryPosition`). `Pump`/`Attach`/`SetTapState` are
/// excluded: there a delayed `SelfRef` ("~ gets +1/+1 until end of turn") more
/// plausibly means the source, so leaving it as `SelfRef` is correct.
fn rewrite_delayed_cleanup_self_ref_to_last_created(effect: &mut Effect) {
    match effect {
        Effect::Sacrifice { target, .. }
        | Effect::Destroy { target, .. }
        | Effect::Bounce { target, .. }
        // CR 603.7c (issue #4601 review): a delayed cleanup that puts the
        // temporary token on top/bottom of a library ("… put it on the bottom
        // of its owner's library at the beginning of the next end step") has the
        // same "it" anaphor — bind it to the created token, not the source.
        | Effect::PutAtLibraryPosition { target, .. }
            if matches!(target, TargetFilter::SelfRef) =>
        {
            *target = TargetFilter::LastCreated;
        }
        Effect::ChangeZone { target, origin, .. } if matches!(target, TargetFilter::SelfRef) => {
            rewrite_change_zone_cleanup_to_last_created(target, origin);
        }
        _ => {}
    }
}

fn rewrite_change_zone_cleanup_to_last_created(
    target: &mut TargetFilter,
    origin: &mut Option<Zone>,
) {
    *target = TargetFilter::LastCreated;
    // CR 603.7c: A delayed triggered ability affects a referenced object only
    // if that object remains in the zone it is expected to be in when the
    // delayed trigger resolves.
    origin.get_or_insert(Zone::Battlefield);
}

/// CR 603.7a: Sentence splitting can leave a WheneverEvent delayed trigger's
/// token-creating inner effect and its end-step cleanup delayed trigger as
/// sibling `sub_ability` links on the activated ability. Rewire the cleanup
/// under the token creator so it registers when the WheneverEvent fires, not
/// at activation time (Dalkovan Encampment, Encore sacrifice riders).
pub(super) fn nest_whenever_this_turn_token_cleanup_delayed_trigger(def: &mut AbilityDefinition) {
    let cleanup_sub = match def.sub_ability.take() {
        Some(sub) => sub,
        None => return,
    };

    let inner = match &mut *def.effect {
        Effect::CreateDelayedTrigger {
            condition: DelayedTriggerCondition::WheneverEvent { .. },
            effect: inner,
            ..
        } => inner,
        _ => {
            def.sub_ability = Some(cleanup_sub);
            return;
        }
    };

    let is_token_cleanup = matches!(
        &*cleanup_sub.effect,
        Effect::CreateDelayedTrigger {
            condition: DelayedTriggerCondition::AtNextPhase { .. },
            effect: cleanup_effect,
            ..
        } if matches!(
            &*cleanup_effect.effect,
            Effect::Sacrifice { .. } | Effect::ChangeZone { .. } | Effect::Destroy { .. }
        )
    );
    if !is_token_cleanup || !is_token_creating_effect(&inner.effect) {
        def.sub_ability = Some(cleanup_sub);
        return;
    }

    let mut cleanup_sub = cleanup_sub;
    let remaining_sibling_chain = cleanup_sub
        .sub_ability
        .as_ref()
        .is_some_and(|sub| sub.sub_link == SubAbilityLink::SequentialSibling)
        .then(|| cleanup_sub.sub_ability.take())
        .flatten();
    if let Effect::CreateDelayedTrigger {
        effect: cleanup_effect,
        ..
    } = &mut *cleanup_sub.effect
    {
        rewrite_parent_target_to_last_created(&mut cleanup_effect.effect, false);
    }

    let mut cursor = inner.as_mut();
    while cursor.sub_ability.is_some() {
        cursor = cursor
            .sub_ability
            .as_mut()
            .expect("sub_ability checked above");
    }
    cursor.sub_ability = Some(cleanup_sub);
    def.sub_ability = remaining_sibling_chain;
}

/// True when a def is a rider clause bound to the just-created tokens
/// (`TargetFilter::LastCreated`) — e.g. the "Those tokens gain haste" grant and
/// the "Exile them at the beginning of the next end step" delayed cleanup that
/// follow a token-creating until-loss `FlipCoins` win clause (Mirror March #5966).
/// Used as the absorb predicate that folds these into the per-win `win_effect`.
fn def_is_last_created_rider(def: &AbilityDefinition) -> bool {
    effect_targets_last_created(&def.effect)
}

/// Append consecutive `LastCreated` riders after `defs[index]` to `head` so a
/// coin resolver runs the complete token-producing chain once per won flip.
fn absorb_last_created_riders(
    defs: &mut Vec<AbilityDefinition>,
    index: usize,
    head: &mut AbilityDefinition,
) {
    while index + 1 < defs.len() && def_is_last_created_rider(&defs[index + 1]) {
        let mut rider = defs.remove(index + 1);
        rider.kind = AbilityKind::Spell;
        rider.sub_link = SubAbilityLink::SequentialSibling;
        super::append_to_deepest_sub_ability(head, Some(Box::new(rider)));
    }
}

/// True when `effect` (directly or through a `CreateDelayedTrigger` wrapper)
/// targets `TargetFilter::LastCreated`. The `GenericEffect` arm inspects both
/// the effect-level `target` and each static grant's `affected` recipient, since
/// a "those tokens gain haste" grant carries `LastCreated` on the static, not
/// the effect target.
fn effect_targets_last_created(effect: &Effect) -> bool {
    match effect {
        Effect::GenericEffect {
            static_abilities,
            target,
            ..
        } => {
            target.as_ref() == Some(&TargetFilter::LastCreated)
                || static_abilities
                    .iter()
                    .any(|s| s.affected.as_ref() == Some(&TargetFilter::LastCreated))
        }
        Effect::CreateDelayedTrigger { effect: inner, .. } => {
            effect_targets_last_created(&inner.effect)
        }
        other => other.target_filter() == Some(&TargetFilter::LastCreated),
    }
}

/// CR 705: Post-process parsed ability defs to consolidate coin flip conditional
/// branches into their parent `FlipCoins` effect.
///
/// Pattern: a bare single-flip `FlipCoins { win: None, lose: None }` followed by one or
/// more single-flip `FlipCoins { win: Some(..), lose: None }` / `FlipCoins { win: None,
/// lose: Some(..) }` defs produced by the "if you win/lose the flip" intercept in
/// `parse_effect_clause`.
///
/// The three run shapes keep their pre-merge consolidation membership through the
/// head's `flips`: a single flip absorbs only branch-only single-flip stubs, an
/// `Exactly` multi-flip run absorbs its following clause as the per-heads branch, and
/// `UntilLoss` absorbs its per-win clause chain.
pub(super) fn consolidate_die_and_coin_defs(defs: &mut Vec<AbilityDefinition>, _kind: AbilityKind) {
    let mut i = 0;
    while i < defs.len() {
        // CR 705: Consolidate coin flip branches. CR 705.2: the bare flip carries
        // the `flipper` (which player flips); the following branch-only flips are
        // stubs with the default `Controller` flipper, so preserve the bare flip's
        // flipper rather than the stubs'.
        let bare_single_flipper = match &*defs[i].effect {
            Effect::FlipCoins {
                flips,
                win_effect: None,
                lose_effect: None,
                flipper,
            } if flips.is_single_flip() => Some(flipper.clone()),
            _ => None,
        };
        if let Some(flipper) = bare_single_flipper {
            let mut win = None;
            let mut lose = None;
            let mut j = i + 1;
            while j < defs.len() && (win.is_none() || lose.is_none()) {
                match &*defs[j].effect {
                    Effect::FlipCoins {
                        flips,
                        win_effect: Some(w),
                        lose_effect: None,
                        ..
                    } if flips.is_single_flip() && win.is_none() => {
                        win = Some(w.clone());
                        j += 1;
                    }
                    Effect::FlipCoins {
                        flips,
                        win_effect: None,
                        lose_effect: Some(l),
                        ..
                    } if flips.is_single_flip() && lose.is_none() => {
                        lose = Some(l.clone());
                        j += 1;
                    }
                    _ => break,
                }
            }
            if win.is_some() || lose.is_some() {
                *defs[i].effect = Effect::FlipCoins {
                    flips: CoinFlipRun::single(),
                    win_effect: win,
                    lose_effect: lose,
                    flipper,
                };
                defs.drain(i + 1..j);
            }
        }

        // CR 705.2 + CR 608.2c: Consolidate an until-loss run with its per-win
        // clause chain. Absorb the win head (e.g. the token-creating copy clause)
        // PLUS any trailing rider clauses that reference the just-created tokens
        // (`LastCreated`) — "Those tokens gain haste", "Exile them …", already
        // rebound to `LastCreated` by the earlier `resolve_populated_token_anaphors`
        // pass — into ONE win_effect chain. They must live INSIDE win_effect
        // because `complete_run` runs win_effect once per win and each
        // `CopyTokenOf` overwrites `state.last_created_token_ids`; left as post-loop
        // siblings they would grant haste to / exile only the final win's token
        // (Mirror March #5966). Riders that do NOT reference `LastCreated` stay
        // top-level siblings — the predicate is the reach guard against
        // over-absorbing an unrelated following clause.
        if matches!(
            &*defs[i].effect,
            Effect::FlipCoins {
                flips: CoinFlipRun::UntilLoss,
                ..
            }
        ) && i + 1 < defs.len()
        {
            let mut head = defs.remove(i + 1);
            absorb_last_created_riders(defs, i, &mut head);
            if let Effect::FlipCoins { win_effect, .. } = &mut *defs[i].effect {
                *win_effect = Some(Box::new(head));
            }
        }

        // CR 705: Consolidate a multi-flip run with its following effect clause — the
        // "for each heads …" / "skips their next X turns where X is the number of
        // coins that came up heads" sentence. Like the until-loss run, trailing
        // `LastCreated` riders must join the per-head chain, rather than apply
        // only to the final token created by the loop. A single flip ("Flip a coin.
        // Draw a card.") must NOT absorb its following clause: that clause is a
        // sibling instruction, not a per-heads branch.
        let multi_flip_head = match &*defs[i].effect {
            Effect::FlipCoins {
                flips: flips @ CoinFlipRun::Exactly { .. },
                win_effect: None,
                lose_effect: None,
                flipper,
            } if !flips.is_single_flip() && i + 1 < defs.len() => {
                Some((flips.clone(), flipper.clone()))
            }
            _ => None,
        };
        if let Some((flips, flipper)) = multi_flip_head {
            let mut next = defs.remove(i + 1);
            absorb_last_created_riders(defs, i, &mut next);
            *defs[i].effect = Effect::FlipCoins {
                flips,
                win_effect: Some(Box::new(next)),
                lose_effect: None,
                flipper,
            };
        }

        i += 1;
    }
}

/// Capitalize the first letter of a string (for subtype names).
pub(crate) fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        None => String::new(),
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
    }
}

/// Strip optional-effect prefixes, returning whether the effect is optional,
/// which opponent-may scope applies (if any), and an implicit player_scope to
/// propagate to the containing ability (set when the prefix itself carries a
/// per-player iteration, e.g. "each opponent may").
///
/// CR 608.2d + CR 603.2: "each opponent may X" differs from "any opponent
/// may X" — every opponent independently decides yes/no, rather than first
/// accept wins. It lowers to `optional: true` + `player_scope: Opponent`:
/// the outer `player_scope` iteration rebinds controller to each opponent,
/// and each scoped clone enters the standard OptionalEffectChoice prompt.
pub(super) fn strip_optional_effect_prefix(
    text: &str,
) -> (
    bool,
    Option<crate::types::ability::OpponentMayScope>,
    Option<PlayerFilter>,
    String,
) {
    crate::parser::clause_shell::peel_optional_slots(text)
}

/// CR 107.1: Detect and strip a trailing "a number of times equal to the
/// difference" repeat suffix — an integer repeat count, not the CR 609.3 "do as
/// much as possible" rule. On success returns the suffix-free head; the
/// match itself confirms the difference-repeat pattern.
///
/// `strip_repeat_count_suffix` only peels a clause-final `twice` /
/// `<count> times` repeat (any `parse_count_expr` count before "times"); this
/// suffix ends in "the difference", not "times", so this dedicated combinator
/// owns the difference variant — it both detects and consumes the full suffix
/// in one `terminated(take_until(..), tag(..))` operation.
pub(super) fn split_difference_repeat_suffix(text: &str) -> Option<&str> {
    const SUFFIX: &str = " a number of times equal to the difference";
    nom::sequence::terminated(take_until::<_, _, OracleError<'_>>(SUFFIX), tag(SUFFIX))
        .parse(text)
        .ok()
        .map(|(_, head)| head)
}

/// CR 107.1: Strip "for each [X], " prefix from effect text. The iteration count
/// is an integer per-each quantity (plain count templating), not the CR 609.3
/// "do as much as possible" rule.
/// Returns the QuantityExpr for the iteration count and the remaining text.
/// "For as long as" is NOT matched (different construct — duration, not iteration).
/// CR 606.3: Recognize The Chain Veil's printed second-ability pattern,
/// "for each planeswalker you control, you may activate one of its loyalty
/// abilities once this turn as though none of its loyalty abilities have been
/// activated this turn." This belongs to `strip_for_each_prefix` solely to
/// bail out — the grant is a single per-controller cap raise, not a per-iteration
/// repeat. The actual `Effect::GrantExtraLoyaltyActivations` mapping lives in
/// `imperative::parse_grant_extra_loyalty_activations`.
fn is_chain_veil_for_each_grant(lower: &str) -> bool {
    nom_primitives::scan_contains(
        lower,
        "for each planeswalker you control, you may activate one of its loyalty abilities once this turn",
    )
}

pub(crate) fn strip_for_each_prefix(text: &str) -> (Option<RepeatCount>, String) {
    let (repeat_for, _, rest) = strip_for_each_prefix_with_difference(text);
    (repeat_for, rest)
}

/// CR 608.2c + CR 208.4b: Peel a leading `for each` prefix while preserving
/// comparison provenance from the parser product. The optional binding is
/// produced only by the dedicated controller-scoped `PowerExceedsBase` parser
/// arm; it is not inferred by searching an arbitrary filter tree later.
///
/// CR 608.2c + CR 101.4: every count this peel returns is stamped
/// `SimultaneousInstances` here, through [`RepeatCount::for_each_prefix`], so the
/// timing travels with the count from the peel itself.
pub(crate) fn strip_for_each_prefix_with_difference(
    text: &str,
) -> (Option<RepeatCount>, Option<QuantityExpr>, String) {
    let (repeat_for, difference, rest) = peel_for_each_prefix_count(text);
    (
        repeat_for.map(RepeatCount::for_each_prefix),
        difference,
        rest,
    )
}

/// The leading `for each` grammar behind [`strip_for_each_prefix_with_difference`]:
/// the bare count, its comparison provenance, and the body.
fn peel_for_each_prefix_count(text: &str) -> (Option<QuantityExpr>, Option<QuantityExpr>, String) {
    let lower = text.to_lowercase();
    if let Some(((), rest)) = nom_on_lower(text, &lower, |i| value((), tag("for each ")).parse(i)) {
        let rest_lower = &lower[text.len() - rest.len()..];
        if let Ok((remainder, clause)) =
            terminated(take_until(", "), tag::<_, _, OracleError<'_>>(", ")).parse(rest_lower)
        {
            // CR 608.2c: "for each of those cards, <effect> that card" iterates the
            // chain's tracked set one member at a time — the body's "that card"
            // anaphor binds the per-iteration member (Sword-Point Diplomacy).
            // Gated on the body naming "that card" so the distributive-but-not-
            // per-member readings ("its owner may play it", "pay N life or ...")
            // keep their own lowerings.
            if tag::<_, _, OracleError<'_>>("of those cards")
                .parse(clause)
                .is_ok_and(|(clause_rest, _)| clause_rest.is_empty())
                && nom_primitives::scan_contains(remainder, "that card")
            {
                if let Some(body) = TextPair::new(text, &lower).original_remainder(remainder) {
                    return (
                        Some(QuantityExpr::Ref {
                            qty: QuantityRef::TrackedSetSize,
                        }),
                        None,
                        body.to_string(),
                    );
                }
            }
            let parsed_comparison = nom_quantity::parse_for_each_clause_ref_with_difference(clause)
                .ok()
                .and_then(|(rest, parsed)| rest.is_empty().then_some(parsed));
            if let Some(short_of) = parse_for_each_short_of_clause_expr(clause) {
                let offset = text.len() - remainder.len();
                return (Some(short_of), None, text[offset..].to_string());
            }
            // CR 107.1 + CR 608.2c: "for each N <things>" repeats once per
            // complete group of N (Sage of Hours).
            if let Some(grouped) = parse_for_each_grouped_clause_expr(clause) {
                let offset = text.len() - remainder.len();
                return (Some(grouped), None, text[offset..].to_string());
            }
            let parsed_clause = parsed_comparison
                .clone()
                .map(|(qty, difference)| (qty, Some(difference)))
                .or_else(|| parse_for_each_clause(clause).map(|qty| (qty, None)));
            if let Some((qty, difference)) = parsed_clause {
                // CR 105.1: "for each color among [X], add one mana of that color"
                // must NOT be split into (repeat_for, "add one mana of that color").
                // The "that color" anaphors the per-iteration color, not the
                // source's `ChosenAttribute::Color`. Let the full text flow
                // through to `try_parse_for_each_color_mana_public` which emits a
                // single `ManaProduction::DistinctColorsAmongPermanents` mana
                // ability (a DIFFERENT enum from the `QuantityRef` matched here).
                if matches!(qty, QuantityRef::DistinctColorsAmong { .. })
                    && remainder
                        .trim_end_matches('.')
                        .trim()
                        .eq_ignore_ascii_case("add one mana of that color")
                {
                    return (None, None, text.to_string());
                }
                let mut copy_ctx = ParseContext::default();
                if parse_for_each_object_copy_parts(text, &lower, &mut copy_ctx).is_some() {
                    return (None, None, text.to_string());
                }
                // CR 606.3: The Chain Veil's "For each planeswalker you control,
                // you may activate one of its loyalty abilities once this turn..."
                // is parsed as a single Effect::GrantExtraLoyaltyActivations —
                // the "for each planeswalker" preamble names the beneficiaries
                // (every planeswalker the controller controls gets +1 cap), not
                // a repeat count. Bailing out keeps the residual text intact so
                // the imperative dispatch can recognize the full pattern.
                if is_chain_veil_for_each_grant(&lower) {
                    return (None, None, text.to_string());
                }
                let offset = text.len() - remainder.len();
                return (
                    Some(QuantityExpr::Ref { qty }),
                    difference,
                    text[offset..].to_string(),
                );
            }
        }
    }
    (None, None, text.to_string())
}

/// CR 608.2c: peel a leading "for each of those <noun>, " / "for each of
/// them, " prefix whose clause is exactly a demonstrative population
/// ([`nom_quantity::parse_population_anaphor`]), returning the anaphor and the
/// body in its original case. Context-free: whether the population has an
/// admitted antecedent is the chunk loop's decision, which alone holds the
/// chain's earlier clauses. Unlike [`strip_for_each_prefix_with_difference`],
/// it yields no count — the population's own size is the count.
pub(crate) fn strip_for_each_population_prefix(
    text: &str,
) -> Option<(nom_quantity::PopulationAnaphor, String)> {
    let lower = text.to_lowercase();
    let (anaphor, body) = nom_on_lower(text, &lower, |i| {
        preceded(
            tag::<_, _, OracleError<'_>>("for each "),
            map_parser(
                terminated(take_until(", "), tag(", ")),
                all_consuming(nom_quantity::parse_population_anaphor),
            ),
        )
        .parse(i)
    })?;
    Some((anaphor, body.to_string()))
}

#[cfg(test)]
mod population_prefix_tests {
    use super::strip_for_each_population_prefix;
    use crate::parser::oracle_nom::quantity::PopulationAnaphor;
    use crate::types::ability::TypeFilter;

    #[test]
    fn peels_a_demonstrative_population_and_keeps_the_body_case() {
        assert_eq!(
            strip_for_each_population_prefix(
                "For each of those creatures, put a +1/+1 counter on that creature."
            ),
            Some((
                PopulationAnaphor::Restated(TypeFilter::Creature),
                "put a +1/+1 counter on that creature.".to_string()
            ))
        );
        assert_eq!(
            strip_for_each_population_prefix("For each of them, choose a different opponent."),
            Some((
                PopulationAnaphor::Pronoun,
                "choose a different opponent.".to_string()
            ))
        );
    }

    #[test]
    fn declines_counted_and_qualified_for_each_clauses() {
        for text in [
            "For each creature you control, put a +1/+1 counter on it.",
            "For each of those colors, you may exile a card of that color.",
            "For each of those opponents who didn't discard a card, draw a card.",
            "For each of those cards that have the same name, draw a card.",
            "Put a +1/+1 counter on each of them.",
        ] {
            assert_eq!(strip_for_each_population_prefix(text), None, "{text}");
        }
    }
}

#[cfg(test)]
mod difference_binding_tests {
    use super::strip_for_each_prefix_with_difference;
    use crate::parser::oracle_ir::effect_chain::RepeatCount;
    use crate::types::ability::{QuantityExpr, QuantityRef, RepeatForTiming};

    #[test]
    fn comparison_parser_product_carries_difference_provenance() {
        let (repeat_for, difference, rest) = strip_for_each_prefix_with_difference(
            "for each creature you control with power greater than that creature's base power, put a counter",
        );
        // CR 608.2c + CR 101.4: the authority stamps the for-each timing.
        assert_eq!(
            repeat_for.as_ref().map(RepeatCount::timing),
            Some(RepeatForTiming::SimultaneousInstances)
        );
        assert!(difference.is_some());
        assert_eq!(rest, "put a counter");
    }

    #[test]
    fn nested_not_and_or_properties_do_not_bind_difference() {
        for text in [
            "for each creature you control with not power greater than that creature's base power, put a counter",
            "for each creature you control with power greater than that creature's base power or flying, put a counter",
        ] {
            let (_, difference, _) = strip_for_each_prefix_with_difference(text);
            assert!(difference.is_none(), "nested property must not bind: {text}");
        }
    }

    /// CR 107.1b + CR 608.2c: a leading "for each <noun> less than N …" counts
    /// the shortfall below N (Truce), while the same clause without "less than"
    /// keeps the plain "this way" count.
    #[test]
    fn leading_less_than_clause_counts_the_shortfall() {
        let tracked = || QuantityExpr::Ref {
            qty: QuantityRef::TrackedSetSize,
        };
        let (repeat_for, difference, rest) = strip_for_each_prefix_with_difference(
            "For each card less than two a player draws this way, that player gains 2 life.",
        );
        assert_eq!(
            repeat_for,
            Some(RepeatCount::for_each_prefix(QuantityExpr::ClampMin {
                inner: Box::new(QuantityExpr::Offset {
                    inner: Box::new(QuantityExpr::Multiply {
                        factor: -1,
                        inner: Box::new(tracked()),
                    }),
                    offset: 2,
                }),
                minimum: 0,
            }))
        );
        assert!(difference.is_none());
        assert_eq!(rest, "that player gains 2 life.");

        let (repeat_for, _, rest) = strip_for_each_prefix_with_difference(
            "For each card a player draws this way, that player gains 2 life.",
        );
        assert_eq!(repeat_for, Some(RepeatCount::for_each_prefix(tracked())));
        assert_eq!(rest, "that player gains 2 life.");
    }
}

/// CR 705.2: Strip the redundant coin-flip win quantifier from a win clause,
/// whether it leads (`"for each flip you won, create …"` — Mirror March) or
/// trails (`"put a +1/+1 counter on ~ for each flip you won"` — Crazed
/// Firecat). Unlike `strip_for_each_prefix`, this carries NO iteration count:
/// `FlipCoins` already runs its `win_effect` once per win
/// (`complete_run` for an until-loss run), so lifting the count into a `repeat_for` loop (or a
/// counter-count multiplier) would double-apply it. Dropping the quantifier
/// lets the bare imperative reach its own combinator. The `"flip(s) you won"`
/// noun is not a countable `parse_for_each_clause` clause, so neither
/// `strip_for_each_prefix` nor a verb's for-each suffix can consume it.
/// Anchored nom strips at word boundaries — never a substring dispatch.
pub(crate) fn strip_redundant_flip_win_quantifier(text: &str) -> Option<String> {
    // ASCII folding keeps `lower` byte-aligned with `text`, so the trailing
    // form's `cut` offset is a valid boundary in the original casing.
    let lower = text.to_ascii_lowercase();
    if let Some(((), rest)) = nom_on_lower(text, &lower, |i| {
        value((), terminated(parse_flip_win_quantifier, tag(", "))).parse(i)
    }) {
        return Some(rest.to_string());
    }
    // Trailing form: try the quantifier at each " for each " boundary and
    // accept it only when nothing but terminal punctuation follows.
    let mut search = lower.as_str();
    while let Ok((at, _)) = take_until::<_, _, OracleError<'_>>(" for each ").parse(search) {
        if let Ok((_, (_, (), period, _))) = (
            tag::<_, _, OracleError<'_>>(" "),
            parse_flip_win_quantifier,
            opt(tag(".")),
            eof,
        )
            .parse(at)
        {
            let cut = lower.len() - at.len();
            return Some(format!("{}{}", &text[..cut], period.unwrap_or_default()));
        }
        search = &at[1..];
    }
    None
}

/// CR 705.2: `"for each flip(s) you won|win"` — the per-win quantifier noun.
fn parse_flip_win_quantifier(input: &str) -> OracleResult<'_, ()> {
    let (input, _) = tag("for each ").parse(input)?;
    let (input, _) = alt((tag("flips"), tag("flip"))).parse(input)?;
    let (input, _) = tag(" you ").parse(input)?;
    let (input, _) = alt((tag("won"), tag("win"))).parse(input)?;
    Ok((input, ()))
}

/// CR 107.1: Parse an anchored `for each <clause>` multiplier for an effect's
/// count. The multiplier scales the base count by an integer per-each quantity
/// (the game uses only integers), so this is plain count templating, not the
/// CR 609.3 "do as much as possible" rule.
///
/// `for every` is only a marker spelling of `for each`. The whole clause after
/// the marker, numbered or not, goes to `parse_for_each_clause_expr`. That is
/// the single grouped-quantity authority: "for every three cards in your
/// graveyard" counts complete groups of three through
/// `parse_for_each_grouped_clause_expr_with_parser`, which defines the group
/// size once (N >= 2) and builds the floor `DivideRounded` (CR 107.1a). This
/// seam does not parse group sizes itself.
///
/// Called by `counter::parse_counter_for_each_suffix` on the exact remainder its
/// own quantity parser returned, where the multiplier is allowed. The count
/// parser leaves quantity nouns such as `card`/`cards` in the remainder, so this
/// accepts that noun axis before the marker. Returns `None` when the remainder
/// does not begin with an allowed marker or the clause does not parse — never
/// silently substitutes `Fixed(1)`.
pub(super) fn parse_for_each_multiplier_prefix(text: &str) -> Option<QuantityExpr> {
    let lower = text.to_lowercase();
    let ((), for_each_clause) = nom_on_lower(text, &lower, |input| {
        let (rest, _) = multispace0.parse(input)?;
        let (rest, _) = opt(terminated(
            alt((
                tag::<_, _, OracleError<'_>>("cards"),
                tag::<_, _, OracleError<'_>>("card"),
            )),
            multispace1,
        ))
        .parse(rest)?;
        value((), alt((tag("for each "), tag("for every ")))).parse(rest)
    })?;
    let clause_lower = for_each_clause.to_lowercase();
    parse_for_each_clause_expr(clause_lower.trim_end_matches('.').trim())
}

pub(super) struct EachPlayerTargetFanoutAdmission {
    body_offset: usize,
    population: PlayerFilter,
    spec: MultiTargetSpec,
}

impl EachPlayerTargetFanoutAdmission {
    pub(super) fn body<'a>(&self, text: &'a str) -> &'a str {
        &text[self.body_offset..]
    }

    pub(super) fn lower(
        self,
        text: &str,
        ctx: &mut ParseContext,
        damage_context: super::DamageTargetContext,
    ) -> Option<(ParsedEffectClause, MultiTargetSpec)> {
        let (clause, scoped_ctx) =
            parse_per_player_target_fanout_clause(text, &self.population, ctx, damage_context)?;
        *ctx = scoped_ctx;
        Some((
            clause,
            player_target_fanout_spec(self.spec.min, self.population),
        ))
    }
}

/// CR 601.2c + CR 603.3d: recognize a seat-bound stack choice before the
/// player-subject peel. The executable clause is lowered after chunk preparation.
pub(super) fn probe_each_player_target_fanout(
    text: &str,
    ctx: &ParseContext,
) -> Option<EachPlayerTargetFanoutAdmission> {
    let ((), body) = nom_on_lower(text, &text.to_lowercase(), |input| {
        value((), tag("for each player, ")).parse(input)
    })?;
    // The verb-level strip also accepts counts on untargeted objects.
    // Require the target article in the original body before peeling it.
    let (optional_target, target_phrase) =
        scan_fanout_target_spec(body, is_optional_single_target)?;
    let (stripped, spec) = strip_any_number_quantifier(body);
    let spec = spec.unwrap_or(optional_target);
    if !is_optional_single_target(&spec) {
        return None;
    }
    let mut scratch = ctx.clone();
    scratch.relative_player_scope = Some(ControllerRef::TargetPlayer);
    scratch.head_window = HeadWindowProbe::Armed;
    let (_, target_remainder) =
        parse_target_with_ctx(target_phrase, &mut scratch.clone_throwaway());
    let population = PlayerFilter::All;
    let clause = parse_per_player_target_fanout_body(
        &stripped,
        &population,
        &mut scratch,
        super::DamageTargetContext::InheritedTargets,
    );
    (is_per_player_target_fanout_clause(&clause, &population)
        && fully_parsed_fanout_target(target_remainder, &clause))
    .then_some(EachPlayerTargetFanoutAdmission {
        body_offset: text.len() - body.len(),
        population,
        spec,
    })
}

/// CR 115.1: A stack choice must carry every restriction in its target phrase.
/// Any remaining text must belong to the effect, such as its destination or duration.
fn fully_parsed_fanout_target(remainder: &str, clause: &ParsedEffectClause) -> bool {
    let remainder = remainder.trim_start();
    if super::imperative::terminal_punctuation_only(remainder) {
        return true;
    }
    let lower = remainder.to_lowercase();
    if let Ok((rest, duration)) = parse_duration(&lower) {
        if clause.duration.as_ref() == Some(&duration)
            && super::imperative::terminal_punctuation_only(rest)
        {
            return true;
        }
    }
    matches!(clause.effect, Effect::Bounce { .. })
        && parse_return_to_hand_destination(&lower)
            .is_ok_and(|(rest, _)| super::imperative::terminal_punctuation_only(rest))
}

fn is_optional_single_target(spec: &MultiTargetSpec) -> bool {
    spec.min_is_fixed_zero() && spec.max == Some(QuantityExpr::Fixed { value: 1 })
}

fn player_target_fanout_spec(min: QuantityExpr, population: PlayerFilter) -> MultiTargetSpec {
    MultiTargetSpec::bounded_expr(
        min,
        QuantityExpr::Ref {
            qty: QuantityRef::PlayerCount { filter: population },
        },
    )
}

pub(super) fn parse_for_each_opponent_target_fanout_clause(
    text: &str,
    repeat_for: Option<&QuantityExpr>,
    stripped_multi_target: Option<&MultiTargetSpec>,
    ctx: &ParseContext,
) -> Option<(ParsedEffectClause, MultiTargetSpec, ParseContext)> {
    if !matches!(
        repeat_for,
        Some(QuantityExpr::Ref {
            qty: QuantityRef::PlayerCount {
                filter: PlayerFilter::Opponent
            }
        })
    ) {
        return None;
    }

    let population = PlayerFilter::Opponent;
    let (clause, scoped_ctx) = parse_per_player_target_fanout_clause(
        text,
        &population,
        ctx,
        super::DamageTargetContext::InheritedTargets,
    )?;

    let min = stripped_multi_target
        .map(|spec| spec.min.clone())
        .unwrap_or_else(|| QuantityExpr::Fixed {
            value: per_opponent_target_fanout_min(text) as i32,
        });
    Some((
        clause,
        player_target_fanout_spec(min, population),
        scoped_ctx,
    ))
}

fn parse_per_player_target_fanout_clause(
    text: &str,
    population: &PlayerFilter,
    ctx: &ParseContext,
    damage_context: super::DamageTargetContext,
) -> Option<(ParsedEffectClause, ParseContext)> {
    let mut scoped_ctx = ctx.clone();
    scoped_ctx.relative_player_scope = Some(ControllerRef::TargetPlayer);
    let clause =
        parse_per_player_target_fanout_body(text, population, &mut scoped_ctx, damage_context);
    is_per_player_target_fanout_clause(&clause, population).then_some((clause, scoped_ctx))
}

fn parse_per_player_target_fanout_body(
    text: &str,
    population: &PlayerFilter,
    ctx: &mut ParseContext,
    damage_context: super::DamageTargetContext,
) -> ParsedEffectClause {
    if *population == PlayerFilter::All {
        if let Some(target) = parse_per_player_graveyard_declaration(text, ctx) {
            ctx.declared_target_choice_timing = Some(TargetChoiceTiming::Stack);
            return parsed_clause(Effect::TargetOnly { target });
        }
    }
    super::parse_effect_clause_with_damage_context(text, ctx, damage_context)
}

/// CR 115.1a + CR 108.3: a printed choice in the paired player's graveyard
/// announces a card target. Read the object restrictions through the shared
/// target parser and bind the possessive zone suffix to its fanout seat.
fn parse_per_player_graveyard_declaration(text: &str, ctx: &ParseContext) -> Option<TargetFilter> {
    let ((), body) = nom_on_lower(text, &text.to_ascii_lowercase(), |input| {
        value((), tag("choose ")).parse(input)
    })?;
    let (target_phrase, _) = strip_optional_target_prefix(body);
    let lower = target_phrase.to_ascii_lowercase();
    peek(parse_declared_target_prefix)
        .parse(lower.as_str())
        .ok()?;
    let (object_phrase, (), _) = nom_primitives::scan_preceded(&lower, |input| {
        all_consuming(value(
            (),
            (
                alt((tag("in "), tag("from "))),
                super::parse_paired_player_graveyard,
                opt(tag(".")),
                multispace0,
            ),
        ))
        .parse(input)
    })?;
    let (mut target, remainder) = parse_target_with_ctx(
        target_phrase[..object_phrase.len()].trim_end(),
        &mut ctx.clone_throwaway(),
    );
    if !super::imperative::terminal_punctuation_only(remainder) {
        return None;
    }
    super::add_target_filter_properties(
        &mut target,
        &[
            FilterProp::Owned {
                controller: ControllerRef::TargetPlayer,
            },
            FilterProp::InZone {
                zone: Zone::Graveyard,
            },
        ],
        Some(ControllerRef::TargetPlayer),
    );
    target_filter_is_explicit_target_player_graveyard_card(&target).then_some(target)
}

fn is_per_player_target_fanout_clause(
    clause: &ParsedEffectClause,
    population: &PlayerFilter,
) -> bool {
    let declaration_only = match clause.effect {
        Effect::Choose { .. } | Effect::ChooseCard { .. } => return false,
        Effect::TargetOnly { .. } if *population != PlayerFilter::All => return false,
        Effect::TargetOnly { .. } => true,
        _ => false,
    };
    clause.effect.target_filter().is_some_and(|filter| {
        target_filter_controller_ref(filter) == Some(ControllerRef::TargetPlayer)
            && (target_filter_is_single_object_target(filter)
                || ((*population == PlayerFilter::Opponent || declaration_only)
                    && target_filter_is_explicit_target_player_graveyard_card(filter)))
    })
}

/// CR 115.1a + CR 108.3: Fanout can name a card in the paired player's
/// graveyard through an explicit typed card filter. An `Or` is allowed only when every
/// branch independently carries that complete binding; it must not inherit the
/// controller, ownership, or zone restriction from a sibling. This keeps "that
/// player's graveyard" tied to the immediately preceding player target instead
/// of broadly enabling all nonbattlefield fanout filters.
pub(super) fn target_filter_is_explicit_target_player_graveyard_card(
    filter: &TargetFilter,
) -> bool {
    match filter {
        TargetFilter::Typed(tf) => {
            tf.controller == Some(ControllerRef::TargetPlayer)
                && !tf.type_filters.is_empty()
                && tf.properties.contains(&FilterProp::Owned {
                    controller: ControllerRef::TargetPlayer,
                })
                && tf.properties.contains(&FilterProp::InZone {
                    zone: Zone::Graveyard,
                })
        }
        TargetFilter::Or { filters } => {
            !filters.is_empty()
                && filters
                    .iter()
                    .all(target_filter_is_explicit_target_player_graveyard_card)
        }
        _ => false,
    }
}

pub(crate) fn target_filter_is_single_object_target(filter: &TargetFilter) -> bool {
    let zones = filter.extract_zones();
    if !zones.is_empty() && zones.iter().any(|zone| *zone != Zone::Battlefield) {
        return false;
    }

    match filter {
        TargetFilter::Typed(tf) => !tf.type_filters.is_empty(),
        TargetFilter::And { filters } | TargetFilter::Or { filters } => {
            filters.iter().all(target_filter_is_single_object_target)
        }
        TargetFilter::Not { filter } => target_filter_is_single_object_target(filter),
        _ => false,
    }
}

/// #5994: whether the per-opponent fanout slot is optional (min 0) or
/// mandatory (min 1), for verbs that fall through to this detector because
/// they aren't in `MULTI_TARGET_VERBS` (e.g. "put", "gain control of") — a
/// `MULTI_TARGET_VERBS` verb like "exile" takes its min from
/// `stripped_multi_target` upstream and never reaches this function. Scans at
/// word boundaries for an "up to N target …" / "any number of target …"
/// quantifier anywhere in the clause, not just immediately after the verb, so
/// one detector covers every non-`MULTI_TARGET_VERBS` verb instead of each
/// needing its own hardcoded prefix (the prior version only recognized
/// "gain control of "). When the article guard fires, "any number of
/// [other|another] target …" is min 0 (CR 107.1c). Reusing
/// `strip_optional_target_prefix` (rather than the bare `strip_leading_quantifier`
/// used by `MULTI_TARGET_VERBS`) is the safety property this relies on: it only
/// accepts a quantifier immediately followed by "target "/"other target "/
/// "another target ", so it can't misfire on a resource-count quantifier that
/// happens to precede the object noun (e.g. "put up to three +1/+1 counters on
/// target creature" — the quantity there modifies the counters, not the
/// target, and the "target " guard declines it). The article guard — not
/// "we don't recognize any number of" — is what keeps resource-count phrases
/// from becoming optional target slots.
fn per_opponent_target_fanout_min(text: &str) -> usize {
    usize::from(scan_fanout_target_spec(text, MultiTargetSpec::min_is_fixed_zero).is_none())
}

fn scan_fanout_target_spec(
    text: &str,
    accepts: impl Fn(&MultiTargetSpec) -> bool,
) -> Option<(MultiTargetSpec, &str)> {
    nom_primitives::scan_at_word_boundaries(text, |input| {
        match strip_optional_target_prefix(input) {
            (rest, Some(spec)) if accepts(&spec) => Ok((rest, (spec, rest))),
            _ => Err(nom::Err::Error(OracleError::new(
                input,
                nom::error::ErrorKind::Fail,
            ))),
        }
    })
}

/// CR 107.1: Strip trailing "for each [quantity]" repeat suffixes whose base
/// action should be repeated rather than have an embedded amount replaced. The
/// repeat count is an integer per-each quantity (count templating), not the
/// CR 609.3 "do as much as possible" rule.
/// CR 707.10 + CR 608.2c: Strip Zada's trailing "each copy targets a different
/// one of those creatures" rider before lifting the `for each` repeat suffix.
/// Returns whether the rider was present so chain lowering can stamp
/// `RetargetEachCopyToIterationMember` even after sentence splitting.
fn parse_zada_distinct_copy_target_rider_clause(i: &str) -> OracleResult<'_, ()> {
    all_consuming((
        tag("each copy targets a different one of those creatures"),
        opt(tag(".")),
        multispace0::<_, OracleError<'_>>,
    ))
    .parse(i)
    .map(|(rest, _)| (rest, ()))
}

pub(super) fn strip_each_copy_targets_distinct_member_suffix(text: &str) -> (bool, String) {
    let lower = text.to_ascii_lowercase();
    if let Some(((consumed, ()), _remainder)) = nom_on_lower(text, &lower, |input| {
        let before = input.len();
        let (rest, _) = terminated(
            take_until("each copy targets a different one of those creatures"),
            parse_zada_distinct_copy_target_rider_clause,
        )
        .parse(input)?;
        Ok((rest, (before - rest.len(), ())))
    }) {
        (
            true,
            text[..consumed]
                .trim_end()
                .trim_end_matches(|c: char| c == '.' || c.is_whitespace())
                .to_string(),
        )
    } else {
        (false, text.to_string())
    }
}

/// CR 707.10 + CR 115.1: Zada's `for each other creature ... the spell could
/// target` repeat count implies each copy targets a distinct iteration member.
fn filter_has_could_be_targeted_by_triggering_spell(filter: &TargetFilter) -> bool {
    match filter {
        TargetFilter::Typed(tf) => tf
            .properties
            .iter()
            .any(|p| matches!(p, FilterProp::CouldBeTargetedByTriggeringSpell)),
        TargetFilter::Or { filters } | TargetFilter::And { filters } => filters
            .iter()
            .any(filter_has_could_be_targeted_by_triggering_spell),
        TargetFilter::Not { filter } => filter_has_could_be_targeted_by_triggering_spell(filter),
        _ => false,
    }
}

/// CR 707.10 + CR 608.2c: True when a clause chunk is only Zada's distinct-copy
/// target rider (already stripped at chain level when possible; this absorbs a
/// residual standalone sentence after period splitting).
pub(super) fn recognize_zada_copy_distinct_target_rider(lower: &str) -> bool {
    all_consuming(parse_zada_distinct_copy_target_rider_clause)
        .parse(lower.trim())
        .is_ok()
}

/// CR 707.10 + CR 115.1: Zada's `for each other creature ... the spell could
/// target` repeat count implies each copy targets a distinct iteration member.
pub(super) fn zada_repeat_for_implies_distinct_copy_targets(qty: &QuantityExpr) -> bool {
    let QuantityExpr::Ref {
        qty: QuantityRef::ObjectCount { filter },
    } = qty
    else {
        return false;
    };
    filter_has_could_be_targeted_by_triggering_spell(filter)
}

/// Split a clause at the first " for each " boundary. Returns the base byte-length
/// (an offset into the ORIGINAL text — lowercasing is byte-length-preserving for the
/// ASCII Oracle corpus) and the lowercase tail after " for each ". The single split
/// authority shared by `strip_for_each_repeat_suffix` and `for_each_repeatable_repeat_for`.
fn split_for_each_suffix(text: &str) -> Option<(usize, String)> {
    let lower = text.to_lowercase();
    let (rest, base) = take_until::<_, _, OracleError<'_>>(" for each ")
        .parse(lower.as_str())
        .ok()?;
    let (tail, _) = tag::<_, _, OracleError<'_>>(" for each ")
        .parse(rest)
        .ok()?;
    Some((base.len(), tail.to_string()))
}

pub(super) fn strip_for_each_repeat_suffix(text: &str) -> (Option<QuantityExpr>, String) {
    let (_, text) = strip_each_copy_targets_distinct_member_suffix(text);
    if let Some((base_len, tail)) = split_for_each_suffix(&text) {
        if let Ok((_, qty)) = all_consuming(terminated(
            nom_quantity::parse_for_each_clause_ref,
            opt(tag::<_, _, OracleError<'_>>(".")),
        ))
        .parse(tail.as_str())
        {
            // The repeat-suffix lift is restricted to quantities whose consumer
            // is `CopySpell`: commander casts, trigger-bound spell history, and
            // Zada's distinct-copy object count. A player-set `PlayerCount` is
            // deliberately NOT admitted here — that class routes through the
            // fieldless-Investigate seam via `for_each_repeatable_repeat_for`.
            if matches!(
                &qty,
                QuantityRef::CommanderCastFromCommandZoneCount
                    | QuantityRef::SpellsCastBeforeTriggeringSpell { .. }
            ) || zada_repeat_for_implies_distinct_copy_targets(&QuantityExpr::Ref {
                qty: qty.clone(),
            }) {
                return (
                    Some(QuantityExpr::Ref { qty }),
                    text[..base_len].trim_end().to_string(),
                );
            }
        }
    }
    (None, text)
}

/// CR 701.16a + CR 608.2c: Lift a trailing "[once] for each ⟨set⟩" multiplier off a
/// fieldless keyword-action effect (Investigate has no count slot) into a `repeat_for`.
/// Restricted to the per-each MEMBER-COUNT class — a count of the players or objects the
/// "for each" ranges over: `PlayerCount` (including its nested `PlayerAttribute` filter,
/// e.g. Wojek's comparative hand size) and `ObjectCount` (e.g. Serene Sleuth's goaded
/// creatures). Contextual amount-refs (`FilteredTrackedSetSize` / `TrackedSetSize` /
/// `PreviousEffectAmount` / `EventContextAmount`) are deliberately NOT lifted, and the
/// match is fail-closed (an unrecognized ref leaves the Investigate bare). This matters
/// because such refs co-occur with a leading Fixed multiplier the single `repeat_for`
/// slot cannot represent: Tamiyo Meets the Story Circle's "investigate TWICE for each
/// card discarded this way" would otherwise lift the per-each `FilteredTrackedSetSize`
/// and silently DROP the "twice" (N Clues instead of 2×N). The runtime repeat_for driver
/// resolves either admitted member-count generically (one Clue per member). One shape —
/// a class-membership guard, not per-family handling.
pub(super) fn for_each_repeatable_repeat_for(text: &str) -> Option<QuantityExpr> {
    let (_, tail) = split_for_each_suffix(text)?;
    match parse_for_each_clause(&tail) {
        Some(qty @ (QuantityRef::PlayerCount { .. } | QuantityRef::ObjectCount { .. })) => {
            Some(QuantityExpr::Ref { qty })
        }
        _ => None,
    }
}

/// CR 608.2c + CR 608.2h + CR 107.1: Strip a trailing "twice" / "<count> times"
/// repeat count to produce a `repeat_for` count, where `<count>` is any
/// [`parse_count_expr`] phrase — a literal ("three times"), `X` ("X times"), the
/// anaphoric "that many" (→ `EventContextAmount`, "investigate that many
/// times"), or a composition ("twice that many times"). The count is an integer
/// repeat multiplier (count templating), not the CR 609.3 "do as much as
/// possible" rule; it is determined once when the effect applies (CR 608.2h).
/// Unified with `strip_for_each_prefix` at the chain level so the base action is
/// parsed normally and the resolver loops it N times.
///
/// The clause must end immediately after "times" / "twice" (no trailing period
/// or rider), and an empty base ("three times" on its own) is not a repeat.
pub(crate) fn strip_repeat_count_suffix(text: &str) -> (Option<QuantityExpr>, String) {
    let lower = text.to_lowercase();
    let Some((before, quantity, _)) =
        nom_primitives::scan_preceded(lower.as_str(), parse_repeat_count_tail)
    else {
        return (None, text.to_string());
    };
    // Lowercasing preserves byte length for the Oracle corpus (as in
    // `split_for_each_suffix`), so the lowercase prefix length indexes the
    // original-case text; `get` keeps a non-boundary offset from panicking.
    match text.get(..before.len()).map(str::trim_end) {
        Some(base) if !base.is_empty() => (Some(quantity), base.to_string()),
        _ => (None, text.to_string()),
    }
}

/// CR 608.2c + CR 107.1: the repeat-count tail of a clause — `<count> times` or
/// `twice`, each arm anchored at end of input. Each arm carries its own `eof`, so
/// the alternatives are order-independent: the bare "twice" arm cannot succeed on
/// the prefix of a composed "twice that many times" (which the count arm parses as
/// `Multiply { 2, EventContextAmount }`), and `alt` never settles on a partial
/// match that a later end check would reject.
fn parse_repeat_count_tail(input: &str) -> OracleResult<'_, QuantityExpr> {
    alt((
        terminated(parse_count_expr_combinator, (tag("times"), eof)),
        value(QuantityExpr::Fixed { value: 2 }, (tag("twice"), eof)),
    ))
    .parse(input)
}

/// Strip "each player/opponent [verb]s" subject prefix.
/// Returns the PlayerFilter scope and the predicate with deconjugated verb.
/// "Each opponent discards a card" → (Some(Opponent), "discard a card")
/// "Each other player sacrifices a creature" → (Some(Opponent), "sacrifice a creature")
/// "Each player draws a card" → (Some(All), "draw a card")
pub(crate) fn strip_player_scope_subject(
    text: &str,
    target_anchor_in_scope: bool,
) -> (Option<PlayerFilter>, String) {
    strip_player_scope_subject_with_discard_antecedent(text, target_anchor_in_scope, false)
}

pub(super) fn strip_player_scope_subject_with_discard_antecedent(
    text: &str,
    target_anchor_in_scope: bool,
    discard_antecedent_in_scope: bool,
) -> (Option<PlayerFilter>, String) {
    let (scope, stripped) = strip_linked_exile_owner_subject(text);
    if scope.is_some() {
        return (scope, stripped);
    }
    strip_each_player_subject_with_discard_antecedent(
        text,
        target_anchor_in_scope,
        discard_antecedent_in_scope,
    )
}

/// CR 101.4 + CR 608.2c + CR 109.5: Strip a prepositional player-scoped
/// imperative, map its player set to `PlayerFilter`, and preserve the ordinary
/// imperative body for the per-player resolution that follows. This is the narrow
/// form that must precede generic `for each` quantity parsing; subject-form player
/// scopes retain their existing route.
pub(super) fn strip_prepositional_player_scope_subject(
    text: &str,
) -> (Option<PlayerFilter>, String) {
    let lower = text.to_lowercase();
    let scope_rest = nom_on_lower(text, &lower, |i| {
        alt((
            value(PlayerFilter::Opponent, tag("for each opponent, you ")),
            value(PlayerFilter::All, tag("for each player, you ")),
        ))
        .parse(i)
    });
    scope_rest.map_or_else(
        || (None, text.to_string()),
        |(scope, rest)| (Some(scope), rest.to_string()),
    )
}

/// Parse the player anchor in an "each player other than ⟨anchor⟩" subject into
/// the `PlayerFilter` whose population is excluded. Composable `alt()` so future
/// anchors ("you", "that player") slot in without new `PlayerFilter` variants.
fn parse_excluded_player_anchor(i: &str) -> OracleResult<'_, PlayerFilter> {
    alt((
        // CR 109.4 + CR 608.2h: "its controller" = controller of the targeted
        // permanent named earlier in the spell (the exiled object for Fractured
        // Identity), resolved via `PlayerFilter::ParentObjectTargetController`.
        value(
            PlayerFilter::ParentObjectTargetController,
            tag("its controller"),
        ),
    ))
    .parse(i)
}

/// CR 102.2 + CR 102.3 + CR 603.2: Parse the possessive subject
/// `each of ⟨anchor⟩'s opponents ` into
/// [`PlayerFilter::OpponentOfTriggeringPlayer`] — the opponents of the player the
/// TRIGGER EVENT names, which in general is NOT the ability's controller.
///
/// Two independent axes, one `alt()` each, nested under the shared `each of `
/// prefix rather than enumerated as whole phrases:
///
/// 1. **Possessive anchor.** Every member names the player that one runtime seam,
///    `targeting::extract_player_from_event`, reads off the trigger event, so they
///    share a single `PlayerFilter`:
///    - `that player` — the acting player of the triggering event: the caster for
///      a `SpellCast` trigger (Heartwood Storyteller, Standstill, Checks and
///      Balances) and the mana-loser for Mana Max, Afterburner.
///    - `its controller` — CR 603.10a + CR 109.4: the controller of the triggering
///      OBJECT, taken from the `ZoneChangeRecord` look-back snapshot made as the
///      object left the battlefield, so a dies trigger still names the seat that
///      controlled the creature (Bounty Board, issue #8440).
/// 2. **Apostrophe form.** Curly U+2019 and ASCII `'`.
///
/// NOT `PlayerFilter::Opponent`: that is the opponents of the ABILITY's controller.
/// A bounty creature can die under any seat, so in a multiplayer game the two sets
/// differ — and the Bounty Board controller is themselves a recipient whenever an
/// opponent's bounty creature dies.
///
/// NOT `PlayerFilter::ParentObjectTargetController` either, which is what
/// `parse_excluded_player_anchor` above maps a bare `its controller` to: that anchor
/// reads the resolving ability's first OBJECT TARGET (Fractured Identity's exiled
/// permanent). A dies trigger declares no targets, so it would resolve to no player.
pub(crate) fn parse_each_of_triggering_players_opponents(
    i: &str,
) -> OracleResult<'_, PlayerFilter> {
    value(
        PlayerFilter::OpponentOfTriggeringPlayer,
        (
            tag("each of "),
            alt((tag("that player"), tag("its controller"))),
            alt((tag("\u{2019}s "), tag("'s "))),
            tag("opponents "),
        ),
    )
    .parse(i)
}

pub(super) fn strip_each_player_subject(
    text: &str,
    target_anchor_in_scope: bool,
) -> (Option<PlayerFilter>, String) {
    strip_each_player_subject_with_discard_antecedent(text, target_anchor_in_scope, false)
}

fn strip_each_player_subject_with_discard_antecedent(
    text: &str,
    target_anchor_in_scope: bool,
    discard_antecedent_in_scope: bool,
) -> (Option<PlayerFilter>, String) {
    // CR 701.9a + CR 608.2c: Reserve only the exact Kroxa/Strongarm
    // mandatory-FILTERED decline-tail grammar — with or without the "this
    // way" anaphor (Only Blood Ends Your Nightmares prints no anaphor) —
    // for its dedicated dispatcher. A broad `who didn't` reservation also
    // captures unrelated relative clauses (for example, choose), changing
    // their parser routes even though this dispatcher intentionally
    // supports only discard and sacrifice.
    if strip_each_scope_who_didnt_verb_filter_this_way_subject(text).is_some() {
        return (None, text.to_string());
    }

    let lower = text.to_lowercase();
    // CR 115.1a + CR 601.2c: "each player other than <declaring anchor>" names
    // its exclusion through a cast-time player target ("target player" /
    // "target opponent" — Death by Dragons), which this
    // `(Option<PlayerFilter>, String)` seam cannot carry; stripping here would
    // emit a scope without its declaration. Decline with `(None, whole)` so
    // the intact shape reaches `try_parse_each_player_other_than_target` (the
    // whole-clause distributor in `mod.rs`), which reads the anchor through
    // `parse_target` and wraps the scoped body in a `TargetOnly` head.
    // Non-declaring anchors ("its controller") keep the arm below. The anchor
    // decision reads `declared_player_controller_ref`, the same authority the
    // distributor uses, so guard and interceptor cannot drift. The guard also
    // requires a body after the anchor, mirroring the interceptor's own
    // degenerate-input check, so both agree on the shape's domain.
    if let Ok((anchor_lower, _)) =
        tag::<_, _, OracleError<'_>>("each player other than ").parse(lower.as_str())
    {
        let consumed = lower.len() - anchor_lower.len();
        let (anchor_filter, anchor_rest) = parse_target(&text[consumed..]);
        if !anchor_rest.trim().is_empty()
            && declared_player_controller_ref(&anchor_filter).is_some()
        {
            return (None, text.to_string());
        }
    }
    // CR 102.2 + CR 608.2c + CR 109.4: "each of your other opponents/foes" —
    // the partitive + "other" spelling (Surrender Your Thoughts, Feed the
    // Machine, May Civilization Collapse). Unlike bare "each other player"
    // (above, controller-anchored) the "other" here anaphors to a TARGETED
    // player from an earlier instruction in the same chain, so the scope
    // lowers to opponents-except-the-parent-target. Hoisted out of the `alt`
    // below because the gate is a runtime bool, not a text prefix: without a
    // targeted-player antecedent the anchor is undefined and the arm declines
    // (falling through to the subject path below, which drops "other" — the
    // pre-existing behavior for unanchored partitives). The result still flows
    // through the shared bail checks after the `alt` (may-play, who-last-chose,
    // choose-headed residuals), so a future "each of your other opponents
    // choose ..." keeps its dedicated dispatcher.
    let gated_scope_rest = target_anchor_in_scope.then(|| {
        nom_on_lower(text, &lower, |i| {
            map(
                terminated(
                    alt((
                        tag::<_, _, OracleError<'_>>("each of your other opponent"),
                        tag("each of your other foe"),
                    )),
                    (opt(tag("s")), tag(" ")),
                ),
                |_| PlayerFilter::AllExcept {
                    exclude: Box::new(PlayerFilter::TargetPlayer),
                    relation: crate::types::ability::PlayerRelation::Opponent,
                },
            )
            .parse(i)
        })
    });
    let scope_rest = gated_scope_rest.flatten().or_else(|| {
        nom_on_lower(text, &lower, |i| {
            alt((
                value(
                    PlayerFilter::HighestSpeed,
                    tag("each player with the highest speed among players "),
                ),
                value(PlayerFilter::Opponent, tag("each other player ")),
                // CR 102.2 + CR 603.2: "each of ⟨that player | its controller⟩'s
                // opponents" — the TRIGGERING player's opponents (mandatory variant),
                // fanned out per-player. Must precede the bare "each opponent " arm,
                // which scopes to the ABILITY CONTROLLER's opponents instead.
                parse_each_of_triggering_players_opponents,
                value(PlayerFilter::Opponent, tag("each opponent ")),
                // CR 608.2c + CR 109.4 + CR 608.2h: "each player other than <ref>" —
                // all players except the anchor's player (resolved with last-known
                // information when the anchor object has left the battlefield, e.g.
                // Fractured Identity's exiled permanent). Placed before the bare
                // "each player " arm so the longer prefix wins.
                map(
                    preceded(
                        tag("each player other than "),
                        terminated(parse_excluded_player_anchor, tag(" ")),
                    ),
                    |anchor| PlayerFilter::AllExcept {
                        exclude: Box::new(anchor),
                        relation: PlayerRelation::All,
                    },
                ),
                value(PlayerFilter::All, tag("each player ")),
                value(PlayerFilter::Opponent, tag("for each opponent, you ")),
                value(PlayerFilter::All, tag("for each player, you ")),
                // CR 101.4 + CR 608.2c: comma-prefixed per-player imperative scope —
                // "For each player, <imperative> ... that player controls" (Curse of
                // Fenric I). The more-specific "for each player, you choose"/"choose
                // ... in that player's zone" handlers run earlier in the dispatcher,
                // so only the bare imperative residual reaches here.
                value(PlayerFilter::All, tag("for each player, ")),
            ))
            .parse(i)
        })
    });
    let Some((scope, rest)) = scope_rest else {
        return (None, text.to_string());
    };

    // CR 611.2a + CR 400.7i: "each player may play/cast …" is a per-grantee
    // casting permission (`try_parse_per_grantee_play_grant`), not a player-scoped
    // imperative subject. Stripping "each player " leaves "may play …", which
    // misroutes to `Effect::CastFromZone` instead of `GrantCastingPermission`.
    let rest_lower = rest.trim_start().to_lowercase();
    if alt((tag::<_, _, OracleError<'_>>("may play "), tag("may cast ")))
        .parse(rest_lower.as_str())
        .is_ok()
    {
        return (None, text.to_string());
    }

    // CR 311.7 + CR 607.2d / CR 607.2m (by analogy): "each player who last chose
    // <A> chooses <B>, and vice versa" (Two Streams Facility's chaos swap) is a
    // symmetric per-player anchor swap owned by `parse_swap_chosen_labels`, NOT a
    // player-scoped imperative subject. Stripping "each player " would leave "who
    // last chose …", which misroutes to `Unimplemented { who }`. Bail with
    // `(None, full_text)` so the whole clause survives for the dedicated handler
    // (mirrors the "may play"/"may cast" bail above).
    if tag::<_, _, OracleError<'_>>("who last chose ")
        .parse(rest_lower.as_str())
        .is_ok()
    {
        return (None, text.to_string());
    }

    // CR 608.2c + CR 608.2d + CR 701.21a: "for each player, you choose …" (Tragic
    // Arrogance → CategoryChooserScope::ControllerForAll) and "for each player,
    // choose … in that player's graveyard/zone" (Breach the Multiverse →
    // ChooseFromZone { zone_owner: EachPlayer }) have DEDICATED dispatchers that
    // must own these shapes. The chunk-loop cascade can reach this subject-strip
    // before those dispatchers, so a "choose"-headed residual must survive as
    // `(None, full_text)` for the dedicated handler. Ordering invariant.
    if alt((tag::<_, _, OracleError<'_>>("choose "), tag("you choose ")))
        .parse(rest_lower.as_str())
        .is_ok()
    {
        return (None, text.to_string());
    }

    // CR 109.4 + CR 109.5: A "who controls [comparator] [count] [type-phrase]"
    // relative clause restricts the player set to those whose controlled-permanent
    // count satisfies the comparison (Thornbow Archer: "each opponent who doesn't
    // control an Elf loses 1 life"; Heidegger: "each opponent who controls more
    // creatures than you"). The clause must be consumed and reflected in the
    // scope — silently dropping it over-applies the effect to every player.
    if let Some((controls_scope, after_clause)) = strip_controls_permanent_clause(&scope, rest) {
        let deconjugated = subject::deconjugate_verb(&after_clause);
        return (Some(controls_scope), deconjugated);
    }

    // CR 122.1 + CR 122.2: "who has/have N or more <kind> counters" restricts
    // the player set to those whose per-candidate counter total meets the
    // threshold (Ixhel, Scion of Atraxa: "each opponent who has three or more
    // poison counters exiles …"; Glissa's Retriever quantity path shares the
    // same attr-clause grammar via `parse_player_attribute_attr_clause`).
    if let Some((attr_scope, after_clause)) = strip_player_attribute_clause(&scope, rest) {
        let deconjugated = subject::deconjugate_verb(&after_clause);
        return (Some(attr_scope), deconjugated);
    }

    // CR 101.4 + CR 608.2d: "who [didn't] chose/choose the highest/lowest
    // number" restricts the player set to those whose secretly-chosen number
    // matches (or fails to match) the cross-player extremum — Wheel of
    // Misfortune's "each player who didn't choose the lowest number discards
    // their hand, then draws seven cards", Life at Stake's "each player who
    // chose the highest number loses that much life". Sibling of the attribute
    // clause above and consumed on the same terms.
    if let Some((chosen_scope, after_clause)) = strip_chosen_number_clause(&scope, rest) {
        let deconjugated = subject::deconjugate_verb(&after_clause);
        return (Some(chosen_scope), deconjugated);
    }

    // CR 608.2c + CR 109.5: A "who [verb]ed … this way" relative clause after
    // "each player" / "each opponent" restricts the affected set to the players
    // who performed the tracked action during THIS resolution (Kwain, Itinerant
    // Meddler: "each player who drew a card this way gains 1 life" — only players
    // who actually drew gain the life, so an opponent who declined the optional
    // draw or had an empty library is excluded). Like the "who controls" /
    // attribute clauses above, the relative clause MUST be consumed and reflected
    // in the scope; dropping it would over-apply the effect to every player.
    if let Some((action_scope, after_clause)) =
        strip_performed_action_this_way_clause(&scope, rest, discard_antecedent_in_scope)
    {
        let deconjugated = subject::deconjugate_verb(&after_clause);
        return (Some(action_scope), deconjugated);
    }

    // CR 508.6 + CR 104.3e: A "[source] attacked this turn" relative clause after
    // "each player" / "each opponent" restricts the affected set to the players
    // the ability source creature attacked this turn — Angel of Destiny: "each
    // player this creature attacked this turn loses the game". Resolved as the
    // source-specific `OpponentAttacked { Source, ThisTurn }`, which excludes the
    // controller and avoids widening to players attacked by other creatures.
    // Like the "who controls" clause above, the relative clause MUST be consumed
    // and reflected in the scope; dropping it would over-apply the loss to every
    // player (the bug behind issue #1599). General over the predicate verb —
    // "loses the game", "loses N life", etc. all compose.
    let rest_attacked_lower = rest.to_lowercase();
    if let Some(((), after_clause)) = nom_on_lower(rest, &rest_attacked_lower, |i| {
        let (i, _) = alt((tag("this creature "), tag("~ "), tag("it "))).parse(i)?;
        value((), tag("attacked this turn ")).parse(i)
    }) {
        let deconjugated = subject::deconjugate_verb(after_clause);
        return (
            Some(PlayerFilter::OpponentAttacked {
                subject: AttackSubject::Source,
                scope: CombatHistoryScope::ThisTurn,
            }),
            deconjugated,
        );
    }

    // Guard: static restriction predicates ("can't", "cannot", "don't", "may only",
    // "may not") belong to the static parser, not the imperative effect pipeline.
    // Intercepting them here would produce Unimplemented instead of typed static modes.
    let rest_lower = rest.trim().to_lowercase();
    if alt((
        tag::<_, _, OracleError<'_>>("can't"),
        tag("cannot"),
        tag("don't"),
        tag("may only"),
        tag("may not"),
        tag("may cast"),
        // CR 101.3 + CR 109.5: Reserve the relative-clause shape "who can't" /
        // "who cannot" for the Plaguecrafter-class subject-only decline-tail
        // dispatcher (`strip_each_scope_who_cant_subject` in
        // `parse_effect_clause_inner`). The dispatcher runs AFTER this
        // function returns, so we must return `(None, text)` for these
        // shapes — otherwise we'd strip `each player ` and leave
        // `who can't …` orphaned to be misclassified as a static
        // restriction. This is load-bearing for the dispatch contract, not
        // a defensive escape.
        tag("who can't"),
        tag("who cannot"),
        // CR 118.12 + CR 608.2c: Reserve the relative-clause shape "who
        // doesn't" / "who does not" for the Wernog-class subject-only
        // OPTIONAL-decline tail dispatcher (`strip_each_scope_who_doesnt_subject`
        // in `parse_effect_clause_inner`). This guard runs AFTER the
        // `strip_controls_permanent_clause` consumer above, which
        // already absorbs the "who doesn't control <type>" static-board shape
        // (Thornbow Archer → ControlsCount) because that combinator requires a
        // "control " verb after "doesn't". So a bare "who doesn't loses 1 life"
        // (no "control") reaches here and must survive as `(None, full_text)`
        // for the dispatcher — ordering invariant, not a defensive escape.
        tag("who doesn't"),
        tag("who does not"),
        // CR 118.12 + CR 608.2d + CR 109.5: Reserve the positive relative clause
        // "who does" for the subject-only OPTIONAL-ACCEPT consequence-tail
        // dispatcher (`strip_each_scope_who_does_subject` in
        // `parse_effect_clause_inner` — The Second Doctor, City Hall). The
        // "who doesn't" / "who does not" tags above already reserve the decline
        // forms; this arm reserves the accept form. Every arm of this `alt`
        // returns the same `(None, full_text)` reservation, so listing order is
        // for readability, not correctness — but `who does` is listed AFTER the
        // longer `who doesn't`/`who does not` tags to mirror the grammar.
        tag("who does"),
        // CR 119.3 + CR 701.55a: "each opponent who lost N or more life this
        // turn faces a villainous choice" is a restricted chooser phrase, not
        // a normal per-player imperative. Preserve the full subject so the
        // `ChooseOneOf` parser can emit a PlayerAttribute chooser instead of
        // broadening the choice to every opponent.
        tag("who lost"),
    ))
    .parse(rest_lower.as_str())
    .is_ok()
    {
        return (None, text.to_string());
    }

    let rest_condition_lower = rest.to_lowercase();
    if let Some(((), conditioned_rest)) = nom_on_lower(rest, &rest_condition_lower, |i| {
        value((), tag("with no cards in hand ")).parse(i)
    }) {
        let deconjugated = subject::deconjugate_verb(conditioned_rest);
        return (
            Some(scope),
            format!("if you have no cards in hand, {deconjugated}"),
        );
    }

    // CR 608.2c: A leading manner/continuation adverb after a resolved
    // player-scope subject carries no AST weight — strip it via `tag()` so the
    // residual deconjugates and dispatches normally.
    //
    // - "also" ("each opponent also discards a card") is the additive connector
    //   also handled for self-ref subjects in `parse_effect_clause_inner`.
    // - CR 101.4 + CR 608.2d: "secretly" (Wheel of Misfortune's "each player
    //   secretly chooses a number 0 or greater"; Menacing Ogre's "each player
    //   secretly chooses a number") marks the choice as hidden from the other
    //   choosers. That is a VISIBILITY property, enforced at the state-filtering
    //   seam (`game::visibility` keeps each player's `ChosenAttribute::Number`
    //   private to that player), not a distinct effect — so the choice itself
    //   parses exactly like an open one.
    let rest = nom_on_lower(rest, &rest_condition_lower, |i| {
        value((), alt((tag("also "), tag("secretly ")))).parse(i)
    })
    .map(|((), after)| after)
    .unwrap_or(rest);

    // Deconjugate the verb: "discards" → "discard", "draws" → "draw"
    let deconjugated = subject::deconjugate_verb(rest);
    (Some(scope), deconjugated)
}

/// CR 101.3 + CR 118.12 + CR 109.5: Strip a leading "each <scope> who can't /
/// cannot, <body>" subject-only mandatory-impossible decline-tail. Returns the
/// player scope and the body text. The body's recipient (e.g. Discard.target)
/// must be rewritten Controller → ScopedPlayer by the caller; the body's
/// condition must be stamped Not { current_scope_succeeded() }; the preceding
/// clause's boundary must be retargeted Sentence → Then. Caller responsibilities
/// — this combinator only does subject + scope detection.
///
/// Parallel to `strip_for_each_opponent_who_doesnt` (prepositional + optional);
/// fills the subject-only + mandatory-impossible quadrant of the 2×2 matrix.
pub(super) fn strip_each_scope_who_cant_subject(text: &str) -> Option<(PlayerFilter, String)> {
    let lower = text.to_lowercase();
    nom_on_lower(text, &lower, |i| {
        let (i, scope) = alt((
            value(PlayerFilter::Opponent, tag("each other player who ")),
            value(PlayerFilter::Opponent, tag("each opponent who ")),
            value(PlayerFilter::All, tag("each player who ")),
        ))
        .parse(i)?;
        let (i, _) = alt((tag("can't"), tag("cannot"))).parse(i)?;
        let (i, _) = preceded(opt(tag(",")), opt(multispace1)).parse(i)?;
        Ok((i, scope))
    })
    .map(|(scope, rest)| (scope, rest.to_string()))
}

/// CR 118.12 + CR 608.2d + CR 109.5: Strip a leading "each <scope> who doesn't /
/// does not, <body>" subject-only OPTIONAL-decline tail. Returns the player scope
/// and the body text. The body's recipient (e.g. LoseLife.target) must be
/// rewritten Controller → ScopedPlayer by the caller; the body's condition must
/// be stamped Not { effect_performed() } (the CR 118.12 "doesn't" branch reading
/// OptionalEffectPerformed); the preceding clause's boundary must be retargeted
/// Sentence → Then. Caller responsibilities — this combinator only does subject +
/// scope detection.
///
/// PARALLEL INVERSE to `strip_each_scope_who_cant_subject` (subject-only +
/// mandatory-impossible): this fills the subject-only + optional-decline cell of
/// the 2×2 decline matrix (Wernog, Rider's Chaplain: "each opponent may
/// investigate. Each opponent who doesn't loses 1 life."). Matches ONLY
/// doesn't/does not; the can't/cannot arm stays with `strip_each_scope_who_cant_subject`.
pub(super) fn strip_each_scope_who_doesnt_subject(text: &str) -> Option<(PlayerFilter, String)> {
    let lower = text.to_lowercase();
    nom_on_lower(text, &lower, |i| {
        let (i, scope) = alt((
            value(PlayerFilter::Opponent, tag("each other player who ")),
            value(PlayerFilter::Opponent, tag("each opponent who ")),
            value(PlayerFilter::All, tag("each player who ")),
        ))
        .parse(i)?;
        let (i, _) = alt((tag("doesn't"), tag("does not"))).parse(i)?;
        let (i, _) = preceded(opt(tag(",")), opt(multispace1)).parse(i)?;
        Ok((i, scope))
    })
    .map(|(scope, rest)| (scope, rest.to_string()))
}

/// CR 118.12 + CR 608.2d + CR 109.5: Strip a leading "each <scope> who does,
/// <body>" subject-only OPTIONAL-ACCEPT consequence tail. Returns the player
/// scope and the body text. The body's recipient must be rebound
/// Controller/ParentTargetedPlayer → ScopedPlayer by the caller; the body's
/// condition must be stamped `effect_performed()` (the CR 118.12 "does" accept
/// branch reading OptionalEffectPerformed); the preceding clause's boundary must
/// be retargeted Sentence → Then. Caller responsibilities — this combinator only
/// does subject + scope detection.
///
/// POSITIVE/ACCEPT TWIN of `strip_each_scope_who_doesnt_subject` (subject-only +
/// optional-decline): this fills the subject-only + optional-ACCEPT cell of the
/// decline matrix (The Second Doctor: "each player may draw a card. Each opponent
/// who does can't attack you …"; City Hall: "each player may create two tapped
/// Treasure tokens. Each player who does can't attack you …"; Step Between
/// Worlds: "Each player may shuffle …. Each player who does draws seven cards.").
///
/// SELF-CORRECT against the negative cells: "does" is a strict prefix of
/// "doesn't"/"does not", so an `not(alt((tag("n't"), tag(" not"))))` word-boundary
/// guard rejects those forms in isolation — correctness does NOT depend on
/// dispatch-arm ordering (the `who doesn't` arm running first is defense-in-depth,
/// not a requirement).
pub(super) fn strip_each_scope_who_does_subject(text: &str) -> Option<(PlayerFilter, String)> {
    let lower = text.to_lowercase();
    nom_on_lower(text, &lower, |i| {
        let (i, scope) = alt((
            value(PlayerFilter::Opponent, tag("each other player who ")),
            value(PlayerFilter::Opponent, tag("each opponent who ")),
            value(PlayerFilter::All, tag("each player who ")),
        ))
        .parse(i)?;
        // CR 118.12 accept branch: match "does" only when it is NOT the prefix of
        // "doesn't" / "does not" (those are the decline cell, owned by
        // `strip_each_scope_who_doesnt_subject`).
        let (i, _) = terminated(tag("does"), not(alt((tag("n't"), tag(" not"))))).parse(i)?;
        let (i, _) = preceded(opt(tag(",")), opt(multispace1)).parse(i)?;
        Ok((i, scope))
    })
    .map(|(scope, rest)| (scope, rest.to_string()))
}

/// CR 701.9a + CR 608.2c + CR 109.5: Strip a leading "each <scope> who
/// didn't / did not <verb> a [filter] [this way], <body>" subject-only
/// mandatory-FILTERED decline-tail. Returns the player scope, the filter the
/// scoped player's own zone change failed to match, and the body text.
///
/// Sibling of `strip_each_scope_who_cant_subject` (mandatory-IMPOSSIBLE: the
/// action couldn't happen at all) and `strip_each_scope_who_doesnt_subject`
/// (OPTIONAL-decline): this fills the mandatory-FILTERED cell, where the
/// scoped player's mandatory action always happens but the body only cares
/// whether the moved object matched a filter (Kroxa, Titan of Death's Hunger:
/// "each opponent discards a card, then each opponent who didn't discard a
/// nonland card this way loses 3 life"). The gate reads
/// `ZoneChangedThisWay { filter }` (CR 608.2c) rather than a pass/fail signal
/// — an opponent who discarded nothing (empty hand) still "didn't discard a
/// nonland card", matching the official ruling that Kroxa's life loss still
/// applies to an opponent with no cards in hand.
///
/// "This way" may be implicit: Only Blood Ends Your Nightmares prints "each
/// opponent sacrifices a creature of their choice. Then each opponent who
/// didn't sacrifice a creature discards two cards." Distract the Hydra's
/// third sentence ("Each player who didn't sacrifice a creature loses 3
/// life.") is the same no-anaphor shape. The body guard rejects the adjacent
/// grammar the anaphor used to exclude: a trailing "this turn" window, a
/// leaked second "this way", and "or"/"and" coordinations (Osseous
/// Sticktwister's disjunctive tail stays out); a missing body declines.
///
/// Verb covers "discard" and "sacrifice" — the only verbs this exact "who didn't <verb>
/// a [filter]" relative-clause construction is verified against
/// (Kroxa, Titan of Death's Hunger — opponent scope, nonland filter; and
/// Strongarm Tactics — all-players scope, creature filter: "Each player
/// discards a card. Then each player who didn't discard a creature card
/// this way loses 4 life."). `ZoneChangedThisWay` itself is verb-agnostic
/// (it reads `last_zone_changed_ids`, which sacrifice/exile populate
/// identically to discard), so the `alt()` admits sacrifice as well,
/// for Only Blood Ends Your Nightmares; exile stays deferred until a
/// card prints that construction.
pub(super) fn strip_each_scope_who_didnt_verb_filter_this_way_subject(
    text: &str,
) -> Option<(PlayerFilter, TargetFilter, String)> {
    let lower = text.to_lowercase();
    nom_on_lower(text, &lower, |i| {
        let (i, scope) = alt((
            value(PlayerFilter::Opponent, tag("each other player who ")),
            value(PlayerFilter::Opponent, tag("each opponent who ")),
            value(PlayerFilter::All, tag("each player who ")),
        ))
        .parse(i)?;
        let (i, _) = alt((tag("didn't "), tag("did not "))).parse(i)?;
        let (i, _) = alt((tag("discard "), tag("sacrifice "))).parse(i)?;
        let (i, _) = alt((tag("a "), tag("an "))).parse(i)?;
        let (filter, after_filter) = parse_type_phrase_folding(i);
        if matches!(filter, TargetFilter::Any) {
            return Err(oracle_err(i));
        }
        let (i, _) = opt(preceded(multispace0, tag("this way"))).parse(after_filter)?;
        let (i, _) = preceded(opt(tag(",")), opt(multispace1)).parse(i)?;
        let (_, _) = not(alt((
            tag("this turn"),
            tag("this way"),
            tag("or "),
            tag("and "),
        )))
        .parse(i)?;
        if i.is_empty() {
            return Err(oracle_err(i));
        }
        Ok((i, (scope, filter)))
    })
    .map(|((scope, filter), rest)| (scope, filter, rest.to_string()))
}

/// CR 608.2e + CR 608.2c + CR 101.3: Strip a leading "For each opponent who
/// doesn't / does not / can't / cannot, " decline-tail prefix. Two shapes:
///
/// - **Optional-decline** (`doesn't` / `does not`): Braids-class. The parent is
///   "each opponent may <optional action>"; the body runs once per opponent
///   who declined the optional action. Returns `AbilityCondition::effect_performed()` —
///   caller wraps in `Not { IfYouDo }` so the body fires on the decline branch
///   (CR 118.12 optional-cost branch + CR 608.2d).
/// - **Mandatory-impossible** (`can't` / `cannot`): Refurbished-Familiar-class.
///   The parent is "each opponent <bare imperative>"; the body runs once per
///   opponent who couldn't perform the action (empty hand for discard, no
///   permanent to sacrifice, etc.). Returns
///   `AbilityCondition::current_scope_succeeded()` — caller wraps in `Not` so
///   the body fires on the mandatory-impossible branch (CR 101.3 +
///   CR 118.12 mandatory-cost branch).
///
/// The matched-arm condition is returned alongside the residual body so the
/// caller can stamp the right gate on the sub_ability. The `tag()`/`alt()`
/// chain is both the detector and the consumer — no
/// `contains()`/`starts_with()`.
pub(super) fn strip_for_each_opponent_who_doesnt(text: &str) -> Option<(String, AbilityCondition)> {
    let lower = text.to_lowercase();
    nom_on_lower(text, &lower, |i| {
        alt((
            value(
                AbilityCondition::effect_performed(),
                preceded(
                    alt((
                        tag("for each opponent who doesn't"),
                        tag("for each opponent who does not"),
                    )),
                    preceded(opt(tag(",")), opt(multispace1)),
                ),
            ),
            value(
                AbilityCondition::current_scope_succeeded(),
                preceded(
                    alt((
                        tag("for each opponent who can't"),
                        tag("for each opponent who cannot"),
                    )),
                    preceded(opt(tag(",")), opt(multispace1)),
                ),
            ),
        ))
        .parse(i)
    })
    .map(|(cond, rest)| (rest.to_string(), cond))
}

/// CR 109.5 + CR 115.10: Within a "for each opponent who doesn't" decline body,
/// "that player" is the scoped (per-iteration) opponent and "you" is the printed
/// ability controller. Rewrite a recipient-bearing effect's recipient so it
/// rebinds correctly inside the surrounding `player_scope: Opponent` iteration:
/// - `TriggeringPlayer` → `ScopedPlayer` ("that player" event-context anaphor)
/// - `ParentTargetController` → `ScopedPlayer` ("that player" parsed as the
///   controller of the parent `Sacrifice(opponent)` node's target — which is
///   the declining opponent's own permanent, i.e. the scoped opponent)
/// - `Controller` → `OriginalController` ("you" — the fixed printed controller)
/// - an undirected `LoseLife { target: None }` → `Some(ScopedPlayer)` — the live
///   card data drops the "that player" subject, but inside a decline body an
///   undirected life loss IS "that player" by CR 109.5 context.
pub(super) fn rebind_decline_body_recipient(effect: &mut Effect) {
    fn rebind(filter: &mut TargetFilter) {
        match filter {
            TargetFilter::TriggeringPlayer | TargetFilter::ParentTargetController => {
                *filter = TargetFilter::ScopedPlayer
            }
            TargetFilter::Controller => *filter = TargetFilter::OriginalController,
            _ => {}
        }
    }
    match effect {
        Effect::LoseLife { target, .. } => match target {
            Some(filter) => rebind(filter),
            None => *target = Some(TargetFilter::ScopedPlayer),
        },
        Effect::Draw { target, .. }
        | Effect::Discard { target, .. }
        | Effect::Mill { target, .. }
        | Effect::DealDamage { target, .. } => rebind(target),
        Effect::Token { owner, .. } => rebind(owner),
        // CR 608.2c: "that player exiles …" in the body is the scoped opponent's
        // own move, so its performer follows the same rebind.
        Effect::ChangeZone { actor, .. } | Effect::ChangeZoneAll { actor, .. } => {
            if let Some(performer) = actor.player_filter_mut() {
                rebind(performer);
            }
        }
        _ => {}
    }
}

/// CR 608.2c + CR 608.2e: the continuation steps of one gated instruction —
/// `head` and each following `ContinuationStep` descendant. Stops at the next
/// printed instruction (`SequentialSibling`) and at a descendant with its own
/// `player_scope` (a separate multi-player action whose subjects bind in its own
/// iteration — the Valiant Batrider rule in `rewrite_player_scope_refs`).
pub(super) fn for_each_continuation_step_mut(
    head: Option<&mut AbilityDefinition>,
    mut visit: impl FnMut(&mut AbilityDefinition),
) {
    let mut cursor = head;
    while let Some(node) = cursor {
        match node.sub_link {
            SubAbilityLink::ContinuationStep => {}
            SubAbilityLink::SequentialSibling => break,
        }
        if node.player_scope.is_some() {
            break;
        }
        visit(node);
        cursor = node.sub_ability.as_deref_mut();
    }
}

/// CR 109.5: Walk a decline-body chain (`effect` + its continuation steps, per
/// [`for_each_continuation_step_mut`]) and apply `rebind` to each node's
/// `effect`. Single shared walker; the per-quadrant mapping is supplied as the
/// leaf rebinder.
///
/// Used by both the prepositional decline path
/// (`rebind_decline_body_recipient`: `Controller → OriginalController`) and
/// the subject-only decline path (`rebind_subject_only_body_recipient`:
/// `Controller → ScopedPlayer`). Replaces the previous byte-for-byte
/// duplicated `rebind_decline_body_recipients` / `rebind_subject_only_body_recipients`
/// pair — the two walkers differed only in which leaf function they called.
pub(super) fn rebind_clause_recipients_with(
    clause: &mut ParsedEffectClause,
    rebind: impl Fn(&mut Effect),
) {
    rebind(&mut clause.effect);
    for_each_continuation_step_mut(clause.sub_ability.as_deref_mut(), |node| {
        rebind(&mut node.effect)
    });
}

/// CR 109.5 + CR 101.3: Inside a subject-only "each <scope> who can't, <body>"
/// decline-tail, the body's implicit recipient binds to the SCOPED player (the
/// one who couldn't perform the predicate), not to the printed ability
/// controller. Rewrite Controller → ScopedPlayer.
///
/// PARALLEL INVERSE to `rebind_decline_body_recipient`: this rewrites
/// `Controller → ScopedPlayer` (subject-only "each X who can't"), whereas
/// the prepositional walker rewrites `Controller → OriginalController`
/// ("for each opponent who doesn't" — "you" stays "you" inside an
/// Opponent-scoped iteration).
///
/// Six-variant surface: `{ LoseLife, Draw, Discard, Mill, Token,
/// AddRestriction{ProhibitActivity} }`. `Sacrifice` is NOT covered (it carries
/// its own target on the parent node).
///
/// Also applied per link by the coordinated player-set channel
/// (`bind_coordinated_player_set`, "you and <player> each <body>"), where the
/// body's implicit recipient is the seat performing the instruction.
pub(super) fn rebind_subject_only_body_recipient(effect: &mut Effect) {
    fn rebind(filter: &mut TargetFilter) {
        if matches!(filter, TargetFilter::Controller) {
            *filter = TargetFilter::ScopedPlayer;
        }
    }
    match effect {
        Effect::LoseLife { target, .. } => match target {
            Some(filter) => rebind(filter),
            None => *target = Some(TargetFilter::ScopedPlayer),
        },
        Effect::Draw { target, .. }
        | Effect::Discard { target, .. }
        | Effect::Mill { target, .. } => rebind(target),
        Effect::Token { owner, .. } => rebind(owner),
        // CR 109.5: inside "each <scope> who does, <body>", an AddRestriction
        // consequence ("can't attack you … during their next turn" — The Second
        // Doctor, City Hall) affects the SCOPED player. The shared body recognizer
        // (`try_parse_that_player_cant_attack_prohibition`) emits the parent-target
        // placeholder; rebind it to `ScopedPlayer` so it resolves to the
        // per-iteration player, not a (nonexistent) parent target.
        Effect::AddRestriction {
            restriction:
                GameRestriction::ProhibitActivity {
                    affected_players, ..
                },
        } => {
            if matches!(
                affected_players,
                RestrictionPlayerScope::ParentTargetedPlayer
                    | RestrictionPlayerScope::TargetedPlayer
            ) {
                *affected_players = RestrictionPlayerScope::ScopedPlayer;
            }
        }
        _ => {}
    }
}

/// CR 109.4 + CR 109.5: Parse the shared "who controls [comparator] [count]
/// [type-phrase]" control predicate — the comparison axis (presence or
/// comparative) plus the controlled-permanent filter.
/// Returns `(Comparator, QuantityExpr, TargetFilter, remainder)` where
/// `remainder` is the text after the consumed object sub-phrase, or `None` when
/// no control predicate is present (or the object resolves to the
/// everything-matching `TargetFilter::Any`, which must not silently match every
/// permanent).
///
/// Three presence/comparison classes are recognized as a single parameterized
/// `(Comparator, QuantityExpr)` pair:
/// - "controls"/"control" → `(GE, Fixed(1))` (at least one matching permanent).
/// - "doesn't/does not/don't/do not control" → `(EQ, Fixed(0))` (none).
/// - "controls/control more <type> than you" → `(GT, Ref(ObjectCount {
///   filter: <type>.controller(You) }))` — strictly more than the effect
///   controller's own count of the same type (CR 109.5 — "you" is the controller
///   of the object the ability is on). The carried `filter` is the BARE type
///   (no controller axis); the per-candidate control relationship is enforced at
///   runtime by `player_control_count_compares`.
///
/// The object sub-phrase ("an Elf", "a creature with power 4 or greater")
/// delegates to the shared `parse_type_phrase_folding_with_ctx` combinator — no bespoke
/// string matching. This is the DRY core shared by the "each opponent who
/// controls …" subject path (`strip_controls_permanent_clause`) and the "the
/// number of opponents who control …" quantity path (`oracle_quantity.rs`).
pub(crate) fn parse_controls_permanent_object<'a>(
    rest: &'a str,
    ctx: &mut ParseContext,
) -> Option<(Comparator, QuantityExpr, TargetFilter, &'a str)> {
    let lower = rest.to_lowercase();
    // Comparative form tried FIRST: "who controls more <type> than you".
    // Mirrors `oracle_nom::condition::parse_that_player_controls_more_comparison`:
    // consume the verb prefix, then split the original-case remainder on
    // " than you" so the isolated type text and the trailing remainder both stay
    // in original case. `split_once_on_lower` is a structural boundary lookup
    // (permitted), not parsing dispatch.
    if let Some(((), after_verb)) = nom_on_lower(rest, &lower, |i| {
        let (i, _) = tag("who ").parse(i)?;
        let (i, _) = alt((tag("controls more "), tag("control more "))).parse(i)?;
        Ok((i, ()))
    }) {
        let after_verb_lower = after_verb.to_lowercase();
        if let Some((type_text, comparative_remainder)) =
            split_once_on_lower(after_verb, &after_verb_lower, " than you")
        {
            let (bare_filter, _) = parse_type_phrase_folding_with_ctx(type_text, ctx);
            if matches!(bare_filter, TargetFilter::Any) {
                return None;
            }
            // CR 109.5: the controller's own count uses a `You`-controlled filter.
            let you_count = match &bare_filter {
                TargetFilter::Typed(tf) => QuantityExpr::Ref {
                    qty: QuantityRef::ObjectCount {
                        filter: TargetFilter::Typed(tf.clone().controller(ControllerRef::You)),
                    },
                },
                // Non-typed filters cannot carry a controller axis; reject rather
                // than silently mis-counting.
                _ => return None,
            };
            return Some((
                Comparator::GT,
                you_count,
                bare_filter,
                comparative_remainder,
            ));
        }
    }

    // CR 109.4 + CR 109.5: superlative "who controls the most <type>" — each
    // player tied for the GREATEST count of <type> permanents they control. The
    // cross-player extremum reuses `QuantityRef::ControlledByEachPlayer { Max }`
    // (the same building block the quantity path
    // `parse_controlled_by_extremum_player` uses). Placed BEFORE the bare-presence
    // "controls " arm so "controls the most creatures" is not mis-parsed as
    // presence (GE, 1) leaving "the most creatures" unconsumed. GE vs the Max is
    // equivalent to EQ here (CR 107.1 integers: no player's count exceeds the max)
    // and selects exactly the tied-for-most set; all-equal (incl. all-at-0) means
    // everyone, per the Tectonic Hellion "if everyone controls the same number,
    // everyone …" ruling.
    if let Some(((), after_verb)) = nom_on_lower(rest, &lower, |i| {
        let (i, _) = tag("who ").parse(i)?;
        let (i, _) = alt((tag("controls the most "), tag("control the most "))).parse(i)?;
        Ok((i, ()))
    }) {
        let (filter, remainder) = parse_type_phrase_folding_with_ctx(after_verb, ctx);
        // Honest-red guard: reject Any / content-empty filters so a type phrase
        // that fails to parse stays Unimplemented rather than building a bogus
        // extremum. Both `filter` sides stay BARE (controller-less): the resolvers
        // (`player_control_count_compares` and `ControlledByEachPlayer`) apply the
        // per-player controller gate themselves — a `.controller(You)` here would
        // double-gate and mis-count.
        let has_content = matches!(&filter, TargetFilter::Typed(tf)
            if !tf.type_filters.is_empty() || !tf.properties.is_empty());
        if !has_content {
            return None;
        }
        let count = QuantityExpr::Ref {
            qty: QuantityRef::ControlledByEachPlayer {
                filter: filter.clone(),
                aggregate: AggregateFunction::Max,
                relation: crate::types::ability::PlayerRelation::All,
            },
        };
        return Some((Comparator::GE, count, filter, remainder));
    }

    // "who controls " / "who doesn't control " — one alt() arm per presence axis.
    // Both singular ("each opponent who controls") and plural ("opponents who
    // control") subject-verb agreement forms are accepted: the present/absent
    // axis is identical regardless of grammatical number. Negative forms are
    // longest-match-first so "doesn't/does not/don't/do not control" win before
    // the bare affirmative; "controls " precedes "control " so the singular form
    // is not split. `(GE, Fixed(1))` ≡ old `Controls` (count >= 1);
    // `(EQ, Fixed(0))` ≡ old `ControlsNone` (count == 0).
    let ((comparator, count), after_verb) = nom_on_lower(rest, &lower, |i| {
        preceded(
            tag("who "),
            alt((
                value(
                    (Comparator::EQ, QuantityExpr::Fixed { value: 0 }),
                    tag("doesn't control "),
                ),
                value(
                    (Comparator::EQ, QuantityExpr::Fixed { value: 0 }),
                    tag("does not control "),
                ),
                value(
                    (Comparator::EQ, QuantityExpr::Fixed { value: 0 }),
                    tag("don't control "),
                ),
                value(
                    (Comparator::EQ, QuantityExpr::Fixed { value: 0 }),
                    tag("do not control "),
                ),
                value(
                    (Comparator::GE, QuantityExpr::Fixed { value: 1 }),
                    tag("controls "),
                ),
                value(
                    (Comparator::GE, QuantityExpr::Fixed { value: 1 }),
                    tag("control "),
                ),
            )),
        )
        .parse(i)
    })?;
    // The object sub-phrase is consumed by the shared type-phrase combinator.
    let (filter, remainder) = parse_type_phrase_folding_with_ctx(after_verb, ctx);
    if matches!(filter, TargetFilter::Any) {
        return None;
    }
    Some((comparator, count, filter, remainder))
}

/// CR 109.4 + CR 109.5: Strip a "who controls [comparator] [count]
/// [type-phrase]" relative clause that follows an "each opponent"/"each player"
/// subject. Returns the `PlayerFilter::ControlsCount` scope (carrying the base
/// subject's relation, the controlled-permanent filter, and the comparator/count
/// pair) and the verb-phrase remainder. Returns `None` when no control clause is
/// present.
///
/// Delegates the control predicate to the shared
/// `parse_controls_permanent_object` core; this function adds the subject-path
/// concerns: deriving the relation from the base subject and enforcing a
/// non-empty verb-phrase residual.
fn strip_controls_permanent_clause(
    base: &PlayerFilter,
    rest: &str,
) -> Option<(PlayerFilter, String)> {
    use crate::types::ability::PlayerRelation;
    // The base subject only contributes its player relation; HighestSpeed and
    // any non-relational base are out of scope for a controls qualifier.
    let relation = match base {
        PlayerFilter::Opponent => PlayerRelation::Opponent,
        PlayerFilter::All => PlayerRelation::All,
        _ => return None,
    };
    // Match today's no-ctx behaviour for the subject path.
    let mut ctx = ParseContext::default();
    let (comparator, count, filter, remainder) = parse_controls_permanent_object(rest, &mut ctx)?;
    let verb_phrase = remainder.trim_start();
    if verb_phrase.is_empty() {
        return None;
    }
    Some((
        PlayerFilter::ControlsCount {
            relation,
            filter,
            comparator,
            count: Box::new(count),
        },
        verb_phrase.to_string(),
    ))
}

/// CR 122.1 + CR 122.2 + CR 402.1 + CR 403.3: Strip a "who has/have N or more
/// <attribute>" relative clause after an "each opponent"/"each player" subject.
/// Covers counters, hand size, cards drawn, and battlefield-entry predicates via
/// `parse_player_attribute_attr_clause`. Returns `PlayerFilter::PlayerAttribute`
/// and the verb-phrase remainder.
fn strip_player_attribute_clause(
    base: &PlayerFilter,
    rest: &str,
) -> Option<(PlayerFilter, String)> {
    use crate::types::ability::PlayerRelation;
    let relation = match base {
        PlayerFilter::Opponent => PlayerRelation::Opponent,
        PlayerFilter::All => PlayerRelation::All,
        _ => return None,
    };
    let lower = rest.to_lowercase();
    let ((attr, count), remainder) =
        nom_on_lower(rest, &lower, parse_player_attribute_attr_clause)?;
    let verb_phrase = remainder.trim_start();
    if verb_phrase.is_empty() {
        return None;
    }
    Some((
        PlayerFilter::PlayerAttribute {
            relation,
            attr: Box::new(attr),
            comparator: Comparator::GE,
            value: Box::new(QuantityExpr::Fixed { value: count }),
        },
        verb_phrase.to_string(),
    ))
}

/// CR 101.4 + CR 608.2d: a player-set restriction keyed on the number each
/// player secretly chose during this resolution. Returns the comparator and the
/// extremum to compare against:
///
/// - `"who chose the highest number"` → `(EQ, Max)` — Life at Stake.
/// - `"who didn't choose the lowest number"` → `(NE, Min)` — Wheel of Misfortune.
/// - `"with the highest number"` → `(EQ, Max)` — Menacing Ogre's participial form.
/// - `"who chose that number"` → `(EQ, anaphor)` — Wheel of Misfortune's damage
///   recipient, where "that number" refers back to the extremum the same clause
///   already named as its amount.
///
/// Composed by axis (polarity × verb form × extremum), not enumerated as
/// permutations, so a new phrasing on any one axis costs one `tag`. `anaphor`
/// supplies the referent for "that number"; `None` disables that arm, which is
/// correct wherever no extremum is in scope to anaphor back to.
/// A trailing `" of "` disqualifies EVERY arm: "the highest number OF cards in
/// hand" is a counting phrase over a population, not a reference to a chosen
/// number. This is the same guard the quantity-side `parse_extreme_chosen_number_ref`
/// carries — without it here, "choose an opponent with the highest number of
/// cards in hand" binds a chosen-number comparison to a card that has no choice
/// in it, the Custodi Peacekeeper failure one layer over.
pub(crate) fn parse_chosen_number_restriction(
    i: &str,
    anaphor: Option<AggregateFunction>,
) -> OracleResult<'_, (Comparator, AggregateFunction)> {
    terminated(
        parse_chosen_number_restriction_body(anaphor),
        not(tag(" of ")),
    )
    .parse(i)
}

fn parse_chosen_number_restriction_body(
    anaphor: Option<AggregateFunction>,
) -> impl FnMut(&str) -> OracleResult<'_, (Comparator, AggregateFunction)> {
    move |i: &str| {
        alt((
            map(
                (
                    tag("who "),
                    alt((
                        value(
                            Comparator::NE,
                            alt((tag("didn't "), tag("did not "), tag("doesn't "))),
                        ),
                        nom::combinator::success(Comparator::EQ),
                    )),
                    alt((tag("chose "), tag("chooses "), tag("choose "))),
                    tag("the "),
                    nom_quantity::parse_chosen_number_extremum,
                    nom_quantity::parse_chosen_number_noun,
                ),
                |(_, comparator, _, _, aggregate, ())| (comparator, aggregate),
            ),
            map(
                terminated(
                    preceded(tag("with the "), nom_quantity::parse_chosen_number_extremum),
                    nom_quantity::parse_chosen_number_noun,
                ),
                |aggregate| (Comparator::EQ, aggregate),
            ),
            nom::combinator::map_opt(
                terminated(
                    tag("who chose that"),
                    nom_quantity::parse_chosen_number_noun,
                ),
                move |_| anaphor.map(|aggregate| (Comparator::EQ, aggregate)),
            ),
        ))
        .parse(i)
    }
}

/// CR 101.4 + CR 608.2d: the `PlayerFilter` selecting the players whose
/// secretly-chosen number compares (under `comparator`) to the cross-player
/// extremum of the same scalar.
///
/// Reuses the existing parameterized [`PlayerFilter::PlayerAttribute`] rather
/// than minting a "chose the highest number" variant: the per-candidate scalar
/// is [`QuantityRef::PlayerChosenNumber`] under `ScopedPlayer` (read off each
/// candidate by `effects::candidate_player_scalar`), and the threshold is the
/// same reference under `AllPlayers { aggregate }`. "Didn't choose the lowest"
/// is therefore just `Comparator::NE` — no negation wrapper, no `AllExcept`.
pub(crate) fn chosen_number_player_filter(
    relation: crate::types::ability::PlayerRelation,
    comparator: Comparator,
    aggregate: AggregateFunction,
) -> PlayerFilter {
    use crate::types::ability::PlayerScope;
    PlayerFilter::PlayerAttribute {
        relation,
        attr: Box::new(QuantityRef::PlayerChosenNumber {
            player: PlayerScope::ScopedPlayer,
        }),
        comparator,
        value: Box::new(QuantityExpr::Ref {
            qty: QuantityRef::PlayerChosenNumber {
                player: PlayerScope::AllPlayers {
                    aggregate,
                    exclude: None,
                },
            },
        }),
    }
}

/// CR 101.4 + CR 608.2d + CR 109.5: Strip a chosen-number relative clause after
/// an "each player" / "each opponent" subject ("Each player who didn't choose
/// the lowest number discards their hand"). Returns the narrowed scope and the
/// verb-phrase remainder. Structural sibling of `strip_player_attribute_clause`:
/// same `PlayerAttribute` shape, different per-candidate scalar. Like every
/// relative clause in this dispatcher the clause MUST be consumed and reflected
/// in the scope — dropping it would apply the effect to every player.
fn strip_chosen_number_clause(base: &PlayerFilter, rest: &str) -> Option<(PlayerFilter, String)> {
    use crate::types::ability::PlayerRelation;
    let relation = match base {
        PlayerFilter::Opponent => PlayerRelation::Opponent,
        PlayerFilter::All => PlayerRelation::All,
        _ => return None,
    };
    let lower = rest.to_lowercase();
    let ((comparator, aggregate), remainder) =
        nom_on_lower(rest, &lower, |i| parse_chosen_number_restriction(i, None))?;
    let verb_phrase = remainder.trim_start();
    if verb_phrase.is_empty() {
        return None;
    }
    Some((
        chosen_number_player_filter(relation, comparator, aggregate),
        verb_phrase.to_string(),
    ))
}

/// CR 608.2c + CR 109.5: Strip a "who [verb]ed … this way" relative clause after
/// an "each opponent"/"each player" subject. Returns
/// `PlayerFilter::PerformedActionThisWay` (carrying the base subject's relation
/// and the performed action, keyed at runtime on the `player_actions_this_way`
/// ledger that each settled search/investigate/draw populates) and the
/// verb-phrase remainder. Returns `None` when no such clause is present.
///
/// The this-way verb table is delegated whole to `parse_who_action_this_way`
/// (oracle_quantity.rs) — the same authority the quantity path
/// (`parse_action_this_way`) uses — so search, investigate, and draw stay one
/// building block across both the quantity and subject scopes. This function
/// adds only the subject-path concerns: deriving the relation from the base
/// subject and enforcing a non-empty verb-phrase residual. Kwain, Itinerant
/// Meddler ("each player who drew a card this way gains 1 life") is the
/// subject-scope sibling of Cut a Deal's quantity-path "for each opponent who
/// drew a card this way".
fn strip_performed_action_this_way_clause(
    base: &PlayerFilter,
    rest: &str,
    discard_antecedent_in_scope: bool,
) -> Option<(PlayerFilter, String)> {
    use crate::types::ability::PlayerRelation;
    let relation = match base {
        PlayerFilter::Opponent => PlayerRelation::Opponent,
        PlayerFilter::All => PlayerRelation::All,
        PlayerFilter::Controller
        | PlayerFilter::DefendingPlayer
        | PlayerFilter::OpponentLostLife
        | PlayerFilter::OpponentGainedLife
        | PlayerFilter::HasLostTheGame
        | PlayerFilter::OpponentDealtDamage { .. }
        | PlayerFilter::OpponentAttacked { .. }
        | PlayerFilter::OpponentAttackingEnchantedPlayer
        | PlayerFilter::AllExcept { .. }
        | PlayerFilter::AnyOf { .. }
        | PlayerFilter::HighestSpeed
        | PlayerFilter::ZoneChangedThisWay
        | PlayerFilter::PerformedActionThisWay { .. }
        | PlayerFilter::OwnersOfCardsExiledBySource
        | PlayerFilter::TriggeringPlayer
        | PlayerFilter::TriggeringSourceController
        | PlayerFilter::OpponentOtherThanTriggering
        | PlayerFilter::OpponentOfTriggeringPlayer
        | PlayerFilter::OpponentOfTriggeringPlayerNotAttacked
        | PlayerFilter::VotedFor { .. }
        | PlayerFilter::ParentObjectTargetController
        | PlayerFilter::ControlsCount { .. }
        | PlayerFilter::PlayerAttribute { .. }
        | PlayerFilter::ChosenPlayer { .. }
        | PlayerFilter::ParentObjectTargetOwner
        | PlayerFilter::GrantingObjectCaster
        | PlayerFilter::TargetPlayer
        | PlayerFilter::DeclaredPlayers { .. }
        | PlayerFilter::TrackedSetPossessor { .. } => return None,
    };
    let (remainder, action) =
        crate::parser::oracle_quantity::parse_who_action_this_way(rest).ok()?;
    if action == crate::types::event_kinds::PlayerActionKind::Discard
        && !discard_antecedent_in_scope
    {
        return None;
    }
    let verb_phrase = remainder.trim_start();
    if verb_phrase.is_empty() {
        return None;
    }
    Some((
        PlayerFilter::PerformedActionThisWay { relation, action },
        verb_phrase.to_string(),
    ))
}

/// CR 607.2a + CR 108.3: The linked-exile owner subject — "the exiled card's
/// owner", "the exiled cards' owners", "the owner of each card exiled with
/// <source>" — naming the owner of each card the source's linked exile ability
/// exiled. Consumes the trailing space, leaving the verb (or modal `may `).
///
/// Single authority for the subject grammar: the mandatory route
/// (`strip_linked_exile_owner_subject`, Skyclave Apparition) and the optional
/// route (`clause_shell::try_peel_opponent_may_prefix`, Spell Queller) both
/// compose it, so the two cannot drift apart.
pub(crate) fn parse_linked_exile_owner_subject(i: &str) -> OracleResult<'_, PlayerFilter> {
    alt((
        value(
            PlayerFilter::OwnersOfCardsExiledBySource,
            tag("the exiled card's owner "),
        ),
        value(
            PlayerFilter::OwnersOfCardsExiledBySource,
            tag("the exiled cards' owners "),
        ),
        // CR 406.2 + CR 610.3: "the owner of each card exiled with <source> "
        // — the source-linked exile cleanup subject (Trial of a Time Lord IV:
        // "the owner of each card exiled with ~ puts that card on the bottom
        // of their library"). The self-ref token is `~` after normalization,
        // or the literal "this saga" pre-normalization; compose the prefix
        // with the source token rather than verbatim-matching the card name.
        value(
            PlayerFilter::OwnersOfCardsExiledBySource,
            preceded(
                tag("the owner of each card exiled with "),
                (alt((tag("~"), tag("this saga"))), tag(" ")),
            ),
        ),
    ))
    .parse(i)
}

fn strip_linked_exile_owner_subject(text: &str) -> (Option<PlayerFilter>, String) {
    let lower = text.to_lowercase();
    let Some((scope, rest)) = nom_on_lower(text, &lower, parse_linked_exile_owner_subject) else {
        return (None, text.to_string());
    };

    let rest_lower = rest.trim().to_lowercase();
    if alt((
        tag::<_, _, OracleError<'_>>("can't"),
        tag("cannot"),
        tag("don't"),
        tag("may only"),
        tag("may not"),
        tag("may cast"),
    ))
    .parse(rest_lower.as_str())
    .is_ok()
    {
        return (None, text.to_string());
    }

    (Some(scope), subject::deconjugate_verb(rest))
}

/// Parse the player noun used by damage-to-players phrases.
/// Shared by simple `each player/opponent` damage routing and compound
/// `each opponent and each creature ...` damage clauses.
pub(super) fn parse_damage_player_scope(
    input: &str,
) -> nom::IResult<&str, PlayerFilter, OracleError<'_>> {
    alt((
        value(
            PlayerFilter::Opponent,
            alt((tag::<_, _, OracleError<'_>>("opponent"), tag("foe"))),
        ),
        value(PlayerFilter::All, tag("player")),
    ))
    .parse(input)
}

/// Parse an exact `each player` / `each opponent` / `each foe` / `each other opponent`
/// / `each other player` damage scope.
/// Returns `None` for compound phrases so dedicated compound parsers can handle them.
///
/// CR 120.3 + CR 603.2c: "each other opponent" anaphors back to the triggering
/// opponent named in the preceding "deals combat damage to an opponent" clause,
/// so the dispatch routes to `OpponentOtherThanTriggering` (a `PlayerFilter`
/// variant that excludes both the controller and the triggering player).
/// "each other player" excludes the controller (the only "other" antecedent
/// available outside trigger context) and reduces to plain `Opponent`.
///
/// `target_anchor_in_scope` is the caller's `chain_prior_targeted_player`: it
/// gates ONLY the "each of your other opponents/foes" arm, whose "other"
/// anaphors to a TARGETED player from an earlier instruction in the same chain
/// (Fate of the Flammable). Without a targeted-player antecedent the anchor is
/// undefined and that arm declines (fail-closed); every other arm ignores the
/// gate.
pub(crate) fn parse_damage_each_player_scope(
    text: &str,
    target_anchor_in_scope: bool,
) -> Option<PlayerFilter> {
    let (filter, rest) =
        parse_damage_each_player_scope_with_remainder(text, target_anchor_in_scope)?;
    rest.chars()
        .all(|c| c.is_ascii_whitespace() || c.is_ascii_punctuation())
        .then_some(filter)
}

/// CR 101.4 + CR 120.3 + CR 608.2d: an all-consuming damage-recipient scope
/// narrowed by a chosen-number relative clause — "each player who chose that
/// number" (Wheel of Misfortune), "each player who chose the highest number".
///
/// `anaphor` is the extremum the enclosing clause already named as its damage
/// amount, which is what an anaphoric "that number" refers to; pass `None` where
/// the amount is not a chosen-number extremum, and the anaphoric arm declines
/// (so the clause falls through to the unnarrowed scopes instead of silently
/// binding the wrong referent).
fn parse_damage_each_chosen_number_scope(
    text: &str,
    anaphor: Option<AggregateFunction>,
) -> Option<PlayerFilter> {
    use crate::types::ability::PlayerRelation;
    let (rest, base) = preceded(tag("each "), parse_damage_player_scope)
        .parse(text)
        .ok()?;
    let relation = match base {
        PlayerFilter::Opponent => PlayerRelation::Opponent,
        PlayerFilter::All => PlayerRelation::All,
        _ => return None,
    };
    let (rest, (comparator, aggregate)) =
        preceded(multispace1, |i| parse_chosen_number_restriction(i, anaphor))
            .parse(rest)
            .ok()?;
    rest.chars()
        .all(|c| c.is_ascii_whitespace() || c.is_ascii_punctuation())
        .then(|| chosen_number_player_filter(relation, comparator, aggregate))
}

/// CR 608.2c: the cross-player extremum a quantity names, when it is one. This
/// is the referent an anaphoric "that number" in the same clause points back to
/// — read off the already-parsed AST rather than re-matching Oracle text.
fn chosen_number_extremum_of(amount: &QuantityExpr) -> Option<AggregateFunction> {
    match amount {
        QuantityExpr::Ref {
            qty:
                QuantityRef::PlayerChosenNumber {
                    player: crate::types::ability::PlayerScope::AllPlayers { aggregate, .. },
                },
        } => Some(*aggregate),
        _ => None,
    }
}

/// CR 120.1 + CR 608.2f: fold trailing "and each <object type>" legs of a
/// damage recipient list into one union filter — "each creature and each
/// planeswalker" names ONE set of damaged permanents, not a creature set with an
/// ignored tail. A leg that is a player scope ("and each player") is left in the
/// remainder for the caller's `player_filter` lift, and a leg that names no
/// object type (a player-shaped `Typed` with empty `type_filters` matches every
/// permanent) ends the fold.
fn fold_each_object_legs<'a>(
    filter: TargetFilter,
    mut remainder: &'a str,
    ctx: &mut ParseContext,
) -> (TargetFilter, &'a str) {
    let mut legs = vec![filter];
    loop {
        // allow-noncombinator: punctuation cleanup before the combinator dispatch below
        let trimmed = remainder.trim_start_matches([',', ' ']);
        let lower = trimmed.to_lowercase();
        let Some(((), after_and)) = nom_on_lower(trimmed, &lower, |i| {
            value((), terminated(tag("and "), peek(tag("each ")))).parse(i)
        }) else {
            break;
        };
        if parse_damage_each_player_scope(
            &after_and.to_lowercase(),
            ctx.chain_prior_targeted_player,
        )
        .is_some()
        {
            break;
        }
        let mut leg_ctx = ctx.clone();
        let (leg, rest) = parse_target_with_ctx(after_and, &mut leg_ctx);
        let names_type = matches!(&leg, TargetFilter::Typed(tf) if !tf.type_filters.is_empty());
        if !names_type {
            break;
        }
        *ctx = leg_ctx;
        legs.push(leg);
        remainder = rest;
    }
    match legs.len() {
        1 => (legs.remove(0), remainder),
        _ => (TargetFilter::Or { filters: legs }, remainder),
    }
}

fn parse_each_damage_population<'a>(
    text: &'a str,
    ctx: &mut ParseContext,
) -> (TargetFilter, &'a str) {
    let (target, remainder) = parse_target_with_ctx(text, ctx);
    let (target, remainder) = refine_damage_target_remainder(target, remainder);
    let (target, remainder) = fold_each_object_legs(target, remainder, ctx);
    let Some((subset, after)) = parse_except_for_qualified_subset(remainder, ctx) else {
        return (target, remainder);
    };

    // CR 608.2c + CR 608.2h + CR 109.5: Subtract the qualified subset from the
    // entire damage population, using current objects and the resolving controller.
    (
        TargetFilter::And {
            filters: vec![
                target,
                TargetFilter::Not {
                    filter: Box::new(subset),
                },
            ],
        },
        after,
    )
}

/// CR 102.2 + CR 102.3: leading "each opponent/player/foe/other opponent/other
/// player" damage scope, returning the matched filter AND the unconsumed
/// remainder. Unlike `parse_damage_each_player_scope` it is NOT all-consuming —
/// used only by the multi-target damage CHAIN primary, which hands the trailing
/// " and M damage to ..." segment back to the loop.
fn parse_damage_each_player_scope_with_remainder(
    text: &str,
    target_anchor_in_scope: bool,
) -> Option<(PlayerFilter, &str)> {
    // CR 102.2 + CR 608.2c + CR 109.4: "each of your other opponents/foes" —
    // the partitive + "other" spelling. Unlike bare "each other opponent"
    // (which anaphors to the TRIGGERING opponent), the "other" here anaphors
    // to a TARGETED player from an earlier instruction in the same chain (Fate
    // of the Flammable: "target opponent ... this scheme deals 3 damage to
    // each of your other opponents"). Hoisted out of the `alt` below because
    // the gate is a runtime bool, not a text prefix: without a
    // targeted-player antecedent the anchor is undefined and the arm declines
    // rather than installing a wrong-referent rule. Hoisting is
    // behavior-preserving — the `alt` below declines this shape (its
    // `opt("of your ")` + singular-stem arm cannot match "other ..."), so no
    // previously-accepted input is stolen.
    // ("each of your other players" is deliberately unhandled — no live card
    // carries it, and its teammate-inclusive base needs `AllExcept`, not
    // `OpponentExcept`.)
    if target_anchor_in_scope {
        let mut gated = preceded(
            tag("each "),
            terminated(
                alt((
                    tag::<_, _, OracleError<'_>>("of your other opponent"),
                    tag("of your other foe"),
                )),
                opt(tag("s")),
            ),
        );
        if let Ok((rest, _)) = gated.parse(text) {
            return Some((
                PlayerFilter::AllExcept {
                    exclude: Box::new(PlayerFilter::TargetPlayer),
                    relation: crate::types::ability::PlayerRelation::Opponent,
                },
                rest,
            ));
        }
    }
    let (rest, filter) = preceded(
        tag("each "),
        alt((
            value(
                PlayerFilter::OpponentOtherThanTriggering,
                alt((
                    tag::<_, _, OracleError<'_>>("other opponent"),
                    tag("other foe"),
                )),
            ),
            value(PlayerFilter::Opponent, tag("other player")),
            // CR 109.5: "your" on an object refers to the object's controller, so
            // "each of your opponents" is the PARTITIVE spelling of the same
            // player scope as "each opponent" — a surface variant, not a new
            // scope.
            //
            // Only the FIRST-PERSON partitive is accepted. "of their opponents"
            // would bind an anaphor to some antecedent player rather than to the
            // controller, so mapping it onto the static `PlayerFilter::Opponent`
            // would install a wrong-referent rule; no live card carries it, so
            // the arm is omitted rather than guessed.
            //
            // `parse_damage_player_scope` matches the SINGULAR stem ("opponent"
            // is a prefix of "opponents") and the enclosing
            // `parse_damage_each_player_scope` is all-consuming over
            // whitespace/punctuation, so the trailing plural "s" must be consumed
            // here or the scope would decline on its own remainder.
            terminated(
                preceded(opt(tag("of your ")), parse_damage_player_scope),
                opt(tag("s")),
            ),
        )),
    )
    .parse(text)
    .ok()?;
    Some((filter, rest))
}

pub(super) fn strip_leading_duration(text: &str) -> Option<(Duration, &str)> {
    let lower = text.to_lowercase();
    // Leading "<duration>, <effect>" — the phrase→`Duration` mapping is owned
    // by the single duration grammar (`oracle_nom::duration::parse_duration`);
    // this wrapper owns only the leading position and the ", " clause split.
    if let Some((duration, rest)) = nom_on_lower(text, &lower, |i| {
        terminated(parse_duration, tag(", ")).parse(i)
    }) {
        return Some((duration, rest.trim()));
    }

    // CR 611.2b: "For as long as [condition], [effect]" — leading duration
    // prefix. The condition is bounded by the first ", " (the generic branch
    // above can't split it because the condition grammar is clause-final);
    // its mapping is delegated to the duration grammar's condition table.
    if let Ok((rest, _)) = tag::<_, _, OracleError<'_>>("for as long as ").parse(lower.as_str()) {
        // Split "condition, effect_body" on the first ", " delimiter.
        if let Ok((effect_body, condition_text)) =
            terminated(take_until(", "), tag::<_, _, OracleError<'_>>(", ")).parse(rest)
        {
            if let Ok((_, dur)) = parse_for_as_long_as_condition(condition_text) {
                let prefix_len = "for as long as ".len() + condition_text.len() + ", ".len();
                return Some((dur, text[prefix_len..].trim()));
            }
            let _ = effect_body; // consumed by combinator; unused here
        }
    }

    None
}

pub(crate) fn strip_trailing_duration(text: &str) -> (&str, Option<Duration>) {
    // Oracle sentences often end with a period before duration stripping runs
    // (e.g. Shifting Woodland: "... until end of turn. Activate only if ...").
    let text = text.trim();
    let duration_text = text.trim_end_matches('.').trim();
    let lower = duration_text.to_lowercase();
    if target_relative_clause_owns_suffix(lower.as_str())
        || zone_provenance_owns_suffix(lower.as_str())
        || bare_dealt_damage_relative_clause_owns_suffix(lower.as_str())
        || player_lookback_relative_clause_owns_suffix(lower.as_str())
        || whose_controller_lookback_relative_clause_owns_suffix(lower.as_str())
        || spell_history_relative_clause_owns_suffix(lower.as_str())
        || cant_be_activated_clause_owns_tapped_suffix(lower.as_str())
        || combat_history_relative_clause_owns_suffix(lower.as_str())
    {
        return (text, None);
    }
    // CR 611.2 + CR 611.2b: trailing duration clause. The phrase→`Duration`
    // mapping is owned by the single duration grammar
    // (`oracle_nom::duration::parse_duration`); this wrapper owns only WHERE
    // the clause sits — a word-boundary scan for the position whose remainder
    // is entirely a duration phrase — plus two disambiguation guards: a bare
    // duration phrase with no preceding clause is not a suffix, and a
    // "this turn" suffix can be owned by a per-turn quantity clause instead
    // (for example, "where X is the number of tokens you created this turn"),
    // in which case it belongs to the quantity grammar, not to the outer
    // effect duration.
    // CR 113.1a: a duration inside a quoted granted ability is that ability's
    // own text (Predators' Hour: `gain menace and "… You may look at and play
    // that card for as long as it remains exiled, …"`), never the granting
    // clause's. Both scans below run over the quote-masked text; the mask keeps
    // byte offsets, so `before.len()` still slices `lower` and `duration_text`.
    let scan = nom_primitives::mask_double_quoted_spans_preserving_len(&lower);
    if let Some((before, duration, _)) =
        nom_primitives::scan_preceded(&scan, |i| terminated(parse_duration, eof).parse(i))
    {
        let quantity_owns_suffix = all_consuming(tag::<_, _, OracleError<'_>>("this turn"))
            .parse(&lower[before.len()..])
            .is_ok()
            && quantity_clause_owns_this_turn_suffix(&lower);
        if !before.is_empty() && !quantity_owns_suffix {
            return (
                duration_text[..before.len()]
                    .trim_end()
                    .trim_end_matches(',')
                    .trim(),
                Some(duration),
            );
        }
    }

    // CR 611.2a: Duration mid-clause before a trailing conjunct, variable
    // definition, or alternative expiry (", or " / ", where " boundaries).
    // End-of-string durations are handled above; the text after the duration
    // phrase is intentionally dropped, preserving the legacy table behavior.
    // Do NOT treat " unless " as a boundary here — unless-pay parsers
    // (`try_parse_unless_player_have_deal_damage`, `extract_resolution_unless_pay_modifier`)
    // own that tail and must see the full phrase.
    if let Some((before, duration, _)) = nom_primitives::scan_preceded(&scan, |i| {
        terminated(
            parse_duration,
            peek(alt((
                tag::<_, _, OracleError<'_>>(", or "),
                tag(", where "),
            ))),
        )
        .parse(i)
    }) {
        // CR 400.7 + CR 700.4: A "this turn" that belongs to a per-turn VALUE
        // quantity in the preceding clause ("loses life equal to the total power
        // of Daleks that died this turn, or destroy all non-Dalek creatures") is
        // NOT an effect duration — stripping it here would amputate the ", or …"
        // alternative-effect branch of a binary choice. Mirror the end-of-string
        // handler's quantity-ownership guard so both strippers defer to the
        // quantity grammar identically.
        let this_turn_end = before.len() + "this turn".len();
        let quantity_owns_suffix =
            lower.get(before.len()..this_turn_end).is_some_and(|seg| {
                all_consuming(tag::<_, _, OracleError<'_>>("this turn"))
                    .parse(seg)
                    .is_ok()
            }) && quantity_clause_owns_this_turn_suffix(&lower[..this_turn_end]);
        // CR 608.2c + CR 608.2i: a "this turn" that closes a block-history clause
        // ("tap all creatures ~ blocked this turn, or draw a card") is that
        // clause's window, not the effect's duration, as at the end of the text.
        let history_owns_suffix = lower
            .get(..this_turn_end)
            .is_some_and(combat_history_relative_clause_owns_suffix);
        if !before.is_empty() && !quantity_owns_suffix && !history_owns_suffix {
            return (duration_text[..before.len()].trim_end(), Some(duration));
        }
    }

    (text, None)
}

fn quantity_clause_owns_this_turn_suffix(lower: &str) -> bool {
    where_x_quantity_clause_owns_this_turn_suffix(lower)
        || for_each_quantity_clause_owns_this_turn_suffix(lower)
        || value_quantity_clause_owns_this_turn_suffix(lower)
}

/// CR 400.7 + CR 700.4: True when the trailing " this turn" is part of a dynamic
/// VALUE quantity (e.g. "loses life equal to the total power of Daleks that died
/// this turn") rather than an effect duration. The end-of-string and mid-clause
/// duration strippers both consult this guard so a per-turn quantity's "this
/// turn" is never amputated as an outer `UntilEndOfTurn`. Generalizes the
/// `where x is` / `for each` ownership checks to the "equal to <quantity ...
/// this turn>" form by reusing the shared `parse_quantity_ref` building block:
/// the quantity owns the suffix iff some word-boundary tail of the clause parses
/// as a `QuantityRef` that consumes exactly through " this turn".
fn value_quantity_clause_owns_this_turn_suffix(lower: &str) -> bool {
    // The clause spans from the start through the first " this turn" suffix.
    // Anchor on the LAST " this turn" — that is the suffix the duration stripper
    // is testing (the trailing one for the end-of-string handler, the one before
    // ", or "/", where " for the mid-clause handler, since callers slice their
    // input to end there). An earlier per-turn quantity ("where X is the life
    // you've lost this turn, then … +1/+1 this turn") must NOT mask the OUTER
    // trailing duration on a later clause.
    // allow-noncombinator: anchor slice on the last " this turn" for the scan_at_word_boundaries word-boundary scan below (Pattern 5), not parsing dispatch
    let Some(idx) = lower.rfind(" this turn") else {
        return false;
    };
    let clause = &lower[..idx + " this turn".len()];
    // Scan word boundaries (via the shared `scan_at_word_boundaries` combinator)
    // for a tail that parses fully as a dynamic quantity ending at " this turn";
    // the quantity owns the suffix iff one exists. `parse_quantity_ref` is a
    // whole-string match, so a successful tail necessarily consumes through
    // " this turn" (the end of `clause`). Mirrors the `where_x` / `for_each`
    // ownership helpers, generalized to any `QuantityRef`.
    nom_primitives::scan_at_word_boundaries(clause, |i| match parse_quantity_ref(i) {
        Some(_) => Ok((i, ())),
        None => Err(nom::Err::Error(OracleError::new(
            i,
            nom::error::ErrorKind::Fail,
        ))),
    })
    .is_some()
}

fn where_x_quantity_clause_owns_this_turn_suffix(lower: &str) -> bool {
    let Ok((where_clause, _)) = preceded(
        take_until::<_, _, OracleError<'_>>("where x is "),
        tag::<_, _, OracleError<'_>>("where x is "),
    )
    .parse(lower) else {
        return false;
    };
    let normalized = where_clause.trim();
    let Ok((_, quantity_before_this_turn)) = all_consuming(terminated(
        take_until::<_, _, OracleError<'_>>(" this turn"),
        tag::<_, _, OracleError<'_>>(" this turn"),
    ))
    .parse(normalized) else {
        return false;
    };
    let expression_end = quantity_before_this_turn.len() + " this turn".len();
    parse_where_x_quantity_expression(&normalized[..expression_end]).is_some()
}

fn for_each_quantity_clause_owns_this_turn_suffix(lower: &str) -> bool {
    let Ok((for_each_clause, _)) = preceded(
        take_until::<_, _, OracleError<'_>>(" for each "),
        tag::<_, _, OracleError<'_>>(" for each "),
    )
    .parse(lower) else {
        return false;
    };
    let normalized = for_each_clause.trim();
    let Ok((_, quantity_before_this_turn)) = all_consuming(terminated(
        take_until::<_, _, OracleError<'_>>(" this turn"),
        tag::<_, _, OracleError<'_>>(" this turn"),
    ))
    .parse(normalized) else {
        return false;
    };
    let expression_end = quantity_before_this_turn.len() + " this turn".len();
    parse_for_each_clause(&normalized[..expression_end]).is_some()
}

/// CR 608.2i + CR 611.2a: True when the trailing " this turn" belongs to a
/// controller-scoped *player look-back* relative clause on the target — e.g.
/// Admiral Beckett Brass's "target nonland permanent controlled by a player who
/// was dealt combat damage by three or more Pirates this turn" — rather than
/// being the effect's own duration. Without this guard `strip_trailing_duration`
/// amputates the "this turn" and (wrongly) stamps `Duration::UntilEndOfTurn` on
/// a control-change that is in fact permanent (CR 611.2a: a continuous
/// effect with no stated duration lasts until end of the game).
///
/// This is the "who"-introduced sibling of `target_relative_clause_owns_suffix`
/// (which recognizes "that"-introduced object-property clauses). It is
/// deliberately SELF-STANDING — it does NOT delegate to `parse_that_clause_suffix`
/// (whose vocabulary is object-property clauses like "that's enchanted", not the
/// "controlled by a player who <look-back verb>" player shape). It recognizes the
/// clause STRUCTURE (which owns the suffix), not its full semantics — the target
/// scope itself remains an over-broad coverage gap, but the duration is correct.
///
/// The positional discipline mirrors the quantity-ownership guards: the guard
/// fires only when the relative clause consumes *through* the trailing " this
/// turn" to end-of-input. A genuine OUTER duration after the relative clause
/// ("… who lost life this turn until end of turn") leaves a non-empty remainder,
/// so the guard declines and the real duration still strips.
pub(crate) fn player_lookback_relative_clause_owns_suffix(input: &str) -> bool {
    // Anchor on the LAST " who " so an earlier "who" (in an unrelated preceding
    // clause) cannot mask the outer duration on a later clause.
    // allow-noncombinator: rfind anchors the word-boundary slice for the nom scan below (Pattern 5), not parsing dispatch.
    let Some(who_idx) = input.rfind(" who ") else {
        return false;
    };
    let after_who = &input[who_idx + " who ".len()..];
    // A player look-back relative clause: a look-back verb phrase, then a tail
    // that ends exactly at " this turn" (the suffix the stripper is testing).
    // `alt` returns the first success, so longer matches must precede their own
    // prefixes ("was dealt combat damage " before "was dealt "), else the prefix
    // shadows the longer branch into dead code.
    let lookback_verb = alt((
        tag::<_, _, OracleError<'_>>("was dealt combat damage "),
        tag("was dealt "),
        tag("were dealt "),
        tag("lost life "),
        tag("gained life "),
        tag("has lost life "),
        tag("has gained life "),
        tag("controls "),
    ));
    let Ok((rest, _)) = preceded(lookback_verb, take_until(" this turn"))
        .and(tag::<_, _, OracleError<'_>>(" this turn"))
        .parse(after_who)
    else {
        return false;
    };
    // The relative clause must own the suffix: nothing but optional punctuation
    // may follow, so an outer duration ("… until end of turn") is not suppressed.
    (
        multispace0,
        opt(alt((tag::<_, _, OracleError<'_>>("."), tag(",")))),
        multispace0,
        eof,
    )
        .parse(rest)
        .is_ok()
}

/// CR 608.2i + CR 610.1: a "whose controller <look-back> this turn"
/// possessive-relative controller-predicate clause owns its trailing "this turn"
/// (Steel Hellkite #3248) — it is the look-back's window, not the effect's
/// duration. Possessive-relative sibling of
/// `player_lookback_relative_clause_owns_suffix`. Delegates the predicate to the
/// shared controller-predicate leaves (the single authority the target parser's
/// "whose controller" arm also reads), so the stripper preserves exactly the
/// clauses the target grammar can consume — never more. The clause must run to
/// end of input (punctuation only), so a genuine OUTER duration after it leaves
/// a non-empty remainder and still strips.
fn whose_controller_lookback_relative_clause_owns_suffix(input: &str) -> bool {
    // Anchor on the LAST " whose controller " so an earlier clause cannot mask
    // the outer duration on a later clause.
    // allow-noncombinator: rfind anchors the word-boundary slice for the nom parse below (Pattern 5), not parsing dispatch.
    let Some(idx) = input.rfind(" whose controller ") else {
        return false;
    };
    let after = &input[idx + " whose controller ".len()..];
    let Ok((rest, _)) = parse_controller_predicate_leaves(after) else {
        return false;
    };
    // The relative clause must own the suffix: nothing but optional punctuation
    // may follow, so an outer duration ("… until end of turn") is not suppressed.
    (
        multispace0,
        opt(alt((tag::<_, _, OracleError<'_>>("."), tag(",")))),
        multispace0,
        eof,
    )
        .parse(rest)
        .is_ok()
}

/// CR 611.2b + CR 110.5 + CR 602.5: A "[subject] activated abilities can't be
/// activated for as long as &lt;it|that …&gt; remains tapped" restriction owns its
/// tapped-bound duration — the CantBeActivated arm
/// (`subject::tapped_bound_prohibition_duration`) binds it to the grant's TARGET
/// (`IsTapped { scope: Target }`), not the source. `strip_trailing_duration`
/// must therefore NOT peel the suffix (the generic duration grammar maps the
/// anaphoric "it remains tapped" to the SOURCE, the wrong object for this
/// clause). Scoped to the CantBeActivated class so ordinary control/copy "for as
/// long as it remains tapped" durations still strip normally (Braided Net).
fn cant_be_activated_clause_owns_tapped_suffix(input: &str) -> bool {
    let mentions_cant_be_activated = nom_primitives::scan_contains(input, "can't be activated")
        || nom_primitives::scan_contains(input, "can\u{2019}t be activated");
    mentions_cant_be_activated
        && nom_primitives::scan_at_word_boundaries(input, |i: &str| {
            let (i, _) = tag::<_, _, OracleError<'_>>("for as long as ").parse(i)?;
            let (i, _) = alt((
                tag("it"),
                tag("that creature"),
                tag("that permanent"),
                tag("that artifact"),
                tag("~"),
            ))
            .parse(i)?;
            let (i, _) = tag(" remains tapped").parse(i)?;
            Ok((i, ()))
        })
        .is_some()
}

/// CR 608.2i + CR 611.2a: True when the trailing " this turn" belongs to a
/// spell-history *look-back* relative clause on an OBJECT — "the same name as a
/// spell that WAS CAST this turn" (Twinning Glass), "permanents that WERE CAST
/// this turn" (Emrakul, the World Anew) — rather than being the effect's own
/// duration. CR 608.2i is the look-back rule — such an effect asks about a
/// previous game action rather than the current state — so the clause's "this
/// turn" belongs to that question. CR 611.2a then supplies what follows: the
/// effect states no duration of its own, and an effect with no stated duration
/// is not one that ends at end of turn.
///
/// Without this guard `strip_trailing_duration` amputates the "this turn" and
/// stamps `Duration::UntilEndOfTurn` on a clause that states no duration at
/// all. On Twinning Glass that invented duration is not inert: it reaches the
/// CR 611.2a cast-mechanism reconciliation below `lower_imperative_clause`,
/// which reads a stated lifetime as proof that the permission is exercised at a
/// later priority window (CR 117.1a) — turning a during-resolution free cast
/// into a turn-long standing permission.
///
/// The object sibling of `player_lookback_relative_clause_owns_suffix`. Like
/// that one it is self-standing rather than delegating to
/// `parse_that_clause_suffix`: the target grammar has no filter property for
/// "was cast this turn", so there is nothing there to consume the clause, and
/// inventing one would claim a target restriction this guard does not
/// implement. It recognizes the clause STRUCTURE (which owns the suffix), not
/// its semantics — the spell-history restriction itself stays a coverage gap on
/// both cards; only the duration becomes right.
///
/// MEASURED over `client/public/card-data.json`: the "that was/were cast this
/// turn" wording appears on exactly those two cards, and only Twinning Glass's
/// clause reaches this stripper — Emrakul parses byte-identically with and
/// without the guard, so its `were cast` arm is unreached today and is here
/// because the wording is, not because a card exercises it.
///
/// Positional discipline as in `player_lookback_relative_clause_owns_suffix`,
/// the one sibling that shares it: anchored on the LAST " that " and required
/// to consume through end-of-input, so a genuine OUTER duration after the
/// relative clause leaves a non-empty remainder and still strips.
/// (`target_relative_clause_owns_suffix` anchors on the FIRST " that " instead,
/// via `take_until`.)
fn spell_history_relative_clause_owns_suffix(input: &str) -> bool {
    // allow-noncombinator: rfind anchors the word-boundary slice for the nom scan below (Pattern 5), not parsing dispatch.
    let Some(that_idx) = input.rfind(" that ") else {
        return false;
    };
    let after_that = &input[that_idx + " that ".len()..];
    let Ok((rest, _)) = preceded(
        alt((tag::<_, _, OracleError<'_>>("was cast"), tag("were cast"))),
        tag::<_, _, OracleError<'_>>(" this turn"),
    )
    .parse(after_that) else {
        return false;
    };
    // The relative clause must own the suffix: nothing but optional punctuation
    // may follow, so an outer duration is not suppressed.
    (
        multispace0,
        opt(alt((tag::<_, _, OracleError<'_>>("."), tag(",")))),
        multispace0,
        eof,
    )
        .parse(rest)
        .is_ok()
}

/// CR 608.2i + CR 611.2a: a combat-history relative clause ("each creature it
/// blocked this combat", "all creatures that blocked or were blocked by it this
/// turn") owns its trailing window; it is a look-back restriction, not an effect
/// duration (#9179: Cathedral Membrane, Defiant Vanguard). Context-free on
/// purpose: when the target parser declines to bind the clause's partner (a bare
/// "it" or a "one of those creatures" with no antecedent, or a partner no subject
/// word covers, such as Glyph of Reincarnation's "target Wall"), the window still
/// belongs to the clause,
/// so no spurious duration appears and the instruction fails closed instead
/// (`instruction_drops_block_partner`). The same holds for a partner that is an
/// indefinite filter phrase ("a Zombie": Time to Reflect), which no relation
/// represents yet.
/// Recognition is delegated to `parse_block_history_clause`, the clause's single
/// authority, and the clause must run to end of input, so a genuine OUTER
/// duration after it leaves a non-empty remainder and still strips.
fn combat_history_relative_clause_owns_suffix(input: &str) -> bool {
    nom_primitives::scan_at_word_boundaries(input, |i| {
        terminated(
            parse_block_history_clause,
            (
                multispace0,
                opt(alt((tag("."), tag(",")))),
                multispace0,
                eof,
            ),
        )
        .parse(i)
    })
    .is_some()
}

/// CR 608.2c + CR 610.1: a one-shot put has no duration, so "this turn" qualifies the
/// graveyard entry named in the population clause.
fn zone_provenance_owns_suffix(input: &str) -> bool {
    if crate::parser::oracle_target::zone_provenance_suffix_at_end(input) {
        return true;
    }
    let Ok((population, _)) = preceded(
        alt((tag("put "), tag("return "))),
        parse_leading_mass_battlefield_destination,
    )
    .parse(input) else {
        return false;
    };
    nom_primitives::scan_at_word_boundaries(population, |suffix| {
        let Some((_, consumed)) =
            crate::parser::oracle_target::parse_graveyard_pool_provenance_suffix(suffix, None)
        else {
            return Err(crate::parser::oracle_nom::error::oracle_err(suffix));
        };
        eof.parse(&suffix[consumed..])
    })
    .is_some()
}

fn target_relative_clause_owns_suffix(input: &str) -> bool {
    let Ok((relative_clause, _)) = take_until::<_, _, OracleError<'_>>(" that ").parse(input)
    else {
        return false;
    };
    let Some((_, consumed)) = parse_that_clause_suffix(relative_clause, None) else {
        return false;
    };
    let remaining = &relative_clause[consumed..];
    (
        multispace0,
        opt(alt((tag::<_, _, OracleError<'_>>("."), tag(",")))),
        multispace0,
        eof,
    )
        .parse(remaining)
        .is_ok()
}

/// Bare-participle sibling of
/// `target_relative_clause_owns_suffix`, for the REDUCED relative clause that
/// carries no relative pronoun at all — "each creature dealt damage this turn"
/// (Inflame). `target_relative_clause_owns_suffix` anchors on a literal
/// " that " and so never fires here; without this guard the generic
/// end-of-string duration stripper above amputates "this turn" as a bogus
/// `Duration::UntilEndOfTurn` before the target parser ever runs — correct for
/// a genuine duration clause, wrong here, since "this turn" is the closing
/// word of the target's own damage-history restriction, not an expiry on the
/// effect. Mirrors the find-then-fully-consume shape of its sibling, anchored
/// on the bare participle phrase `parse_bare_was_dealt_damage_suffix` (the
/// single authority for this reduced clause) recognizes instead of "that ".
fn bare_dealt_damage_relative_clause_owns_suffix(input: &str) -> bool {
    // Exclude the WITH-copula forms ("that was"/"that were
    // dealt damage this turn") up front — those already carry a relative
    // pronoun and are owned by `target_relative_clause_owns_suffix` (paired
    // with the "was"/"were dealt damage this turn" `VERB_PHRASES` rows). This
    // guard is only for the truly BARE participle with no copula at all, so a
    // contiguous "was "/"were " immediately before "dealt damage this turn"
    // must fall through to the sibling guard instead of being claimed here.
    let has_leading_copula = alt((
        take_until::<_, _, OracleError<'_>>("was dealt damage this turn"),
        take_until("were dealt damage this turn"),
    ))
    .parse(input)
    .is_ok();
    if has_leading_copula {
        return false;
    }
    let Ok((relative_clause, _)) =
        take_until::<_, _, OracleError<'_>>(" dealt damage this turn").parse(input)
    else {
        return false;
    };
    let Some((_, consumed)) = parse_bare_was_dealt_damage_suffix(relative_clause) else {
        return false;
    };
    let remaining = &relative_clause[consumed..];
    (
        multispace0,
        opt(alt((tag::<_, _, OracleError<'_>>("."), tag(",")))),
        multispace0,
        eof,
    )
        .parse(remaining)
        .is_ok()
}

/// CR 603.7a + CR 500.1: clause-final "at the beginning of {your next <step> |
/// that player's next <step> | the <step> on your next turn}" for one named step.
/// The player is a placeholder rewritten from `binding` at delayed-trigger
/// creation; "on your next turn" skips the creation turn's step, and
/// CR 608.2c: "that player" is the owner of the object the parent moved.
///
/// CR 608.2c + CR 108.3: "their" after an owner control clause names that owner
/// (Phytotitan). The control clause is the pronoun's antecedent and stays part
/// of the instruction, so the returned `usize` is the length of the retained
/// antecedent prefix (`0` for every other form).
fn parse_player_next_step_suffix(
    input: &str,
) -> OracleResult<'_, (usize, DelayedTriggerCondition)> {
    use crate::types::ability::{DelayedTriggerPlayerBinding, TurnGate};
    // A grouped name ("main phase") is two steps, so it is left to the table.
    let step = || {
        map_opt(
            super::conditions::parse_phase_name_set,
            |phases| match phases.as_slice() {
                [phase] => Some(*phase),
                _ => None,
            },
        )
    };
    let player_next_step = preceded(
        tag("at the beginning of "),
        alt((
            map(preceded(tag("your next "), step()), |phase| {
                (
                    DelayedTriggerPlayerBinding::Controller,
                    TurnGate::None,
                    phase,
                )
            }),
            map(preceded(tag("that player's next "), step()), |phase| {
                (
                    DelayedTriggerPlayerBinding::ParentTargetOwner,
                    TurnGate::None,
                    phase,
                )
            }),
            map(
                delimited(tag("the "), step(), tag(" on your next turn")),
                |phase| {
                    (
                        DelayedTriggerPlayerBinding::Controller,
                        TurnGate::AfterCreationTurn,
                        phase,
                    )
                },
            ),
        )),
    );
    // CR 608.2c + CR 108.3: "their" after an owner control clause names that owner (Phytotitan).
    let owner_their = map(
        (
            recognize(terminated(
                verify(
                    parse_control_clause,
                    |possessor: &ControlClausePossessor| {
                        *possessor == ControlClausePossessor::Owner
                    },
                ),
                tag(" "),
            )),
            preceded(tag("at the beginning of their next "), step()),
        ),
        |(antecedent, phase): (&str, Phase)| {
            (
                antecedent.len(),
                (
                    DelayedTriggerPlayerBinding::ParentTargetOwner,
                    TurnGate::None,
                    phase,
                ),
            )
        },
    );
    let (rest, (kept, (binding, gate, phase))) = terminated(
        alt((map(player_next_step, |shape| (0, shape)), owner_their)),
        eof,
    )
    .parse(input)?;
    Ok((
        rest,
        (
            kept,
            DelayedTriggerCondition::AtNextPhaseForPlayer {
                phase,
                player: crate::types::player::PlayerId(0),
                gate,
                binding,
            },
        ),
    ))
}

/// CR 603.7a: Strip temporal suffix indicating a delayed trigger condition.
/// Parallel to `strip_trailing_duration()` but for one-shot deferred effects.
/// Duration = "effect is active during this period"; DelayedTriggerCondition = "fire once at this
/// future point".
///
/// CR 505.1: "your next main phase" binds the trigger to the ability's
/// controller — the `player` field is a compile-time placeholder
/// (`PlayerId(0)`) rewritten to `ability.controller` at resolution time in
/// `effects::delayed_trigger::resolve`. Mirrors the existing
/// `RestrictionScope::SourcesControlledBy` placeholder pattern.
pub(super) fn strip_temporal_suffix(text: &str) -> (&str, Option<DelayedTriggerCondition>) {
    let lower = text.to_lowercase();
    if let Some((offset, (kept, condition), _)) =
        nom_primitives::scan_last_at_word_boundaries_with_offset(
            &lower,
            parse_player_next_step_suffix,
        )
        .filter(|(offset, ..)| *offset > 0)
    {
        // The retained antecedent (`kept`) stays in the instruction text.
        let end = text.len() - (lower.len() - (offset + kept));
        return (text[..end].trim_end_matches(',').trim(), Some(condition));
    }
    for (suffix, condition) in [
        (
            " at the beginning of the next end step",
            DelayedTriggerCondition::AtNextPhase { phase: Phase::End },
        ),
        (
            " at the beginning of the next upkeep",
            DelayedTriggerCondition::AtNextPhase {
                phase: Phase::Upkeep,
            },
        ),
        // CR 603.7a: "the next turn's upkeep" is the natural-language variant
        // of "the next upkeep" — both reference the very next upkeep step that
        // occurs (Arcane Denial, Bag of Holding family; ~15 cards).
        (
            " at the beginning of the next turn's upkeep",
            DelayedTriggerCondition::AtNextPhase {
                phase: Phase::Upkeep,
            },
        ),
        (
            " at end of combat",
            DelayedTriggerCondition::AtNextPhase {
                phase: Phase::EndCombat,
            },
        ),
        // CR 505.1: Precombat main phase of the controller. "Your" binds
        // `player` to the ability's controller; resolved at resolve time.
        (
            " at the beginning of your next main phase",
            DelayedTriggerCondition::AtNextPhaseForPlayer {
                phase: Phase::PreCombatMain,
                player: crate::types::player::PlayerId(0),
                gate: crate::types::ability::TurnGate::None,
                binding: crate::types::ability::DelayedTriggerPlayerBinding::Controller,
            },
        ),
        // CR 603.7a + CR 500.7: anaphoric "that turn's end step" — the extra
        // turn granted by an earlier clause of the chain. The parser leaves the
        // turn unbound (`turn: None`); `delayed_trigger::resolve` binds it to
        // the turn that instruction granted, and the chain seam only keeps this
        // reading when such a clause precedes it (`temporal_antecedent_is_proven`).
        // Suffix companion of the prefix arm in `strip_temporal_prefix`. Used by Final Fortune / Last Chance /
        // Warrior's Oath / Chance for Glory.
        (
            " at the beginning of that turn's end step",
            DelayedTriggerCondition::AtBeginningOfGrantedTurn {
                phase: Phase::End,
                turn: None,
            },
        ),
        // CR 514.3a + CR 603.7a: "at the beginning of the next cleanup step"
        // (Bounty of the Hunt and the class of temporary-counter effects).
        (
            " at the beginning of the next cleanup step",
            DelayedTriggerCondition::AtNextPhase {
                phase: Phase::Cleanup,
            },
        ),
    ] {
        if lower.ends_with(suffix) {
            let end = text.len() - suffix.len();
            return (text[..end].trim_end_matches(',').trim(), Some(condition));
        }
    }
    (text, None)
}

/// CR 603.7 (issue #8721): the cast-permission back-reference gate — "if you cast
/// a spell this way, …" / "when you cast that spell, …".
///
/// The consequent is gated on a cast that HAS NOT HAPPENED when the granting
/// clause is applied — whichever way the cast is then made. Since issue #8775
/// both carriers that reach this recognizer (Helmut Zemo, Ogre Battlecaster)
/// cast the chosen card DURING the granting ability's resolution (CR 608.2g,
/// `CastFromZoneDriver::DuringResolution` → `CastOffer::GraveyardPaidCast`);
/// before that they granted a lingering permission exercised later under
/// priority. Either way the consequent is a delayed triggered ability keyed to
/// the cast (CR 603.7), and lowering it as a sequential instruction of this
/// resolution applies it unconditionally (issue #8721).
///
/// ORDER IS LOAD-BEARING for the during-resolution form: the delayed trigger
/// must exist before the cast it waits for (CR 603.7a — a delayed trigger
/// created after its own event never fires). That is guaranteed one seam away,
/// in `effects/mod.rs`: the `CastFromZone` head's sequential tail (this
/// `CreateDelayedTrigger`) is resolved inline while the offer is still open,
/// and the accepted offer performs the cast afterwards. An earlier version of
/// this header said the opposite ("precisely what this class is NOT"); that
/// described the lingering model, which the paid class no longer uses.
///
/// Deliberately stated about the PERMISSION, not about one effect variant. The
/// recognizer itself checks only the two wordings — it does not verify that a
/// permission is present; the call site's two EXCLUSIONS do the deciding: one
/// asks the parsed consequent what it is, the other asks whether the chain
/// declared an object referent at all.
///
/// `valid_card: ParentTarget` is what scopes it to THAT spell: at delayed-trigger
/// creation `bind_contextual_filter_to_condition` rewrites it through
/// `concrete_parent_target_filter` to the granting ability's chosen target.
/// (NOT `parent_target_snapshot` — `condition_uses_creation_time_provenance`
/// returns false for `WhenNextEvent`, so that path never runs here.)
///
/// It FAILS OPEN, and that is why the call site declines a chain with no declared
/// object referent: with no object target, `parent_targets_filter` returns
/// `TargetFilter::Any`, `delayed_trigger::resolve`'s over-fire guard then refuses
/// installation, and the consequent is LOST rather than re-timed. Measured, one
/// corpus card is that shape (Discord, Lord of Disharmony) and it is left
/// unchanged; see the decline at the call site in `oracle_effect::mod`.
///
/// `ThisTurn` rather than `Reflexive`: CR 603.12 has a reflexive ability
/// "checked immediately after being created" and triggering on whether its
/// event occurred EARLIER DURING THE RESOLUTION that created it — the cast
/// here happens AFTER the trigger is created (the inline-tail order above),
/// so a reflexive form would look back at nothing. (Not "one shot":
/// CR 603.12a triggers it once per occurrence.)
///
/// And `ThisTurn` rather than a persistent lifetime: the offer is answered
/// within this resolution, so the cast it waits for happens this turn or not
/// at all. A declined offer withdraws the trigger again
/// (`engine_resolution_choices::withdraw_declined_offer_cast_triggers`) —
/// keyed to the card, it would otherwise fire on a cast of that card by some
/// other route this turn.
///
/// Two prefixes, not three: `"if you cast it this way, "` has ZERO corpus
/// members (26 cards print `"if you cast a spell this way, "`, 7 print
/// `"when you cast that spell, "`), so it is not carried here on the strength of
/// a sibling recognizer that happens to list it.
///
/// EXCLUSION BY DELEGATION, not by a hand-typed list: the enters-with-counter
/// rider peels the SAME prefix and is owned by
/// `parse_cast_this_way_enters_with_counter`, which lowers it to `CastFromZone`
/// permission metadata instead. Ask that authority rather than
/// re-deciding its grammar here.
pub(crate) fn strip_cast_this_way_gate(text: &str) -> Option<(&str, DelayedTriggerCondition)> {
    let lower = text.to_lowercase();
    if crate::parser::oracle_effect::parse_cast_this_way_enters_with_counter(&lower).is_some() {
        return None;
    }
    let (_, rest) = nom_on_lower(text, &lower, |i| {
        value(
            (),
            alt((
                tag::<_, _, OracleError<'_>>("if you cast a spell this way, "),
                tag("when you cast that spell, "),
            )),
        )
        .parse(i)
    })?;
    let trigger = crate::types::ability::TriggerDefinition::new(
        crate::types::triggers::TriggerMode::SpellCast,
    )
    .valid_target(TargetFilter::Controller)
    .valid_card(TargetFilter::ParentTarget);
    Some((
        rest,
        DelayedTriggerCondition::WhenNextEvent {
            trigger: Box::new(trigger),
            or_trigger: None,
            lifetime: crate::types::ability::DelayedTriggerLifetime::ThisTurn,
        },
    ))
}

/// CR 603.7a: Strip temporal prefix indicating a delayed trigger condition.
/// Symmetric to `strip_temporal_suffix` but handles prefix form:
/// "At the beginning of the next end step, untap up to two lands."
pub(crate) fn strip_temporal_prefix(text: &str) -> (&str, Option<DelayedTriggerCondition>) {
    let lower = text.to_lowercase();
    if let Some((condition, rest)) = nom_on_lower(text, &lower, |i| {
        alt((
            value(
                DelayedTriggerCondition::AtNextPhase { phase: Phase::End },
                tag("at the beginning of the next end step, "),
            ),
            value(
                DelayedTriggerCondition::AtNextPhase {
                    phase: Phase::Upkeep,
                },
                tag("at the beginning of the next upkeep, "),
            ),
            // CR 505.1 + CR 603.7a: "your next" binds the phase to the ability's
            // controller. `PlayerId(0)` is a placeholder rewritten at resolution
            // time in `effects::delayed_trigger::resolve`.
            value(
                DelayedTriggerCondition::AtNextPhaseForPlayer {
                    phase: Phase::Upkeep,
                    player: crate::types::player::PlayerId(0),
                    gate: crate::types::ability::TurnGate::None,
                    binding: crate::types::ability::DelayedTriggerPlayerBinding::Controller,
                },
                tag("at the beginning of your next upkeep, "),
            ),
            value(
                DelayedTriggerCondition::AtNextPhaseForPlayer {
                    phase: Phase::End,
                    player: crate::types::player::PlayerId(0),
                    gate: crate::types::ability::TurnGate::None,
                    binding: crate::types::ability::DelayedTriggerPlayerBinding::Controller,
                },
                tag("at the beginning of your next end step, "),
            ),
            // CR 513.2 + CR 603.7a: "at the beginning of the end step on your
            // next turn" — the WotC "skip the current turn's end step" wording
            // (Kav Landseeker). Distinct from "your next end step" above (which
            // fires the current end step, CR 513.2 does not back it up): this
            // arm diverges at "the end step on" vs "your next end step" and must
            // NOT be shadowed by it. `AfterCreationTurn` is rewritten to
            // `After(creation_turn)` in effects::delayed_trigger::resolve so the
            // current turn's end step is skipped.
            value(
                DelayedTriggerCondition::AtNextPhaseForPlayer {
                    phase: Phase::End,
                    player: crate::types::player::PlayerId(0),
                    gate: crate::types::ability::TurnGate::AfterCreationTurn,
                    binding: crate::types::ability::DelayedTriggerPlayerBinding::Controller,
                },
                tag("at the beginning of the end step on your next turn, "),
            ),
            // CR 603.7a + CR 500.7: "at the beginning of that turn's end step"
            // is the anaphoric form used by the extra-turn-with-a-cost cards
            // (Final Fortune, Last Chance, Warrior's Oath, Chance for Glory):
            // "Take an extra turn after this one. At the beginning of that
            // turn's end step, you lose the game." "That turn" is the extra turn
            // the earlier clause granted. The turn is bound at resolve time
            // (`turn: None` here) and the chain seam only keeps this reading when
            // an extra-turn clause precedes it.
            value(
                DelayedTriggerCondition::AtBeginningOfGrantedTurn {
                    phase: Phase::End,
                    turn: None,
                },
                tag("at the beginning of that turn's end step, "),
            ),
            // CR 608.2c + CR 603.7a: "at the beginning of that player's next
            // end step, " -- the player-anaphor prefix twin of the suffix arm in
            // `strip_temporal_suffix` (Wanderer shape in trailing position).
            // Table default is `ParentTargetOwner`; a Choose(Player|Opponent)
            // antecedent rebinds to `ChosenPlayer` at the call site (Faramir).
            // Textually distinct from the "that turn's end step" arm above
            // ("player's" vs "turn's"), so neither shadows the other.
            value(
                DelayedTriggerCondition::AtNextPhaseForPlayer {
                    phase: Phase::End,
                    player: crate::types::player::PlayerId(0),
                    gate: crate::types::ability::TurnGate::None,
                    binding: crate::types::ability::DelayedTriggerPlayerBinding::ParentTargetOwner,
                },
                tag("at the beginning of that player's next end step, "),
            ),
            // CR 505.1 + CR 603.7a: "your next main phase" → PreCombatMain.
            // PlayerId(0) rewritten to ability.controller at resolve time
            // in effects::delayed_trigger::resolve.
            value(
                DelayedTriggerCondition::AtNextPhaseForPlayer {
                    phase: Phase::PreCombatMain,
                    player: crate::types::player::PlayerId(0),
                    gate: crate::types::ability::TurnGate::None,
                    binding: crate::types::ability::DelayedTriggerPlayerBinding::Controller,
                },
                tag("at the beginning of your next main phase, "),
            ),
            // CR 603.7a + CR 500.6: "at the beginning of that combat" names the
            // combat phase the preceding instruction added (Moraug, Fury of
            // Akoum; World at War; Swinging Ship). That combat need not be the
            // next one (CR 500.8: it follows its anchor, and the most recently
            // created phase occurs first), so the condition names the added
            // phase itself; `entry` is bound at creation.
            value(
                DelayedTriggerCondition::AtBeginningOfAddedPhase {
                    phase: Phase::BeginCombat,
                    entry: None,
                },
                tag("at the beginning of that combat, "),
            ),
            // CR 511.2 + CR 603.7b: "At this turn's next end of combat" is bounded to its
            // turn, so a delayed ability created after the turn's last end of combat lapses
            // at cleanup unfired. It waits for a later combat this turn (CR 500.8).
            // Covers Triton Tactics, Glyph of Doom, Gaze of the Gorgon and
            // Venomous Breath.
            value(
                DelayedTriggerCondition::WhenNextEvent {
                    trigger: Box::new(
                        crate::types::ability::TriggerDefinition::new(
                            crate::types::triggers::TriggerMode::Phase,
                        )
                        .phase(Phase::EndCombat),
                    ),
                    or_trigger: None,
                    lifetime: crate::types::ability::DelayedTriggerLifetime::ThisTurn,
                },
                tag("at this turn's next end of combat, "),
            ),
            // CR 511.2 + CR 603.7a: bare "at end of combat, …" prefix — the
            // companion of the existing suffix arm in `strip_temporal_suffix`.
            // An attack/combat trigger whose effect body is deferred to the
            // end-of-combat step (Fortune, Loyal Steed: "Whenever Fortune
            // attacks while saddled, at end of combat, exile it and …").
            value(
                DelayedTriggerCondition::AtNextPhase {
                    phase: Phase::EndCombat,
                },
                tag("at end of combat, "),
            ),
            // CR 514.3a + CR 603.7a: "at the beginning of the next cleanup step, "
            value(
                DelayedTriggerCondition::AtNextPhase {
                    phase: Phase::Cleanup,
                },
                tag("at the beginning of the next cleanup step, "),
            ),
            // CR 603.7a + CR 701.31 + CR 901.11: inline delayed triggered ability
            // keyed to any planeswalk ("When a player planeswalks, …"). Mirrors The
            // Pandorica's `WhenNextEvent { Untaps, or LeavesBattlefield, Persistent }`
            // delayed trigger, differing only in the trigger event.
            // `Persistent` (CR 603.7b): no stated duration → survives across turns
            // until the next planeswalk. The stripped body ("those permanents phase
            // in") then parses to `Effect::PhaseIn { target: ParentTarget }`, and the
            // chosen permanents are frozen into `ability.targets` at delayed-trigger
            // creation by the existing `parent_target_snapshot` path.
            value(
                DelayedTriggerCondition::WhenNextEvent {
                    trigger: Box::new(crate::types::ability::TriggerDefinition::new(
                        crate::types::triggers::TriggerMode::Planeswalked {
                            role: crate::types::triggers::PlaneswalkRole::Any,
                        },
                    )),
                    or_trigger: None,
                    lifetime: crate::types::ability::DelayedTriggerLifetime::Persistent,
                },
                tag("when a player planeswalks, "),
            ),
        ))
        .parse(i)
    }) {
        return (rest, Some(condition));
    }
    (text, None)
}

/// CR 115.1 + CR 601.2c: Extract the announced target-set spec from counter-placement text.
/// Recovers "counter(s) on [each of ]any number of [other|another] target …" (`unlimited(0)`)
/// and "counter(s) on [each of ]up to N [other|another] target …" (`up_to(N)`) through
/// `strip_optional_target_prefix`, and "counter(s) on each of <N|X> target …" (`exact(N)`),
/// then falls back to the article-less
/// "counter(s) on [each of ]up to N <noun>" markers (`up_to(N)`).
/// Used as a post-parse fixup when the AST→Effect lowering loses multi_target info.
pub(super) fn extract_put_counter_multi_target(text: &str) -> Option<MultiTargetSpec> {
    let lower = text.to_lowercase();
    // CR 115.1 + CR 601.2c: recover the announced target-set spec for
    // "counter(s) on [each of ]<quantifier> target …" through the single quantifier
    // authority; article-less "up to N <noun>" forms fall through to the markers below.
    if let Some(spec) = nom_primitives::scan_at_word_boundaries(lower.as_str(), |input| {
        let (after_on, (_, each_of)) = (
            alt((
                tag::<_, _, OracleError<'_>>("counters on "),
                tag("counter on "),
            )),
            opt(tag("each of ")),
        )
            .parse(input)?;
        match strip_optional_target_prefix(after_on) {
            (rest, Some(spec)) => Ok((rest, spec)),
            // CR 115.1a + CR 601.2c:
            // "[each of ]one or two target …" / "[each of ]one, two, or three
            // target …" announce a bounded target set (Predictive
            // Preparations). The stem recognition is `parse_bounded_target_cardinality`,
            // the single authority shared with the damage grammar; the "target …"
            // span stays unconsumed for the downstream target parse. min is 1, so
            // CR 115.6 (zero-target legality) does not apply.
            (_, None) => {
                if let Ok((after_ws, (spec, _, _))) = (
                    parse_bounded_target_cardinality,
                    multispace1,
                    peek(alt((
                        tag("target "),
                        tag("other target "),
                        tag("another target "),
                    ))),
                )
                    .parse(after_on)
                {
                    return Ok((after_ws, spec));
                }
                // CR 601.2c + CR 115.3: "each of <N|X> target …" announces exactly N different
                // targets for the one instance of "target"; X comes from the cost (CR 107.3a).
                if each_of.is_some() {
                    let (rest, count) = terminated(
                        parse_multi_target_count_expr,
                        (multispace1, peek(tag("target"))),
                    )
                    .parse(after_on)?;
                    Ok((rest, MultiTargetSpec::exact(count)))
                } else {
                    Err(oracle_err(input))
                }
            }
        }
    }) {
        return Some(spec);
    }
    let after = [
        "counter on up to ",
        "counters on up to ",
        "counter on each of up to ",
        "counters on each of up to ",
    ]
    .into_iter()
    .find_map(|marker| strip_after(&lower, marker))?;
    let (_, max) = parse_multi_target_count_expr(after).ok()?;
    Some(MultiTargetSpec::up_to(max))
}

/// CR 601.2c + CR 115.1a / CR 115.1c / CR 115.1d: Recover the announced exact
/// target count from a targeted imperative spell, activated ability, or triggered ability.
pub(crate) fn extract_exact_target_multi_target(text: &str) -> Option<MultiTargetSpec> {
    let lower = text.to_lowercase();
    let (after_verb, ()) = parse_required_target_count_verb(&lower).ok()?;
    let (count, _) = strip_exact_target_prefix(after_verb)?;
    Some(MultiTargetSpec::exact(count))
}

/// CR 601.2c + CR 115.1a / CR 115.1c / CR 115.1d: Recover bounded announced
/// target counts from imperative spell, activated-ability, or triggered-ability text
/// where the verb precedes the count phrase — "return one or two target permanent
/// cards from your graveyard" (Trystan's Command mode 2), or "put one, two, or three
/// target creature cards" (Aberrant Return). The targeted-action parser strips the
/// count via `parse_target` but does not attach `MultiTargetSpec`.
pub(crate) fn extract_bounded_target_multi_target(text: &str) -> Option<MultiTargetSpec> {
    let lower = text.to_lowercase();
    let (_, (_, spec, _)) = (
        parse_required_target_count_verb,
        parse_bounded_target_cardinality,
        tag::<_, _, OracleError<'_>>(" target "),
    )
        .parse(lower.as_str())
        .ok()?;
    Some(spec)
}

/// CR 115.1 + CR 115.6 + CR 601.2c + CR 602.2b + CR 603.3d: Detect a clause
/// whose printed "up to N target …" / "any number of target …" quantifier
/// governs the clause's FIRST target phrase, wherever that phrase sits. The
/// spell/ability still requires targets (CR 115.6) while allowing zero to be
/// chosen, so the recovered `MultiTargetSpec` has a fixed minimum of zero.
///
/// Detection is a two-offset match over masked, lowercased text:
/// - P1 first-target-phrase: the first word-boundary occurrence of a target
///   article (`target ` / `other target ` / `another target `) is at byte
///   offset `first_target`.
/// - P2 quantifier governs that phrase: `strip_optional_target_prefix` — the
///   single authority for the optional-count vocabulary — matches at a word
///   boundary, and the article it leaves behind starts at the SAME offset. A
///   quantifier that governs anything else (a resource count, a later
///   conjunct, an earlier mandatory phrase, a quoted granted ability) therefore
///   declines.
///
/// Both scans use `nom_primitives::scan_preceded`; double-quoted spans are
/// masked first with `nom_primitives::mask_double_quoted_spans_preserving_len`
/// (byte-length preserving, so the offsets stay valid). An unterminated quote
/// passes the remainder through unchanged — a malformed quoted "up to one
/// target" is accepted as visible text; no corpus card has one.
///
/// Capacity exclusions: `Counter`, `Attach`, `CopySpell`, `BecomeCopy`,
/// `MoveCounters` and `Transform` decline. `MoveCounters` gets its recipient
/// quantifier from the counter AST (bullet below). The other effects
/// have no safe representation for a declined optional target yet (the resolver
/// errors, acts on the wrong object, or a later stage drops the spec), so keep
/// base behavior until the effect grows the capability.
/// - `Counter` has no field for the announced count, so "counter up to N
///   target …" cannot carry the spec (Double Negative, Katara's Reversal, Repel
///   Intruders, Repulsive Mutation, Tishana's Tidebinder).
/// - `Attach` prints a target phrase for its HOST operand and/or its ATTACHMENT
///   operand; the host frame is captured separately by the typed host capture in
///   `imperative.rs`, and writing the host's "up to one" into
///   `clause.multi_target` would bind the wrong operand (Luxior, Ignited; The
///   Aetherspark; Sting, Bilbo's Sword).
/// - `CopySpell` copies one object and a zero-target decline would copy the top
///   of the stack instead (Display of Power).
/// - `BecomeCopy` errors `MissingParam` on a declined copy source (Fleeting
///   Reflection).
/// - `MoveCounters` gets its recipient quantifier from
///   `counter_recipient_quantifier`, which `try_parse_move_counters` applies and
///   the counter AST carries onto the clause (Heroic Sacrifice). The engine's
///   `MoveCounters` target-slot arms read `targeting_is_optional()`. The generic
///   detector leaves that quantifier to the counter AST.
/// - `Transform` cannot tell a declined DECLARED target from its printed
///   no-target self-transform: `transform_effect::resolve` maps an empty subject
///   list to `ability.source_id` (`[] => source_id`), so "Transform up to one
///   target Werewolf you control" (Waxing Moon) transforms the SOURCE on a
///   decline and the error aborts the rest of the chain, losing the trample
///   sibling. Follow-up: `transform_effect::resolve` must no-op on a declined
///   declared optional target instead of falling through to `source_id`, then
///   lift the exclusion.
///
/// Follow-ups (the reason each capacity exclusion is temporary): `become_copy.rs`
/// already honours `multi_target` in its slot path, but its resolver needs an
/// explicit empty-source no-op instead of `MissingParam` (`become_copy.rs:64-74`);
/// `copy_spell.rs` needs an explicit zero-target decline; and the
/// `Transform` follow-up named above.
///
/// The write-side guards (no existing authority, announced non-context target)
/// live in [`apply_optional_target_fixup`], the single clause-level caller. The
/// compound producers that discard a sub-clause's spec (damage-compound copy,
/// damage-chain segment, compound-shuffle operand) call this detector directly
/// on the sub-clause text.
pub(crate) fn extract_optional_target_multi_target(
    text: &str,
    effect: &Effect,
) -> Option<MultiTargetSpec> {
    if matches!(
        effect,
        Effect::Counter { .. }
            | Effect::Attach { .. }
            | Effect::CopySpell { .. }
            | Effect::BecomeCopy { .. }
            | Effect::MoveCounters { .. }
            | Effect::Transform { .. }
    ) {
        return None;
    }
    first_target_optional_count(text)
}

/// CR 115.6 + CR 601.2c: the optional count ("up to N", "any number of") that
/// governs the FIRST target phrase in `text`, whatever the effect. A quantifier
/// on a later target phrase ("2 damage to target opponent and 2 damage to up to
/// one target creature") declines. The effect-kind gate lives in
/// [`extract_optional_target_multi_target`].
pub(crate) fn first_target_optional_count(text: &str) -> Option<MultiTargetSpec> {
    let masked = nom_primitives::mask_double_quoted_spans_preserving_len(text);
    let lower = masked.to_ascii_lowercase();
    let (before, (), _) = nom_primitives::scan_preceded(lower.as_str(), |input| {
        value(
            (),
            alt((
                tag::<_, _, OracleError<'_>>("target "),
                tag("other target "),
                tag("another target "),
            )),
        )
        .parse(input)
    })?;
    let first_target = before.len();
    let (_, spec, rest) =
        nom_primitives::scan_preceded(lower.as_str(), |input| match strip_optional_target_prefix(
            input,
        ) {
            (rest, Some(spec)) => Ok((rest, spec)),
            _ => Err(oracle_err(input)),
        })?;
    (lower.len() - rest.len() == first_target).then_some(spec)
}

/// CR 115.6 + CR 601.2c: whether the printed text carries an optional-count
/// quantifier ("up to N", "any number of") in front of any target phrase,
/// independent of the effect kind. `extract_optional_target_multi_target`
/// declines the effects that cannot represent a declined optional target
/// (`Counter`, `Attach`, …), so `ParsedEffectClause::multi_target` is `None`
/// for them even though zero targets is legal; a caller that must know whether
/// the target is optional reads this instead of the stamped field. Shares
/// `strip_optional_target_prefix` with the stamping path, so the two cannot
/// disagree about what counts as a quantifier.
pub(crate) fn text_declares_optional_target_count(text: &str) -> bool {
    let masked = nom_primitives::mask_double_quoted_spans_preserving_len(text);
    let lower = masked.to_ascii_lowercase();
    nom_primitives::scan_preceded(lower.as_str(), |input| {
        match strip_optional_target_prefix(input) {
            (rest, Some(spec)) => Ok((rest, spec)),
            _ => Err(oracle_err(input)),
        }
    })
    .is_some()
}

/// CR 115.1 + CR 115.6 + CR 601.2c + CR 602.2b + CR 603.3d: The single
/// clause-level owner of the optional target-count fixup.
///
/// Called from `lower_clause_ast` — the `Imperative` arm, the
/// `SubjectPredicate` arm (with `original_clause`, the text this clause was
/// asked to lower), and the recursive `Conditional` body — after the clause's
/// own effect lowering has settled. One other direct caller exists:
/// `try_parse_for_each_effect` in `oracle_effect/mod.rs`, the for-each numeric
/// producer, which lowers its base effect without going through the clause
/// junction and so must make the same call. The clause fragment, not the
/// enclosing chunk, is authoritative here: every sticky multi-sentence chunk
/// the chunker can produce is claimed by an earlier parser before the generic
/// tail, so the chunk this fixup owns is single-sentence on every measured
/// route.
///
/// Guards:
/// - P5 write gate: an existing `multi_target` is never overridden. Typed specs
///   set by the clause's own parser (e.g. the distribution family's finite
///   `{0,3}`) and the `refine_put_at_library_position` spec both win.
/// - The effect must surface an announced target: `Effect::target_filter()` is
///   `Some` and is not a context reference. A SelfRef/`ParentTarget` body has
///   no target phrase the quantifier could govern.
/// - The surfaced slot must not be the untyped `TargetFilter::Any`: that means
///   the clause's lowering dropped the printed object type, so an announced
///   count on it would be inert (Razorgrass Invoker's subject `Pump`).
///   `EachSourceDealsDamage` is the one live carve-out: its untyped recipient
///   is the printed one ("any target", CR 115.4), so it keeps the spec.
/// - `extract_optional_target_multi_target` declines the effects that cannot
///   yet represent a declined optional target (`Counter`, `Attach`,
///   `CopySpell`, `BecomeCopy`, `MoveCounters`, `Transform`),
///   keeping their base behavior.
///
/// This function never writes `optional_targeting`; that flag belongs to the
/// Attach HOST frame captured in `imperative.rs`, and non-Attach clauses are
/// already optional through the min-0 `multi_target`
/// (`ResolvedAbility::targeting_is_optional`, CR 601.2c).
pub(crate) fn apply_optional_target_fixup(clause: &mut ParsedEffectClause, clause_text: &str) {
    if clause.multi_target.is_some() {
        return;
    }
    let Some(filter) = clause.effect.target_filter() else {
        return;
    };
    if filter.is_context_ref() {
        return;
    }
    // CR 115.1 + CR 115.4 + CR 601.2c: an untyped `Any` slot cannot carry the
    // announced count — the lowering dropped the printed object type, so the
    // slot would offer every target while the effect still reads its own
    // referent (Razorgrass Invoker's subject `Pump`). `EachSourceDealsDamage`
    // keeps the spec: "any target" is a printed untyped recipient. Mirrors the
    // untyped-slot guard in the multi-slot splitter (`multi_target_list.rs`).
    if filter == &TargetFilter::Any
        && !matches!(clause.effect, Effect::EachSourceDealsDamage { .. })
    {
        return;
    }
    let Some(spec) = extract_optional_target_multi_target(clause_text, &clause.effect) else {
        return;
    };
    clause.multi_target = Some(spec);
}

/// CR 115.1d: Recover "verb up to N <filter>" when the phrase omits the word
/// "target" — "untap up to five lands" (Peregrine Drake). Delegates to
/// `strip_any_number_quantifier`, which is the single authority for that shape.
pub(crate) fn extract_verb_up_to_multi_target(text: &str) -> Option<MultiTargetSpec> {
    let (_, multi_target) = strip_any_number_quantifier(text);
    multi_target
}

/// CR 115.1: the "controlled by different players" target-set constraint phrase.
/// Single source of truth shared by the detector
/// (`parse_controlled_by_different_players_target_constraint`) and the per-slot
/// stripper (`strip_controlled_by_different_players` →
/// `try_parse_exchange_control_targets`).
pub(crate) const CONTROLLED_BY_DIFFERENT_PLAYERS: &str = " controlled by different players";
pub(crate) const CONTROLLED_BY_SAME_PLAYER: &str = " controlled by the same player";

/// Locate the `CONTROLLED_BY_DIFFERENT_PLAYERS` constraint with a `take_until`
/// combinator and return the span BEFORE it (trimmed). Returns `None` when the
/// constraint is absent, so callers keep the original span. Composed from the
/// shared constraint phrase so the detector and the stripper can never drift.
pub(crate) fn strip_controlled_by_different_players(span: &str) -> Option<&str> {
    take_until::<_, _, OracleError<'_>>(CONTROLLED_BY_DIFFERENT_PLAYERS)
        .parse(span)
        .ok()
        .map(|(_, before)| before.trim_end())
}

pub(super) fn parse_controlled_by_different_players_target_constraint(text: &str) -> bool {
    let lower = text.to_lowercase();
    let mut parser = preceded(
        take_until::<_, _, OracleError<'_>>(CONTROLLED_BY_DIFFERENT_PLAYERS),
        tag(CONTROLLED_BY_DIFFERENT_PLAYERS),
    );
    parser.parse(lower.as_str()).is_ok()
}

pub(super) fn parse_controlled_by_same_player_target_constraint(text: &str) -> bool {
    let lower = text.to_lowercase();
    let mut parser = preceded(
        take_until::<_, _, OracleError<'_>>(CONTROLLED_BY_SAME_PLAYER),
        tag(CONTROLLED_BY_SAME_PLAYER),
    );
    parser.parse(lower.as_str()).is_ok()
}

/// CR 115.1 + CR 601.2c + CR 400.1: Detect target-set constraints that require
/// all chosen objects to come from one player's zone pile, currently the printed
/// "from a single graveyard" class.
pub(super) fn parse_same_zone_owner_target_constraint(
    text: &str,
) -> Option<TargetSelectionConstraint> {
    let lower = text.to_lowercase();
    let mut parser = preceded(
        take_until::<_, _, OracleError<'_>>("from a single graveyard"),
        tag("from a single graveyard"),
    );
    parser
        .parse(lower.as_str())
        .ok()
        .map(|_| TargetSelectionConstraint::SameZoneOwner {
            zone: Zone::Graveyard,
        })
}

/// CR 202.3 + CR 115.1: Detect a "with total mana value <N|X> or less" target-set
/// constraint anywhere in the clause and build the typed
/// `TargetSelectionConstraint::TotalManaValue`. Literal numbers stay fixed;
/// X remains a variable placeholder for the where-X form (Ancient Brass Dragon)
/// so `apply_where_x_*` later rebinds it to the die-result `EventContextAmount`.
///
/// Target side accepts only the "or less" (LE) comparator — see
/// `validate_target_constraints` / the parser strip in `oracle_effect/mod.rs`
/// for why GE is never emitted for targeting.
pub(super) fn parse_total_mana_value_target_constraint(
    text: &str,
) -> Option<TargetSelectionConstraint> {
    let lower = text.to_lowercase();
    let (_, (value, comparator), _) = nom_primitives::scan_preceded(lower.as_str(), |input| {
        preceded(
            tag::<_, _, OracleError<'_>>("with total mana value "),
            (
                nom_quantity::parse_quantity_expr_number,
                alt((
                    value(Comparator::LE, tag(" or less")),
                    value(Comparator::GE, tag(" or greater")),
                )),
            ),
        )
        .parse(input)
    })?;
    if comparator != Comparator::LE {
        return None;
    }
    Some(TargetSelectionConstraint::TotalManaValue {
        comparator: Comparator::LE,
        value,
    })
}

pub(super) fn extract_deal_damage_multi_target(text: &str) -> Option<MultiTargetSpec> {
    let lower = text.to_lowercase();
    let after_each_of = strip_after(&lower, "damage to each of ")?;
    if let Some((remainder, spec)) = strip_bounded_targets_placeholder(after_each_of) {
        if remainder.is_empty() {
            return Some(spec);
        }
    }
    let (_, multi_target) = strip_optional_target_prefix(after_each_of);
    multi_target
}

/// CR 115.1d + CR 613.4d: Recover the `MultiTargetSpec` for the prepositional
/// SwitchPT form ("switch the power and toughness of <subject>"). The
/// imperative parser strips "each of" and the optional-target quantifier so
/// `parse_target` sees a bare target phrase; this helper rebuilds the spec from
/// the original text via `strip_optional_target_prefix` after the verb prefix
/// and optional `each of`. Mirrors `extract_double_counter_multi_target` — the
/// only axis of variation is the verb prefix.
pub(super) fn extract_switch_pt_multi_target(text: &str) -> Option<MultiTargetSpec> {
    let lower = text.to_lowercase();
    let (_, target_text) = preceded(
        tag::<_, _, OracleError<'_>>("switch the power and toughness of "),
        rest,
    )
    .parse(lower.as_str())
    .ok()?;
    // The distribution prefix "each of " is optional ("switch ... of each of
    // any number of target creatures" vs "switch ... of any number of target
    // creatures"); both surface the same MultiTargetSpec.
    let after_each_of = tag::<_, _, OracleError<'_>>("each of ")
        .parse(target_text)
        .map(|(rest, _)| rest)
        .unwrap_or(target_text);
    let (_, multi_target) = strip_optional_target_prefix(after_each_of);
    multi_target
}

pub(super) fn extract_double_counter_multi_target(text: &str) -> Option<MultiTargetSpec> {
    let lower = text.to_lowercase();
    // CR 701.10e (#5247): "double the number of <descriptor> counter(s) on
    // <target>" — the descriptor is either "each kind of" or a TYPED counter
    // ("+1/+1 counters", "charge counters", …). Consume the descriptor up to the
    // "counter(s) on " that introduces the target, so a typed counter surfaces
    // the same `MultiTargetSpec` as the "each kind of" form. Without this, Kinetic
    // Ooze ("double the number of +1/+1 counters on any number of other target
    // creatures") drops its "any number of … target creatures" bound and binds a
    // single required target — the ETB then panics with "Unused selected target
    // slots" (p0). The singular "counter on" arm preserves the "each kind of
    // counter on" form unchanged.
    let (target_text, _) = preceded(
        tag::<_, _, OracleError<'_>>("double the number of "),
        alt((
            (
                take_until::<_, _, OracleError<'_>>(" counters on "),
                tag(" counters on "),
            ),
            (
                take_until::<_, _, OracleError<'_>>(" counter on "),
                tag(" counter on "),
            ),
        )),
    )
    .parse(lower.as_str())
    .ok()?;
    let (_, multi_target) = strip_optional_target_prefix(target_text);
    multi_target
}

/// CR 115.1d + CR 122.1: Recover `MultiTargetSpec` for "remove … from each of
/// any number of <type>". The imperative parser strips the distribution prefix
/// so `parse_type_phrase_folding` sees a bare filter; rebuild the spec from the
/// original text (parallel to `extract_switch_pt_multi_target`).
pub(super) fn extract_remove_counter_multi_target(text: &str) -> Option<MultiTargetSpec> {
    let lower = text.to_lowercase();
    if strip_after(&lower, "from each of any number of ").is_some() {
        return Some(MultiTargetSpec::unlimited(0));
    }
    None
}

/// CR 115.4 + CR 115.1a: The noun class of a "to each of ⟨count⟩ ⟨noun⟩" head.
///
/// Not a `bool`: the two arms are different rules with different downstream
/// handling. CR 115.4 gives a bare plural "two targets" the damage target class
/// (creature, player, planeswalker, or battle) ⇒ `TargetFilter::Any`, while
/// CR 115.1a's "two target ⟨type⟩" defers to `parse_target_with_ctx` for the
/// printed filter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EachOfTargetNoun {
    /// Bare plural `targets` — CONSUMED by the combinator; the caller supplies
    /// `TargetFilter::Any` itself.
    AnyTargets,
    /// Bare plural `other targets` — CONSUMED; any target other than the ones
    /// already announced for this spell or ability (CR 115.3).
    AnyOtherTargets,
    /// `[other |another ]target ⟨type⟩` — NOT consumed; `parse_target_with_ctx`
    /// needs the full phrase including the `target ` article.
    Typed,
}

/// CR 601.2c: Bounded announced count ("one or two", "one, two, or three").
/// Composes the trailing noun off `BOUNDED_TARGET_CARDINALITIES` exactly as
/// that constant's doc comment prescribes, so a future cardinality is added in
/// one place.
pub(crate) fn parse_bounded_target_cardinality(input: &str) -> OracleResult<'_, MultiTargetSpec> {
    for &(stem, min, max) in BOUNDED_TARGET_CARDINALITIES {
        if let Ok((rest, _)) = tag::<_, _, OracleError<'_>>(stem).parse(input) {
            return Ok((rest, MultiTargetSpec::fixed(min, max)));
        }
    }
    Err(oracle_err(input))
}

/// CR 601.2c: Optional announced count ("up to two", "up to X"). The count
/// vocabulary is delegated to `parse_multi_target_count_expr`, the single
/// authority for digits/English numerals/`x`/dynamic quantities.
fn parse_optional_target_cardinality(input: &str) -> OracleResult<'_, MultiTargetSpec> {
    map(
        preceded(tag("up to "), parse_multi_target_count_expr),
        MultiTargetSpec::up_to,
    )
    .parse(input)
}

/// CR 601.2c: Exact announced count ("two", "X"). "Once the number of targets
/// the spell has is determined, that number doesn't change."
fn parse_exact_target_cardinality(input: &str) -> OracleResult<'_, MultiTargetSpec> {
    map(parse_multi_target_count_expr, MultiTargetSpec::exact).parse(input)
}

/// CR 115.4 + CR 115.1a: The noun following the announced count.
///
/// The bare-plural arm is fenced with `not(satisfy(char::is_alphanumeric))` so
/// `targets` never matches inside a longer word — the same in-file form as the
/// `" tapped"` fence below. `not` never consumes, so no `peek` wrapper is
/// needed, and `satisfy` errors on empty input, so end-of-input is covered
/// without an `eof` arm.
///
/// The typed arm is `peek`-only: `parse_target_with_ctx` must still see the
/// `target `/`other target `/`another target ` article. `other`/`another` is a
/// lexical modifier here, and `FilterProp::Another` is applied downstream by
/// `parse_target_with_ctx` — the same grandfathered handling as
/// `strip_optional_target_prefix`. The bare-plural `other targets` arm
/// (Drakuseth's "up to two other targets") consumes the noun too; its caller
/// supplies `FilterProp::OtherThanEarlierTargets` (other than the earlier
/// targets; the source stays legal).
fn parse_each_of_target_noun(input: &str) -> OracleResult<'_, EachOfTargetNoun> {
    alt((
        value(
            EachOfTargetNoun::AnyTargets,
            terminated(tag("targets"), not(satisfy(char::is_alphanumeric))),
        ),
        value(
            EachOfTargetNoun::AnyOtherTargets,
            terminated(tag("other targets"), not(satisfy(char::is_alphanumeric))),
        ),
        value(
            EachOfTargetNoun::Typed,
            peek(alt((
                tag("target "),
                tag("other target "),
                tag("another target "),
            ))),
        ),
    ))
    .parse(input)
}

/// CR 601.2c + CR 115.4: The parameterized "⟨cardinality⟩ ⟨noun⟩" head that
/// follows "to each of ". Spans the cardinality × noun matrix (bounded /
/// optional / exact × bare-plural / typed) that two single-leaf strippers
/// previously covered one cell each.
///
/// `other` on the BARE-PLURAL arm ("each of up to two other targets",
/// Drakuseth, Maw of Flames) keeps its CR 115.3 cross-slot distinctness through
/// `FilterProp::OtherThanEarlierTargets` on an untyped filter,
/// which target selection already enforces against earlier announced targets.
///
/// Each `alt` arm is a COMPLETE `(cardinality, multispace1, noun)` tuple so a
/// noun failure backtracks the whole arm: `"one or two targets"` would
/// otherwise have its leading `"one"` eaten by the exact arm. Bounded runs
/// first as defence in depth; the tuple shape is what makes the ordering
/// non-load-bearing.
///
/// Returns the ORIGINAL-CASE remainder so `parse_target_with_ctx` still sees
/// printed casing.
fn parse_each_of_target_distribution(
    after_each_of: &str,
) -> Option<(MultiTargetSpec, EachOfTargetNoun, &str)> {
    let lower = after_each_of.to_ascii_lowercase();
    let ((spec, noun), remainder) = nom_on_lower(after_each_of, lower.as_str(), |input| {
        map(
            alt((
                (
                    parse_bounded_target_cardinality,
                    multispace1,
                    parse_each_of_target_noun,
                ),
                (
                    parse_optional_target_cardinality,
                    multispace1,
                    parse_each_of_target_noun,
                ),
                (
                    parse_exact_target_cardinality,
                    multispace1,
                    parse_each_of_target_noun,
                ),
            )),
            |(spec, _, noun)| (spec, noun),
        )
        .parse(input)
    })?;
    // Return the remainder UNTRIMMED. A leading space is the compound-boundary
    // marker every consumer of `try_parse_damage_with_remainder` keys on —
    // `try_split_damage_compound` matches `tag(" and ")` and explicitly does not
    // trim. Only the typed arm needs a phrase starting at `target `, so it trims
    // at its own call site.
    Some((spec, noun, remainder))
}

/// CR 601.2c + CR 115.4: "⟨source⟩ deals N damage to each of ⟨count⟩ ⟨noun⟩".
///
/// CR 601.2c fixes the announced target COUNT; CR 115.4 fixes the target CLASS
/// for the bare-plural noun (creature, player, planeswalker, or battle). The
/// count is recorded on `ctx.pending_damage_multi_target` so the filter and the
/// count come from ONE parse rather than from a second text scan that can
/// disagree with it.
pub(super) fn parse_each_of_up_to_damage_target<'a>(
    target_phrase: &'a str,
    ctx: &mut ParseContext,
) -> Option<(TargetFilter, &'a str)> {
    let lower = target_phrase.to_lowercase();
    let (after_each_of_lower, _) = tag::<_, _, OracleError<'_>>("each of ")
        .parse(lower.as_str())
        .ok()?;
    let consumed = lower.len() - after_each_of_lower.len();
    let after_each_of = &target_phrase[consumed..];
    let (spec, noun, remainder) = parse_each_of_target_distribution(after_each_of)?;
    ctx.pending_damage_multi_target = Some(spec);
    Some(match noun {
        EachOfTargetNoun::AnyTargets => (TargetFilter::Any, remainder),
        // CR 115.3 + CR 601.2c: "other" excludes the targets announced
        // before this one, and nothing else: the source stays a legal target.
        EachOfTargetNoun::AnyOtherTargets => (
            TargetFilter::Typed(
                TypedFilter::default().properties(vec![FilterProp::OtherThanEarlierTargets]),
            ),
            remainder,
        ),
        EachOfTargetNoun::Typed => {
            // Only this arm trims: `parse_target_with_ctx` must see a phrase
            // starting at `target `/`other target `/`another target `.
            let (target, rest) = parse_target_with_ctx(remainder.trim_start(), ctx);
            refine_damage_target_remainder(target, rest)
        }
    })
}

/// Verbs where "any number of" / "up to N" modifies the target set (CR 115.1d),
/// not a resource count (counters, life, etc.).
///
/// `sacrifice` is intentionally excluded: per CR 701.21a a player sacrifices
/// their own permanents by choice during resolution — sacrifice never targets.
/// "Sacrifice any number of <filter>" is a variable-count choice resolved via
/// `EffectZoneChoice` (CR 107.1c), modeled as `Effect::Sacrifice { count:
/// UpTo(ObjectCount), min_count: 0 }` by `parse_one_or_more_sacrifice` — not a
/// `MultiTargetSpec`. Routing it through this list would strip the quantifier
/// and collapse the count to a fixed 1 (issue #458).
/// `put` is intentionally absent; see `REQUIRED_TARGET_COUNT_ONLY_VERBS`.
const MULTI_TARGET_VERBS: &[&str] = &[
    "exile", "tap", "untap", "goad", "detain", "return", "destroy", "choose",
];

/// CR 601.2c + CR 115.1a: Verbs admitted ONLY to the required announced-count
/// extractors (`extract_exact_target_multi_target`,
/// `extract_bounded_target_multi_target`). "put" stays out of
/// `MULTI_TARGET_VERBS` because that list also drives `strip_any_number_quantifier`
/// (and through it `extract_verb_up_to_multi_target`), which strips an UNGUARDED
/// "up to N" / "any number of" — a resource or resolution-choice count on "put"
/// ("put up to three +1/+1 counters …", "put any number of land cards from your
/// hand …"). Both required-count extractors demand the "target" article directly
/// after the count, so "put two +1/+1 counters on target creature" never reads as
/// a target count. The optional "put up to N target …" form is not admitted: put
/// already carries that cardinality on its own channel (`ChangeZone.up_to` /
/// `choice_count` from `parse_put_ast`).
const REQUIRED_TARGET_COUNT_ONLY_VERBS: &[&str] = &["put"];

/// CR 601.2c: the imperative verb (and its trailing space) opening a clause whose
/// required announced target count is recovered post-parse — every
/// `MULTI_TARGET_VERBS` verb plus `REQUIRED_TARGET_COUNT_ONLY_VERBS`.
fn parse_required_target_count_verb(input: &str) -> OracleResult<'_, ()> {
    for &verb in MULTI_TARGET_VERBS
        .iter()
        .chain(REQUIRED_TARGET_COUNT_ONLY_VERBS)
    {
        if let Ok((rest, _)) = terminated(tag::<_, _, OracleError<'_>>(verb), tag(" ")).parse(input)
        {
            return Ok((rest, ()));
        }
    }
    Err(oracle_err(input))
}

/// CR 115.1d + CR 601.2d: The bounded target-cardinality lists. The stem carries
/// the bare `" or "` that enumerates a target COUNT, never a disjunction of two
/// clauses; each list carries its `(min, max)` count bounds. This is the single
/// authority for the vocabulary — the complete set measured against the full
/// pool (`AtomicCards.json`, 34,632 cards). Every consumer composes the trailing
/// noun it needs off the stem (`" targets"`, `" target "`, `" target"`) rather
/// than re-spelling the list, so a future cardinality ("one, two, three, or
/// four …") is added here once. Consumers: `strip_bounded_targets_placeholder`,
/// `strip_bounded_target_prefix`, `extract_bounded_target_multi_target`,
/// `subject::…each-of`, `oracle_target`'s
/// bare-count target arm, and the binary-choice splitter's divide/distribute
/// bail (which keys on this cardinality axis — shared by CR 601.2d's "damage or
/// counters" halves — rather than on a distribution verb).
pub(crate) const BOUNDED_TARGET_CARDINALITIES: &[(&str, usize, usize)] =
    &[("one or two", 1, 2), ("one, two, or three", 1, 3)];

/// CR 115.1c: true when `input` (already lowercase) opens with the article a
/// declared-target phrase needs — bare, or qualified by "other"/"another",
/// which belong to the qualifier's own filter rather than to the count. The
/// single authority for that article axis: the exact-count, "any number of"
/// and "up to N" quantifier arms all compose it instead of re-spelling the
/// article list, so a future qualifier is added here once.
fn followed_by_target_article(input: &str) -> bool {
    alt((
        tag::<_, _, OracleError<'_>>("target "),
        tag("target,"),
        tag("other target "),
        tag("another target "),
    ))
    .parse(input)
    .is_ok()
}

/// CR 115.1d + CR 601.2c: Strip exact target-count prefix before a targeted
/// phrase. "two target creatures" and "X target creatures" both set the exact
/// number of targets, unlike "up to X target creatures".
///
/// The prefix is matched case-insensitively because printed Oracle text carries
/// an uppercase `X` (Mass Manipulation: "Gain control of X target creatures
/// and/or planeswalkers"), and the verb branches dispatch on original-case
/// text. The returned remainder is sliced from `text`, so callers keep the
/// original casing. `to_ascii_lowercase` preserves byte length, which keeps the
/// consumed offset a valid boundary in `text`.
pub(crate) fn strip_exact_target_prefix(text: &str) -> Option<(QuantityExpr, &str)> {
    let lower = text.to_ascii_lowercase();
    let (rest, count) = parse_exact_target_count_expr(&lower).ok()?;
    let rest = rest.trim_start();
    if !followed_by_target_article(rest) {
        return None;
    }
    let consumed = lower.len() - rest.len();
    Some((count, &text[consumed..]))
}

fn parse_exact_target_count_expr(input: &str) -> OracleResult<'_, QuantityExpr> {
    alt((
        value(
            QuantityExpr::Ref {
                qty: QuantityRef::Variable {
                    name: "X".to_string(),
                },
            },
            tag("x"),
        ),
        value(QuantityExpr::Fixed { value: 1 }, tag("one ")),
        value(QuantityExpr::Fixed { value: 2 }, tag("two ")),
        value(QuantityExpr::Fixed { value: 3 }, tag("three ")),
        value(QuantityExpr::Fixed { value: 4 }, tag("four ")),
        value(QuantityExpr::Fixed { value: 5 }, tag("five ")),
        value(QuantityExpr::Fixed { value: 6 }, tag("six ")),
    ))
    .parse(input)
}

/// CR 115.1d: Bare target-count placeholders after "each of" — "one or two
/// targets" (Prismari Charm: "deals 1 damage to each of one or two targets").
/// Returns the unconsumed remainder and a bounded `MultiTargetSpec` with min ≥ 1.
fn strip_bounded_targets_placeholder(text: &str) -> Option<(&str, MultiTargetSpec)> {
    let lower = text.to_ascii_lowercase();
    for &(stem, min, max) in BOUNDED_TARGET_CARDINALITIES {
        if let Ok((rest, _)) =
            (tag::<_, _, OracleError<'_>>(stem), tag(" targets")).parse(lower.as_str())
        {
            let consumed = lower.len() - rest.len();
            return Some((
                text[consumed..].trim_start(),
                MultiTargetSpec::fixed(min, max),
            ));
        }
    }
    None
}

/// CR 115.1d: "one or two target X" / "one, two, or three target X" before a
/// targeted phrase (Electrolyze: "among one or two target creatures and/or
/// players").
fn strip_bounded_target_prefix(text: &str) -> Option<(&str, MultiTargetSpec)> {
    let lower = text.to_ascii_lowercase();
    for &(stem, min, max) in BOUNDED_TARGET_CARDINALITIES {
        if let Ok((rest, _)) =
            (tag::<_, _, OracleError<'_>>(stem), tag(" target ")).parse(lower.as_str())
        {
            let consumed = lower.len() - rest.len();
            return Some((
                text[consumed..].trim_start(),
                MultiTargetSpec::fixed(min, max),
            ));
        }
    }
    None
}

fn strip_distribute_among_target_quantifier<'a>(
    text: &'a str,
    pool: &QuantityExpr,
) -> (&'a str, Option<MultiTargetSpec>) {
    let target_lower = text.to_lowercase();
    if let Ok((rest, _)) =
        tag::<_, _, OracleError<'_>>("any number of ").parse(target_lower.as_str())
    {
        let skip = target_lower.len() - rest.len();
        return (&text[skip..], Some(multi_target_for_distribute_among(pool)));
    }
    if let Some((rest, spec)) = strip_bounded_targets_placeholder(text) {
        return (rest, Some(spec));
    }
    if let Some((rest, spec)) = strip_bounded_target_prefix(text) {
        return (rest, Some(spec));
    }
    strip_optional_target_prefix(text)
}

/// Strip optional target-count prefixes before a targeted phrase.
/// For spells, CR 115.1a + CR 115.6 + CR 601.2c: the caster announces
/// zero through the stated maximum legal targets as the spell is cast.
/// CR 115.1d + CR 603.3d: triggered abilities choose the same optional
/// target set after they are put on the stack.
pub(crate) fn strip_optional_target_prefix(text: &str) -> (&str, Option<MultiTargetSpec>) {
    let lower = text.to_ascii_lowercase();

    // CR 107.1c + CR 115.6: "any number of [other|another] target …" includes
    // zero and is legal with no chosen targets. Prefix match without the
    // article guard must not consume, and must not fall through to "up to".
    if let Ok((remainder, _)) = tag::<_, _, OracleError<'_>>("any number of ").parse(lower.as_str())
    {
        if followed_by_target_article(remainder) {
            let consumed = lower.len() - remainder.len();
            return (&text[consumed..], Some(MultiTargetSpec::unlimited(0)));
        }
        return (text, None);
    }

    // CR 115.1c + CR 115.6: an exact count before the target article
    // ("choose two target players") declares a fixed number of slots. The
    // count and the article are read through the SHARED exact-prefix
    // authority (`strip_exact_target_prefix`) and carried as
    // `MultiTargetSpec::exact`, so this arm cannot drift from the other
    // consumers of the same grammar. A variable count (X) stays out of this
    // optional-prefix axis and keeps the handling owned by the paths that
    // spell it (`oracle_target`'s filter-only X arm, the placement
    // cardinality and the targeted-verb recovery sites).
    if let Some((count @ QuantityExpr::Fixed { .. }, after_target)) =
        strip_exact_target_prefix(lower.as_str())
    {
        let consumed = lower.len() - after_target.len();
        let rest = text[consumed..].trim_start();
        return (rest, Some(MultiTargetSpec::exact(count)));
    }

    let Ok((after_up_to, _)) = tag::<_, _, OracleError<'_>>("up to ").parse(lower.as_str()) else {
        return (text, None);
    };
    let Ok((remainder, max)) = parse_multi_target_count_expr(after_up_to) else {
        return (text, None);
    };
    let consumed = lower.len() - remainder.len();
    let rest = text[consumed..].trim_start();
    if !followed_by_target_article(&rest.to_ascii_lowercase()) {
        return (text, None);
    }
    (rest, Some(MultiTargetSpec::up_to(max)))
}

pub(crate) fn parse_multi_target_count_expr(input: &str) -> OracleResult<'_, QuantityExpr> {
    alt((
        value(
            QuantityExpr::Ref {
                qty: QuantityRef::Variable {
                    name: "X".to_string(),
                },
            },
            tag("x"),
        ),
        nom_quantity::parse_quantity_expr_number,
        nom_quantity::parse_quantity,
    ))
    .parse(input)
}

/// CR 115.1d: Strip a leading "any number of "/"up to N " quantifier from
/// text that immediately follows a `MULTI_TARGET_VERBS` verb. Pure slice
/// arithmetic — the returned remainder is a true subslice of `after_verb`,
/// never a freshly-allocated string — so callers that must hand a remainder
/// back through an external input lifetime (e.g. `try_parse_verb_and_target`'s
/// `Option<(_, &'a str)>` return shape) can use it directly. Shared core for
/// `strip_any_number_quantifier` below, which additionally re-attaches the
/// verb prefix into a single owned string for its own (different) callers.
pub(super) fn strip_leading_quantifier(after_verb: &str) -> (&str, Option<MultiTargetSpec>) {
    let lower = after_verb.to_ascii_lowercase();
    if let Ok((rest, _)) = tag::<_, _, OracleError<'_>>("any number of ").parse(lower.as_str()) {
        let consumed = lower.len() - rest.len();
        return (&after_verb[consumed..], Some(MultiTargetSpec::unlimited(0)));
    }
    if let Ok((after_up_to, _)) = tag::<_, _, OracleError<'_>>("up to ").parse(lower.as_str()) {
        if let Ok((remainder, max)) = parse_multi_target_count_expr(after_up_to) {
            let consumed = lower.len() - remainder.len();
            return (
                after_verb[consumed..].trim_start(),
                Some(MultiTargetSpec::up_to(max)),
            );
        }
    }
    (after_verb, None)
}

/// CR 115.1d: Strip "any number of" or "up to N" quantifier from imperative text.
/// Only applies to verbs where the quantifier modifies target selection.
pub(super) fn strip_any_number_quantifier(text: &str) -> (String, Option<MultiTargetSpec>) {
    let lower = text.to_lowercase();
    let tp = TextPair::new(text, &lower);
    let verb = lower.split_whitespace().next().unwrap_or("");
    if !MULTI_TARGET_VERBS.contains(&verb) {
        return (text.to_string(), None);
    }

    let verb_end = lower.find(' ').map(|i| i + 1).unwrap_or(0);
    let (verb_tp, after_verb_tp) = tp.split_at(verb_end);

    let (rest, spec) = strip_leading_quantifier(after_verb_tp.original);
    match spec {
        Some(spec) => (format!("{}{}", verb_tp.original, rest), Some(spec)),
        None => (text.to_string(), None),
    }
}

/// Strip "to the battlefield [under X's control]" and similar destination phrases.
/// Returns the remaining target text and the destination zone (if battlefield).
/// Result of parsing a "return ... to <zone>" destination phrase.
pub(super) struct ReturnDestination {
    pub(super) zone: Zone,
    pub(super) transformed: bool,
    // CR 110.2a: the battlefield-entry control clause AS WRITTEN — raw syntax,
    // deliberately unbound. A destination stripper sees only the destination
    // phrase, never the moved object's filter or the enclosing `ParseContext`,
    // so it cannot resolve a third-person anaphor ("under their control")
    // without guessing. Binding happens at the caller via
    // `bind_control_clause`, where both are in scope. `None` means the effect
    // stated nothing otherwise (CR 110.2's default).
    pub(super) control: Option<ControlClausePossessor>,
    // CR 614.1: "tapped" — enters the battlefield tapped.
    pub(super) enter_tapped: bool,
    // CR 508.4: "tapped and attacking" — enters attacking.
    pub(super) enters_attacking: bool,
    // CR 122.1 + CR 122.6: Counters placed on the returned object as it enters.
    pub(super) enter_with_counters: Vec<(CounterType, QuantityExpr)>,
    // CR 708.2a + CR 708.3: "face down" — the object is turned face down before
    // it enters (CR 708.3). The default vanilla-2/2 profile is refined by a
    // trailing "It's a <type> ..." sentence (Yedora's "It's a Forest land.")
    // via the `FaceDownProfileSpec` continuation.
    pub(super) face_down: bool,
}

/// A single battlefield-entry rider parsed from the tail after the destination
/// phrase. Each variant is one independent flag; the scanner OR-accumulates a
/// sequence of them into [`BattlefieldRiders`].
#[derive(Clone, Copy)]
enum BattlefieldRider {
    // CR 614.1: enters the battlefield tapped.
    Tapped,
    // CR 708.2a + CR 708.3: turned face down before it enters.
    FaceDown,
    // CR 712.14a: put onto the battlefield "transformed" — enters with its
    // back face up.
    Transformed,
    // CR 508.4: enters tapped and attacking (attacking flag; the accompanying
    // "tapped" word, when present, is a separate `Tapped` rider).
    Attacking,
}

/// OR-accumulated battlefield-entry riders.
#[derive(Default, Clone, Copy)]
struct BattlefieldRiders {
    enter_tapped: bool,
    face_down: bool,
    transformed: bool,
    enters_attacking: bool,
}

/// Match a single battlefield-entry rider, preceded by an optional connector
/// (" and" / ","). The connector + rider are matched atomically: if no rider
/// follows the connector the `preceded` fails and consumes nothing (including
/// the connector), so a non-rider tail (", then exile it") stops the scan
/// cleanly. " tapped" carries a word-boundary guard so it does not match a
/// longer word with the same prefix.
fn parse_one_battlefield_rider(input: &str) -> OracleResult<'_, BattlefieldRider> {
    preceded(
        opt(alt((tag(" and"), tag(",")))),
        alt((
            // CR 508.4: "tapped and attacking" is the connector ("tapped" +
            // "and") feeding the `Attacking` rider on the next iteration; the
            // standalone words are matched here. " face down" before " tapped"
            // so the longer phrase wins when both could start a match.
            value(BattlefieldRider::FaceDown, tag(" face down")),
            value(
                BattlefieldRider::Tapped,
                terminated(tag(" tapped"), not(satisfy(|c: char| c.is_alphanumeric()))),
            ),
            value(BattlefieldRider::Transformed, tag(" transformed")),
            value(BattlefieldRider::Attacking, tag(" attacking")),
        )),
    )
    .parse(input)
}

/// Scan trailing battlefield-entry riders that may appear in any order after the
/// destination phrase ("to the battlefield under your control face down and
/// tapped"). The legacy destination table only encodes a fixed set of
/// contiguous rider permutations; this scanner picks up whatever riders the
/// table left on `after_destination`, OR-ing each into the flag accumulator.
/// Returns the unconsumed remainder and the accumulated riders.
///
/// CR 614.1 (tapped) + CR 708.3 (face down) + CR 712.14a (transformed) + CR
/// 508.4 (attacking) are all independent entry conditions, so order doesn't
/// matter.
fn strip_trailing_battlefield_riders(after_destination: &str) -> (&str, BattlefieldRiders) {
    let mut remaining = after_destination;
    let mut riders = BattlefieldRiders::default();
    while let Ok((rest, rider)) = parse_one_battlefield_rider(remaining) {
        match rider {
            BattlefieldRider::Tapped => riders.enter_tapped = true,
            BattlefieldRider::FaceDown => riders.face_down = true,
            BattlefieldRider::Transformed => riders.transformed = true,
            BattlefieldRider::Attacking => riders.enters_attacking = true,
        }
        remaining = rest;
    }
    (remaining, riders)
}

/// Detect "return ... to <zone>" destination phrase, including "transformed" flag.
/// Thin wrapper over [`strip_return_destination_ext_with_remainder`] for call sites
/// that discard the attach-host remainder (unit tests + legacy helpers).
#[allow(dead_code)] // exercised from `oracle_effect/tests.rs` (cfg(test) sibling)
pub(super) fn strip_return_destination_ext(text: &str) -> (&str, Option<ReturnDestination>) {
    let (target, dest, _) = strip_return_destination_ext_with_remainder(text);
    (target, dest)
}

type ReturnDestinationPattern = (
    &'static str,
    Zone,
    bool,
    Option<ControlClausePossessor>,
    bool,
    bool,
);

pub(super) fn strip_return_destination_ext_with_remainder(
    text: &str,
) -> (&str, Option<ReturnDestination>, &str) {
    let lower = text.to_lowercase();
    // Ordered longest-first to avoid partial matches. "transformed" variants must
    // come before their non-transformed counterparts. Tuples: (phrase, zone,
    // transformed, control, enter_tapped, enters_attacking) CR 110.2a: the `control`
    // column is the parser-table carrier for whatever control clause the row's phrase
    // already spells out — `Some(You)` for "under your control", `Some(Owner)` for
    // every "under <its|their|his|her> owner('s|s') control" spelling (CR 110.2,
    // which restates the default rather than overriding it), `None` otherwise.
    // Non-battlefield rows are always `None`: CR 110.1 gives a controller only to
    // permanents. Rows whose phrase carries no clause fall through to the
    // `parse_leading_control_clause` pass below, which picks up the third-person
    // forms the table never enumerated. Ordered longest-first; compound patterns must
    // precede their shorter substrings.
    let patterns: &[ReturnDestinationPattern] = &[
        // Tapped + transformed + owner's control (compound, longest)
        (
            " to the battlefield tapped and transformed under its owner's control",
            Zone::Battlefield,
            true,
            Some(ControlClausePossessor::Owner),
            true,
            false,
        ),
        // Transformed + your control
        (
            " to the battlefield transformed under your control",
            Zone::Battlefield,
            true,
            Some(ControlClausePossessor::You),
            false,
            false,
        ),
        // Transformed + owner's control variants
        (
            " to the battlefield transformed under their owners' control",
            Zone::Battlefield,
            true,
            Some(ControlClausePossessor::Owner),
            false,
            false,
        ),
        (
            " to the battlefield transformed under its owner's control",
            Zone::Battlefield,
            true,
            Some(ControlClausePossessor::Owner),
            false,
            false,
        ),
        (
            " to the battlefield transformed under his owner's control",
            Zone::Battlefield,
            true,
            Some(ControlClausePossessor::Owner),
            false,
            false,
        ),
        (
            " to the battlefield transformed under her owner's control",
            Zone::Battlefield,
            true,
            Some(ControlClausePossessor::Owner),
            false,
            false,
        ),
        (
            " to the battlefield transformed",
            Zone::Battlefield,
            true,
            None,
            false,
            false,
        ),
        // CR 508.4: Tapped and attacking (must precede shorter "tapped" variants)
        (
            " to the battlefield tapped and attacking",
            Zone::Battlefield,
            false,
            None,
            true,
            true,
        ),
        (
            " onto the battlefield tapped and attacking",
            Zone::Battlefield,
            false,
            None,
            true,
            true,
        ),
        // CR 508.4: bare "attacking" without tapped (Senu, Keen-Eyed Protector).
        (
            " onto the battlefield attacking",
            Zone::Battlefield,
            false,
            None,
            false,
            true,
        ),
        (
            " to the battlefield attacking",
            Zone::Battlefield,
            false,
            None,
            false,
            true,
        ),
        // Tapped + control variants (must precede shorter "tapped" and "under X control")
        (
            " to the battlefield tapped under their owners' control",
            Zone::Battlefield,
            false,
            Some(ControlClausePossessor::Owner),
            true,
            false,
        ),
        (
            " to the battlefield tapped under its owner's control",
            Zone::Battlefield,
            false,
            Some(ControlClausePossessor::Owner),
            true,
            false,
        ),
        (
            " to the battlefield tapped under your control",
            Zone::Battlefield,
            false,
            Some(ControlClausePossessor::You),
            true,
            false,
        ),
        // Simple control variants
        (
            " to the battlefield under their owners' control",
            Zone::Battlefield,
            false,
            Some(ControlClausePossessor::Owner),
            false,
            false,
        ),
        (
            " to the battlefield under its owner's control",
            Zone::Battlefield,
            false,
            Some(ControlClausePossessor::Owner),
            false,
            false,
        ),
        // CR 110.2: "under your control" — controller override.
        (
            " to the battlefield under your control",
            Zone::Battlefield,
            false,
            Some(ControlClausePossessor::You),
            false,
            false,
        ),
        // CR 614.1: "tapped" — enters tapped.
        (
            " to the battlefield tapped",
            Zone::Battlefield,
            false,
            None,
            true,
            false,
        ),
        (
            " to the battlefield",
            Zone::Battlefield,
            false,
            None,
            false,
            false,
        ),
        // "onto" variants
        (
            " onto the battlefield under your control",
            Zone::Battlefield,
            false,
            Some(ControlClausePossessor::You),
            false,
            false,
        ),
        (
            " onto the battlefield tapped",
            Zone::Battlefield,
            false,
            None,
            true,
            false,
        ),
        (
            " onto the battlefield",
            Zone::Battlefield,
            false,
            None,
            false,
            false,
        ),
        // Hand destinations
        (
            " to its owner's hand",
            Zone::Hand,
            false,
            None,
            false,
            false,
        ),
        (
            " to their owner's hand",
            Zone::Hand,
            false,
            None,
            false,
            false,
        ),
        (
            " to their owners' hands",
            Zone::Hand,
            false,
            None,
            false,
            false,
        ),
        (" to their hand", Zone::Hand, false, None, false, false),
        (" to your hand", Zone::Hand, false, None, false, false),
        // Graveyard destinations
        (
            " to its owner's graveyard",
            Zone::Graveyard,
            false,
            None,
            false,
            false,
        ),
        (
            " to their owner's graveyard",
            Zone::Graveyard,
            false,
            None,
            false,
            false,
        ),
        (
            " to their owners' graveyards",
            Zone::Graveyard,
            false,
            None,
            false,
            false,
        ),
        (
            " to your graveyard",
            Zone::Graveyard,
            false,
            None,
            false,
            false,
        ),
        // Command-zone destinations
        (
            " to the command zone",
            Zone::Command,
            false,
            None,
            false,
            false,
        ),
        // NOTE: Library destinations ("to the top/bottom of owner's library") are
        // intentionally NOT handled here. They require PutAtLibraryPosition (positional
        // placement without shuffling), not ChangeZone (which auto-shuffles).
    ];
    // CR 708.3: "face down" is turned on before the permanent enters the
    // battlefield, so the word sits immediately after "the battlefield" (and
    // before any control clause): "... to the battlefield face down under its
    // owner's control" (Yedora). The destination table is keyed on contiguous
    // phrases, so a face-down return is recognized by matching the phrase with
    // " face down" present and recording the rider. Rather than cross-product
    // every control/tapped row with a face-down twin, we try each row a second
    // time with " face down" spliced in right after "the battlefield".
    for (phrase, zone, transformed, row_control, enter_tapped, enters_attacking) in patterns {
        // Prefer the face-down variant (" to the battlefield face down ...") when
        // the text carries it; otherwise fall back to the plain destination row.
        let face_down_phrase = phrase
            // allow-noncombinator: structural construction of a face-down table-key variant from a static phrase, not parsing dispatch of input text (dispatch is the lower.rfind below, matching this existing rfind-table parser)
            .strip_prefix(" to the battlefield")
            .map(|rest| format!(" to the battlefield face down{rest}"));
        let (phrase_len, face_down, pos) = match face_down_phrase
            .as_deref()
            // allow-noncombinator: positional table scan in this pre-existing rfind-keyed destination parser; mirrors the existing `lower.rfind(phrase)` row dispatch, extended for the face-down variant
            .and_then(|fd| lower.rfind(fd).map(|p| (fd.len(), p)))
        {
            Some((len, pos)) => (len, true, Some(pos)),
            None => (phrase.len(), false, lower.rfind(phrase)),
        };
        if let Some(pos) = pos {
            // Local, OR-able copies of this row's battlefield-entry flags. The
            // legacy table only encodes a fixed set of contiguous rider
            // permutations; `strip_trailing_battlefield_riders` picks up any
            // order-independent riders the table left behind (Missy's "... under
            // your control face down and tapped").
            let mut face_down = face_down;
            let mut transformed = *transformed;
            let mut enter_tapped = *enter_tapped;
            let mut enters_attacking = *enters_attacking;
            // Byte offset (into both `lower` and `text`) just past the consumed
            // destination phrase and any trailing riders. Riders are pure-ASCII
            // and case-invariant, so the lowercase advance is valid into `text`
            // exactly as the pre-existing `pos + phrase_len` indexing already
            // assumes.
            let mut entry_offset = pos + phrase_len;
            // CR 110.2a: one control-clause authority, two possible positions —
            // inside the matched table phrase, or trailing it. Declared OUTSIDE
            // the battlefield block because it is read at the
            // `ReturnDestination` construction below, which EVERY row reaches
            // (including the hand/graveyard/command rows, whose `control` is
            // always `None` per CR 110.1). `*row_control` is a `Copy` read out
            // of the `&'static` table row.
            let mut control: Option<ControlClausePossessor> = *row_control;
            // CR 122.6: putting counters on an object includes giving
            // counters to it as it enters the battlefield. Battlefield-entry
            // riders, the control
            // clause and the "with … counter(s)" clause are INDEPENDENT entry
            // conditions printed in any order ("under your control face down and
            // tapped", "tapped and with two stun counters on it"). Consume them
            // as one order-independent run to a fixpoint rather than as a fixed
            // riders → control → riders pass sequence.
            //
            // CONSUMING (advancing `entry_offset`) rather than excising a span
            // out of the middle is what keeps the remainder a true SUFFIX, so an
            // instruction printed AFTER the entry clauses stays reachable by
            // normal clause processing. The previous code truncated the
            // remainder at the counter clause's start offset and so discarded
            // everything past it — Heart-Shaped Herb's "…with three +1/+1
            // counters on it and you become the monarch" lost the monarch
            // instruction outright, and any trailing control clause vanished
            // with it.
            let mut enter_with_counters: Vec<(CounterType, QuantityExpr)> = Vec::new();
            loop {
                let before = entry_offset;
                if *zone == Zone::Battlefield {
                    let (rider_rest, riders) =
                        strip_trailing_battlefield_riders(&lower[entry_offset..]);
                    face_down |= riders.face_down;
                    transformed |= riders.transformed;
                    enter_tapped |= riders.enter_tapped;
                    enters_attacking |= riders.enters_attacking;
                    entry_offset = lower.len() - rider_rest.len();
                    // CR 110.2a: the table enumerates only the first- and
                    // owner-person spellings, so a third-person clause ("under
                    // their control", "under that player's control") survives on
                    // the tail. Consume it here so it is neither dropped from
                    // the destination NOR re-emitted as a dangling remainder.
                    if control.is_none() {
                        if let Ok((rest, p)) = parse_leading_control_clause(&lower[entry_offset..])
                        {
                            control = Some(p);
                            entry_offset = lower.len() - rest.len();
                        }
                    }
                }
                // CR 122.1: the counter rider is zone-agnostic here — the
                // pre-loop scan it replaces ran for every destination row, not
                // just the battlefield ones, so it stays outside the gate above.
                if enter_with_counters.is_empty() {
                    if let Ok((rest, counters)) =
                        parse_leading_enter_counters_clause(&lower[entry_offset..])
                    {
                        enter_with_counters = counters;
                        entry_offset = lower.len() - rest.len();
                    }
                }
                if entry_offset == before {
                    break;
                }
            }
            // A true suffix of the ORIGINAL-case `text`: everything the entry
            // clauses did not consume, in printed order. Riders, control clauses
            // and counter types are pure ASCII and case-invariant, so advancing
            // the offset on `lower` indexes `text` identically — the same
            // invariant the pre-existing `pos + phrase_len` indexing assumes.
            let original_after_destination = &text[entry_offset..];
            return (
                text[..pos].trim(),
                Some(ReturnDestination {
                    zone: *zone,
                    transformed,
                    control,
                    enter_tapped,
                    enters_attacking,
                    enter_with_counters,
                    face_down,
                }),
                original_after_destination,
            );
        }
    }
    (text, None, "")
}

/// Detect "return to <zone> <target>" destination phrases.
pub(super) fn strip_leading_return_destination_ext(
    text: &str,
) -> (&str, Option<ReturnDestination>) {
    let lower = text.to_lowercase();
    if let Ok((rest, dest)) = parse_leading_return_destination(lower.as_str()) {
        let consumed = lower.len() - rest.len();
        return (text[consumed..].trim(), Some(dest));
    }

    (text, None)
}

fn parse_leading_return_destination(input: &str) -> OracleResult<'_, ReturnDestination> {
    alt((
        parse_leading_battlefield_return_destination,
        parse_leading_hand_return_destination,
        parse_leading_graveyard_return_destination,
        parse_leading_command_return_destination,
    ))
    .parse(input)
}

pub(super) fn parse_leading_mass_battlefield_destination(
    input: &str,
) -> OracleResult<'_, ReturnDestination> {
    terminated(
        parse_leading_battlefield_return_destination,
        alt((tag("all "), tag("each "))),
    )
    .parse(input)
}

fn parse_leading_battlefield_return_destination(
    input: &str,
) -> OracleResult<'_, ReturnDestination> {
    let (input, _) = alt((
        tag::<_, _, OracleError<'_>>("to the battlefield"),
        tag("onto the battlefield"),
    ))
    .parse(input)?;
    // CR 708.3: "face down" is applied before entry, so it precedes the
    // tapped/transformed/control modifiers.
    let (input, face_down) = alt((
        value(true, tag::<_, _, OracleError<'_>>(" face down")),
        value(false, tag("")),
    ))
    .parse(input)?;
    // (transformed, enter_tapped, enters_attacking)
    let (input, modifier) = alt((
        value((true, true, false), tag(" tapped and transformed")),
        value((true, false, false), tag(" transformed")),
        value((false, true, true), tag(" tapped and attacking")),
        value((false, true, false), tag(" tapped")),
        value((false, false, false), tag("")),
    ))
    .parse(input)?;
    // CR 110.2a: parse the control clause (or its absence) as raw syntax. The
    // four hand-picked literal arms this replaces recognized only "under your
    // control", "under their owners' control" and "under its owner's control";
    // the singular "under their/his/her owner's control" spellings fell through
    // to the empty arm and their residue leaked into the TARGET text. The
    // shared combinator recognizes every printed owner spelling plus the
    // third-person forms.
    let (input, control) = opt(parse_leading_control_clause).parse(input)?;
    let (input, _) = tag(" ").parse(input)?;
    Ok((
        input,
        ReturnDestination {
            zone: Zone::Battlefield,
            transformed: modifier.0,
            control,
            enter_tapped: modifier.1,
            enters_attacking: modifier.2,
            enter_with_counters: vec![],
            face_down,
        },
    ))
}

fn parse_leading_hand_return_destination(input: &str) -> OracleResult<'_, ReturnDestination> {
    let (input, _) = alt((
        tag::<_, _, OracleError<'_>>("to its owner's hand "),
        tag("to their owner's hand "),
        tag("to their owners' hands "),
        tag("to their hand "),
        tag("to your hand "),
    ))
    .parse(input)?;
    Ok((
        input,
        ReturnDestination {
            zone: Zone::Hand,
            transformed: false,
            control: None,
            enter_tapped: false,
            enters_attacking: false,
            enter_with_counters: vec![],
            face_down: false,
        },
    ))
}

fn parse_leading_graveyard_return_destination(input: &str) -> OracleResult<'_, ReturnDestination> {
    let (input, _) = alt((
        tag::<_, _, OracleError<'_>>("to its owner's graveyard "),
        tag("to their owner's graveyard "),
        tag("to their owners' graveyards "),
        tag("to your graveyard "),
    ))
    .parse(input)?;
    Ok((
        input,
        ReturnDestination {
            zone: Zone::Graveyard,
            transformed: false,
            control: None,
            enter_tapped: false,
            enters_attacking: false,
            enter_with_counters: vec![],
            face_down: false,
        },
    ))
}

fn parse_leading_command_return_destination(input: &str) -> OracleResult<'_, ReturnDestination> {
    let (input, _) = tag("to the command zone ").parse(input)?;
    Ok((
        input,
        ReturnDestination {
            zone: Zone::Command,
            transformed: false,
            control: None,
            enter_tapped: false,
            enters_attacking: false,
            enter_with_counters: vec![],
            face_down: false,
        },
    ))
}

/// CR 601.2d: Cap "any number of" target selection to the distribution pool.
/// Without this, the controller can select more permanents than counters or
/// damage and the assign step deadlocks (each chosen target must receive at
/// least one). "Any number" always permits zero targets, even when the pool is
/// fixed and positive (Stolen Goodies).
fn multi_target_for_distribute_among(distribution_amount: &QuantityExpr) -> MultiTargetSpec {
    let (inner, _) = distribution_amount.peel_up_to();
    MultiTargetSpec::bounded_expr(QuantityExpr::Fixed { value: 0 }, inner.clone())
}

/// CR 601.2d / CR 608.2d: who announces a division — "you choose" (the
/// controller, the default) or "its controller chooses" (the controller of the
/// ability's target, `ParentTargetController`).
fn parse_division_chooser(i: &str) -> OracleResult<'_, Option<TargetFilter>> {
    alt((
        value(None, tag("you choose")),
        value(
            Some(TargetFilter::ParentTargetController),
            tag("its controller chooses"),
        ),
    ))
    .parse(i)
}

/// CR 601.2d + CR 608.2d: the division marker that introduces a divided damage
/// recipient phrase — "divided as <chooser> among " (a chosen division) or
/// "divided evenly, rounded down, among " (an even split, no choice). Returns the
/// division unit and the chooser; the remainder is the recipient phrase. Single
/// authority for "is this a damage-division clause?" (the dispatch gate and
/// `try_parse_distribute_damage` both use it).
pub(super) fn parse_division_marker(
    i: &str,
) -> OracleResult<'_, (DistributionUnit, Option<TargetFilter>)> {
    preceded(
        tag("divided "),
        alt((
            map(
                (tag("as "), parse_division_chooser, tag(" among ")),
                |(_, chooser, _)| (DistributionUnit::Damage, chooser),
            ),
            value(
                (DistributionUnit::EvenSplitDamage, None),
                tag("evenly, rounded down, among "),
            ),
        )),
    )
    .parse(i)
}

/// CR 608.2d + CR 115.10a: an untargeted division recipient — "any number of
/// those <type>", the population an earlier instruction of the same ability
/// bound ("those Wolves" = the Wolves tapped this way). Returns the chain's
/// tracked set narrowed by the type. Anything else (notably a "target" phrase,
/// or a trailing conjunct) is not this shape.
fn parse_untargeted_division_recipient(text: &str) -> Option<TargetFilter> {
    let lower = text.to_lowercase();
    let tp = TextPair::new(text, &lower);
    let (after_lower, _) = preceded(
        tag::<_, _, OracleError<'_>>("any number of "),
        tag("those "),
    )
    .parse(tp.lower)
    .ok()?;
    let (_, type_tp) = tp.split_at(tp.lower.len() - after_lower.len());
    let (filter, remainder) = parse_type_phrase_folding(type_tp.original);
    let TargetFilter::Typed(_) = filter else {
        return None;
    };
    (
        multispace0::<_, OracleError<'_>>,
        opt(tag(".")),
        multispace0,
        eof,
    )
        .parse(remainder)
        .ok()?;
    Some(TargetFilter::TrackedSetFiltered {
        id: crate::types::identifiers::TrackedSetId(0),
        filter: Box::new(filter),
        caused_by: None,
    })
}

/// CR 601.2d: Parse "deal N damage divided as you choose among [targets]" →
/// Effect::DealDamage with distribute flag.
///
/// Also handles "deal N damage divided evenly, rounded down, among [targets]" which uses
/// the same Effect but signals even-split (the engine treats this as a pre-set distribution),
/// and CR 608.2d "deal damage equal to its power divided as its controller chooses among any
/// number of those Wolves" — an untargeted division chosen while the effect is applied, whose
/// chooser is recorded in `ctx.target_chooser`.
pub(super) fn try_parse_distribute_damage(
    lower: &str,
    text: &str,
    ctx: &mut ParseContext,
) -> Option<ParsedEffectClause> {
    let tp = TextPair::new(text, lower);
    // Scan word-by-word for "deals " or "deal " verb.
    let (pos, verb_len) = {
        let mut scan = lower;
        let mut offset = 0usize;
        loop {
            if tag::<_, _, OracleError<'_>>("deals ").parse(scan).is_ok() {
                break (offset, 6usize);
            }
            if tag::<_, _, OracleError<'_>>("deal ").parse(scan).is_ok() {
                break (offset, 5usize);
            }
            // allow-noncombinator: word-boundary advance in scan loop (Pattern 5)
            let i = scan.find(' ')?;
            offset += i + 1;
            scan = &scan[i + 1..];
        }
    };
    let (_, after_tp) = tp.split_at(pos + verb_len);

    let (amount, rest_tp) = if let Some((qty, rem)) = parse_count_expr(after_tp.lower).ok()? {
        // Pattern A: "[qty] damage divided … among …"
        if tag::<_, _, OracleError<'_>>("damage").parse(rem).is_ok() {
            let skip = after_tp.lower.len() - rem.len() + "damage".len();
            let (_, rest) = after_tp.split_at(skip);
            (qty, rest)
        } else {
            return None;
        }
    } else if let Ok((after_prefix, _)) =
        tag::<_, _, OracleError<'_>>("damage equal to ").parse(after_tp.lower)
    {
        // Pattern B: "damage equal to [qty] divided … among …"
        // CR 601.2d: the quantity follows the "equal to" phrase and is a dynamic
        // reference (e.g., "its power" — Emberwilde Captain), so it routes through
        // the CDA quantity layer rather than the fixed/X-only `parse_count_expr`.
        // The quantity slice is the text between "equal to " and the division
        // marker.
        let after_prefix_offset = after_tp.lower.len() - after_prefix.len();
        let (_, rest) = after_tp.split_at(after_prefix_offset);
        let (before, _, _) = nom_primitives::scan_preceded(rest.lower, parse_division_marker)?;
        let qty = parse_cda_quantity(before.trim())?;
        (qty, rest)
    } else {
        return None;
    };

    // CR 601.2d / CR 608.2d: the division marker, its chooser, and the recipient
    // phrase that follows it.
    let (_, (distribute_kind, chooser), recipient_lower) =
        nom_primitives::scan_preceded(rest_tp.lower, parse_division_marker)?;
    let (_, recipient_tp) = rest_tp.split_at(rest_tp.lower.len() - recipient_lower.len());
    let target_text = recipient_tp.original.trim();

    let untargeted = match distribute_kind {
        DistributionUnit::Damage => parse_untargeted_division_recipient(target_text),
        DistributionUnit::EvenSplitDamage
        | DistributionUnit::Counters(_)
        | DistributionUnit::Life => None,
    };
    let (target, multi_target) = match untargeted {
        // CR 608.2d + CR 115.10a: untargeted — chosen while the effect is applied,
        // by the named chooser.
        Some(population) => {
            if chooser.is_some() {
                ctx.target_chooser = chooser;
            }
            (population, None)
        }
        // CR 601.2d: a targeted division is announced by the spell's or ability's
        // controller; a different announcer of a targeted division is unattested.
        None if chooser.is_some() => return None,
        None => {
            // CR 115.1d: Detect the target-count quantifier before the target phrase.
            let (stripped_target_text, multi_target) =
                strip_distribute_among_target_quantifier(target_text, &amount);
            let (target, _) = parse_target(stripped_target_text);
            (target, multi_target)
        }
    };

    Some(ParsedEffectClause {
        history: Vec::new(),
        damage_source_subject: None,
        head_text: None,
        optional_targeting: false,
        unlowered_guard: None,
        linked_exile_return: None,
        effect: Effect::DealDamage {
            amount,
            target,
            damage_source: None,
            excess: None,
        },
        duration: None,
        sub_ability: None,
        distribute: Some(distribute_kind),
        multi_target,
        condition: None,
        optional: false,
        unless_pay: None,
        entry_onset: ContinuousEffectOnset::WhenFollowed,
    })
}

/// CR 601.2d: Parse "distribute N [type] counters among [targets]"
/// → Effect::PutCounter with distribute flag set.
pub(super) fn try_parse_distribute_counters(lower: &str, text: &str) -> Option<ParsedEffectClause> {
    // "distribute " = 11 bytes; "distributes " = 12 bytes. Capture matched length for
    // the expected_min sanity check. Both infinitive and 3rd-person forms appear in Oracle text.
    let (after_lower, verb_len): (&str, usize) = {
        let mut verb_alt = alt((
            tag::<_, _, OracleError<'_>>("distributes "),
            tag::<_, _, OracleError<'_>>("distribute "),
        ));
        if let Ok((rest, matched)) = verb_alt.parse(lower) {
            (rest, matched.len())
        } else {
            return None;
        }
    };
    let (count_expr, rest_lower) =
        if let Ok((rest, _)) = tag::<_, _, OracleError<'_>>("up to ").parse(after_lower) {
            let (inner, rest) = parse_count_expr(rest).ok()??;
            (QuantityExpr::up_to(inner), rest)
        } else {
            parse_count_expr(after_lower).ok()??
        };

    // CR 122.1 + CR 122.1b: shared counter-type combinator handles multi-word
    // keyword counter names. Keyword counters aren't a printed distribute
    // target today (CR 122.1b keyword counters are placed singly), but the
    // shared combinator costs nothing and future-proofs the parser.
    let (after_type_raw, counter_type) =
        nom_primitives::parse_counter_type_typed(rest_lower).ok()?;
    let type_end = rest_lower.len() - after_type_raw.len();

    // Require "counter(s)" immediately after the counter type word.
    let after_type = after_type_raw.trim_start();
    let counter_word_len = if tag::<_, _, OracleError<'_>>("counters")
        .parse(after_type)
        .is_ok()
    {
        "counters".len()
    } else if tag::<_, _, OracleError<'_>>("counter")
        .parse(after_type)
        .is_ok()
    {
        "counter".len()
    } else {
        return None;
    };

    // Find "among " in lower to get byte offset for parse_target on original-case `text`.
    let among_needle = "among ";
    let among_pos = lower.find(among_needle)?;
    let target_offset = among_pos + among_needle.len();

    // CR 115.1d: Detect "any number of" quantifier before the target phrase.
    let target_text = &text[target_offset..];
    let (stripped_target, multi_target) =
        strip_distribute_among_target_quantifier(target_text, &count_expr);
    let (target, _) = parse_target(stripped_target);

    // Verify the "among" comes after the counter word (sanity guard against false matches).
    let expected_min =
        verb_len + (after_lower.len() - rest_lower.len()) + type_end + counter_word_len;
    if among_pos < expected_min {
        return None;
    }
    let _ = counter_word_len; // used above

    let counter_name = counter_type.as_str().into_owned();
    Some(ParsedEffectClause {
        history: Vec::new(),
        damage_source_subject: None,
        head_text: None,
        optional_targeting: false,
        unlowered_guard: None,
        linked_exile_return: None,
        effect: Effect::PutCounter {
            counter_type,
            count: count_expr,
            target,
        },
        duration: None,
        sub_ability: None,
        distribute: Some(DistributionUnit::Counters(counter_name)),
        multi_target,
        condition: None,
        optional: false,
        unless_pay: None,
        entry_onset: ContinuousEffectOnset::WhenFollowed,
    })
}

/// CR 601.2d + CR 615.7: Parse "prevent [qty] damage divided/distributed among [targets]"
/// → Effect::PreventDamage with distribute flag. Called from the Prevent intercept arm
/// in `lower_imperative_family_ast` before the standard prevent resolver.
pub(super) fn try_parse_prevent_distribute(text: &str) -> Option<ParsedEffectClause> {
    let lower = text.to_lowercase();
    // Quick-reject: require a distribution marker before spending effort on parsing.
    if !scan_contains_phrase(&lower, "distributed among")
        && !scan_contains_phrase(&lower, "divided as you choose among")
    {
        return None;
    }
    // Parse "prevent " prefix via nom combinator.
    let (after_prevent, _) = tag::<_, _, OracleError<'_>>("prevent ")
        .parse(lower.as_str())
        .ok()?;
    // CR 615.7: strip the optional "the next "/"next " quantifier and parse the
    // counted shield through the shared prevention-amount authority.
    let (qty, rem) = super::imperative::parse_counted_prevention_quantity(after_prevent)?;
    // CR 615.7: Require "damage" immediately after the quantity.
    let (after_damage, _) = tag::<_, _, OracleError<'_>>("damage").parse(rem).ok()?;

    // Locate the distribution keyword using TextPair-style strip_after.
    let tp = TextPair::new(text, &lower);
    // Reconstruct byte offset into after_damage in the lower string.
    let after_damage_offset = lower.len() - after_damage.len();
    let (_, after_damage_tp) = tp.split_at(after_damage_offset);

    let target_tp = after_damage_tp
        .strip_after("divided as you choose among ")
        .or_else(|| after_damage_tp.strip_after("distributed among "))?;
    let target_text = target_tp.original.trim();

    let (stripped_target, multi_target) =
        strip_distribute_among_target_quantifier(target_text, &qty);
    let (target, _) = parse_target(stripped_target);

    // Convert the parsed QuantityExpr to PreventionAmount.
    // CR 615.7: Fixed amounts use Next(n); dynamic amounts use amount_dynamic.
    let (amount, amount_dynamic) = match &qty {
        QuantityExpr::Fixed { value } => (PreventionAmount::Next(*value as u32), None),
        _ => (PreventionAmount::All, Some(qty)),
    };

    Some(ParsedEffectClause {
        history: Vec::new(),
        damage_source_subject: None,
        head_text: None,
        optional_targeting: false,
        unlowered_guard: None,
        linked_exile_return: None,
        effect: Effect::PreventDamage {
            amount,
            amount_dynamic,
            target,
            recipient_scope: EffectScope::Single,
            scope: PreventionScope::AllDamage,
            damage_source_filter: None,
            prevention_duration: None,
        },
        duration: None,
        sub_ability: None,
        distribute: Some(DistributionUnit::Damage),
        multi_target,
        condition: None,
        optional: false,
        unless_pay: None,
        entry_onset: ContinuousEffectOnset::WhenFollowed,
    })
}

/// CR 615.1a + CR 608.2c: Parse "prevent [amount] [combat] damage
/// that would be dealt to and dealt by <anaphor> this turn" — the
/// bidirectional shield CR 615's AND-only shield semantics cannot express as
/// one node (`Effect::PreventDamage`'s `target` + `damage_source_filter`
/// combine with AND semantics: recipient==X AND source==Y, never recipient==X
/// OR source==X). Splits into two independent `PreventDamage` nodes chained via
/// `SequentialSibling` — a recipient-scoped ("to") shield and a
/// source-scoped-only ("by") shield with no recipient restriction. Called from
/// the Prevent intercept arm in `lower_imperative_family_ast` BEFORE
/// `try_parse_prevent_distribute` — mutually exclusive markers in the corpus
/// (no card combines "distributed among" with "dealt to and dealt by").
/// Issue #1094 (Maze of Ith).
pub(super) fn try_parse_bidirectional_prevent(
    text: &str,
    parent_target_available: bool,
) -> Option<ParsedEffectClause> {
    let lower = text.to_lowercase();
    // Quick-reject via the bidirectional marker before spending parse effort.
    if !scan_contains_phrase(&lower, "dealt to and dealt by") {
        return None;
    }
    // Parse "prevent " prefix and position `rest` just past it.
    let (rest, _) = tag::<_, _, OracleError<'_>>("prevent ")
        .parse(lower.as_str())
        .ok()?;

    // CR 615: scope — combat damage only vs all damage (mirrors
    // `parse_prevent_effect`'s own scope detection exactly).
    let scope = if nom_primitives::scan_contains(rest, "combat damage") {
        PreventionScope::CombatDamage
    } else {
        PreventionScope::AllDamage
    };

    // CR 511.2 + CR 615: trailing duration window ("this turn" -> end of turn).
    let prevention_duration =
        nom_primitives::scan_preceded(rest, parse_duration).map(|(_, d, _)| d);

    // CR 608.2c + CR 615: isolate the anaphor phrase following the
    // bidirectional marker and resolve it via the same recipient resolution
    // `parse_prevent_effect` uses (chosen target anaphor / any other
    // recognized filter — Energy Arc's "those creatures" resolves via
    // `parse_target`'s `TrackedSet` dispatch). `None` when no tier
    // recognizes it — a standalone "dealt to and dealt by that creature"
    // with no prior target-selecting clause must NOT split into ParentTarget
    // shields.
    let anaphor_tp = TextPair::new(text, &lower).strip_after("dealt to and dealt by ")?;
    let (anaphor_filter, anaphor_scope) =
        super::imperative::resolve_prevent_recipient(anaphor_tp, parent_target_available)?;

    // CR 615.1a + CR 615.7 + CR 107.3a: shared amount detection (issue #1094 factored
    // this out of `parse_prevent_effect` so both paths agree). An unconsumed dynamic
    // quantity is an explicit receipt, never a fallback shield on either half; it is
    // read after the anaphor so an unresolved anaphor still declines the clause.
    let Some((amount, amount_dynamic)) = super::imperative::parse_prevention_amount(rest) else {
        return Some(parsed_clause(Effect::unimplemented(
            super::imperative::PREVENT_UNCONSUMED_QUANTITY_GAP,
            text,
        )));
    };

    // CR 615: the recipient ("to") shield — scoped to the chosen creature as
    // the damage RECIPIENT (target: ParentTarget, no source restriction).
    let to_effect = Effect::PreventDamage {
        amount,
        amount_dynamic: amount_dynamic.clone(),
        target: anaphor_filter.clone(),
        recipient_scope: anaphor_scope,
        scope,
        damage_source_filter: None,
        prevention_duration: prevention_duration.clone(),
    };

    // CR 601.2c + CR 608.2c: a declared "target <X>" recipient is chosen once,
    // when the ability is put on the stack, and both halves must be scoped to
    // that one object. The "to" half now scopes to it (`recipient_scope: Single` hosts the
    // shield on the chosen object), but the "by" half's `damage_source_filter`
    // is still the bare `Typed` filter, which is not bound to the chosen object.
    // Fail closed until the source half binds to the declared object.
    if parse_declared_target_prefix(anaphor_tp.lower).is_ok() {
        return Some(parsed_clause(Effect::unimplemented(
            super::imperative::BIDIRECTIONAL_PREVENT_DECLARED_TARGET_GAP,
            text,
        )));
    }

    // CR 615: the source-only ("by") shield — scoped to the chosen creature as
    // the damage SOURCE (target: Any, damage_source_filter: ParentTarget). A
    // SequentialSibling: an independent following instruction in the same
    // resolution, not a per-event rider.
    let mut by_ability = AbilityDefinition::new(
        AbilityKind::Spell,
        Effect::PreventDamage {
            amount,
            amount_dynamic,
            target: TargetFilter::Any,
            recipient_scope: EffectScope::Single,
            scope,
            damage_source_filter: Some(anaphor_filter),
            prevention_duration,
        },
    );
    by_ability.sub_link = SubAbilityLink::SequentialSibling;

    Some(ParsedEffectClause {
        history: Vec::new(),
        damage_source_subject: None,
        head_text: None,
        optional_targeting: false,
        unlowered_guard: None,
        linked_exile_return: None,
        effect: to_effect,
        duration: None,
        sub_ability: Some(Box::new(by_ability)),
        distribute: None,
        multi_target: None,
        condition: None,
        optional: false,
        unless_pay: None,
        entry_onset: ContinuousEffectOnset::WhenFollowed,
    })
}

/// Thin wrapper around `try_parse_damage_with_remainder` for callers that don't
/// need the remainder (e.g., `parse_cost_resource_ast`). The remainder is only
/// safely discardable when it carries no compound connector — enforced below,
/// not merely documented: several callers (the subject path, the for-each
/// path) never ran `try_split_damage_compound`, so trusting them to have found
/// no connector silently dropped continuations.
pub(super) fn try_parse_damage(lower: &str, text: &str, ctx: &mut ParseContext) -> Option<Effect> {
    let (effect, remainder) = try_parse_damage_with_remainder(text, lower, ctx)?;
    // CR 608.2c: fail-closed guard — an "and" connector trailing a
    // single-target damage parse means a continuation instruction the
    // splitters never consumed. When the tail is a further DAMAGE leg
    // ("and each creature they control", "and 2 damage to you", "and that
    // much damage to ...", "and that player ..."), accepting the primary
    // alone would silently drop half the damage (Which of You Burns
    // Brightest?, The Great Work ch.I, Disorder, Dragonspark Reactor,
    // Friendly Fire) — decline so the clause falls through to an honest
    // Unimplemented instead of a half-wrong DealDamage. Any other tail is a
    // verb-led instruction the splitter owns ("and the other can't block",
    // "and the damage can't be prevented") — the wrapper accepts the primary
    // and drops it, exactly the upstream behavior the chain tests pin (Trial
    // of Agony; complement-anaphor binding is out of scope here). Bare
    // "and" / empty tails stay declined (malformed input fails closed).
    // Deliberately "and"-only: comma trailers are a mixed class — ", where
    // X is ..." is a live amount binding (Basalt Ravager, Minsc & Boo, Mana
    // Cannons) that must keep accepting, and the wrapper cannot tell it from
    // a chain-loop abort. Punctuation-only remainders (".", ",") are the
    // clean terminator and still accept.
    let rest = remainder.trim_start_matches([',', ' ', '.']);
    // allow-noncombinator: structural conjunction-boundary scan on a post-parse remainder, not parsing dispatch.
    if rest == "and" {
        return None;
    }
    // Pattern 1 (optional fixed prefix): strip one "and " connector; without
    // it the remainder is a comma trailer or clean terminator and accepts.
    let tail = preceded(tag::<_, _, OracleError<'_>>("and "), nom::combinator::rest)
        .parse(rest)
        .ok()
        .map(|(_, tail)| tail.trim_start());
    let Some(tail) = tail else {
        return Some(effect);
    };
    if tail.is_empty() || damage_leg_head(&tail.to_lowercase()) {
        return None;
    }
    Some(effect)
}

/// CR 608.2c: damage-leg heads for the `try_parse_damage` compound-connector
/// guard — the closed recipient-phrase class that extends the damage ("each
/// ...", "target ...", "any ...", "all ...", anaphoric "that/those ...",
/// numeral/"X damage to ..."). Heads are lowercased by the caller; matching is
/// prefix-structural, not parsing dispatch. Deliberately NOT heads: "the ..."
/// (Trial of Agony's "the other can't block", Arrow Storm's "the damage can't
/// be prevented" — verb-led instructions the splitter owns, accepted for
/// upstream parity) and possessives (no "and its/their ..." damage leg exists
/// in the 6006-card damage corpus; possessive-headed instructions are common).
fn damage_leg_head(tail_lower: &str) -> bool {
    // Bare "each" (truncated input) fails closed; no arm is a prefix of
    // another, so `alt` needs no longest-first ordering.
    if tail_lower == "each" {
        return true;
    }
    alt((
        tag::<_, _, OracleError<'_>>("each "),
        tag("target "),
        tag("any "),
        tag("all "),
        tag("that "),
        tag("those "),
        tag("x "),
    ))
    .parse(tail_lower)
    .is_ok()
        || tail_lower
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_digit)
}

/// CR 608.2c: Bind a bare "those cards" aggregate only to its typed chain antecedent.
pub(super) fn parse_contextual_bare_card_aggregate(
    text: &str,
    ctx: &ParseContext,
) -> Option<QuantityExpr> {
    let source = ctx.bare_card_aggregate_source?;
    let (rest, qty) = nom_quantity::parse_contextual_bare_card_aggregate_ref(text, source).ok()?;
    rest.trim().is_empty().then_some(QuantityExpr::Ref { qty })
}

/// Parse damage effects, returning both the Effect and `parse_target`'s unconsumed
/// remainder. The remainder is the compound boundary oracle — if it starts with
/// `" and "`, the caller can chain the trailing clause as a sub_ability.
///
/// Signature follows `try_parse_verb_and_target`: `text` (original case) bears the
/// return lifetime since the remainder is a sub-slice of it; `lower` is elided.
///
/// Safety: `pos` is computed from `lower.find(...)` and used to slice both `text`
/// and `lower` at the same byte offset. This is sound because Oracle text is ASCII
/// and `to_lowercase()` preserves byte length for ASCII characters.
/// CR 115.1 + CR 601.2c: Rebind a dead event-context damage recipient to the
/// clause's announced player target. "Tibalt deals damage equal to the number
/// of cards in target player's hand to that player": the "that player" anaphor
/// falls back to `TriggeringPlayer`, but a loyalty ability has no triggering
/// event, so the ref can never resolve — and the amount's
/// `TargetZoneCardCount` proves the clause declares a player target (it reads
/// `ability.targets`, empty without a slot). Rebind to `Player` so
/// announcement prompts and both halves read the same choice. The rebind
/// targets `Player` (any player): the only printed card in this shape reads
/// "target player's ...". Gated to non-trigger contexts: inside a trigger
/// body "that player" is the live event player and must stay event-bound.
///
/// Instance sharing: the recipient anaphor inherits the count's target
/// instance — one announcement, read by both halves — so every `Explicit`
/// count in the amount flips to `Anaphoric` (shared). Without the flip the
/// slot gate would surface a second slot for a single CR 601.2c instance.
fn rebind_dead_event_player_damage_recipient(
    target: TargetFilter,
    amount: &mut QuantityExpr,
    ctx: &ParseContext,
) -> TargetFilter {
    if matches!(target, TargetFilter::TriggeringPlayer)
        && !ctx.in_trigger
        && amount.contains_target_zone_card_count()
    {
        super::each_quantity_ref_mut(amount, &mut |qty| {
            if let QuantityRef::TargetZoneCardCount { binding, .. } = qty {
                if *binding == CountBinding::Explicit {
                    *binding = CountBinding::Anaphoric;
                }
            }
        });
        TargetFilter::Player
    } else {
        target
    }
}

pub(super) fn try_parse_damage_with_remainder<'a>(
    text: &'a str,
    lower: &'a str,
    ctx: &mut ParseContext,
) -> Option<(Effect, &'a str)> {
    // Match: "~ deals N damage to {target}" / "deal N damage to {target}"
    // and variable forms like "deal that much damage" or
    // "deal damage equal to its power".
    // Scan word-by-word for "deals " or "deal " verb.
    let (pos, verb_len) = {
        let mut scan = lower;
        let mut offset = 0usize;
        loop {
            if tag::<_, _, OracleError<'_>>("deals ").parse(scan).is_ok() {
                break (offset, 6usize);
            }
            if tag::<_, _, OracleError<'_>>("deal ").parse(scan).is_ok() {
                break (offset, 5usize);
            }
            // allow-noncombinator: word-boundary advance in scan loop (Pattern 5)
            let i = scan.find(' ')?;
            offset += i + 1;
            scan = &scan[i + 1..];
        }
    };
    let after = &text[pos + verb_len..];
    let after_lower = &lower[pos + verb_len..];

    let (amount, after_target) = if let Some((qty, rest)) = parse_count_expr(after_lower).ok()? {
        if tag::<_, _, OracleError<'_>>("damage").parse(rest).is_ok() {
            (qty, &after[after.len() - rest.len() + "damage".len()..])
        } else {
            return None;
        }
    } else if let Ok((rem, _)) = alt((
        tag::<_, _, OracleError<'_>>("twice that much damage"),
        tag("double that damage"),
    ))
    .parse(after_lower)
    {
        // CR 701.10g: doubling damage replaces it with twice that amount —
        // Multiply { factor: 2, inner: EventContextAmount }.
        let consumed = after_lower.len() - rem.len();
        (
            QuantityExpr::Multiply {
                factor: 2,
                inner: Box::new(QuantityExpr::Ref {
                    qty: QuantityRef::EventContextAmount,
                }),
            },
            &after[consumed..],
        )
    } else if let Ok((rem, _)) = alt((
        tag::<_, _, OracleError<'_>>("that much damage"),
        // CR 120.1: "that amount of damage" is the synonym used when the
        // antecedent reads "N damage" rather than "this much damage" (Fear of
        // Burning Alive: "deals that amount of damage to target creature that
        // player controls"). Both anaphors resolve to the just-dealt amount.
        tag("that amount of damage"),
    ))
    .parse(after_lower)
    {
        let consumed = after_lower.len() - rem.len();
        (
            QuantityExpr::Ref {
                qty: QuantityRef::EventContextAmount,
            },
            &after[consumed..],
        )
    } else if let Ok((rest, _)) = tag::<_, _, OracleError<'_>>("damage to ").parse(after_lower) {
        // Pattern: "damage to [target] equal to [amount]"
        // Used by: "deals damage to itself equal to its power",
        //          "deals damage to each player equal to the number of ...",
        //          "deals damage to that player equal to the number of ..."
        if let Ok((_, (target_phrase, amount_phrase))) =
            nom_primitives::split_once_on(rest, " equal to ")
        {
            let amount_phrase = amount_phrase
                .trim_end_matches('.')
                .trim_end_matches(',')
                .trim();
            let target_phrase = target_phrase.trim();
            // CR 508.5: "defending player" in an attacking creature's ability
            // identifies the player that creature is attacking. Bind local
            // third-person quantity refs ("they control") to that player. This
            // is intentionally scoped to the literal parsed recipient phrase.
            let references_defending_player =
                nom::combinator::all_consuming(tag::<_, _, OracleError<'_>>("defending player"))
                    .parse(target_phrase)
                    .is_ok();
            // CR 120.3: "deals damage to each player equal to the number of [X]
            // THEY control" — the third-person "they" binds to the iterating
            // player (DamageEachPlayer resolves per recipient), NOT the caster.
            // Classify the recipient scope BEFORE parsing the amount so the
            // count's controller threads to `ScopedPlayer` (Acidic Soil).
            let each_player_scope =
                parse_damage_each_player_scope(target_phrase, ctx.chain_prior_targeted_player)
                    .is_some();
            // CR 115.1 + CR 608.2c: a declared player recipient ("target player",
            // "target opponent") is the antecedent of a "that player" / "they" in
            // the amount (Anathemancer). Classified by the target grammar on a
            // throwaway context, so the classification parse writes nothing into
            // `ctx`.
            let (recipient, recipient_rest, syntax) =
                parse_target_with_syntax(target_phrase, &mut ctx.clone_throwaway());
            let declared_recipient_scope = (syntax == TargetSyntax::TargetKeyword
                && recipient_rest.trim().is_empty())
            .then(|| declared_player_controller_ref(&recipient))
            .flatten();
            let (recipient, recipient_rest) =
                refine_damage_target_remainder(recipient, recipient_rest);
            // CR 608.2c: "that player" in the count names the parent target's
            // controller named by the damage recipient.
            let recipient_zone_count = if recipient == TargetFilter::ParentTargetController
                && recipient_rest.trim().is_empty()
            {
                let antecedents = PlayerAntecedents {
                    third_person: Some(ControllerRef::ParentTargetController),
                    ..Default::default()
                };
                let mut parse_count = all_consuming(preceded(tag("the number of "), |input| {
                    nom_quantity::parse_contextual_zone_card_count(input, &antecedents)
                }));
                parse_count
                    .parse(amount_phrase)
                    .ok()
                    .map(|(_, qty)| QuantityExpr::Ref { qty })
            } else {
                None
            };
            // CR 508.5 / CR 115.1 + CR 608.2c: the amount's third-person anaphors
            // bind to the recipient the scope chain names (the defending player,
            // each player in turn, or the declared target player). The whole
            // amount parses under that one scope, so a composite ("twice the
            // number of … that player controls") reaches its inner count too.
            let scope = if references_defending_player {
                Some(ControllerRef::DefendingPlayer {
                    reading: AttackRelationReading::Current,
                })
            } else if each_player_scope {
                Some(ControllerRef::ScopedPlayer)
            } else {
                declared_recipient_scope
            };
            let parse_amount = |amount_ctx: &mut ParseContext| {
                parse_event_context_quantity_with_context(amount_phrase, amount_ctx)
                    .or_else(|| parse_cda_quantity_with_context(amount_phrase, amount_ctx))
            };
            let qty = recipient_zone_count
                .or_else(|| match scope {
                    Some(scope) => ctx.with_player_scope(scope, parse_amount),
                    None => parse_amount(ctx),
                })
                .or_else(|| parse_contextual_bare_card_aggregate(amount_phrase, ctx));
            if let Some(qty) = qty {
                // Route based on target phrase
                if target_phrase == "itself" {
                    // CR 608.2k: When the recipient is "itself", an anaphoric
                    // "its <characteristic>" means that target's value. Only the
                    // pronoun `Anaphoric` is rebound (across every per-object
                    // characteristic) — an explicit possessive ("the sacrificed
                    // creature's power", `CostPaidObject`) or a demonstrative
                    // ("that creature's toughness", `Demonstrative`) keeps its
                    // fixed referent.
                    let mut qty = qty;
                    super::rebind_anaphoric_object_scope(
                        &mut qty,
                        crate::types::ability::ObjectScope::Target,
                    );
                    return Some((
                        Effect::DealDamage {
                            amount: qty,
                            target: TargetFilter::ParentTarget,
                            damage_source: Some(DamageSource::Target),
                            excess: None,
                        },
                        "",
                    ));
                } else if tag::<_, _, OracleError<'_>>("each ")
                    .parse(target_phrase)
                    .is_ok()
                {
                    if let Some((target, remainder)) =
                        parse_each_of_up_to_damage_target(target_phrase, ctx)
                    {
                        return Some((
                            Effect::DealDamage {
                                amount: qty,
                                target,
                                damage_source: None,
                                excess: None,
                            },
                            remainder,
                        ));
                    }
                    // "each player" → DamageEachPlayer (per-player varying damage)
                    // "each creature" → DamageAll (uniform damage to objects)
                    // "each foe" — archaic synonym for opponent (friend/foe cards)
                    if let Some(player_filter) = parse_damage_each_player_scope(
                        target_phrase,
                        ctx.chain_prior_targeted_player,
                    ) {
                        return Some((
                            Effect::DamageEachPlayer {
                                amount: qty,
                                player_filter,
                                damage_source: None,
                            },
                            "",
                        ));
                    }
                    let (filter, remainder) = parse_each_damage_population(target_phrase, ctx);
                    // CR 119.2 + CR 120.3: "[N] damage to each creature and each
                    // player" — composite scope. The "each creature" parse
                    // captures the object filter; the trailing "and each player"
                    // (or variants) carries the player scope. Lift it into
                    // player_filter so DamageAll covers both audiences uniformly
                    // (Pompeii, Volcanic Eruption, etc.).
                    let trimmed = remainder.trim_start_matches([',', ' ']);
                    let trimmed_lower = trimmed.to_lowercase();
                    let target_anchor_in_scope = ctx.chain_prior_targeted_player;
                    let player_filter = tag::<_, _, OracleError<'_>>("and ")
                        .parse(trimmed_lower.as_str())
                        .ok()
                        .and_then(|(after_and, _)| {
                            parse_damage_each_player_scope(after_and, target_anchor_in_scope)
                        });
                    let leftover = if player_filter.is_some() {
                        ""
                    } else {
                        remainder.trim()
                    };
                    if !leftover.is_empty() {
                        ctx.push_diagnostic(OracleDiagnostic::IgnoredRemainder {
                            text: leftover.into(),
                            parser: "damage-all".into(),
                            line_index: 0,
                        });
                    }
                    return Some((
                        Effect::DamageAll {
                            amount: qty,
                            target: filter,
                            player_filter,
                            damage_source: None,
                        },
                        "",
                    ));
                } else if parse_source_chosen_player_damage_target(target_phrase) {
                    return Some((
                        Effect::DealDamage {
                            amount: qty,
                            target: TargetFilter::SourceChosenPlayer,
                            damage_source: None,
                            excess: None,
                        },
                        "",
                    ));
                } else if let Some((target, ecr_rem)) =
                    parse_damage_event_target_recipient(target_phrase, ctx)
                {
                    return Some((
                        Effect::DealDamage {
                            amount: qty,
                            target,
                            damage_source: None,
                            excess: None,
                        },
                        ecr_rem,
                    ));
                } else if let Some((target, ecr_rem)) =
                    parse_event_context_ref_with_ctx(target_phrase, ctx)
                {
                    let (target, ecr_rem) = refine_damage_target_remainder(target, ecr_rem);
                    let mut qty = qty;
                    let target = rebind_dead_event_player_damage_recipient(target, &mut qty, ctx);
                    #[cfg(debug_assertions)]
                    assert_no_compound_remainder(ecr_rem, target_phrase);
                    return Some((
                        Effect::DealDamage {
                            amount: qty,
                            target,
                            damage_source: None,
                            excess: None,
                        },
                        ecr_rem,
                    ));
                } else {
                    let (target, remainder) = ctx.with_player_antecedents(|scoped| {
                        parse_target_with_ctx(target_phrase, scoped)
                    });
                    let (target, remainder) = refine_damage_target_remainder(target, remainder);
                    if !remainder.trim().is_empty() {
                        ctx.push_diagnostic(OracleDiagnostic::IgnoredRemainder {
                            text: remainder.trim().into(),
                            parser: "deal-damage".into(),
                            line_index: 0,
                        });
                    }
                    return Some((
                        Effect::DealDamage {
                            amount: qty,
                            target,
                            damage_source: None,
                            excess: None,
                        },
                        "",
                    ));
                }
            }
        }
        return None;
    } else if let Ok((rem, _)) = tag::<_, _, OracleError<'_>>("damage equal to ").parse(after_lower)
    {
        let consumed = after_lower.len() - rem.len();
        let amount_text = &after[consumed..];
        let amount_lower = amount_text.to_lowercase();
        let (_, before_to) = take_until::<_, _, OracleError<'_>>(" to ")
            .parse(amount_lower.as_str())
            .ok()?;
        let qty_text = amount_text[..before_to.len()].trim();
        // CR 120.1 + CR 601.2c + CR 208.1 + CR 608.2: Multi-source per-power
        // damage — "(each) deal damage equal to their power to <recipient>". The
        // plural possessive "their power" (vs. the singular "its power" handled by
        // the single-source one-sided-fight path) marks the variable-count source
        // set established by the subject ("up to N / any number of target
        // creatures you control") or by the prior sentence ("They each ..."). Each
        // source deals damage equal to ITS OWN power (CR 208.1 modifiable
        // characteristic, CR 608.2 read at resolution), so the amount is the
        // per-object `Power{Anaphoric}` (rebound to `Target` by
        // `wrap_target_subject_damage` for the direct subject form, or by the
        // one-sided-fight prepend for the "They each ..." back-reference) and the
        // source is `EachTarget`. Allies at Last, Coordinated Clobbering, Terrific
        // Team-Up. (Graceful Takedown's compound source set is now supported via
        // `EachDealsDamageEqualToPower`'s `extra_source` group.)
        if let Some(clause) =
            try_parse_each_source_power_damage(qty_text, amount_text, before_to, ctx)
        {
            return Some(clause);
        }
        // CR 120.1: The amount of a "deals damage equal to <qty>" clause may be a
        // dynamic count ("the number of creatures you control" — Ajani, Nacatl
        // Avenger). Mirror the sibling "damage to <target> equal to <amount>"
        // branch: try the event-context refs first, then fall back to the general
        // CDA quantity parser (`the number of … you control`, `your life total`,
        // …). Without this fallback the phrase degrades to a raw `Variable`, which
        // resolves to 0 at runtime — the damage silently no-ops.
        let qty = crate::parser::oracle_quantity::parse_event_context_quantity(qty_text)
            .or_else(|| {
                crate::parser::oracle_quantity::parse_cda_quantity_with_context(qty_text, ctx)
            })
            .or_else(|| parse_contextual_bare_card_aggregate(qty_text, ctx));
        let qty = match qty {
            Some(qty) => qty,
            // CR 120.1 + CR 202.3: The typed quantity parsers declined this
            // amount. Only the spell variable "X" resolves through the
            // `Variable` runtime path (`quantity.rs` — `name == "X"`, or a named
            // choice); any OTHER unrecognized phrase ("the total mana value of
            // those exiled cards", Ensnared by the Mara) would be stored
            // verbatim and silently resolve to 0 damage. Storing raw Oracle text
            // as a `Variable` name is the prohibited verbatim-text-in-parser
            // smell, so strict-fail instead: return `None` here, letting the
            // effect lower to `Effect::Unimplemented` so coverage honestly flags
            // the branch as unsupported rather than dealing the wrong (zero)
            // amount. Reaching a resolvable model ("those exiled cards" as a
            // typed exiled-this-resolution mana-value aggregate) is a future
            // building block; until then coverage waits on the strict-failure
            // tag rather than masking the gap.
            None if qty_text.eq_ignore_ascii_case("x") => QuantityExpr::Ref {
                qty: QuantityRef::Variable {
                    name: "X".to_string(),
                },
            },
            None => return None,
        };
        (qty, &amount_text[before_to.len() + 4..])
    } else {
        return None;
    };

    // CR 107.1a: A trailing ", rounded up" / ", rounded down" qualifier sits
    // BETWEEN the "damage" noun and the " to <target>" preposition (e.g.,
    // Banshee — "deals half X damage, rounded down, to any target"). Consume
    // it from `after_target` and propagate the typed RoundingMode onto the
    // already-parsed DivideRounded amount. Necessary because `parse_count_expr`
    // sees only "half X" before the literal "damage" tag fires; the rounding
    // qualifier never reaches the inner combinator.
    let (amount, after_target) = absorb_trailing_rounding_suffix(amount, after_target);

    let after_to = {
        let s = after_target.trim();
        let (rest, _) = opt(tag::<_, _, OracleError<'_>>("to ")).parse(s).unwrap();
        rest.trim()
    };
    // CR 107.3i + CR 120.3: Trim a trailing "where X is <expr>" binding from
    // the recipient phrase before classification. The binding has already been
    // captured at chunk-build time and re-applied via
    // `apply_where_x_ability_expression`; leaving it in the recipient phrase
    // would cause `parse_damage_each_player_scope`'s exact-match check to
    // reject "each player, where X is the number of descent counters on ~",
    // forcing a fall-through to `DamageAll{Typed{empty}}`. Repro: Descent into
    // Avernus. The strip is local to classification — it doesn't disturb the
    // outer chunk-level where-X handling (Token P/T, Pump, SkipNextTurn).
    let after_to_lower_full = after_to.to_lowercase();
    let after_to_for_classification = {
        let tp = TextPair::new(after_to, &after_to_lower_full);
        let (stripped, _) = strip_trailing_where_x(tp);
        // `stripped.original` is a prefix slice of `after_to` (TextPair::new
        // requires byte-length equality, preserved for ASCII). Re-slice
        // `after_to` by the stripped length to keep the outer lifetime.
        &after_to[..stripped.original.len()]
    };
    if tag::<_, _, OracleError<'_>>("each ")
        .parse(after_to_for_classification)
        .is_ok()
    {
        if let Some((target, rem)) =
            parse_each_of_up_to_damage_target(after_to_for_classification, ctx)
        {
            return Some((
                Effect::DealDamage {
                    amount: amount.clone(),
                    target,
                    damage_source: None,
                    excess: None,
                },
                rem,
            ));
        }
        // CR 101.4 + CR 120.3: "… to each player who chose that number" (Wheel of
        // Misfortune). The recipient set is keyed on the secretly-chosen numbers,
        // and the anaphoric "that number" points back to the extremum THIS clause
        // already named as its amount — resolved structurally from the parsed
        // `amount`, never by re-reading the Oracle phrase. Tried before the plain
        // each-player scope so the relative clause is consumed rather than left as
        // a remainder that would widen the damage to every player.
        if let Some(player_filter) = parse_damage_each_chosen_number_scope(
            after_to_for_classification,
            chosen_number_extremum_of(&amount),
        ) {
            return Some((
                Effect::DamageEachPlayer {
                    amount,
                    player_filter,
                    damage_source: None,
                },
                "",
            ));
        }
        if let Some(player_filter) = parse_damage_each_player_scope(
            after_to_for_classification,
            ctx.chain_prior_targeted_player,
        ) {
            return Some((
                Effect::DamageEachPlayer {
                    amount,
                    player_filter,
                    damage_source: None,
                },
                "",
            ));
        }
        // CR 120.2b + CR 120.3: multi-target chain whose FIRST segment is an
        // each-player scope with a repeated-amount continuation (Dagger Caster:
        // "deals 1 damage to each opponent and 1 damage to each creature your
        // opponents control"). The all-consuming arm above rejected it because
        // the continuation isn't punctuation-only; emit DamageEachPlayer for the
        // player half and hand the continuation back to the chain loop (CR 120.2b
        // independent events). NOT the " and each " compound (caught upstream by
        // the compound parser); the chain joins two separately-amounted segments.
        if let Some((player_filter, rem)) = parse_damage_each_player_scope_with_remainder(
            after_to_for_classification,
            ctx.chain_prior_targeted_player,
        ) {
            let consumed = after_to_for_classification.len() - rem.len();
            let rem_full = &after_to[consumed..];
            return Some((
                Effect::DamageEachPlayer {
                    amount,
                    player_filter,
                    damage_source: None,
                },
                rem_full,
            ));
        }
        let (target, rem) = parse_each_damage_population(after_to_for_classification, ctx);
        // CR 608.2c: This exclusion requires the preceding choice's result.
        // Leave the clause for the chain rewrite instead of dropping the suffix.
        if super::parse_not_chosen_this_way_suffix(&rem.to_ascii_lowercase()).is_ok() {
            return None;
        }
        // CR 119.2 + CR 120.3: Composite "each <object> and each <player>"
        // (Chandra's Ignition: "to each other creature and each opponent"). The
        // object filter is captured above; if the remainder begins with
        // "and <player-scope>", lift it into `player_filter` so DamageAll covers
        // both audiences uniformly instead of silently dropping the player half.
        // Mirrors the lift in the simpler "deals N damage to each X and each Y"
        // dispatch upstream (Pompeii, Goblin Chainwhirler, Hurricane class).
        let trimmed = rem.trim_start_matches([',', ' ']);
        let trimmed_lower = trimmed.to_lowercase();
        let target_anchor_in_scope = ctx.chain_prior_targeted_player;
        let player_filter = tag::<_, _, OracleError<'_>>("and ")
            .parse(trimmed_lower.as_str())
            .ok()
            .and_then(|(after_and, _)| {
                parse_damage_each_player_scope(after_and, target_anchor_in_scope)
            });
        let rem_out = if player_filter.is_some() { "" } else { rem };
        return Some((
            Effect::DamageAll {
                amount,
                target,
                player_filter,
                damage_source: None,
            },
            rem_out,
        ));
    }

    // CR 120.3: "itself" — the source creature is both damage source and recipient.
    let after_to_lower = after_to.to_lowercase();
    if after_to_lower == "itself"
        || tag::<_, _, OracleError<'_>>("itself ")
            .parse(after_to_lower.as_str())
            .is_ok()
    {
        return Some((
            Effect::DealDamage {
                amount,
                target: TargetFilter::ParentTarget,
                damage_source: Some(DamageSource::Target),
                excess: None,
            },
            "",
        ));
    }

    // CR 607.2d: Resolve source-linked persisted "the chosen player" before
    // generic target parsing, where that phrase has different meanings.
    if parse_source_chosen_player_damage_target(after_to) {
        return Some((
            Effect::DealDamage {
                amount: amount.clone(),
                target: TargetFilter::SourceChosenPlayer,
                damage_source: None,
                excess: None,
            },
            "",
        ));
    }

    // CR 115.10a + CR 120.1 + CR 120.3: Check Ghyrson-style mixed event
    // recipients before generic event-context references. This is DealDamage
    // local because `EventTarget` may be a player only for the raw damage
    // recipient carried by DamageDealt.
    if let Some((target, ecr_rem)) = parse_damage_event_target_recipient(after_to, ctx) {
        return Some((
            Effect::DealDamage {
                amount: amount.clone(),
                target,
                damage_source: None,
                excess: None,
            },
            ecr_rem,
        ));
    }

    // CR 608.2k: Check for event-context references before standard target parsing.
    if let Some((target, ecr_rem)) = parse_event_context_ref_with_ctx(after_to, ctx) {
        let (target, ecr_rem) = refine_damage_target_remainder(target, ecr_rem);
        let mut amount = amount;
        let target = rebind_dead_event_player_damage_recipient(target, &mut amount, ctx);
        return Some((
            Effect::DealDamage {
                amount: amount.clone(),
                target,
                damage_source: None,
                excess: None,
            },
            ecr_rem,
        ));
    }

    // No "to [target]" clause — the damage target is inherited from the parent effect
    // (e.g., "it deals 4 damage instead" reuses the original target).
    if after_to.is_empty() {
        return Some((
            Effect::DealDamage {
                amount,
                target: TargetFilter::ParentTarget,
                damage_source: None,
                excess: None,
            },
            "",
        ));
    }

    // CR 603.2b + CR 608.2c: A bare player anaphor recipient ("them" / "they")
    // in a player-scoped trigger body ("At the beginning of each player's
    // upkeep, ~ deals N damage to them") follows the player scope established
    // by the trigger condition — the player whose upkeep it is. The generic
    // pronoun resolver treats bare "them" as an object anaphor and binds it to
    // `ParentTarget`, which has no referent here, so the damage hits no one
    // (Roiling Vortex, issue #2891).
    if let Some(target) = resolve_player_anaphor_damage_recipient(after_to, ctx) {
        return Some((
            Effect::DealDamage {
                amount,
                target,
                damage_source: None,
                excess: None,
            },
            "",
        ));
    }

    let (after_to, multi_target) = strip_optional_target_prefix(after_to);
    if let Some(spec) = multi_target {
        ctx.pending_damage_multi_target = Some(spec);
    }
    let (target, rem) = parse_target_with_ctx(after_to, ctx);
    let (target, rem) = refine_damage_target_remainder(target, rem);
    let rem = trim_dangling_target_word(rem);
    Some((
        Effect::DealDamage {
            amount,
            target,
            damage_source: None,
            excess: None,
        },
        rem,
    ))
}

/// CR 120.1 + CR 601.2c + CR 208.1 + CR 608.2: Parse the multi-source per-power
/// damage tail "their power to <recipient>" (plural possessive). Returns a
/// `DealDamage` whose source is `DamageSource::EachTarget` — every leading object
/// target (the source set chosen by the subject / prior sentence) deals damage
/// equal to ITS OWN power to the shared recipient. The amount is `Power{Anaphoric}`,
/// rebound to `Target` downstream (`wrap_target_subject_damage` for the direct
/// subject form; the one-sided-fight prepend for the "They each ..." back-ref).
///
/// Returns `None` for the singular "its power" form (handled by the existing
/// single-source one-sided-fight path) and for any non-power amount, so the
/// caller's general quantity dispatch is untouched.
///
/// `amount_text` is the original-case slice immediately following "damage equal
/// to "; `before_to` is the lowercase amount slice up to the " to " preposition.
/// The recipient phrase is the original-case tail past `before_to`, with the
/// " to " separator consumed by a `tag` combinator (mirroring the caller's
/// `take_until(" to ")` split) rather than a hard-coded byte offset.
fn try_parse_each_source_power_damage<'a>(
    qty_text: &str,
    amount_text: &'a str,
    before_to: &str,
    ctx: &mut ParseContext,
) -> Option<(Effect, &'a str)> {
    // CR 208.1 + CR 608.2: "their power" / "their toughness" — the per-object
    // characteristic (modifiable, read at resolution) of each source in the set.
    // Bound directly to `ObjectScope::Target`: the `EachTarget` resolver
    // re-resolves the amount against a single-element target slice per source, so
    // `Power{Target}` reads each member's OWN value. This is
    // correct for both the direct subject form (sources prepended ahead of the
    // recipient) and the "They each ..." back-reference (the prior sentence's
    // chosen set is prepended at resolution) — neither needs the anaphoric
    // pronoun rebind the single-source one-sided-fight path relies on.
    let qty = nom_parse_lower(qty_text, |i| {
        all_consuming(alt((
            value(
                QuantityExpr::Ref {
                    qty: QuantityRef::Power {
                        scope: ObjectScope::Target,
                        target_slot: crate::types::ability::PowerTargetSlot::Derived,
                    },
                },
                tag("their power"),
            ),
            value(
                QuantityExpr::Ref {
                    qty: QuantityRef::Toughness {
                        scope: ObjectScope::Target,
                    },
                },
                tag("their toughness"),
            ),
        )))
        .parse(i)
    })?;

    // `before_to` is the lowercase length-equivalent of the amount prefix, so
    // `amount_text[before_to.len()..]` is the original-case tail beginning at the
    // " to " preposition. Consume that separator with a `tag` combinator (the
    // recipient is the parse remainder) instead of a hard-coded byte offset.
    let (_, recipient_tail) = preceded(tag::<_, _, OracleError<'_>>(" to "), rest)
        .parse(&amount_text[before_to.len()..])
        .ok()?;
    let recipient_text = recipient_tail.trim();
    if recipient_text.is_empty() {
        return None;
    }

    // CR 115.1: The shared recipient is a single targeted object ("target
    // creature an opponent controls" / "target creature you don't control").
    // Event-context refs first (mirrors the single-source path), then the
    // general target parser.
    let (target, rem) =
        if let Some((target, ecr_rem)) = parse_event_context_ref_with_ctx(recipient_text, ctx) {
            refine_damage_target_remainder(target, ecr_rem)
        } else {
            let (target, rem) = parse_target_with_ctx(recipient_text, ctx);
            refine_damage_target_remainder(target, rem)
        };
    let rem = trim_dangling_target_word(rem);

    Some((
        Effect::DealDamage {
            amount: qty,
            target,
            damage_source: Some(DamageSource::EachTarget),
            excess: None,
        },
        rem,
    ))
}

/// CR 603.2b + CR 608.2c: Resolve a bare player-anaphor damage recipient
/// ("them" / "they") to the player the trigger's `relative_player_scope`
/// established, mirroring how the "that player" event-context anaphor resolves.
///
/// Returns `None` for any recipient that is not the bare anaphor, and for
/// contexts with neither a player scope nor a player-actor trigger subject — so
/// the caller's generic target parse (and the object "them" → `ParentTarget`
/// anaphor used by, e.g., "destroy them") is left untouched. The scope mapping
/// matches `that_player_library_filter`: `ScopedPlayer` (per-player phase
/// triggers) stays `ScopedPlayer`; the triggering-event and target-player scopes
/// resolve to `TriggeringPlayer`; attack triggers resolve to the
/// `DefendingPlayer`. When no explicit scope is set, a player-actor trigger
/// subject ("an opponent draws a card") makes "them"/"they" the triggering
/// player — the same subject fallback `that_player_library_filter` uses
/// (Razorkin Needlehead, issue #2869).
fn resolve_player_anaphor_damage_recipient(
    after_to: &str,
    ctx: &ParseContext,
) -> Option<TargetFilter> {
    let trimmed = after_to.trim().trim_end_matches(['.', ',', ';']).trim();
    let lower = trimmed.to_lowercase();
    let is_player_anaphor = nom_parse_lower(&lower, |input| {
        all_consuming(value(
            (),
            alt((tag::<_, _, OracleError<'_>>("them"), tag("they"))),
        ))
        .parse(input)
    })
    .is_some();
    if !is_player_anaphor {
        return None;
    }
    // "Attack enchanted player" trigger scope resolves a bare "them"/"they" damage
    // recipient to the defender captured at attack declaration — the
    // shared single-authority binding (`enchanted_player_anaphor_filter`) so this
    // resolver stays complete for the whole curse class (e.g. "~ deals 2 damage to
    // them"), not just the subject verb forms handled in subject.rs.
    if let Some(filter) =
        super::subject::enchanted_player_anaphor_filter(ctx.relative_player_scope.as_ref())
    {
        return Some(filter);
    }
    // CR 608.2c + CR 109.4: "Choose an opponent …. ~ deals that much damage to
    // them." — the recipient is the player the earlier `Choose(Player)` clause
    // selected, carried on `relative_player_scope` across the sentence boundary.
    // Same single-authority binding the subject-position "they" anaphor uses
    // (`resolve_they_pronoun`), so both pronoun positions in this card class
    // (Itazura, Lingering Wick; Gluntch, the Bestower) name the same player.
    if let Some(filter) =
        super::subject::chosen_player_anaphor_filter(ctx.relative_player_scope.as_ref())
    {
        return Some(filter);
    }
    match ctx.relative_player_scope {
        Some(ControllerRef::ScopedPlayer) => Some(TargetFilter::ScopedPlayer),
        Some(ControllerRef::ParentTargetController) => Some(TargetFilter::ParentTargetController),
        Some(ControllerRef::EventTargetController) => Some(TargetFilter::EventTargetController),
        Some(ControllerRef::ParentTargetOwner) => Some(TargetFilter::ParentTargetOwner),
        Some(ControllerRef::TriggeringPlayer) | Some(ControllerRef::TargetPlayer) => {
            Some(TargetFilter::TriggeringPlayer)
        }
        // CR 508.5 / CR 508.7a: the attack-relation reading carries over unchanged.
        Some(ControllerRef::DefendingPlayer { reading }) => {
            Some(TargetFilter::DefendingPlayer { reading })
        }
        // CR 608.2k: No explicit player scope — fall back to the trigger
        // subject. A player-actor subject (a bare player filter: empty type
        // filters with a controller ref, e.g. "an opponent draws a card", or
        // `TargetFilter::Player`) makes "them"/"they" the triggering player,
        // not the object the generic pronoun resolver would bind. An
        // object-typed subject (non-empty type filters) keeps that object
        // anaphor. Mirrors `that_player_library_filter`'s subject fallback.
        _ => match &ctx.subject {
            Some(TargetFilter::Typed(tf))
                if tf.type_filters.is_empty() && tf.controller.is_some() =>
            {
                Some(TargetFilter::TriggeringPlayer)
            }
            Some(TargetFilter::Player) => Some(TargetFilter::TriggeringPlayer),
            _ => None,
        },
    }
}

/// CR 607.2d + CR 608.2c + CR 120.1: In damage-recipient grammar, singular
/// "the chosen player" refers to the source object's linked persisted choice
/// (Stuffy Doll class). Kept local to damage parsing so generic target parsing
/// preserves selected-set and resolution-scoped chosen-player meanings.
fn parse_source_chosen_player_damage_target(input: &str) -> bool {
    let lower = input.trim().trim_end_matches('.').to_lowercase();
    let parsed = nom::combinator::all_consuming(value(
        (),
        tag::<_, _, OracleError<'_>>("the chosen player"),
    ))
    .parse(lower.as_str())
    .is_ok();
    parsed
}

/// CR 115.1: `parse_target_with_ctx` consumes "another " but leaves the bare
/// noun "target" in the remainder when no type word follows ("another target,"
/// — Cone of Flame's continuation segments). The trailing word is structural
/// punctuation between the target phrase and the next clause boundary; strip
/// it so downstream chain detection lines up the comma boundary cleanly.
pub(super) fn trim_dangling_target_word(rem: &str) -> &str {
    let trimmed = rem.trim_start_matches([' ']);
    let lower = trimmed.to_lowercase();
    if let Ok((rest_lower, _)) = tag::<_, _, OracleError<'_>>("target").parse(lower.as_str()) {
        // Boundary check: the "target" must be a complete word (followed by
        // EOF, comma, period, or whitespace). Otherwise we'd corrupt phrases
        // like "targeted" / "targets" that legitimately start the remainder.
        if rest_lower.is_empty()
            || rest_lower.starts_with([',', '.'])
            || rest_lower.starts_with(char::is_whitespace)
        {
            return &trimmed["target".len()..];
        }
    }
    rem
}

/// CR 107.1a: A `, rounded up` / `, rounded down` qualifier may appear
/// AFTER the "damage" noun and BEFORE the recipient phrase (Banshee,
/// Spinal Embrace class). When present, propagate the typed
/// [`RoundingMode`] onto a `DivideRounded` amount and consume the suffix
/// from the post-amount remainder so downstream classification ("to <target>")
/// sees a clean string.
///
/// Returns the (possibly updated) amount and the post-suffix remainder.
/// Non-fractional amounts are returned untouched — the suffix only attaches to
/// `DivideRounded` shapes per CR 107.1a; if it appears against a fixed amount
/// it would be malformed Oracle text and we leave it for the recipient parser
/// to surface as `IgnoredRemainder`.
pub(super) fn absorb_trailing_rounding_suffix(
    amount: QuantityExpr,
    after_target: &str,
) -> (QuantityExpr, &str) {
    let trimmed = after_target.trim_start();
    let trimmed_lower = trimmed.to_lowercase();
    let parsed = alt((
        value(
            RoundingMode::Up,
            tag::<_, _, OracleError<'_>>(", rounded up"),
        ),
        value(RoundingMode::Down, tag(", rounded down")),
        value(RoundingMode::Up, tag(", round up")),
        value(RoundingMode::Down, tag(", round down")),
    ))
    .parse(trimmed_lower.as_str());
    let Ok((rest_lower, rounding)) = parsed else {
        return (amount, after_target);
    };
    let consumed = trimmed_lower.len() - rest_lower.len();
    // After consuming the rounding suffix, any immediately following ", " is
    // the boundary delimiter between the rounding qualifier and the
    // recipient phrase ("damage, rounded down, to any target"). Strip it so
    // the downstream "to <target>" classifier sees a clean prefix instead of
    // ", to any target". The comma + space is structural punctuation, not
    // dispatch — the dispatch already happened above.
    let rest = trimmed[consumed..].trim_start_matches(',').trim_start();
    let amount = match amount {
        QuantityExpr::DivideRounded {
            inner,
            divisor,
            rounding: _,
        } => QuantityExpr::DivideRounded {
            inner,
            divisor,
            rounding,
        },
        other => other,
    };
    (amount, rest)
}

/// CR 613.4c: the bare P/T-modification phrase inside a pump clause ("+2/-2",
/// "an additional +1/+1"). Shared with `subject.rs`'s P/T-disjunction arm so a
/// "gets +1/-1 or -1/+1" branch item parses through exactly the same grammar as
/// the single-modification `parse_pump_clause_with_context` path.
pub(super) fn parse_pump_modifier_phrase(input: &str) -> OracleResult<'_, (PtValue, PtValue)> {
    let (rest, _) = opt(alt((
        tag::<_, _, OracleError<'_>>("an additional "),
        tag("additional "),
    )))
    .parse(input)?;
    let (rest, token) =
        take_till1(|c: char| c.is_whitespace() || c == ',' || c == '.').parse(rest)?;
    let (power, toughness) = parse_pt_modifier(token)
        .ok_or_else(|| nom::Err::Error(OracleError::new(token, nom::error::ErrorKind::Verify)))?;
    Ok((rest, (power, toughness)))
}

pub(crate) fn try_parse_pump(lower: &str, _text: &str) -> Option<Effect> {
    // Match "+N/+M", "+X/+0", "-X/-X", etc.
    let (_, (power, toughness), _) = nom_primitives::scan_preceded(lower, |input| {
        preceded(
            alt((
                tag::<_, _, OracleError<'_>>("gets "),
                tag::<_, _, OracleError<'_>>("get "),
            )),
            parse_pump_modifier_phrase,
        )
        .parse(input)
    })?;
    Some(Effect::Pump {
        power,
        toughness,
        target: TargetFilter::Any,
    })
}

#[cfg(test)]
pub(crate) fn parse_pump_clause(predicate: &str) -> Option<(PtValue, PtValue, Option<Duration>)> {
    parse_pump_clause_with_context(predicate, &ParseContext::default())
}

pub(crate) fn parse_pump_clause_with_context(
    predicate: &str,
    ctx: &ParseContext,
) -> Option<(PtValue, PtValue, Option<Duration>)> {
    let predicate_lower = predicate.to_lowercase();
    let predicate_tp = TextPair::new(predicate, &predicate_lower);
    let (without_where, where_x) = strip_trailing_where_x(predicate_tp);
    // Strip "for each [clause]" suffix before duration extraction.
    let (without_for_each, for_each_qty) =
        strip_trailing_for_each_clause_expr(without_where.original, ctx);
    let (without_duration, duration) = strip_trailing_duration(without_for_each);
    let lower = without_duration.to_lowercase();

    let (_, (power, toughness)) = (|input| {
        let (rest, _) = alt((
            tag::<_, _, OracleError<'_>>("gets "),
            tag::<_, _, OracleError<'_>>("get "),
        ))
        .parse(input)?;
        let (rest, pt) = parse_pump_modifier_phrase(rest)?;
        let (rest, _) = multispace0.parse(rest)?;
        let (rest, _) = opt(terminated(
            alt((tag::<_, _, OracleError<'_>>(","), tag("."))),
            multispace0,
        ))
        .parse(rest)?;
        let (rest, _) = eof.parse(rest)?;
        Ok::<_, nom::Err<OracleError<'_>>>((rest, pt))
    })(lower.as_str())
    .ok()?;
    // CR 107.3c: if the clause defines X but we cannot represent the definition,
    // this pump clause does not lower — fail the parse rather than fabricate a
    // dead placeholder. The line then falls through to the gap path and is
    // reported honestly instead of resolving as a silent +0/+0 no-op.
    // CR 608.2c: this clause has a live context, so a relative controller phrase
    // in the where-X count binds the player the ability introduced.
    let pump_antecedents = ctx.player_antecedents();
    // CR 613.4c + CR 107.1b: X is the signed amount this pump adds.
    let pump_where_x = WhereXBinding::new(where_x.as_deref(), &pump_antecedents).as_pt_adjustment();
    let power = apply_where_x_expression(power, pump_where_x)?;
    let toughness = apply_where_x_expression(toughness, pump_where_x)?;

    // CR 613.4c: Compose with "for each" quantity to produce dynamic PtValue.
    let (power, toughness) = if let Some(quantity) = for_each_qty {
        (
            compose_pt_with_for_each(power, &quantity),
            compose_pt_with_for_each(toughness, &quantity),
        )
    } else {
        (power, toughness)
    };

    Some((power, toughness, duration))
}

/// Strip a trailing "for each [clause]" from pump text, returning the remaining text
/// and the parsed QuantityExpr (if any). Handles both "until end of turn for each X"
/// (duration already stripped) and bare "for each X".
fn strip_trailing_for_each_clause_expr<'a>(
    text: &'a str,
    ctx: &ParseContext,
) -> (&'a str, Option<QuantityExpr>) {
    let lower = text.to_lowercase();
    if let Some(pos) = lower.rfind(" for each ") {
        let clause_text = lower[pos + " for each ".len()..].trim_end_matches('.');
        if let Some(quantity) = parse_for_each_clause_expr_with_context(clause_text, ctx) {
            return (text[..pos].trim(), Some(quantity));
        }
    }
    (text, None)
}

/// CR 613.4c: Compose a fixed P/T value with a "for each" quantity.
/// +1 × quantity → Quantity(quantity), +N × quantity → Quantity(Multiply { factor: N }),
/// +0 stays Fixed(0), variable values stay unchanged.
fn compose_pt_with_for_each(pt: PtValue, quantity: &QuantityExpr) -> PtValue {
    match pt {
        PtValue::Fixed(0) => PtValue::Fixed(0),
        PtValue::Fixed(1) => PtValue::Quantity(quantity.clone()),
        PtValue::Fixed(-1) => PtValue::Quantity(QuantityExpr::Multiply {
            factor: -1,
            inner: Box::new(quantity.clone()),
        }),
        PtValue::Fixed(n) => PtValue::Quantity(QuantityExpr::Multiply {
            factor: n,
            inner: Box::new(quantity.clone()),
        }),
        other => other, // Variable/Quantity values not composed
    }
}

/// CR 107.3i + CR 107.3m: Compute, for each chunk, the `where X is <expr>`
/// binding that applies to its enclosing sentence. Sibling clauses of the same
/// sentence share the binding so that "target player loses X life and you gain
/// X life, where X is the greatest power among creatures you control" resolves
/// both X references to the same expression.
///
/// Groups chunks by `ClauseBoundary::Sentence` (Comma/Then/None continue the
/// current sentence). The returned Vec has the same length as `chunks`; each
/// entry is the binding of that chunk's sentence, or `None` if no sibling in
/// the sentence contains a "where X is" suffix.
pub(super) fn compute_sentence_where_x(chunks: &[ClauseChunk]) -> Vec<Option<String>> {
    let mut out = vec![None; chunks.len()];
    let mut group_start = 0usize;
    for (idx, chunk) in chunks.iter().enumerate() {
        let ends_sentence = matches!(chunk.boundary_after, Some(ClauseBoundary::Sentence) | None);
        if ends_sentence {
            // Close the group [group_start..=idx]: scan for a where-X binding.
            let binding = chunks[group_start..=idx].iter().find_map(|c| {
                let lower = c.text.to_lowercase();
                let (_, expr) = strip_trailing_where_x(TextPair::new(&c.text, &lower));
                expr
            });
            if binding.is_some() {
                for slot in &mut out[group_start..=idx] {
                    *slot = binding.clone();
                }
            }
            group_start = idx + 1;
        }
    }
    // CR 107.3i: Normally, all instances of X on an object have the same value
    // at any given time. The first pass binds per-sentence-group; this second
    // pass forward-fills subsequent sentences with no own binding so X
    // references in later sentences (e.g. Thassa's Oracle's "If X is greater
    // than or equal to the number of cards in your library, ...") resolve to
    // the earlier binding. A later sentence with its own binding shadows.
    let mut current: Option<String> = None;
    for slot in out.iter_mut() {
        match slot {
            Some(_) => current = slot.clone(),
            None => *slot = current.clone(),
        }
    }
    out
}

/// CR 611.2a + CR 608.2c: Compute, for each chunk, the LEADING duration its
/// enclosing sentence stated — but only for the chunks that come AFTER the one
/// the duration was printed on.
///
/// A leading duration scopes the whole coordinated predicate it introduces
/// ("Until end of turn, you may play lands **and** cast spells from among cards
/// exiled this way …" — Magus of the Mind), yet `split_clause_sequence` cuts that
/// predicate into sibling chunks and only the first of them still carries the
/// printed prefix. `with_clause_duration` therefore reconciles the first chunk
/// and cannot reach the rest; this fills that gap.
///
/// Deliberately NOT forward-filled across sentences, unlike
/// `compute_sentence_where_x`: CR 107.3i makes one X binding apply to every later
/// instance of X on the object, but a duration scopes exactly the predicate it
/// introduces (CR 611.2a) and must not leak into the next printed sentence.
///
/// The group boundary rule is shared verbatim with `compute_sentence_where_x`, so
/// the two passes cannot disagree about where a sentence ends.
///
/// KNOWN RESIDUAL — a coordinated predicate whose conjuncts CHANGE SUBJECT is
/// not re-bound. Xanathar, Guild Kingpin prints "Until end of turn, **that
/// player** can't cast spells, **you** may look at the top card of their library
/// any time, **you** may play the top card of their library, and **you** may
/// spend mana as though …": the duration reaches the leading restriction
/// conjunct (`AddRestriction` gets `UntilEndOfTurn`) but the later cast
/// permission is lowered with `duration: None`, i.e. indefinite. The
/// subject-changing conjunct breaks the run this pass walks, so the cast half is
/// never reached. This predates the pass and is outside the "you may cast … from
/// among them" grammar it was added for; fixing it means teaching the chunk
/// splitter about subject changes inside a coordinated predicate, which is a
/// change to the splitter rather than to this binding.
pub(super) fn compute_sentence_leading_duration(chunks: &[ClauseChunk]) -> Vec<Option<Duration>> {
    let mut out = vec![None; chunks.len()];
    let mut group_start = 0usize;
    for (idx, chunk) in chunks.iter().enumerate() {
        let ends_sentence = matches!(chunk.boundary_after, Some(ClauseBoundary::Sentence) | None);
        if !ends_sentence {
            continue;
        }
        // The duration must HEAD the sentence to scope it; one stated mid-sentence
        // belongs to its own clause and is handled by that clause's own seams
        // (the trailing-duration fixup, or `from_among_batch_cast_driver`'s
        // in-clause scan for Ral, Leyline Prodigy's mid-clause "this turn").
        if let Some((duration, _)) = strip_leading_duration(chunks[group_start].text.trim()) {
            for slot in &mut out[group_start + 1..=idx] {
                *slot = Some(duration.clone());
            }
        }
        group_start = idx + 1;
    }
    out
}

pub(crate) fn strip_trailing_where_x<'a>(tp: TextPair<'a>) -> (TextPair<'a>, Option<String>) {
    for needle in [", where x is ", " where x is "] {
        if let Some((before, after)) = tp.split_around(needle) {
            // CR 608.2c: A where-X binding can precede further instructions in
            // the same resolution. Bound the expression structurally, not by
            // enumerating the verbs that may start the next instruction.
            let mut after_clause = after;
            if let Some((clause, _)) = after.split_around(". ") {
                after_clause = clause;
            }
            after_clause = structurally_bound_where_x_clause(after_clause);
            let expression = after_clause
                .original
                .trim()
                .trim_end_matches('.')
                .trim()
                .to_string();
            if expression.is_empty() {
                return (tp, None);
            }
            return (before.trim_end_matches(',').trim_end(), Some(expression));
        }
    }
    (tp, None)
}

/// Terminal-only form of [`strip_trailing_where_x`] for callers that lower only
/// the text BEFORE the definition.
///
/// The general helper bounds the definition at the first instruction that
/// follows it (CR 608.2c), which is right for callers that keep parsing the
/// remainder. A caller that discards the remainder instead would silently drop
/// that instruction while still reporting the clause as lowered. This form
/// accepts the strip only when the extracted definition ends the input text
/// (trailing periods ignored), so a definition the general helper bounded at a
/// later comma — a parseable one — is rejected here.
///
/// It is not a totality check. A definition the quantity grammar cannot parse
/// (the demonstrative this helper exists for) comes back whole, continuation
/// included; the caller's definition-level pass then binds it or reports it as a
/// `where_x_binding` gap, so nothing is dropped silently.
pub(crate) fn strip_terminal_where_x<'a>(tp: TextPair<'a>) -> Option<(TextPair<'a>, String)> {
    let (stripped, expression) = strip_trailing_where_x(tp);
    let expression = expression?;
    // `expression` was extracted from this same text, so a suffix match holds
    // exactly when the definition runs to the end of the input. A definition the
    // general helper bounded at a later instruction's comma leaves that
    // instruction in the text and fails here.
    let sentence = tp.trim_end().trim_end_matches('.');
    // allow-noncombinator: TextPair dual-string suffix test, not parse-branch dispatch.
    sentence.strip_suffix(&expression.to_lowercase())?;
    Some((stripped, expression))
}

fn structurally_bound_where_x_clause<'a>(clause: TextPair<'a>) -> TextPair<'a> {
    let clause = clause.trim_start().trim_end_matches('.').trim_end();
    // CR 613.4c: a "+X/+Y" pump binds each axis to its own quantity via
    // "<X quantity>, and Y is <Y quantity>" (Aspect of Wolf). The "and Y is …"
    // is a continuation of the SAME binding, not a new instruction, so keep the
    // whole clause when both halves independently parse as where-X quantities —
    // `parse_dynamic_pt_in_text` then splits it back and assigns each half to its
    // axis. Guarded on both halves parsing so a genuine "…, and <verb>" next
    // instruction still falls through to the comma-bounding below.
    if let Ok((_, (x_part, y_part))) = nom_primitives::split_once_on(clause.lower, ", and y is ") {
        if parse_where_x_quantity_expression(x_part).is_some()
            && parse_where_x_quantity_expression(y_part).is_some()
        {
            return clause;
        }
    }
    let mut has_comma = false;
    let mut best_end = None;

    for (idx, _) in clause.lower.match_indices(',') {
        has_comma = true;
        let candidate = clause.slice(0, idx).trim_end();
        if !candidate.is_empty() && parse_where_x_quantity_expression(candidate.original).is_some()
        {
            best_end = Some(candidate.len());
        }
    }

    if let Some(expr) = parse_where_x_quantity_expression(clause.original) {
        let is_constraint = matches!(
            expr,
            QuantityExpr::Ref {
                qty: QuantityRef::Variable { ref name },
            } if name == "X"
        );
        if !is_constraint || best_end.is_none() || !has_comma {
            best_end = Some(clause.len());
        }
    }

    best_end
        .map(|end| clause.slice(0, end).trim_end())
        .unwrap_or(clause)
}

pub(super) fn strip_leading_sequence_connector(text: &str) -> &str {
    let trimmed = text.trim_start();

    if trimmed.eq_ignore_ascii_case("then") {
        return "";
    }

    // Try to strip a leading sequence connector using nom alt().
    // Mixed case requires explicit variants since nom tag() is exact-match.
    // CR 608.2c: "Also" is an additive sequence connector at clause start
    // (Beast Mode); strip like "then"/"and". Position-0 only — mid-sentence
    // "also" (e.g. Repulsor Blast's "it also deals") is never reached here.
    match alt((
        tag::<_, _, OracleError<'_>>("Then, "),
        tag("Then "),
        tag("then, "),
        tag("then "),
        tag("and "),
        tag("And "),
        tag("Also, "),
        tag("Also "),
        tag("also, "),
        tag("also "),
    ))
    .parse(trimmed)
    {
        Ok((rest, _)) => rest,
        Err(_) => trimmed,
    }
}

/// CR 107.3c: A "where X is …" clause DEFINES the value of X in the ability's
/// text — the controller does not choose it. Bind the X placeholder to the typed
/// quantity the clause names.
///
/// Returns `None` when the clause defines X but the parser cannot represent that
/// definition. That is a PARSE FAILURE and callers MUST surface it through
/// `Effect::unimplemented`; they must never fabricate a substitute value.
///
/// This function previously fell back to `PtValue::Variable("<raw oracle text>")`.
/// That fallback was a silent lie: `resolve_variable_pt` (game/effects/pump.rs)
/// dispatches only `X`/`-X` and returns `None` for any other content, so
/// `pt_modifications` pushed NO `ContinuousModification` at all and the pump
/// resolved as a +0/+0 no-op — while the raw text still rendered as a supported
/// dynamic quantity in the coverage report. The node was well-typed and
/// completely dead. Honest failure is the only correct answer here.
fn apply_where_x_expression(value: PtValue, where_x: WhereXBinding<'_>) -> Option<PtValue> {
    match (value, where_x.expression) {
        (PtValue::Variable(alias), Some(expression)) if alias.eq_ignore_ascii_case("X") => {
            where_x.resolve_quantity(expression).map(PtValue::Quantity)
        }
        (PtValue::Variable(alias), Some(expression)) if alias.eq_ignore_ascii_case("-X") => {
            where_x.resolve_quantity(expression).map(|inner| {
                PtValue::Quantity(QuantityExpr::Multiply {
                    factor: -1,
                    inner: Box::new(inner),
                })
            })
        }
        // CR 107.3i: an X-bearing P/T slot does not always reach here as
        // `PtValue::Variable("X")`. When the clause grammar has already lowered the slot to
        // a quantity, the unbound placeholder survives one level down, inside the
        // expression tree — Tivash, Gloom Summoner's "create an X/X black Demon creature
        // token with flying, where X is the amount of life you gained this turn" lowers to
        // `PtValue::Quantity(Ref { Variable("X") })`, not `PtValue::Variable("X")`.
        // Matching only the bare-placeholder shape left that X unbound, and the token
        // entered as an 0/0 (dying immediately to CR 704.5f) while the face still rendered
        // as supported. Recurse so the where-clause owns every X in the slot, at whatever
        // depth it sits; `apply_where_x_quantity_expression` is a no-op on a slot that
        // holds no X, so a concrete P/T is left untouched.
        (PtValue::Quantity(quantity), Some(_)) => {
            apply_where_x_quantity_expression(quantity, where_x).map(PtValue::Quantity)
        }
        (value, _) => Some(value),
    }
}

/// CR 608.2c + CR 615.1a + CR 615.4: Collapse the "deal N damage … then prevent X
/// of that damage" idiom (Power Leak, Errant Minion) into a single computed-amount
/// `DealDamage` node.
///
/// Why collapse rather than reorder: prevention effects must already exist as a
/// replacement shield *before* the damage event, and cannot retroactively unwind
/// damage that has already been dealt (CR 615.1a / CR 615.4 — "can't go back in
/// time"). A `DealDamage` immediately followed by a `SequentialSibling`
/// `PreventDamage` deals its damage first and leaves a dangling, mistimed shield;
/// worse, a numeric `PreventionAmount::Next(n)` shield deplete per damage event
/// (CR 615.7), so any unconsumed capacity leaks onto a later, unrelated damage
/// event to the same recipient this turn. Folding the arithmetic into the damage
/// amount up front (max(N − X, 0)) is the only shape that yields the printed net
/// damage with no residual shield. This mirrors the shipped precedent of folding
/// "Destroy … It can't be regenerated" into one `Effect::Destroy { cant_regenerate }`
/// node rather than two effect nodes (CR 608.2c: later text modifies earlier text).
///
/// The rewrite fires ONLY on the exact structural shape — all five guards must hold
/// together, so it is a category rewrite (any "deal N then prevent the paid-mana
/// amount" card), never a card-name special case:
/// 1. this node's effect is `DealDamage { amount: Fixed(n), .. }`;
/// 2. its `sub_ability` is a `SequentialSibling`;
/// 3. that sub's effect is a blanket where-X prevention shield:
///    `PreventDamage { target: Any, damage_source_filter: None,
///    prevention_duration: None, scope: AllDamage, amount_dynamic: Some(expr), .. }`.
///
/// On a match the damage amount becomes `max(n − X, 0)` (`ClampMin { Offset {
/// Multiply(-1, expr), n }, 0 }` — CR 107.1b: a negative computed result uses 0),
/// the original `target`/`damage_source`/`excess` are preserved unchanged, and the
/// prevention node is spliced out, promoting anything that followed it (none exists
/// for Power Leak/Errant Minion today, but a future trailing rider is not dropped).
/// Recurses so the idiom is folded wherever it sits in the chain (e.g. beneath the
/// "that player may pay any amount of mana" `PayCost` head for Power Leak).
pub(super) fn fold_deal_damage_then_prevent_into_computed_amount(def: &mut AbilityDefinition) {
    // Guard 1: this node deals a fixed amount of damage.
    let n = match def.effect.as_ref() {
        Effect::DealDamage {
            amount: QuantityExpr::Fixed { value },
            ..
        } => *value,
        _ => {
            recurse_fold_deal_damage_then_prevent(def);
            return;
        }
    };

    // Guards 2 + 3: an immediately-following SequentialSibling that is the exact
    // blanket where-X prevention shield. Extract its dynamic prevention amount.
    let folded_expr = match def.sub_ability.as_ref() {
        Some(next) if next.sub_link == SubAbilityLink::SequentialSibling => {
            match next.effect.as_ref() {
                Effect::PreventDamage {
                    target: TargetFilter::Any,
                    damage_source_filter: None,
                    prevention_duration: None,
                    scope: PreventionScope::AllDamage,
                    amount_dynamic: Some(expr),
                    ..
                } => Some(expr.clone()),
                _ => None,
            }
        }
        _ => None,
    };

    let Some(expr) = folded_expr else {
        recurse_fold_deal_damage_then_prevent(def);
        return;
    };

    // CR 615.1a + CR 107.1b: net damage is max(n − X, 0). Preserve every other
    // DealDamage field (target already correctly TriggeringPlayer, plus
    // damage_source / excess) by mutating only the amount in place.
    if let Effect::DealDamage { amount, .. } = def.effect.as_mut() {
        *amount = QuantityExpr::ClampMin {
            inner: Box::new(QuantityExpr::Offset {
                inner: Box::new(QuantityExpr::Multiply {
                    factor: -1,
                    inner: Box::new(expr),
                }),
                offset: n,
            }),
            minimum: 0,
        };
    }

    // Splice out the PreventDamage node, promoting whatever followed it (if any).
    let promoted = def
        .sub_ability
        .as_mut()
        .and_then(|prevent_node| prevent_node.sub_ability.take());
    def.sub_ability = promoted;

    // Continue walking: the promoted chain (or any nested branch) may itself
    // contain the idiom.
    recurse_fold_deal_damage_then_prevent(def);
}

/// Recurse the fold into a definition's `sub_ability` chain. Kept separate so the
/// early-return arms above and the post-rewrite tail all share one walk.
fn recurse_fold_deal_damage_then_prevent(def: &mut AbilityDefinition) {
    if let Some(sub) = def.sub_ability.as_mut() {
        fold_deal_damage_then_prevent_into_computed_amount(sub);
    }
}

/// CR 608.2c + CR 615.12: Order a source-scoped "The damage can't be prevented."
/// rider (Combust, Pinpoint Avalanche, Flames of the Blood Hand)
/// ahead of the damage it modifies.
///
/// The rider is later text that modifies the earlier instruction (CR 608.2c), so
/// the damage it names is unpreventable when it is dealt. Lowered in printed
/// order, the restriction would be installed only after the damage event had
/// already passed through the prevention shields — an active shield would absorb
/// the damage the card says can't be prevented. The parser scopes the rider to
/// the resolving source (`RestrictionScope::SpecificSource`, bound at resolution),
/// so placing it first disables prevention only for that source's damage and
/// leaves existing shields intact for every other source (CR 615.12).
///
/// The rider moves in front of the whole run of ability-sourced damage
/// instructions that immediately precede it ("deals 3 damage to target creature
/// and 3 damage to you. The damage …" names both), keeping each node's own
/// fields; only the two links at the splice exchange places, so the rider takes
/// the run head's place in the chain. A rider with no preceding ability-sourced
/// damage, or one carrying its own condition, is left where it is. Walks the
/// `sub_ability` spine only, like `fold_deal_damage_then_prevent_into_computed_amount`.
pub(super) fn order_source_damage_prevention_disabled_before_its_damage(
    def: &mut AbilityDefinition,
) {
    // Each pass moves one rider strictly earlier and leaves it preceded by no
    // damage node, so the scan terminates after at most one pass per rider.
    while let Some((run_start, rider_index)) = misordered_damage_prevention_rider(def) {
        let rider_parent = nth_sub_ability_mut(def, rider_index - 1);
        let mut rider = rider_parent
            .sub_ability
            .take()
            .expect("the scan located the rider at this index");
        rider_parent.sub_ability = rider.sub_ability.take();

        if run_start == 0 {
            std::mem::swap(&mut rider.sub_link, &mut def.sub_link);
            std::mem::swap(def, &mut *rider);
            def.sub_ability = Some(rider);
        } else {
            let run_parent = nth_sub_ability_mut(def, run_start - 1);
            let mut run_head = run_parent
                .sub_ability
                .take()
                .expect("the scan located the damage run at this index");
            std::mem::swap(&mut rider.sub_link, &mut run_head.sub_link);
            rider.sub_ability = Some(run_head);
            run_parent.sub_ability = Some(rider);
        }
    }
}

/// The first `(run_start, rider_index)` on the `sub_ability` spine where a
/// source-scoped damage-prevention-disabled rider directly follows a run of
/// ability-sourced damage instructions beginning at `run_start`.
fn misordered_damage_prevention_rider(def: &AbilityDefinition) -> Option<(usize, usize)> {
    let mut run_start = None;
    let mut node = Some(def);
    let mut index = 0;
    while let Some(current) = node {
        if let Some(start) = run_start {
            if is_source_damage_prevention_disabled_rider(current) {
                return Some((start, index));
            }
        }
        run_start = if deals_damage_from_ability_source(&current.effect) {
            run_start.or(Some(index))
        } else {
            None
        };
        node = current.sub_ability.as_deref();
        index += 1;
    }
    None
}

/// CR 615.12: the unconditional, sentence-linked restriction the anaphoric
/// "The damage can't be prevented." lowers to.
fn is_source_damage_prevention_disabled_rider(def: &AbilityDefinition) -> bool {
    def.sub_link == SubAbilityLink::SequentialSibling
        && def.condition.is_none()
        && matches!(
            def.effect.as_ref(),
            Effect::AddRestriction {
                restriction: GameRestriction::DamagePreventionDisabled {
                    scope: Some(RestrictionScope::SpecificSource(_)),
                    ..
                },
            }
        )
}

/// CR 120.2b: a damage instruction whose source is the resolving ability's own
/// source (no `damage_source` override), so the rider's source scope covers it.
fn deals_damage_from_ability_source(effect: &Effect) -> bool {
    matches!(
        effect,
        Effect::DealDamage {
            damage_source: None,
            ..
        } | Effect::DamageAll {
            damage_source: None,
            ..
        } | Effect::DamageEachPlayer { .. }
    )
}

fn nth_sub_ability_mut(def: &mut AbilityDefinition, n: usize) -> &mut AbilityDefinition {
    let mut node = def;
    for _ in 0..n {
        node = node
            .sub_ability
            .as_deref_mut()
            .expect("the scan walked this sub_ability spine");
    }
    node
}

/// CR 601.2h + CR 106.4: Recognize the "the [total ]amount of mana [<payer> ]paid
/// this way" where-X binding phrase across its known surface variants. Composed
/// along its grammar axes rather than enumerating one `tag()` literal per card:
///
/// - fixed `"the "` lead,
/// - optional `"total "` qualifier (Join Forces cards),
/// - fixed `"amount of mana "` head — deliberately mana-scoped so it can never
///   match the `{E}` (energy) "paid this way" family (CR 106 vs CR 122),
/// - optional payer-subject clause (`"that player "` / `"they "` / bare),
/// - fixed `"paid this way"` tail.
///
/// Operates on already-lowercased input. Callers require an empty remainder.
fn parse_amount_of_mana_paid_this_way(input: &str) -> OracleResult<'_, ()> {
    let (input, _) = tag("the ").parse(input)?;
    let (input, _) = opt(tag("total ")).parse(input)?;
    let (input, _) = tag("amount of mana ").parse(input)?;
    let (input, _) = opt(alt((tag("that player "), tag("they ")))).parse(input)?;
    let (input, _) = tag("paid this way").parse(input)?;
    Ok((input, ()))
}

/// Whether a where-X / equal-to quantity phrase may read a non-determiner
/// "<name>'s power/toughness" as the card's own printed name
/// (`parse_where_x_printed_name_possessive_stat`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PrintedNamePossessive {
    /// The where-X binder: "where X is Halana and Alena's power" names the source.
    Source,
    /// The count entry's equal-to chain: a foreign possessive ("your
    /// Ring-bearer's power") is a miss, never the source's own stat.
    Declined,
}

/// CR 107.3c + CR 608.2c: a where-X clause plus the players its count's
/// controller anaphors ("they control", "that player controls") may bind to.
///
/// The two axes travel together because they are read together: the expression
/// is the text to interpret, and the antecedents decide which player a
/// *relative* controller phrase inside that text names. Carrying them as one
/// typed binding rather than two parallel parameters keeps every pass-through
/// site in the rewriter family unchanged, and gives the next axis a home instead
/// of a fourth positional argument.
///
/// `bare` is the no-antecedent form: with no antecedent in scope a relative
/// phrase falls through to `oracle_target`'s documented legacy seeds
/// (`interim_you_anaphor_seed` → `You`), which is the behavior every call site
/// had before this binding existed. Supplying antecedents is therefore strictly
/// additive — it can only change cards that actually have an antecedent.
///
/// `slot` is the consumer axis: what the bound X feeds. A consumer that adds X
/// as a signed P/T adjustment marks it with [`Self::as_pt_adjustment`], so
/// [`Self::resolve_quantity`] can apply the CR 107.1b clamp the consumer's
/// handler does not.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct WhereXBinding<'a> {
    /// The `", where X is …"` text, absent when the clause printed none.
    pub(crate) expression: Option<&'a str>,
    /// The players a relative controller phrase in `expression` can bind to.
    /// `None` means none were in scope at the lowering site.
    pub(crate) antecedents: Option<&'a PlayerAntecedents>,
    /// What the bound X feeds.
    pub(crate) slot: WhereXSlot,
}

/// What a where-X value feeds, which decides whether a negative X must be
/// clamped at the X boundary (CR 107.1b).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum WhereXSlot {
    /// A count, amount or set P/T value. Count/amount handlers clamp a negative
    /// result themselves (CR 107.1b); CR 107.1b exempts effects that set P/T.
    #[default]
    Amount,
    /// The signed amount a "gets ±X/±X" modification adds (CR 613.4c); a
    /// negative X is clamped to 0 here (CR 107.1b).
    PtAdjustment,
}

impl<'a> WhereXBinding<'a> {
    /// A where-X expression with no player antecedent in scope.
    pub(crate) fn bare(expression: Option<&'a str>) -> Self {
        Self {
            expression,
            antecedents: None,
            slot: WhereXSlot::Amount,
        }
    }

    /// A where-X expression together with the antecedents captured at the
    /// lowering site, from [`ParseContext::player_antecedents`].
    pub(crate) fn new(expression: Option<&'a str>, antecedents: &'a PlayerAntecedents) -> Self {
        Self {
            expression,
            antecedents: Some(antecedents),
            slot: WhereXSlot::Amount,
        }
    }

    /// The same antecedents against a different expression — used where a seam
    /// licenses or normalizes the printed tail before the rewrites read it.
    pub(crate) fn with_expression(self, expression: Option<&'a str>) -> Self {
        Self { expression, ..self }
    }

    /// CR 613.4c: the same binding, feeding the signed amount a "gets ±X/±X"
    /// modification adds.
    pub(crate) fn as_pt_adjustment(self) -> Self {
        Self {
            slot: WhereXSlot::PtAdjustment,
            ..self
        }
    }

    /// The antecedents to parse this binding's count under. An absent set is the
    /// empty one, which `bind_controller_phrase` fails closed on so the legacy
    /// seeds still decide — see the type docs.
    fn antecedents_or_empty(&self) -> PlayerAntecedents {
        self.antecedents.cloned().unwrap_or_default()
    }

    fn event_source_owner(self) -> bool {
        self.antecedents
            .and_then(|antecedents| antecedents.characteristic_pronoun_owner)
            == Some(ObjectScope::EventSource)
    }

    /// Bind the trigger's bare demonstrative where-X stat before a consumer's
    /// context-free quantity grammar runs.
    pub(super) fn resolve_trigger_event_stat(self) -> Option<QuantityExpr> {
        if !self.event_source_owner() {
            return None;
        }
        let (_, qty) = parse_demonstrative_object_stat(self.expression?, ObjectScope::EventSource)?;
        Some(QuantityExpr::Ref { qty })
    }

    #[inline(never)]
    pub(crate) fn resolve_player_population(
        &self,
        expression: &str,
    ) -> Option<Result<QuantityExpr, nom_quantity::InvalidWhereXPlayerPopulation>> {
        let empty = PlayerAntecedents::default();
        nom_quantity::bind_where_x_player_population(
            &expression.to_lowercase(),
            self.antecedents.unwrap_or(&empty),
        )
        .map(|bound| bound.map(|qty| self.slot.bind(QuantityExpr::Ref { qty })))
    }

    /// CR 107.3c: parse a where-X definition under this binding's antecedents.
    ///
    /// The single authority for "turn where-X text into a quantity" — every leaf
    /// site goes through here so the expression and the antecedents it is read
    /// under cannot drift apart at a call site. `expression` is passed rather
    /// than read from `self` because some seams rewrite the tail (licensing,
    /// nested owners) before the count is resolved. The slot then binds X
    /// ([`WhereXSlot::bind`]).
    pub(crate) fn resolve_quantity(&self, expression: &str) -> Option<QuantityExpr> {
        let antecedents = self.antecedents_or_empty();
        let x = parse_where_x_quantity_expression_with_antecedents(expression, &antecedents)?;
        Some(self.slot.bind(x))
    }
}

impl WhereXSlot {
    /// CR 107.1b: a negative X feeding a signed P/T adjustment is 0.
    pub(crate) fn bind(self, x: QuantityExpr) -> QuantityExpr {
        match self {
            WhereXSlot::Amount => x,
            WhereXSlot::PtAdjustment => match x {
                QuantityExpr::ClampMin { minimum, .. } if minimum >= 0 => x,
                QuantityExpr::ClampMin { .. }
                | QuantityExpr::Ref { .. }
                | QuantityExpr::Fixed { .. }
                | QuantityExpr::DivideRounded { .. }
                | QuantityExpr::Offset { .. }
                | QuantityExpr::Multiply { .. }
                | QuantityExpr::Sum { .. }
                | QuantityExpr::UpTo { .. }
                | QuantityExpr::Power { .. }
                | QuantityExpr::Difference { .. }
                | QuantityExpr::Max { .. } => QuantityExpr::ClampMin {
                    inner: Box::new(x),
                    minimum: 0,
                },
            },
        }
    }
}

pub(crate) fn parse_where_x_quantity_expression(where_x: &str) -> Option<QuantityExpr> {
    parse_where_x_quantity_with_owner(
        where_x,
        PrintedNamePossessive::Source,
        None,
        &PlayerAntecedents::default(),
    )
}

/// CR 608.2c + CR 115.1a: bind relative controller phrases against the
/// supplied antecedent rungs, such as a per-player iteration or a declared
/// target player.
/// CR 608.2k: the trigger-event characteristic rung supplies the antecedent
/// for a bare demonstrative where-X expression as well as a possessive pronoun.
pub(crate) fn parse_where_x_quantity_expression_with_antecedents(
    where_x: &str,
    antecedents: &PlayerAntecedents,
) -> Option<QuantityExpr> {
    if let Some(stat) = WhereXBinding::new(Some(where_x), antecedents).resolve_trigger_event_stat()
    {
        return Some(stat);
    }
    parse_where_x_quantity_with_owner(
        where_x,
        PrintedNamePossessive::Source,
        antecedents.characteristic_pronoun_owner,
        antecedents,
    )
}

/// Every arm of [`parse_where_x_quantity_expression`] except the printed-name
/// possessive arm. The count entry's equal-to chain
/// (`oracle_util::parse_equal_to_count`) reads its quantity through this core so
/// a foreign possessive stays a miss instead of becoming the source's power.
pub(crate) fn parse_where_x_quantity_core(where_x: &str) -> Option<QuantityExpr> {
    parse_where_x_quantity_with_owner(
        where_x,
        PrintedNamePossessive::Declined,
        None,
        &PlayerAntecedents::default(),
    )
}

/// CR 608.2k: owner-threaded where-X tail parse. Identical arm order to
/// [`parse_where_x_quantity_expression`]; the only difference is that the CDA
/// interpreter (and the N-plus/minus recursion) runs with `owner` as the
/// `characteristic_pronoun_owner`, so possessive pronouns ("its power", "2
/// plus its power", "half its toughness") bind the owner structurally during
/// the shared parse instead of defaulting to `Source`. Used for boon-granted
/// "it"/"that" perpetual tails, where the pronoun names the triggering
/// object; the antecedent-threaded entry
/// ([`parse_where_x_quantity_expression_with_antecedents`]) supplies the same
/// owner from its characteristic rung. Explicit self-references ("~'s power")
/// keep `Source` — the pronoun grammar never matches them.
pub(crate) fn parse_where_x_quantity_expression_with_owner(
    where_x: &str,
    owner: ObjectScope,
) -> Option<QuantityExpr> {
    parse_where_x_quantity_with_owner(
        where_x,
        PrintedNamePossessive::Source,
        Some(owner),
        &PlayerAntecedents::default(),
    )
}

fn parse_where_x_quantity_with_owner(
    where_x: &str,
    possessive: PrintedNamePossessive,
    characteristic_pronoun_owner: Option<ObjectScope>,
    player_antecedents: &PlayerAntecedents,
) -> Option<QuantityExpr> {
    let expression = where_x.trim().trim_end_matches('.');
    let expression_lower = expression.to_ascii_lowercase();
    // A recognized player population must bind before the generic readers
    // can apply an implicit controller or drop the zone's owner.
    if let Some(bound) =
        nom_quantity::bind_where_x_player_population(&expression_lower, player_antecedents)
    {
        return bound.ok().map(|qty| QuantityExpr::Ref { qty });
    }
    // CR 701.54a + CR 208.1: the ability controller's current Ring-bearer.
    if all_consuming((
        tag::<_, _, OracleError<'_>>("your ring-bearer"),
        crate::parser::oracle_nom::condition::parse_apostrophe_s,
        tag(" power"),
    ))
    .parse(expression_lower.as_str())
    .is_ok()
    {
        return Some(QuantityExpr::Ref {
            qty: QuantityRef::Power {
                scope: ObjectScope::RingBearer,
                target_slot: crate::types::ability::PowerTargetSlot::Derived,
            },
        });
    }

    // CR 702.51c + CR 603.3: Knight-Errant of Eos reads the number of
    // creatures that convoked the spell which became this permanent. The
    // casting pipeline preserves that count through the zone change, so the
    // ETB reveal filter can use the existing source-relative quantity.
    if all_consuming(preceded(
        tag::<_, _, OracleError<'_>>("the number of creatures that convoked "),
        alt((tag("this creature"), tag("~"))),
    ))
    .parse(expression_lower.as_str())
    .is_ok()
    {
        return Some(QuantityExpr::Ref {
            qty: QuantityRef::ConvokedCreatureCount,
        });
    }
    // CR 107.3i + CR 608.2g: Within a single resolution, X has one value used
    // everywhere it appears. Join Forces ("Each player draws X cards, where
    // X is the total amount of mana paid this way") binds X to the total
    // payments accumulated by the upstream `PayCost { Mana { X } }` loop:
    // `engine_resolution_choices::handle_resolution_choice` stamps the
    // accumulated total onto the chained `chosen_x` slot at each
    // `PayAmountChoice` round-trip. Normalizing the phrase to
    // `QuantityRef::Variable("X")` lets the existing X-resolution machinery
    // do the rest — this is also the one-line fix that unblocks Collective
    // Voyage (#131), Alliance of Arms, Shared Trauma, and Mana-Charged
    // Dragon, since all five Join Forces cards share this binding phrase.
    // CR 601.2h + CR 106.4: The "amount of mana … paid this way" family binds X
    // to the mana accumulated by the upstream `PayAmountChoice` loop regardless
    // of the surface phrasing. Rather than one literal per card, compose the
    // shared structural axes: the fixed "the " lead, an optional "total "
    // qualifier (Join Forces cards — Alliance of Arms, Collective Voyage,
    // Mana-Charged Dragon, Minds Aglow, Shared Trauma), the fixed
    // "amount of mana " head, an optional payer-subject clause ("that player " —
    // Power Leak / Errant Minion; "they " — Liege of the Hollows; or bare), and
    // the fixed "paid this way" tail. The head is deliberately kept mana-scoped
    // ("amount of mana", never a resource-generic capture) so it structurally
    // cannot match the energy variants ("amount of {E} paid this way" — CR 106
    // vs CR 122), which are handled elsewhere.
    if parse_amount_of_mana_paid_this_way(expression_lower.as_str())
        .is_ok_and(|(rest, ())| rest.is_empty())
    {
        return Some(QuantityExpr::Ref {
            qty: QuantityRef::Variable {
                name: "X".to_string(),
            },
        });
    }
    // CR 107.3i + CR 608.2g: "where X is less than or equal to <bound>" is a
    // constraint on the player's chosen X (not a definition of X's exact
    // value). Well of Lost Dreams pays {X} mana and draws X cards; the bound
    // only limits what the player may choose — the actual drawn count is the
    // amount paid (resolved via `chosen_x`). Preserving Variable("X") lets the
    // existing PayAmountChoice → chosen_x → draw machinery work correctly.
    if parse_comparator_prefix(expression_lower.as_str())
        .is_some_and(|(_, bound)| !bound.trim().is_empty())
    {
        return Some(QuantityExpr::Ref {
            qty: QuantityRef::Variable {
                name: "X".to_string(),
            },
        });
    }
    if let Ok((rest_lower, (n, sign))) = (
        nom_primitives::parse_number,
        alt((
            value(1i32, tag::<_, _, OracleError<'_>>(" plus ")),
            value(-1i32, tag(" minus ")),
        )),
    )
        .parse(expression_lower.as_str())
    {
        let consumed = expression_lower.len() - rest_lower.len();
        if let Some(inner) = parse_where_x_quantity_with_owner(
            &expression[consumed..],
            possessive,
            characteristic_pronoun_owner,
            player_antecedents,
        ) {
            let inner = if sign < 0 {
                QuantityExpr::Multiply {
                    factor: -1,
                    inner: Box::new(inner),
                }
            } else {
                inner
            };
            let offset = QuantityExpr::Offset {
                inner: Box::new(inner),
                offset: n as i32,
            };
            // CR 107.1b: "where X is N minus …" can resolve negative; damage
            // and other effect-result quantities use zero instead (The Rack).
            return Some(if sign < 0 {
                QuantityExpr::ClampMin {
                    inner: Box::new(offset),
                    minimum: 0,
                }
            } else {
                offset
            });
        }
    }
    if let Some(expr) = parse_where_x_cards_named_in_all_graveyards(expression) {
        return Some(expr);
    }
    if let Some(expr) = parse_where_x_kicker_count(expression) {
        return Some(expr);
    }
    if let Some(expr) = parse_where_x_scry_look_count(expression) {
        return Some(expr);
    }
    if let Some(expr) = parse_where_x_exiled_card_power(expression_lower.as_str()) {
        return Some(expr);
    }
    let lower = expression.to_ascii_lowercase();
    if tag::<_, _, OracleError<'_>>("the number of times ")
        .parse(lower.as_str())
        .is_ok()
    {
        return None;
    }
    // CR 608.2c + CR 115.10a + CR 202.3: "that card's mana value" in a "where X
    // is …" binding is anaphoric, not targeted. The revealed/looked-at card is
    // an affected object introduced by an earlier instruction in the SAME
    // ability (e.g. Twilight Prophet's "reveal the top card … Each opponent
    // loses X life … where X is that card's mana value") — CR 115.10a: it is
    // NOT a target (no "target" word), so it must resolve against the anaphoric
    // referent, not the empty target slot. `parse_cda_quantity` (below) would
    // hard-map "that card's mana value" to `ObjectScope::Target` (see
    // `oracle_target::parse_mana_value_reference_qty`), which reads only the
    // target slot and yields 0 at runtime. Route ONLY the literal "card"
    // possessive through `parse_event_context_quantity`, which classifies the
    // demonstrative referent as `ObjectScope::Demonstrative` (resolved via
    // `effect_context_object` — the revealed card, LKI-snapshotted before it
    // moves zones, CR 202.3 mana value). "card" is the only unambiguously-safe
    // referent: unlike "creature"/"permanent"/"planeswalker" (which are correct
    // `Target` for targeted where-X cards like Feeding Grounds) it is never a
    // battlefield target here. "spell" is explicitly excluded — its current
    // `EventSource` binding (Draining Whelk class) must be preserved, and
    // `parse_event_context_quantity` would instead emit `Demonstrative` for it.
    // Restricted to the mana-value property only (CR 202.3), never power /
    // toughness.
    if is_that_card_mana_value_where_x(expression_lower.as_str()) {
        // Pass the already-trimmed `expression` (trailing `.` stripped at the top
        // of this fn), not the raw `where_x`: the guard matches the
        // trimmed phrase, so a punctuation-bearing input like "that card's mana
        // value." must resolve through the same trimmed text or the demonstrative
        // binding would fall back to `None` and the bug would survive.
        return parse_event_context_quantity(expression);
    }
    // CR 608.2c + CR 202.3: the prepositional twin, "the mana value of that
    // card" (Yuna's Whistle) — the same demonstrative, non-target referent as
    // the possessive above, so it binds the same `ObjectScope::Demonstrative`
    // (the effect-context object: e.g. a reveal-until hit's pre-move LKI).
    if is_mana_value_of_that_card_where_x(expression_lower.as_str()) {
        return Some(QuantityExpr::Ref {
            qty: QuantityRef::ObjectManaValue {
                scope: ObjectScope::Demonstrative,
            },
        });
    }
    // CDA-quantity classification takes precedence: it is the more specific
    // where-X interpreter (object counts, "that spell's mana value",
    // "the number of age counters on this enchantment", etc.).
    // CR 608.2c + CR 115.1a: the count's own controller anaphor ("they control",
    // "that player controls") binds to the player the ability introduced, so the
    // antecedents captured at the lowering site must reach the CDA interpreter.
    // `parse_cda_quantity` is the no-context entry and cannot see them, which is
    // why a relative phrase used to fall through to `oracle_target`'s
    // `interim_you_anaphor_seed` and read the caster. Seeding the
    // `ParseContext` fields that `ParseContext::player_antecedents` derives its
    // rungs from round-trips the set exactly: `declared_player_scope` restores
    // both declared rungs (`declared_they` is that same scope gated on
    // `prior_player_declaration`), and `relative_player_scope` restores
    // `third_person`. The phrase-specific opponent scope round-trips directly.
    // An empty set leaves every rung `None`, so
    // `bind_controller_phrase` fails closed and the legacy seeds still decide —
    // the pre-existing behavior.
    let mut cda_ctx = ParseContext {
        characteristic_pronoun_owner,
        declared_player_scope: player_antecedents.declared_that_player.clone(),
        prior_player_declaration: player_antecedents.declared_they.is_some(),
        relative_player_scope: player_antecedents.third_person.clone(),
        relative_opponent_scope: player_antecedents.relative_opponent,
        ..ParseContext::default()
    };
    let cda_expr = parse_cda_quantity_with_context(where_x, &mut cda_ctx);
    if let Some(expr) = cda_expr {
        return Some(expr);
    }
    // CR 107.3i: Keep the compositional nom quantity grammar available to
    // where-X bindings after the more-specific CDA interpreter has declined
    // them. This supplies a single X value for past-tense event-subject forms
    // such as "the number of counters it had" without a card-name-specific
    // token parser.
    if let Ok((_, qty)) = nom_quantity::parse_quantity_ref_complete(expression_lower.as_str()) {
        return Some(QuantityExpr::Ref { qty });
    }
    // CR 107.3i + CR 115.1: Some where-X definitions spell the count as
    // "the number of <for-each clause>" where the clause itself may need a
    // target player ("Islands target opponent controls"). Keep that grammar in
    // the shared where-X interpreter so every effect family gets the same
    // `ControllerRef::TargetPlayer` quantity binding.
    if let Some(expr) = parse_where_x_number_of_for_each_clause(expression_lower.as_str()) {
        return Some(expr);
    }
    // CR 107.3f + CR 113.7: "where X is [printed card name]'s power" refers to the
    // ability source (Halana and Alena, Partners). Must precede
    // `parse_event_context_quantity`, which only recognizes anaphoric/participle
    // possessives.
    if possessive == PrintedNamePossessive::Source {
        if let Some(expr) = parse_where_x_printed_name_possessive_stat(expression_lower.as_str()) {
            return Some(expr);
        }
    }
    // CR 706.2 + CR 706.4: "where X is the result" of a die roll / coin flip
    // binds X to the rolled value via the shared `EventContextAmount` channel
    // (the same one inline "you gain life equal to the result" cards use). This
    // is a FALLBACK below `parse_cda_quantity` — `parse_event_context_quantity`
    // has a broad `parse_quantity_ref` fallback that would otherwise mis-classify
    // CDA-handled phrases, so CDA must win first. `parse_cda_quantity` returns
    // `None` for the bare die-result phrase (see `cda_quantity_returns_none_for_the_result`),
    // so this fallback is what binds Ancient Bronze Dragon's "where X is the result".
    crate::parser::oracle_quantity::parse_event_context_quantity(where_x)
}

/// CR 607.2a + CR 607.3 + CR 608.2h: "where X is the power of the exiled card"
/// is the power of the card(s) in exile linked to this object; with several
/// linked cards X is their sum. Bishop of Binding ("Whenever this creature
/// attacks, target Vampire gets +X/+X until end of turn, where X is the power of
/// the exiled card") and Redemptor Dreadnought print it.
///
/// The `CardTypeSetSource::ExiledBySource` population reads the linked-exile
/// authority (`linked_exile_for_context` in game/quantity.rs), the same pile
/// "if a card is exiled with it" (`QuantityRef::CardsExiledBySource`) counts.
fn parse_where_x_exiled_card_power(expression_lower: &str) -> Option<QuantityExpr> {
    all_consuming(value(
        QuantityExpr::Ref {
            qty: QuantityRef::PropertyAggregate(
                PropertyAggregate::new(
                    AggregateFunction::Sum,
                    ObjectProperty::Power,
                    CardTypeSetSource::ExiledBySource,
                )
                .expect("statically valid property aggregate"),
            ),
        },
        tag::<_, _, OracleError<'_>>("the power of the exiled card"),
    ))
    .parse(expression_lower)
    .ok()
    .map(|(_, expr)| expr)
}

/// CR 608.2c + CR 202.3: Match EXACTLY `that card's mana value` (or its
/// `converted mana cost` synonym; CR 202.3 defines the mana value) — the
/// anaphoric "that card's MV"
/// where-X referent. Matches only the literal `card` possessive (never `spell`,
/// `creature`, `permanent`, or `planeswalker`) and only the mana-value property
/// (never power/toughness). Callers route a positive match through
/// `parse_event_context_quantity` so the referent classifies as
/// `ObjectScope::Demonstrative` (CR 115.10a: not a target).
fn is_that_card_mana_value_where_x(expression_lower: &str) -> bool {
    all_consuming(preceded(
        tag::<_, _, OracleError<'_>>("that card's "),
        alt((tag("mana value"), tag("converted mana cost"))),
    ))
    .parse(expression_lower)
    .is_ok()
}

/// CR 608.2c + CR 202.3: Match EXACTLY `the mana value of that card` (or the
/// `converted mana cost` synonym) — the prepositional form of
/// [`is_that_card_mana_value_where_x`], with the same literal-`card`-only and
/// mana-value-only restrictions.
pub(super) fn is_mana_value_of_that_card_where_x(expression_lower: &str) -> bool {
    all_consuming(parse_mana_value_of_that_card)
        .parse(expression_lower)
        .is_ok()
}

/// The property and demonstrative referent shared by resolution quantities
/// and the printed X definition on a linked exile reader.
pub(in crate::parser) fn parse_mana_value_of_that_card(input: &str) -> OracleResult<'_, ()> {
    value(
        (),
        (
            tag("the "),
            alt((tag("mana value"), tag("converted mana cost"))),
            tag(" of that card"),
        ),
    )
    .parse(input)
}

/// CR 107.3f + CR 113.7: Printed-name possessive in a where-X binding
/// ("Halana and Alena's power" → `Power { scope: Source }`). Determiner-led
/// forms ("the sacrificed creature's power", "~'s power") are rejected here and
/// handled by `parse_cda_quantity` / `parse_event_context_quantity` upstream.
fn parse_where_x_printed_name_possessive_stat(expression_lower: &str) -> Option<QuantityExpr> {
    let blocked_prefix = alt((
        tag::<_, _, OracleError<'_>>("that "),
        tag("the "),
        tag("target "),
        tag("its "),
        tag("this "),
        tag("sacrificed "),
        tag("discarded "),
        tag("destroyed "),
        tag("exiled "),
        tag("milled "),
        tag("revealed "),
        tag("targeted "),
        tag("entered "),
        tag("~"),
    ));
    let non_empty = |subject: &str| subject.chars().any(|c| !c.is_whitespace());
    let possessive_stat = alt((
        map(
            (
                verify(take_until::<_, _, OracleError<'_>>("'s power"), non_empty),
                tag("'s power"),
            ),
            |(_, _)| QuantityRef::Power {
                scope: ObjectScope::Source,
                target_slot: crate::types::ability::PowerTargetSlot::Derived,
            },
        ),
        map(
            (
                verify(
                    take_until::<_, _, OracleError<'_>>("'s toughness"),
                    non_empty,
                ),
                tag("'s toughness"),
            ),
            |(_, _)| QuantityRef::Toughness {
                scope: ObjectScope::Source,
            },
        ),
    ));
    let (_, qty) = all_consuming(preceded(not(blocked_prefix), possessive_stat))
        .parse(expression_lower)
        .ok()?;
    Some(QuantityExpr::Ref { qty })
}

fn parse_where_x_number_of_for_each_clause(expression_lower: &str) -> Option<QuantityExpr> {
    let (clause, _) = tag::<_, _, OracleError<'_>>("the number of ")
        .parse(expression_lower)
        .ok()?;
    parse_for_each_clause_expr(clause)
}

fn parse_where_x_cards_named_in_all_graveyards(where_x: &str) -> Option<QuantityExpr> {
    let lower = where_x.to_ascii_lowercase();
    let (rest, name_lower) = preceded(
        tag::<_, _, OracleError<'_>>("the number of cards named "),
        take_until(" in all graveyards"),
    )
    .parse(lower.as_str())
    .ok()?;
    let (rest, _) = tag::<_, _, OracleError<'_>>(" in all graveyards")
        .parse(rest)
        .ok()?;
    let (rest, _) = opt(tag::<_, _, OracleError<'_>>(" as you cast this spell"))
        .parse(rest)
        .ok()?;
    if !rest.is_empty() || name_lower.trim().is_empty() {
        return None;
    }
    let name_offset = lower.find(name_lower)?;
    let name = where_x[name_offset..name_offset + name_lower.len()].trim();
    Some(QuantityExpr::Ref {
        qty: QuantityRef::ObjectCount {
            filter: TargetFilter::Typed(TypedFilter {
                type_filters: vec![TypeFilter::Card],
                controller: None,
                properties: vec![
                    FilterProp::Named {
                        name: name.to_string(),
                    },
                    FilterProp::InZone {
                        zone: Zone::Graveyard,
                    },
                ],
            }),
        },
    })
}

fn parse_where_x_kicker_count(where_x: &str) -> Option<QuantityExpr> {
    let lower = where_x.to_ascii_lowercase();
    let (_, qty) = nom_quantity::parse_kicker_count_where_x_expression(lower.as_str()).ok()?;
    Some(QuantityExpr::Ref { qty })
}

/// CR 701.22a: "where X is the number of cards looked at while scrying this
/// way" (Elrond, Master of Healing) binds X to the effective (post-clamp)
/// look count of the scry that fired the enclosing "whenever you scry"
/// trigger — `QuantityRef::TriggeringScryLookCount`, resolved per-trigger
/// from that trigger's own preserved scry event. Delegates to the composed
/// grammar in `oracle_nom::quantity` (shared with the general quantity-ref
/// channel); the where-X binder additionally requires the phrase to own the
/// entire expression.
fn parse_where_x_scry_look_count(where_x: &str) -> Option<QuantityExpr> {
    let lower = where_x.to_ascii_lowercase();
    let (rest, qty) = nom_quantity::parse_scry_look_count_ref(lower.as_str()).ok()?;
    rest.is_empty().then_some(QuantityExpr::Ref { qty })
}

/// CR 107.3c: A "where X is …" clause DEFINES the value of X in the ability's
/// text — the controller does not choose it. Bind every X reference in the
/// quantity channel to the typed quantity the clause names.
///
/// Returns `None` when the clause defines X but the parser cannot represent that
/// definition. That is a PARSE FAILURE and callers MUST surface it through
/// `Effect::unimplemented`; they must never fabricate a substitute value.
///
/// This function previously fell back to
/// `QuantityRef::Variable { name: "<raw oracle text>" }`. That fallback was a
/// silent lie, and it is the quantity-channel twin of the `PtValue::Variable`
/// lie removed in the P/T channel: `game/quantity.rs` dispatches the non-`"X"`
/// `Variable` arm through `state.last_named_choice` and `.unwrap_or(0)`, so the
/// quantity read 0 — or, worse, an unrelated number left behind by some earlier
/// "choose a number" — while the raw text still rendered as a supported dynamic
/// quantity in the coverage report. Porcuparrot dealt 0 damage; Abby made 0
/// tokens. Every such node was well-typed and completely dead. Honest failure is
/// the only correct answer here.
///
/// Note that `None` is returned ONLY when the node actually carries an X
/// reference (bare `Variable("X")` or `CostXPaid`) that this clause was supposed
/// to bind. A node with no X reference is returned unchanged as `Some`, so an
/// unrepresentable where-X clause on an ability that never uses X cannot poison
/// that ability.
pub(crate) fn apply_where_x_quantity_expression(
    value: QuantityExpr,
    where_x: WhereXBinding<'_>,
) -> Option<QuantityExpr> {
    Some(match value {
        // CR 107.3i: Generic "X is N or more" condition parsing defaults to
        // CostXPaid for X-cost spells, but a surrounding "where X is ..." clause
        // is the more specific binding and must own every X reference in the
        // ability, including later-sentence rider conditions.
        QuantityExpr::Ref {
            qty: QuantityRef::CostXPaid,
        } if where_x.expression.is_some() => {
            let expression = where_x.expression.expect("checked is_some above");
            where_x.resolve_quantity(expression)?
        }
        QuantityExpr::Ref {
            qty: QuantityRef::Variable { name },
        } if where_x.expression.is_some() && name.eq_ignore_ascii_case("X") => {
            let expression = where_x.expression.expect("checked is_some above");
            where_x.resolve_quantity(expression)?
        }
        // CR 107.3i: "search ... for up to X ..., where X is …" wraps the X
        // count in `UpTo`. Recurse into `max` so the defining clause rewrites
        // the inner `Variable("X")` (Oreskos Explorer's "up to X Plains cards"
        // must bind X to the where-clause population, not stay at 0). `up_to`
        // re-asserts the non-nesting invariant.
        QuantityExpr::UpTo { max } => {
            QuantityExpr::up_to(apply_where_x_quantity_expression(*max, where_x)?)
        }
        QuantityExpr::Offset { inner, offset } => QuantityExpr::Offset {
            inner: Box::new(apply_where_x_quantity_expression(*inner, where_x)?),
            offset,
        },
        QuantityExpr::ClampMin { inner, minimum } => QuantityExpr::ClampMin {
            inner: Box::new(apply_where_x_quantity_expression(*inner, where_x)?),
            minimum,
        },
        QuantityExpr::Multiply { factor, inner } => QuantityExpr::Multiply {
            factor,
            inner: Box::new(apply_where_x_quantity_expression(*inner, where_x)?),
        },
        QuantityExpr::DivideRounded {
            inner,
            divisor,
            rounding,
        } => QuantityExpr::DivideRounded {
            inner: Box::new(apply_where_x_quantity_expression(*inner, where_x)?),
            divisor,
            rounding,
        },
        QuantityExpr::Sum { exprs } => QuantityExpr::Sum {
            exprs: exprs
                .into_iter()
                .map(|expr| apply_where_x_quantity_expression(expr, where_x))
                .collect::<Option<Vec<_>>>()?,
        },
        QuantityExpr::Max { exprs } => QuantityExpr::Max {
            exprs: exprs
                .into_iter()
                .map(|expr| apply_where_x_quantity_expression(expr, where_x))
                .collect::<Option<Vec<_>>>()?,
        },
        QuantityExpr::Difference { left, right } => QuantityExpr::Difference {
            left: Box::new(apply_where_x_quantity_expression(*left, where_x)?),
            right: Box::new(apply_where_x_quantity_expression(*right, where_x)?),
        },
        QuantityExpr::Power { base, exponent } => QuantityExpr::Power {
            base,
            exponent: Box::new(apply_where_x_quantity_expression(*exponent, where_x)?),
        },
        other => other,
    })
}

/// Bind an X-bearing quantity slot in place, recording an unrepresentable
/// where-X definition instead of fabricating one (CR 107.3c).
///
/// This is the single authority for the "rewrite a quantity slot under a
/// where-X clause" operation: every call site in the where-X rewriter family
/// routes through it so that a failed bind is reported exactly once, in one
/// way — as `unbound`, which the caller converts to `Effect::unimplemented`.
/// Callers must never inspect the binding themselves or supply a default.
fn bind_where_x_quantity(
    slot: &mut QuantityExpr,
    where_x: WhereXBinding<'_>,
    unbound: &mut Option<String>,
) {
    match apply_where_x_quantity_expression(slot.clone(), where_x) {
        Some(bound) => *slot = bound,
        None => *unbound = where_x.expression.map(str::to_string),
    }
}

/// An absent slot has no X to bind, so `None` is left alone; a present one routes
/// through the single authority above.
fn bind_where_x_optional_quantity(
    slot: Option<&mut QuantityExpr>,
    where_x: WhereXBinding<'_>,
    unbound: &mut Option<String>,
) {
    if let Some(slot) = slot {
        bind_where_x_quantity(slot, where_x, unbound);
    }
}

/// CR 122.1 + CR 107.3i: "enters with X +1/+1 counters on it, where X is …" — the counter
/// COUNT of an enters-with rider is an ordinary where-X quantity slot. Shared by every
/// carrier of the `(CounterType, QuantityExpr)` rider shape (`Token`, `ChangeZone`,
/// `ChangeZoneAll`) so the rider binds identically wherever it appears; G'raha Tia, Scion
/// Reborn ("create a 1/1 … Hero … and put X +1/+1 counters on it") rides this slot, and it
/// sits BESIDE the token's own `count`/`power`/`toughness` rather than inside them.
fn bind_where_x_enter_with_counters(
    entries: &mut [(CounterType, QuantityExpr)],
    where_x: WhereXBinding<'_>,
    unbound: &mut Option<String>,
) {
    for (_, count) in entries.iter_mut() {
        bind_where_x_quantity(count, where_x, unbound);
    }
}

/// CR 613.4b: an absent P/T override has no X to bind. A present one routes through the
/// same `PtValue` rewriter the `Token`/`Pump` arms use, so a failed bind is reported as
/// `unbound` exactly as it is for a quantity slot.
fn bind_where_x_optional_pt(
    slot: &mut Option<PtValue>,
    where_x: WhereXBinding<'_>,
    unbound: &mut Option<String>,
) {
    let Some(value) = slot.as_ref() else {
        return;
    };
    match apply_where_x_expression(value.clone(), where_x) {
        Some(bound) => *slot = Some(bound),
        None => *unbound = where_x.expression.map(str::to_string),
    }
}

pub(super) fn apply_where_x_effect_expression(effect: &mut Effect, where_x: WhereXBinding<'_>) {
    // CR 608.2c + CR 608.2k: an announced target takes precedence over the
    // trigger-event owner when it names a compatible type. Otherwise the
    // existing event or context-free scope applies.
    // Subject pronouns in ordinary effects use the Pump subject gate.
    let referent = where_x_target_referent(where_x);
    let mut target_antecedents;
    let mana_value_names_target = matches!(
        referent,
        Some(TargetReferent::DemonstrativeManaValue(noun))
            if effect.target_filter().is_some_and(|filter| {
                target_filter_names_type(filter, noun)
            })
    );
    let where_x = if where_x.event_source_owner() && mana_value_names_target {
        // The context-free mana-value grammar already supplies Target.
        target_antecedents = where_x.antecedents_or_empty();
        target_antecedents.characteristic_pronoun_owner = None;
        WhereXBinding {
            antecedents: Some(&target_antecedents),
            ..where_x
        }
    } else {
        where_x
    };
    let pt_rebind_from = referent
        .filter(|referent| match referent {
            TargetReferent::Demonstrative(noun) => effect
                .target_filter()
                .is_some_and(|filter| target_filter_names_type(filter, *noun)),
            // CR 608.2c: "its power" in the where-clause of "target creature gets
            // +X/…" names the clause subject, the announced target, not the source.
            TargetReferent::DemonstrativeManaValue(_) => false,
            TargetReferent::SubjectPronoun => {
                matches!(effect, Effect::Pump { target, .. } if target_filter_names_creature(target))
            }
        })
        .and_then(|referent| referent.provisional_pt_scope(where_x));
    // CR 107.3c: set when the clause DEFINES X but the definition is not
    // representable. Recorded here and converted to a gap node after the match
    // (the arms hold a mutable borrow of `effect`'s fields).
    let mut unbound_where_x: Option<String> = None;
    let mut unbound_prevention_where_x: Option<String> = None;
    match effect {
        Effect::DealDamage { amount, .. }
        | Effect::DamageAll { amount, .. }
        | Effect::DamageEachPlayer { amount, .. }
        | Effect::GainLife { amount, .. }
        | Effect::LoseLife { amount, .. }
        | Effect::ChangeSpeed { amount, .. }
        | Effect::Draw { count: amount, .. }
        | Effect::Mill { count: amount, .. }
        | Effect::PutCounter { count: amount, .. }
        | Effect::PutCounterAll { count: amount, .. }
        | Effect::ExileTop { count: amount, .. }
        | Effect::Discover {
            mana_value_limit: amount,
            ..
        }
        // CR 701.47a: "amass Orcs X, where X is …" (Fall of Cair Andros) — "put N
        // +1/+1 counters on that creature", so N is the bound quantity.
        | Effect::Amass { count: amount, .. }
        | Effect::Incubate { count: amount }
        // The rest of the single-quantity carriers. Each of these owns exactly one
        // `QuantityExpr` slot that a "where X is …" clause can define, and each was
        // previously falling through the `_ => {}` below — which did not bind, so the bare
        // `QuantityRef::Variable("X")` survived and resolved to 0 at runtime (amass 0 /
        // surveil 0 / discard 0 / monstrosity 0) while the face still rendered as fully
        // supported. The totality guard converted that fabrication into an honest red
        // (#5753); binding them here is what turns the representable ones back to green.
        | Effect::Adapt { count: amount, .. }
        | Effect::AddPendingETBCounters { count: amount, .. }
        | Effect::AdditionalPhase { count: amount, .. }
        | Effect::AssembleContraptions { count: amount, .. }
        | Effect::Bolster { count: amount, .. }
        | Effect::ChooseCounterAdjustment { count: amount, .. }
        | Effect::Cloak { count: amount, .. }
        | Effect::Connive { count: amount, .. }
        | Effect::CopyTokenOf { count: amount, .. }
        | Effect::Discard { count: amount, .. }
        | Effect::EachSourceDealsDamage { amount, .. }
        // CR 701.71a + CR 107.3c: empower Jace's N is the ability's single
        // quantity slot. A "where X is …" tail defines it exactly like every
        // other carrier here; the licensed excess demonstrative (CR 120.10)
        // arrives already normalized by `rebind_context_dependent_where_x`.
        | Effect::EmpowerJace { count: amount }
        | Effect::Endure { amount, .. }
        | Effect::GainEnergy { amount, .. }
        | Effect::GivePlayerCounter { count: amount, .. }
        | Effect::GrantExtraLoyaltyActivations { amount, .. }
        | Effect::Intensify { amount, .. }
        | Effect::Manifest { count: amount, .. }
        | Effect::Monstrosity { count: amount, .. }
        | Effect::PutAtLibraryPosition { count: amount, .. }
        | Effect::PutChosenCounter { count: amount, .. }
        | Effect::RemoveCounter { count: amount, .. }
        | Effect::Renown { count: amount, .. }
        | Effect::RevealUntil { count: amount, .. }
        | Effect::RollDie { count: amount, .. }
        | Effect::Sacrifice { count: crate::types::ability::SacrificeSelection::Count(amount), .. }
        | Effect::SearchOutsideGame { count: amount, .. }
        | Effect::OpenBoosterPack { count: amount, .. }
        | Effect::SetLifeTotal { amount, .. }
        | Effect::SkipNextStep { count: amount, .. }
        | Effect::SkipNextTurn { count: amount, .. }
        | Effect::Surveil { count: amount, .. } => {
            bind_where_x_quantity(amount, where_x, &mut unbound_where_x);
            if let Some(from) = pt_rebind_from {
                rebind_pt_scope_to_target(amount, from);
            }
        }
        // CR 705.1: the flip count of an `Exactly` run is the where-X slot; an
        // `UntilLoss` run has no count to bind.
        Effect::FlipCoins { flips, .. } => {
            if let Some(amount) = flips.count_expr_mut() {
                bind_where_x_quantity(amount, where_x, &mut unbound_where_x);
                if let Some(from) = pt_rebind_from {
                    rebind_pt_scope_to_target(amount, from);
                }
            }
        }
        // Multi-slot carriers: a where-X clause defines ONE X, and every slot that
        // references it must bind to the same expression (CR 107.3i: X has a single value
        // for the whole ability). Binding only the "main" count would leave the siblings
        // as bare placeholders resolving to 0.
        Effect::ChooseDrawnThisTurnPayOrTopdeck {
            count,
            life_payment,
            ..
        } => {
            bind_where_x_quantity(count, where_x, &mut unbound_where_x);
            bind_where_x_quantity(life_payment, where_x, &mut unbound_where_x);
        }
        // CR 608.2c: the "until you exile X … cards" match count and the
        // cumulative threshold are the loop's quantity slots.
        Effect::ExileFromTopUntil { until, .. } => match until {
            crate::types::ability::UntilCondition::NextMatches { count, .. } => {
                bind_where_x_quantity(count, where_x, &mut unbound_where_x);
            }
            crate::types::ability::UntilCondition::CumulativeThreshold { threshold, .. } => {
                bind_where_x_quantity(threshold, where_x, &mut unbound_where_x);
            }
        },
        Effect::CreateTokenCopyFromPool {
            mv_bound, count, ..
        } => {
            bind_where_x_quantity(mv_bound, where_x, &mut unbound_where_x);
            bind_where_x_quantity(count, where_x, &mut unbound_where_x);
        }
        Effect::PutSticker {
            count,
            max_ticket_cost,
            ..
        } => {
            bind_where_x_quantity(count, where_x, &mut unbound_where_x);
            bind_where_x_optional_quantity(
                max_ticket_cost.as_mut(),
                where_x,
                &mut unbound_where_x,
            );
        }
        // The optional-count carriers: same single where-X slot, but absent by default
        // (`RevealHand` with no count reveals the whole hand; `MoveCounters` with no count
        // moves all of them). `None` has no X to bind and is left alone.
        Effect::MoveCounters { count, .. }
        | Effect::CastCopyOfCard { count, .. }
        | Effect::RevealHand { count, .. } => {
            bind_where_x_optional_quantity(
                count.as_mut(),
                where_x,
                &mut unbound_where_x,
            );
        }
        Effect::ChooseAndSacrificeRest {
            total_power_cap, ..
        } => {
            bind_where_x_optional_quantity(
                total_power_cap.as_mut(),
                where_x,
                &mut unbound_where_x,
            );
        }
        // CR 122.1: the mass-move counterpart of `ChangeZone`'s enters-with rider.
        Effect::ChangeZoneAll {
            target,
            enter_with_counters,
            ..
        } => {
            bind_where_x_filter(target, where_x, &mut unbound_where_x);
            bind_where_x_enter_with_counters(
                enter_with_counters,
                where_x,
                &mut unbound_where_x,
            );
        }
        Effect::Token {
            count,
            power,
            toughness,
            enter_with_counters,
            ..
        } => {
            bind_where_x_quantity(count, where_x, &mut unbound_where_x);
            // CR 122.1: the enters-with rider is a THIRD X site on a token, beside the
            // token count and its P/T. G'raha Tia, Scion Reborn creates a fixed 1/1 Hero
            // and puts X +1/+1 counters on it, so `count`/`power`/`toughness` are all
            // concrete and X lives only here — binding the other three left this slot a
            // bare placeholder and the Hero entered with 0 counters.
            bind_where_x_enter_with_counters(
                enter_with_counters,
                where_x,
                &mut unbound_where_x,
            );
            match (
                apply_where_x_expression(power.clone(), where_x),
                apply_where_x_expression(toughness.clone(), where_x),
            ) {
                (Some(bound_power), Some(bound_toughness)) => {
                    *power = bound_power;
                    *toughness = bound_toughness;
                }
                _ => unbound_where_x = where_x.expression.map(str::to_string),
            }
        }
        // CR 613.4b (layer 7b): "becomes an X/X creature, where X is …" — an animated
        // permanent's base P/T is the same where-X quantity site as a token's, and
        // `Animate` is the fourth `PtValue` carrier alongside `Token`/`Pump`/`PumpAll`.
        Effect::Animate {
            power, toughness, ..
        } => {
            bind_where_x_optional_pt(power, where_x, &mut unbound_where_x);
            bind_where_x_optional_pt(toughness, where_x, &mut unbound_where_x);
        }
        // CR 107.3i + CR 109.4 + CR 109.5: "search/seek for up to X …, where X
        // is …" binds the search count (Oreskos Explorer). Eldritch Evolution
        // binds the filter's `Cmc` bound when X appears in the card filter.
        Effect::SearchLibrary { filter, count, .. } | Effect::Seek { filter, count, .. } => {
            bind_where_x_filter(filter, where_x, &mut unbound_where_x);
            bind_where_x_quantity(count, where_x, &mut unbound_where_x);
        }
        // CR 107.3i + CR 400.7: "return/put up to one target creature card with
        // mana value X or less ..., where X is <expression>" binds the
        // `ChangeZone` target filter's `Cmc` bound (Moseo, Vein's New Dean's
        // Infusion ability). Without this arm the filter's bound stayed an
        // unresolved bare `Variable("X")`, which resolves to 0 at runtime and
        // makes the reanimation target only mana value 0 or less — silently
        // breaking the trigger's intended behavior. Mirrors the
        // `SearchLibrary`/`Seek` filter rewrite above.
        Effect::ChangeZone {
            target,
            enter_with_counters,
            conditional_enter_with_counters,
            ..
        } => {
            bind_where_x_filter(target, where_x, &mut unbound_where_x);
            // CR 122.1: same enters-with rider as `Token`/`ChangeZoneAll` — the moved
            // permanent's counter count is a where-X site of its own.
            bind_where_x_enter_with_counters(
                enter_with_counters,
                where_x,
                &mut unbound_where_x,
            );
            for (_, _, count) in conditional_enter_with_counters.iter_mut() {
                bind_where_x_quantity(count, where_x, &mut unbound_where_x);
            }
        }
        Effect::Destroy { target, .. } | Effect::Bounce { target, .. } => {
            bind_where_x_filter(target, where_x, &mut unbound_where_x);
        }
        // `BounceAll` carries an optional count ("return X target creatures …") beside its
        // filter; the filter-only arm left that count a bare placeholder.
        Effect::BounceAll { target, count, .. } => {
            bind_where_x_filter(target, where_x, &mut unbound_where_x);
            bind_where_x_optional_quantity(
                count.as_mut(),
                where_x,
                &mut unbound_where_x,
            );
        }
        // CR 601.2e: a cast permission may be BOUNDED by X ("you may cast a spell with mana
        // value less than X from among them, where X is that spell's mana value" — Kiora,
        // Sovereign of the Deep). The bound lives in the permission constraint, not in the
        // target filter, so the filter-only arm never reached it and the constraint kept a
        // bare `Variable("X")` — permitting only mana value < 0, i.e. nothing at all.
        Effect::CastFromZone {
            target, constraint, ..
        } => {
            bind_where_x_filter(target, where_x, &mut unbound_where_x);
            if let Some(CastPermissionConstraint::ManaValue { value, .. }) = constraint.as_mut() {
                bind_where_x_quantity(value, where_x, &mut unbound_where_x);
            }
        }
        Effect::Dig {
            count,
            keep_count_expr,
            player,
            filter,
            ..
        } => {
            bind_where_x_quantity(count, where_x, &mut unbound_where_x);
            // "look at the top N …, keep X of them" — the KEPT count is a second, distinct
            // quantity slot that the original arm did not bind.
            bind_where_x_optional_quantity(
                keep_count_expr.as_mut(),
                where_x,
                &mut unbound_where_x,
            );
            bind_where_x_filter(player, where_x, &mut unbound_where_x);
            bind_where_x_filter(filter, where_x, &mut unbound_where_x);
        }
        Effect::Scry { count, .. } => {
            bind_where_x_quantity(count, where_x, &mut unbound_where_x);
        }
        // CR 107.3i + CR 608.2d: a trailing "where X is …" defines X for the whole
        // instruction, and a branch of a resolution-time choice is PART of that
        // instruction — "all instances of X on an object have the same value".
        // Structurally the branch is a nested `AbilityDefinition`, exactly like the
        // `mode_abilities` / `else_ability` / `sub_ability` links that
        // `apply_where_x_ability_expression` already walks, so it is walked the same
        // way and each branch reports its own gap.
        //
        // Without this arm the walk stopped at the branch boundary. Liliana of the
        // Dark Realms — "[-3]: Target creature gets +X/+X or -X/-X until end of turn,
        // where X is the number of Swamps you control" — kept a bare
        // `PtValue::Variable("X")` in both branches, i.e. a silent +0/+0 that still
        // reads as supported. The totality guard at the end of this function cannot
        // catch that: its probe is anchored on `QuantityRef` keys, and a P/T slot
        // holding `PtValue::Variable` is not one.
        Effect::ChooseOneOf { branches, .. } => {
            for branch in branches.iter_mut() {
                apply_where_x_ability_expression(branch, where_x);
            }
        }
        Effect::Pump {
            power, toughness, ..
        }
        | Effect::PumpAll {
            power, toughness, ..
        } => {
            // CR 613.4c + CR 107.1b: X is the signed amount this pump adds.
            let pump_where_x = where_x.as_pt_adjustment();
            match (
                apply_where_x_expression(power.clone(), pump_where_x),
                apply_where_x_expression(toughness.clone(), pump_where_x),
            ) {
                (Some(bound_power), Some(bound_toughness)) => {
                    *power = bound_power;
                    *toughness = bound_toughness;
                }
                _ => unbound_where_x = where_x.expression.map(str::to_string),
            }
            if let Some(from) = pt_rebind_from {
                rebind_pt_value_scope_to_target(power, from);
                rebind_pt_value_scope_to_target(toughness, from);
            }
        }
        Effect::PreventDamage {
            amount,
            amount_dynamic,
            ..
        } => {
            // CR 615.7: "prevent all …" must not inherit a sibling clause's
            // where-X binding (Arachnogenesis: token count uses where-X;
            // prevention is blanket).
            if let Some(expr) = where_x.expression {
                if !matches!(
                    amount,
                    crate::types::ability::PreventionAmount::All
                        | crate::types::ability::PreventionAmount::AllBut(_)
                ) {
                    match where_x.resolve_quantity(expr) {
                        Some(quantity) => *amount_dynamic = Some(quantity),
                        None => unbound_prevention_where_x = Some(expr.to_string()),
                    }
                }
            }
        }
        // CR 107.3i + CR 118.1: Resolution-time cost amounts (Life / Speed /
        // Energy / per-object scaled mana) reference the same X as the
        // surrounding ability. Tymna the Weaver's "you may pay X life, where X
        // is the number of opponents that were dealt combat damage this turn"
        // requires the PayCost amount to track the where-X binding alongside
        // the sub-ability's "draw X cards"; without this arm the cost amount
        // stayed as the bare `Variable("X")` and decoupled from the resolved
        // expression.
        Effect::PayCost { cost, scale, .. } => {
            // CR 118.1 + CR 118.5: per-object scaled mana (`scale`) tracks the
            // surrounding where-X binding before the cost amount itself.
            if let Some(times) = scale {
                bind_where_x_quantity(times, where_x, &mut unbound_where_x);
            }
            apply_where_x_to_ability_cost(cost, where_x, &mut unbound_where_x);
        }
        Effect::GenericEffect {
            static_abilities,
            target,
            ..
        } => {
            // CR 115.1: A `Some(target)` filter on the grant means the recipient
            // is announced as a target ("another target creature you control" —
            // Xenagos, God of Revels), so a "that creature" anaphor in the
            // where-clause is the chosen target, not a cost/trigger referent.
            let rebind_from = referent
                .filter(|referent| match referent {
                    TargetReferent::Demonstrative(noun) => target.as_ref().is_some_and(|filter| {
                        target_filter_names_type(filter, *noun)
                    }),
                    _ => target.is_some(),
                })
                .and_then(|referent| referent.provisional_pt_scope(where_x));
            for static_def in static_abilities.iter_mut() {
                if let Some(condition) = static_def.condition.as_mut() {
                    apply_where_x_static_condition(
                        condition,
                        where_x,
                        &mut unbound_where_x,
                    );
                }
                // CR 107.3i + CR 611.2c: A continuous "gets +X/+X … where X is
                // <expression>" grant lowers to dynamic P/T modifications whose
                // `value` defaults to `CostXPaid` (X paid as the spell/ability was
                // cast) when no binding clause has been applied yet. The
                // surrounding where-clause is the more specific binding and must
                // own every X reference, including those nested in the grant's
                // continuous modifications. Substitute it into each dynamic
                // modification so a triggered/targeted pump (Xenagos, God of
                // Revels: "where X is that creature's power") or a static grant
                // (Craterhoof Behemoth: "where X is the number of creatures you
                // control") tracks the bound quantity instead of the cost-X
                // fallback. Mirrors the `Pump`/`SearchLibrary` arms above.
                for modification in static_def.modifications.iter_mut() {
                    apply_where_x_continuous_modification(
                        modification,
                        where_x,
                        &mut unbound_where_x,
                    );
                    if let Some(from) = rebind_from {
                        rebind_target_anaphor_continuous_modification(modification, from);
                    }
                }
            }
        }
        // Every remaining variant carries no `QuantityExpr` and no `PtValue`, so it has no
        // X slot to bind. The arms above now cover all 62 `QuantityExpr` carriers and all 4
        // `PtValue` carriers; this wildcard is reached only by variants with nothing to
        // rewrite. It is NOT an escape hatch — the totality guard below still asserts the
        // post-condition, so a FUTURE variant that adds a quantity slot without an arm here
        // reds honestly instead of silently fabricating.
        _ => {}
    }
    // CR 107.3c — TOTALITY GUARD. The match above rewrites the quantity slots of the
    // `Effect` variants it enumerates. Enumeration is necessary but not sufficient: a
    // variant can be enumerated and still leave an X unbound (a slot the arm forgets, or an
    // expression `parse_where_x_quantity_expression` cannot represent). Without this guard
    // the failure mode is a FABRICATION rather than a red — the effect keeps its bare
    // `Variable("X")`, which
    // resolves to 0 at runtime (amass 0 / surveil 0 / discard 0) while the face still
    // renders as fully supported. That lie is invisible BOTH to a red-count ledger
    // (there is no `Unimplemented` node to count) and to the zero-raw-text invariant
    // ("X" is the legitimate alias). So the pass asserts its own post-condition: if the
    // clause DEFINED X and an unbound X survived the rewrite, report the gap. A control
    // with an escape hatch is not a control.
    //
    if let Some(expression) = unbound_prevention_where_x {
        *effect = Effect::unimplemented(
            "prevent",
            format!("prevent X of that damage, where X is {expression}"),
        );
        return;
    }

    // The guard is keyed on the EXPRESSION, never on tree-presence of `Variable("X")`.
    // Some expressions legitimately bind TO the placeholder, and for those a surviving
    // `Variable("X")` is the CORRECT binding, not a fabrication:
    //   - Join Forces (CR 107.3i): "where X is the total amount of mana paid this way"
    //     resolves through the `chosen_x` machinery.
    //   - Constraint tails (CR 608.2g): "where X is less than or equal to <bound>"
    //     BOUNDS the player's chosen X rather than defining it (Well of Lost Dreams).
    // A tree-presence check would flip both families to red.
    if let Some(expression) = where_x.expression.filter(|_| unbound_where_x.is_none()) {
        if !where_x_binds_to_placeholder(expression) && effect_retains_unbound_x(effect) {
            unbound_where_x = Some(expression.to_string());
        }
    }
    // CR 107.3c: the clause defines X, but we cannot represent that definition.
    // Report the gap instead of keeping a P/T placeholder that resolves to no
    // modification at all (a silent +0/+0 no-op that still reads as supported).
    if let Some(expression) = unbound_where_x {
        *effect = Effect::unimplemented("where_x_binding", format!("where X is {expression}"));
    }
}

/// CR 107.3i + CR 608.2g: does this where-X expression legitimately bind X to the
/// PLACEHOLDER itself, rather than to a concrete quantity?
///
/// `parse_where_x_quantity_expression` deliberately returns `Variable("X")` for two
/// families — Join Forces' "the total amount of mana paid this way" (resolved via
/// `chosen_x`) and the comparator-shaped constraint tails ("where X is less than or
/// equal to …", which bound rather than define X). For those, a residual
/// `Variable("X")` in the effect is the CORRECT lowering, so the totality guard must
/// not treat it as an unbound fabrication.
fn where_x_binds_to_placeholder(expression: &str) -> bool {
    matches!(
        parse_where_x_quantity_expression(expression),
        Some(QuantityExpr::Ref {
            qty: QuantityRef::Variable { ref name },
        }) if name.eq_ignore_ascii_case("X")
    )
}

/// Does an unbound `QuantityRef::Variable { name: "X" }` survive anywhere in `effect`?
///
/// Uses the key-anchored typed-evidence probe (`QUANTITY_KEYS`) rather than a
/// hand-rolled 64-variant visitor: a value reached through a quantity key IS a quantity
/// by construction, so no cross-enum name collision is reachable. `QuantityRef` must
/// never be probed unanchored — ten of its variant names are shared with other
/// internally-tagged enums (see `swallow_evidence`).
fn effect_retains_unbound_x(effect: &Effect) -> bool {
    crate::parser::swallow_evidence::UnitEvidence::of_effect(effect).any_quantity_ref(
        |qty| matches!(qty, QuantityRef::Variable { name } if name.eq_ignore_ascii_case("X")),
    )
}

/// CR 107.3i + CR 611.2c: Substitute a "where X is <expression>" binding into a
/// continuous modification's dynamic `QuantityExpr` value. Only the value-carrying
/// dynamic P/T and dynamic-keyword grants (the +X/+X / set-P/T / dynamic-keyword
/// variants) hold an X-bearing `QuantityExpr`; every other `ContinuousModification`
/// variant is a fixed/typed modification with no X to rebind (enumerated as
/// explicit no-ops below). `apply_where_x_quantity_expression` only rewrites a
/// `CostXPaid` / bare `Variable("X")` value, so a modification whose quantity is
/// already a concrete reference is left unchanged.
/// CR 613.4c + CR 702: a granted keyword's "where X is its `<P/T/mana value>`"
/// refers to the keyword's RECIPIENT (the creature that has the keyword), not the
/// grant's source object. The bare object-quantity parser defaults "its power" /
/// "its toughness" / "its mana value" to `Source` scope (the correct default in a
/// self-referential context); rebind those to `Recipient` for a granted dynamic
/// keyword so the continuous layer resolves the value against each affected
/// creature. Self-grants (subject `~`) are unaffected — recipient == source.
fn rebind_dynamic_keyword_value_to_recipient(
    value: crate::types::ability::QuantityExpr,
) -> crate::types::ability::QuantityExpr {
    use crate::types::ability::{ObjectScope, QuantityExpr, QuantityRef};
    let rebound = |scope: ObjectScope| match scope {
        ObjectScope::Source => ObjectScope::Recipient,
        other => other,
    };
    match value {
        QuantityExpr::Ref {
            qty: QuantityRef::Power { scope, .. },
        } => QuantityExpr::Ref {
            qty: QuantityRef::Power {
                scope: rebound(scope),
                target_slot: crate::types::ability::PowerTargetSlot::Derived,
            },
        },
        QuantityExpr::Ref {
            qty: QuantityRef::Toughness { scope },
        } => QuantityExpr::Ref {
            qty: QuantityRef::Toughness {
                scope: rebound(scope),
            },
        },
        QuantityExpr::Ref {
            qty: QuantityRef::ObjectManaValue { scope },
        } => QuantityExpr::Ref {
            qty: QuantityRef::ObjectManaValue {
                scope: rebound(scope),
            },
        },
        other => other,
    }
}

fn apply_where_x_continuous_modification(
    modification: &mut ContinuousModification,
    where_x: WhereXBinding<'_>,
    unbound: &mut Option<String>,
) {
    match modification {
        // CR 107.1b exempts effects that set P/T, so X stays an `Amount` here.
        ContinuousModification::SetDynamicPower { value, .. }
        | ContinuousModification::SetDynamicToughness { value, .. }
        | ContinuousModification::SetPowerDynamic { value, .. }
        | ContinuousModification::SetToughnessDynamic { value, .. } => {
            bind_where_x_quantity(value, where_x, unbound);
        }
        // CR 613.4c + CR 107.1b: X is the signed amount this modification adds.
        ContinuousModification::AddDynamicPower { value, .. }
        | ContinuousModification::AddDynamicToughness { value, .. } => {
            bind_where_x_quantity(value, where_x.as_pt_adjustment(), unbound);
        }
        ContinuousModification::AddDynamicKeyword { value, .. } => {
            bind_where_x_quantity(value, where_x, unbound);
            // CR 613.4c + CR 702: a GRANTED keyword's "where X is its
            // power/toughness/mana value" refers to the keyword's RECIPIENT (the
            // creature that has the keyword), not the grant's source object. The
            // bare object-quantity parser defaults "its power" to `Source` scope;
            // rebind it to `Recipient` so the continuous layer resolves the count
            // against each affected creature (Infantry Shield: "Equipped creature
            // has … mobilize X, where X is its power"). Self-grants are unaffected
            // (recipient == source). This is the IR-lowering counterpart of the
            // same rebind on the direct grant path in `oracle_static/keyword_grant.rs`.
            *value = rebind_dynamic_keyword_value_to_recipient(value.clone());
        }
        // Resolution-time-consumed; where-X counter quantities are applied by
        // the counter/enter-with parser paths before this continuous grant pass.
        ContinuousModification::AddCounterOnEnter { .. }
        | ContinuousModification::SetStartingLoyalty { .. } => {}
        ContinuousModification::GrantTrigger { trigger } => {
            if let Some(execute) = trigger.execute.as_mut() {
                apply_where_x_ability_expression(execute, where_x);
            }
        }
        // Non-dynamic modifications carry fixed integers, enum payloads, or
        // nested definitions that are already parsed/lowered independently.
        // Keep this wildcard-free so a future QuantityExpr-carrying variant
        // forces a deliberate where-X decision.
        ContinuousModification::CopyValues { .. }
        // CR 707.2c (Metamorphic Alteration): inert copy marker — no where-X carrier.
        | ContinuousModification::CopyChosen
        | ContinuousModification::SetName { .. }
        | ContinuousModification::SetTextName { .. }
        | ContinuousModification::AddPower { .. }
        | ContinuousModification::AddToughness { .. }
        | ContinuousModification::SetPower { .. }
        | ContinuousModification::SetToughness { .. }
        | ContinuousModification::AddKeyword { .. }
        | ContinuousModification::AddKeywordWithDerivedCost { .. }
        | ContinuousModification::RemoveKeyword { .. }
        | ContinuousModification::GrantAbility { .. }
        | ContinuousModification::GrantAllActivatedAbilitiesOf { .. }
        | ContinuousModification::GrantAllTriggeredAbilitiesOf { .. }
        | ContinuousModification::RemoveAllAbilities
        | ContinuousModification::AddType { .. }
        | ContinuousModification::RemoveType { .. }
        | ContinuousModification::AddSubtype { .. }
        | ContinuousModification::RemoveSubtype { .. }
        | ContinuousModification::SetCardTypes { .. }
        | ContinuousModification::RemoveAllSubtypes { .. }
        | ContinuousModification::AddAllCreatureTypes
        | ContinuousModification::AddAllBasicLandTypes
        | ContinuousModification::AddAllLandTypes
        | ContinuousModification::AddChosenSubtype { .. }
        | ContinuousModification::AddChosenColor { .. }
        | ContinuousModification::RemoveChosenKeyword
        | ContinuousModification::AddChosenKeyword
        | ContinuousModification::SetColor { .. }
        | ContinuousModification::AddColor { .. }
        | ContinuousModification::AddStaticMode { .. }
        | ContinuousModification::GrantStaticAbility { .. }
        // Granted object-hosted replacement: no where-X / anaphoric magnitude.
        | ContinuousModification::GrantReplacement { .. }
        | ContinuousModification::SwitchPowerToughness
        | ContinuousModification::AssignDamageFromToughness
        | ContinuousModification::AssignDamageAsThoughUnblocked
        | ContinuousModification::AssignNoCombatDamage
        | ContinuousModification::ChangeController
        | ContinuousModification::SetBasicLandType { .. }
        | ContinuousModification::SetChosenBasicLandType
        | ContinuousModification::SetChosenName
        | ContinuousModification::SubstituteTextWord { .. }
        | ContinuousModification::RetainPrintedTriggerFromSource { .. }
        | ContinuousModification::RetainPrintedAbilityFromSource { .. }
        | ContinuousModification::RetainAllOtherAbilitiesFromSource
        | ContinuousModification::AddSupertype { .. }
        | ContinuousModification::RemoveSupertype { .. }
        | ContinuousModification::RemoveManaCost
        // No dynamic quantity to rebind: scalar designation payload only.
        | ContinuousModification::ChangeControllerToDesignation { .. } => {}
    }
}

/// CR 608.2c: the where-X phrase that names a targeted clause's announced
/// recipient, keyed by the scope the shared quantity grammar provisionally gives it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TargetReferent {
    /// Bare demonstrative power or toughness.
    Demonstrative(DemonstrativeNoun),
    /// Bare demonstrative mana value.
    DemonstrativeManaValue(DemonstrativeNoun),
    /// Possessive pronoun referring to the clause subject.
    SubjectPronoun,
}

impl TargetReferent {
    fn provisional_pt_scope(self, where_x: WhereXBinding<'_>) -> Option<ObjectScope> {
        match self {
            Self::Demonstrative(_) if where_x.event_source_owner() => {
                Some(ObjectScope::EventSource)
            }
            Self::Demonstrative(_) => Some(ObjectScope::CostPaidObject),
            Self::SubjectPronoun => Some(ObjectScope::Source),
            Self::DemonstrativeManaValue(_) => None,
        }
    }
}

/// CR 608.2c: classify the where-X definition for the announced-target rewrite.
fn where_x_target_referent(where_x: WhereXBinding<'_>) -> Option<TargetReferent> {
    let expression = where_x.expression?;
    match parse_demonstrative_object_stat(expression, ObjectScope::Target) {
        Some((noun, QuantityRef::ObjectManaValue { .. })) => {
            return Some(TargetReferent::DemonstrativeManaValue(noun))
        }
        Some((noun, _)) => return Some(TargetReferent::Demonstrative(noun)),
        None => {}
    }
    let expression = expression.trim().trim_end_matches('.').to_ascii_lowercase();
    let parsed = all_consuming(|i| {
        nom_quantity::parse_pronoun_characteristic_ref_with_scope(i, ObjectScope::Source)
    })
    .parse(expression.as_str())
    .ok()
    .map(|(_, qty)| qty);
    matches!(
        parsed,
        Some(QuantityRef::Power { .. } | QuantityRef::Toughness { .. })
    )
    .then_some(TargetReferent::SubjectPronoun)
}

/// Object noun in a demonstrative characteristic reference.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DemonstrativeNoun {
    Creature,
    Permanent,
}

/// Recognize a complete bare demonstrative characteristic phrase.
pub(super) fn parse_demonstrative_object_stat(
    expression: &str,
    scope: ObjectScope,
) -> Option<(DemonstrativeNoun, QuantityRef)> {
    let expression = expression.trim().trim_end_matches('.').to_ascii_lowercase();
    let (_, binding) = all_consuming(pair(
        alt((
            value(
                DemonstrativeNoun::Creature,
                tag::<_, _, OracleError<'_>>("that creature's "),
            ),
            value(DemonstrativeNoun::Permanent, tag("that permanent's ")),
        )),
        alt((
            value(
                QuantityRef::Power {
                    scope,
                    target_slot: crate::types::ability::PowerTargetSlot::Derived,
                },
                tag("power"),
            ),
            value(QuantityRef::Toughness { scope }, tag("toughness")),
            value(
                QuantityRef::ObjectManaValue { scope },
                alt((tag("mana value"), tag("converted mana cost"))),
            ),
        )),
    ))
    .parse(expression.as_str())
    .ok()?;
    Some(binding)
}

/// CR 608.2c: Rebind a power/toughness reference scoped `from` inside a
/// continuous modification's dynamic value to `ObjectScope::Target`.
/// Applied only on a targeted grant whose where-clause names the target
/// (`where_x_target_referent`), so the "that creature's power" pump (Xenagos,
/// God of Revels) and the "its power" pump (Fatal Frenzy) read the announced
/// recipient. Mirrors the modification coverage of
/// `apply_where_x_continuous_modification`.
fn rebind_target_anaphor_continuous_modification(
    modification: &mut ContinuousModification,
    from: ObjectScope,
) {
    match modification {
        ContinuousModification::SetDynamicPower { value, .. }
        | ContinuousModification::SetDynamicToughness { value, .. }
        | ContinuousModification::SetPowerDynamic { value, .. }
        | ContinuousModification::SetToughnessDynamic { value, .. }
        | ContinuousModification::AddDynamicPower { value, .. }
        | ContinuousModification::AddDynamicToughness { value, .. }
        | ContinuousModification::AddDynamicKeyword { value, .. } => {
            rebind_pt_scope_to_target(value, from);
        }
        ContinuousModification::AddCounterOnEnter { .. }
        | ContinuousModification::SetStartingLoyalty { .. } => {}
        ContinuousModification::CopyValues { .. }
        // CR 707.2c (Metamorphic Alteration): inert copy marker — no where-X carrier.
        | ContinuousModification::CopyChosen
        | ContinuousModification::SetName { .. }
        | ContinuousModification::SetTextName { .. }
        | ContinuousModification::AddPower { .. }
        | ContinuousModification::AddToughness { .. }
        | ContinuousModification::SetPower { .. }
        | ContinuousModification::SetToughness { .. }
        | ContinuousModification::AddKeyword { .. }
        | ContinuousModification::AddKeywordWithDerivedCost { .. }
        | ContinuousModification::RemoveKeyword { .. }
        | ContinuousModification::GrantAbility { .. }
        | ContinuousModification::GrantAllActivatedAbilitiesOf { .. }
        | ContinuousModification::GrantAllTriggeredAbilitiesOf { .. }
        | ContinuousModification::GrantTrigger { .. }
        | ContinuousModification::RemoveAllAbilities
        | ContinuousModification::AddType { .. }
        | ContinuousModification::RemoveType { .. }
        | ContinuousModification::AddSubtype { .. }
        | ContinuousModification::RemoveSubtype { .. }
        | ContinuousModification::SetCardTypes { .. }
        | ContinuousModification::RemoveAllSubtypes { .. }
        | ContinuousModification::AddAllCreatureTypes
        | ContinuousModification::AddAllBasicLandTypes
        | ContinuousModification::AddAllLandTypes
        | ContinuousModification::AddChosenSubtype { .. }
        | ContinuousModification::AddChosenColor { .. }
        | ContinuousModification::RemoveChosenKeyword
        | ContinuousModification::AddChosenKeyword
        | ContinuousModification::SetColor { .. }
        | ContinuousModification::AddColor { .. }
        | ContinuousModification::AddStaticMode { .. }
        | ContinuousModification::GrantStaticAbility { .. }
        // Granted object-hosted replacement: no where-X / anaphoric magnitude.
        | ContinuousModification::GrantReplacement { .. }
        | ContinuousModification::SwitchPowerToughness
        | ContinuousModification::AssignDamageFromToughness
        | ContinuousModification::AssignDamageAsThoughUnblocked
        | ContinuousModification::AssignNoCombatDamage
        | ContinuousModification::ChangeController
        | ContinuousModification::SetBasicLandType { .. }
        | ContinuousModification::SetChosenBasicLandType
        | ContinuousModification::SetChosenName
        | ContinuousModification::SubstituteTextWord { .. }
        | ContinuousModification::RetainPrintedTriggerFromSource { .. }
        | ContinuousModification::RetainPrintedAbilityFromSource { .. }
        | ContinuousModification::RetainAllOtherAbilitiesFromSource
        | ContinuousModification::AddSupertype { .. }
        | ContinuousModification::RemoveSupertype { .. }
        | ContinuousModification::RemoveManaCost
        // No dynamic quantity to rebind: scalar designation payload only.
        | ContinuousModification::ChangeControllerToDesignation { .. } => {}
    }
}

/// Retarget a power/toughness `QuantityRef` scoped `from` within a
/// `QuantityExpr` to `ObjectScope::Target`, recursing through every composite
/// arm. Only the per-object power/toughness refs are rewritten; every other
/// reference (object counts, mana value, other scopes) is left as-is so
/// unrelated where-X bindings are never disturbed.
pub(super) fn rebind_pt_scope_to_target(expr: &mut QuantityExpr, from: ObjectScope) {
    match expr {
        QuantityExpr::Ref {
            qty: QuantityRef::Power { scope, .. } | QuantityRef::Toughness { scope },
        } if *scope == from => {
            *scope = ObjectScope::Target;
        }
        QuantityExpr::Ref { .. } | QuantityExpr::Fixed { .. } => {}
        QuantityExpr::DivideRounded { inner, .. }
        | QuantityExpr::Multiply { inner, .. }
        | QuantityExpr::ClampMin { inner, .. }
        | QuantityExpr::Offset { inner, .. }
        | QuantityExpr::UpTo { max: inner }
        | QuantityExpr::Power {
            exponent: inner, ..
        } => {
            rebind_pt_scope_to_target(inner, from);
        }
        QuantityExpr::Sum { exprs } | QuantityExpr::Max { exprs } => {
            for inner in exprs {
                rebind_pt_scope_to_target(inner, from);
            }
        }
        QuantityExpr::Difference { left, right } => {
            rebind_pt_scope_to_target(left, from);
            rebind_pt_scope_to_target(right, from);
        }
    }
}

/// CR 613.4c: `PtValue` counterpart of [`rebind_pt_scope_to_target`].
/// A layer-7 pump magnitude is a `PtValue`, whose only quantity-bearing form is
/// `PtValue::Quantity`; a fixed or placeholder magnitude carries no object scope
/// to rebind. Exhaustive so a new `PtValue` form has to be classified here.
fn rebind_pt_value_scope_to_target(value: &mut PtValue, from: ObjectScope) {
    match value {
        PtValue::Quantity(expr) => rebind_pt_scope_to_target(expr, from),
        PtValue::Fixed(_) | PtValue::Variable(_) => {}
    }
}

/// CR 115.1 + CR 208.1: does this announced target slot name a CREATURE — the
/// "target creature" noun phrase that a bare demonstrative "that creature" can
/// take as its antecedent?
///
/// A conjunction narrows the candidate set, so ONE creature-typed conjunct makes
/// the whole slot a creature ("another target creature" = creature AND not the
/// source). A disjunction widens it, so EVERY branch must be creature-typed
/// before the slot is guaranteed to name a creature ("target creature or player"
/// is not). A negation names what the target is *not*, so it never supplies an
/// antecedent. Every remaining filter (`Any`, the player scopes, the stack and
/// context refs) names no creature noun either.
pub(super) fn target_filter_names_creature(filter: &TargetFilter) -> bool {
    target_filter_names_type(filter, DemonstrativeNoun::Creature)
}

/// CR 110.1 defines a permanent as a card or token on the battlefield.
/// Creature demonstratives keep their established type-only binding for printed cards.
fn target_filter_names_type(filter: &TargetFilter, noun: DemonstrativeNoun) -> bool {
    if noun == DemonstrativeNoun::Permanent
        && filter
            .population_zones()
            .into_iter()
            .any(|zone| zone != Zone::Battlefield)
    {
        return false;
    }
    target_filter_has_demonstrative_type(filter, noun)
}

fn target_filter_has_demonstrative_type(filter: &TargetFilter, noun: DemonstrativeNoun) -> bool {
    match filter {
        TargetFilter::Typed(typed) => typed
            .type_filters
            .iter()
            .any(|kind| type_filter_names_demonstrative(kind, noun)),
        TargetFilter::And { filters } => filters
            .iter()
            .any(|filter| target_filter_has_demonstrative_type(filter, noun)),
        TargetFilter::Or { filters } => {
            !filters.is_empty()
                && filters
                    .iter()
                    .all(|filter| target_filter_has_demonstrative_type(filter, noun))
        }
        _ => false,
    }
}

fn type_filter_names_demonstrative(filter: &TypeFilter, noun: DemonstrativeNoun) -> bool {
    if let TypeFilter::AnyOf(filters) = filter {
        return !filters.is_empty()
            && filters
                .iter()
                .all(|filter| type_filter_names_demonstrative(filter, noun));
    }
    match noun {
        DemonstrativeNoun::Creature => *filter == TypeFilter::Creature,
        DemonstrativeNoun::Permanent => {
            crate::parser::oracle_nom::condition::type_filter_is_permanent(filter)
        }
    }
}

/// CR 107.3i + CR 118.1: Propagate a "where X is <expression>" binding into the
/// `QuantityExpr` amounts of a resolution-time `AbilityCost`. Exhaustive over
/// `AbilityCost` (no wildcard) so a future variant carrying an X-amount — e.g. a
/// `Composite { …PayLife(X)… }` producer — forces a deliberate decision here
/// instead of silently skipping the rewrite. Recurses into the compositional
/// (`Composite`/`OneOf`), wrapping (`PerCounter`), and effect-nesting
/// (`EffectCost`) variants. The no-X variants
/// are enumerated as explicit no-ops: their amounts are either fixed integers
/// (`Loyalty`, `Mill`, counts on Sacrifice/Exile/TapCreatures/…) or a
/// static `ManaCost`/object filter that the where-X mana-value clause does not
/// bind (X-in-mana-cost is concretized at announcement, not by this rewrite).
fn apply_where_x_to_ability_cost(
    cost: &mut AbilityCost,
    where_x: WhereXBinding<'_>,
    unbound: &mut Option<String>,
) {
    match cost {
        AbilityCost::PayLife { amount }
        | AbilityCost::PaySpeed { amount }
        | AbilityCost::PayEnergy { amount }
        | AbilityCost::ManaDynamic { quantity: amount, .. } => {
            bind_where_x_quantity(amount, where_x, unbound);
        }
        // CR 701.9 / CR 701.20a: discard/reveal counts are QuantityExpr and
        // track the same where-X binding ("discard X cards, where X is …").
        AbilityCost::Discard { count, .. } | AbilityCost::Reveal { count, .. } => {
            bind_where_x_quantity(count, where_x, unbound);
        }
        AbilityCost::Composite { costs } | AbilityCost::OneOf { costs } => {
            for sub in costs.iter_mut() {
                apply_where_x_to_ability_cost(sub, where_x, unbound);
            }
        }
        AbilityCost::PerCounter { base, .. } => {
            apply_where_x_to_ability_cost(base, where_x, unbound);
        }
        // CR 107.3i + CR 118.1: An effect performed as a cost nests an `Effect`
        // (e.g. `PutCounter { count: QuantityExpr }`), whose own quantity can
        // carry the surrounding where-X binding. Recurse through the shared
        // `apply_where_x_effect_expression` rewriter so a "where X is …" clause
        // flows into the nested effect's count exactly as it does for the
        // sub-ability's effects — never re-implement the per-effect quantity walk.
        AbilityCost::EffectCost { effect } => {
            apply_where_x_effect_expression(effect, where_x);
        }
        // (the nested effect reports its own unrepresentable where-X binding by
        // rewriting itself to `Effect::unimplemented`, so no `unbound` plumbing
        // is needed here)
        // No X-bearing `QuantityExpr` amount to bind: fixed integer counts
        // (`Loyalty`, `Mill`, counts on Sacrifice/Exile/…) or a static
        // `ManaCost`/object filter that this where-X mana-value clause does not
        // bind (X-in-mana-cost is concretized at announcement, not by this
        // rewrite).
        AbilityCost::Mana { .. }
        | AbilityCost::Waterbend { .. }
        | AbilityCost::NinjutsuFamily { .. }
        | AbilityCost::Tap
        | AbilityCost::Untap
        | AbilityCost::SayPhrase { .. }
        | AbilityCost::Loyalty { .. }
        | AbilityCost::Sacrifice(_)
        | AbilityCost::Exile { .. }
        | AbilityCost::ExileMaterials { .. }
        | AbilityCost::CollectEvidence { .. }
        // CR 117.1: `ExileWithAggregate`'s threshold is a fixed `i32` and its
        // filter is static — no where-X `QuantityExpr` amount to bind.
        | AbilityCost::ExileWithAggregate { .. }
        | AbilityCost::TapCreatures { .. }
        | AbilityCost::RemoveCounter { .. }
        | AbilityCost::ReturnToHand { .. }
        | AbilityCost::Unattach
        | AbilityCost::UnattachFrom { .. }
        | AbilityCost::Mill { .. }
        | AbilityCost::Exert
        // The Blight cap is part of the cast proposal and is separate from a
        // resolution-time where-X binding.
        | AbilityCost::Blight { .. }
        | AbilityCost::Behold { .. }
        // CR 118.9: the borrowed keyword cost is read at runtime from the cast
        // spell's keyword — it carries no where-X `QuantityExpr` amount to bind.
        | AbilityCost::KeywordCostOfCastSpell { .. }
        // CR 702.21a: `count` is a fixed `u32`, not a `QuantityExpr` — no
        // where-X amount to bind.
        | AbilityCost::GetPlayerCounters { .. }
        | AbilityCost::Unimplemented { .. } => {}
    }
}

pub(super) fn apply_where_x_to_latest_def(
    defs: &mut [AbilityDefinition],
    where_x: WhereXBinding<'_>,
) {
    if let Some(def) = defs.last_mut() {
        apply_where_x_ability_expression(def, where_x);
    }
}

/// Bind an X-bearing `TargetFilter` in place, recording an unrepresentable
/// where-X definition instead of fabricating one (CR 107.3c). Filter twin of
/// [`bind_where_x_quantity`].
fn bind_where_x_filter(
    slot: &mut TargetFilter,
    where_x: WhereXBinding<'_>,
    unbound: &mut Option<String>,
) {
    match apply_where_x_to_filter(slot.clone(), where_x) {
        Some(bound) => *slot = bound,
        None => *unbound = where_x.expression.map(str::to_string),
    }
}

/// CR 202.3 + CR 107.3i: Substitute the literal `X` inside a `TargetFilter`'s
/// `FilterProp::Cmc` bounds with a trailing "where X is <expression>" defining
/// clause. A `Cmc` bound parsed as `QuantityRef::Variable("X")` carries no
/// defining expression until the where-clause is applied here — without this,
/// the mana-value bound is effectively unbounded (Birthing Ritual: "creature
/// card with mana value X or less ..., where X is 1 plus the sacrificed
/// creature's mana value").
///
/// Walks typed-filter property lists and target-filter compositions, recursing
/// through `AnyOf` nesting so composite "mana value N or M" bounds are
/// covered. Non-`Cmc` props and non-typed filters pass through unchanged.
///
/// Returns `None` when the where-X clause defines X but that definition has no
/// typed home (CR 107.3c) — the filter bound would otherwise carry a raw-text
/// `QuantityRef::Variable`, which resolves to 0 and silently narrows the filter
/// to "mana value 0 or less" while still reading as supported.
pub(crate) fn apply_where_x_to_filter(
    filter: TargetFilter,
    where_x: WhereXBinding<'_>,
) -> Option<TargetFilter> {
    if where_x.expression.is_none() {
        return Some(filter);
    }
    Some(match filter {
        TargetFilter::Typed(mut typed) => {
            typed.properties = typed
                .properties
                .into_iter()
                .map(|prop| apply_where_x_to_filter_prop(prop, where_x))
                .collect::<Option<Vec<_>>>()?;
            TargetFilter::Typed(typed)
        }
        TargetFilter::And { filters } => TargetFilter::And {
            filters: filters
                .into_iter()
                .map(|filter| apply_where_x_to_filter(filter, where_x))
                .collect::<Option<Vec<_>>>()?,
        },
        TargetFilter::Or { filters } => TargetFilter::Or {
            filters: filters
                .into_iter()
                .map(|filter| apply_where_x_to_filter(filter, where_x))
                .collect::<Option<Vec<_>>>()?,
        },
        TargetFilter::Not { filter } => TargetFilter::Not {
            filter: Box::new(apply_where_x_to_filter(*filter, where_x)?),
        },
        TargetFilter::TrackedSetFiltered {
            id,
            filter,
            caused_by,
        } => TargetFilter::TrackedSetFiltered {
            id,
            filter: Box::new(apply_where_x_to_filter(*filter, where_x)?),
            caused_by,
        },
        other => other,
    })
}

/// CR 107.3i + CR 202.3: Substitute the X binding into a target-set constraint's
/// dynamic bound. Mirrors `apply_where_x_to_filter_prop`: maps the
/// `TotalManaValue.value` `QuantityExpr` through `apply_where_x_quantity_expression`
/// so `Variable("X")` + where-X `"the result"` becomes `EventContextAmount`.
/// Constraints without a quantity bound (`DifferentTargetPlayers`,
/// `DifferentObjectControllers`) are left unchanged.
fn apply_where_x_to_target_constraint(
    constraint: &mut TargetSelectionConstraint,
    where_x: WhereXBinding<'_>,
    unbound: &mut Option<String>,
) {
    if let TargetSelectionConstraint::TotalManaValue { value, .. } = constraint {
        bind_where_x_quantity(value, where_x, unbound);
    }
}

fn apply_where_x_to_filter_prop(
    prop: FilterProp,
    where_x: WhereXBinding<'_>,
) -> Option<FilterProp> {
    Some(match prop {
        FilterProp::Cmc { comparator, value } => FilterProp::Cmc {
            comparator,
            value: apply_where_x_quantity_expression(value, where_x)?,
        },
        FilterProp::Counters {
            counters,
            comparator,
            count,
        } => FilterProp::Counters {
            counters,
            comparator,
            count: apply_where_x_quantity_expression(count, where_x)?,
        },
        FilterProp::PtComparison {
            stat,
            scope,
            comparator,
            value,
        } => FilterProp::PtComparison {
            stat,
            scope,
            comparator,
            value: apply_where_x_quantity_expression(value, where_x)?,
        },
        FilterProp::CanEnchant { target } => FilterProp::CanEnchant {
            target: Box::new(apply_where_x_to_filter(*target, where_x)?),
        },
        FilterProp::DifferentNameFrom { filter } => FilterProp::DifferentNameFrom {
            filter: Box::new(apply_where_x_to_filter(*filter, where_x)?),
        },
        FilterProp::SharesQuality {
            quality,
            reference,
            relation,
        } => FilterProp::SharesQuality {
            quality,
            reference: match reference {
                Some(filter) => Some(Box::new(apply_where_x_to_filter(*filter, where_x)?)),
                None => None,
            },
            relation,
        },
        FilterProp::TargetsOnly { filter } => FilterProp::TargetsOnly {
            filter: Box::new(apply_where_x_to_filter(*filter, where_x)?),
        },
        FilterProp::Targets { filter } => FilterProp::Targets {
            filter: Box::new(apply_where_x_to_filter(*filter, where_x)?),
        },
        FilterProp::AnyOf { props } => FilterProp::AnyOf {
            props: props
                .into_iter()
                .map(|p| apply_where_x_to_filter_prop(p, where_x))
                .collect::<Option<Vec<_>>>()?,
        },
        // CR 608.2c: Descend into the negated inner prop so X-substitution
        // reaches it (mirrors the AnyOf transform).
        FilterProp::Not { prop } => FilterProp::Not {
            prop: Box::new(apply_where_x_to_filter_prop(*prop, where_x)?),
        },
        other => other,
    })
}

/// CR 120.10: the BARE demonstrative "that excess damage" — no subject, no
/// "dealt this way" tail to anchor it.
///
/// The shared quantity grammar deliberately declines this phrase, because out of
/// context its antecedent is ambiguous and the two readings resolve from DIFFERENT
/// state (see [`rebind_context_dependent_where_x`]). Only the def-level licence can
/// bind it, so it is recognised here rather than in the leaf combinators.
fn parse_bare_excess_demonstrative(input: &str) -> OracleResult<'_, ()> {
    all_consuming(value((), (tag("that "), tag("excess damage")))).parse(input)
}

/// CR 120.10 + CR 107.3c: licence a resolution-local demonstrative where-X tail
/// against the definition's OWN condition, normalizing it onto the explicit phrase
/// the shared quantity grammar already binds.
///
/// "…, where X is that excess damage" has two readings, and a context-free leaf
/// combinator cannot separate them:
///
///   - Contest of Claws — "IF EXCESS DAMAGE WAS DEALT THIS WAY, discover X, where X
///     is that excess damage." The sibling condition lowers to
///     `AbilityCondition::PreviousEffectAmount { channel: Excess }` on THIS def. That
///     condition is the LICENCE: it proves the antecedent is this resolution's own
///     excess tally, which `last_effect_excess_amount` is holding and which
///     `QuantityRef::PreviousEffectAmount { channel: Excess }` reads correctly.
///
///   - Fall of Cair Andros — "Whenever a creature an opponent controls is dealt
///     excess noncombat damage, amass Orcs X, where X is that excess damage." The
///     antecedent is the TRIGGERING EVENT. The triggered ability resolves as its own
///     top-level chain and the depth-0 prelude has already CLEARED
///     `last_effect_excess_amount`, so the resolution-local read would silently
///     amass 0 while rendering as supported. It carries no such condition, so it is
///     not licensed, and CR 107.3c keeps it an honest gap.
///
/// The disambiguator therefore lives exactly one layer above the leaf — on the def,
/// next to the effect — which is why this runs here and not in `oracle_nom`.
/// Rewriting onto the explicit phrase (rather than binding a second leaf) keeps ONE
/// grammar and ONE binding authority.
///
/// This mirrors the `rebind_target_anaphor` seam below, which likewise resolves a
/// demonstrative anaphor at the lowering layer against a disambiguator the leaf
/// cannot see.
fn rebind_context_dependent_where_x(
    def: &AbilityDefinition,
    where_x: WhereXBinding<'_>,
) -> Option<String> {
    let expression = where_x.expression?;
    let normalized = expression.trim().trim_end_matches('.').to_ascii_lowercase();
    parse_bare_excess_demonstrative(normalized.as_str()).ok()?;
    // The licence: this definition's own condition reads the resolution-local
    // EXCESS channel ("if excess damage was dealt this way").
    matches!(
        def.condition.as_ref(),
        Some(AbilityCondition::PreviousEffectAmount {
            channel: DamageChannel::Excess,
            ..
        })
    )
    .then(|| "the amount of excess damage dealt this way".to_string())
}

/// CR 601.2a-b + CR 602.2b: recognize the announce-time-lock qualifier that ends a
/// "where X is …" tail, and return the bare count expression with it removed.
///
/// "as you cast this spell" names a spell's announcement (CR 601.2a-b); "as you
/// activate this ability" names an activated ability's, which CR 602.2b makes
/// *identical* to 601.2b-i. They are the SAME moment, so one combinator recognizes
/// both through a single `alt()` over the shared tail rather than two bespoke arms.
///
/// The qualifier is load-bearing, not decoration. CR 107.3c makes a text-defined X a
/// LIVE value by default — "Note that the value of X may change while that spell or
/// ability is on the stack" — so binding the stripped expression into the ability's X
/// slots as an ordinary quantity would re-evaluate it at resolution, which is exactly
/// what the qualifier forbids. The only correct consumer is
/// `AbilityDefinition::announced_x`, which the engine evaluates once at announcement.
fn announce_locked_count(input: &str) -> OracleResult<'_, &str> {
    terminated(
        take_until(" as you "),
        terminated(
            preceded(
                tag(" as you "),
                alt((tag("cast this spell"), tag("activate this ability"))),
            ),
            eof,
        ),
    )
    .parse(input)
}

fn strip_announce_lock(expression: &str) -> Option<&str> {
    let bare = expression.trim().trim_end_matches('.');
    // `to_ascii_lowercase` is length-preserving, so a byte offset found in the
    // lowercase copy transfers to the original-case slice returned to the caller.
    let lower = bare.to_ascii_lowercase();
    let (_, prefix) = announce_locked_count(lower.as_str()).ok()?;
    Some(bare[..prefix.len()].trim_end())
}

pub(super) fn apply_where_x_ability_expression(
    def: &mut AbilityDefinition,
    where_x: WhereXBinding<'_>,
) {
    // CR 601.2b + CR 602.2b: an announce-time-locked "where X is …" clause defines X
    // as a count MEASURED AT ANNOUNCEMENT, overriding CR 107.3c's default that a
    // text-defined X "may change while that spell or ability is on the stack". Park
    // the count on the def and STOP: every `QuantityRef::Variable("X")` in this
    // ability is left intact and already reads the object's single X channel
    // (`chosen_x`, CR 107.3i), which the announcement step fills from `announced_x`.
    //
    // Binding the count into the X slots here instead — the tempting "just strip the
    // suffix" fix — would make each slot re-evaluate the board at whatever moment it
    // happens to be read (resolution, for a damage amount or a draw count), which is
    // precisely the behaviour the printed qualifier exists to forbid.
    if let Some(locked) = where_x.expression.and_then(strip_announce_lock) {
        match where_x.resolve_quantity(locked) {
            Some(expr) => {
                def.announced_x = Some(expr);
                return;
            }
            // CR 107.3c: the clause defines X but the count has no typed home. Report
            // the gap rather than keep a raw-text placeholder that resolves to 0 while
            // still reading as supported.
            None => {
                *def.effect =
                    Effect::unimplemented("where_x_binding", format!("where X is {locked}"));
                return;
            }
        }
    }

    // CR 120.10: a context-dependent demonstrative tail is licensed against this
    // def's condition and normalized onto the phrase the shared grammar binds,
    // BEFORE any of the rewrites below consume it. Unlicensed demonstratives fall
    // through unchanged and are reported as CR 107.3c gaps by the passes below.
    let licensed_where_x = rebind_context_dependent_where_x(def, where_x);
    // The licensed tail replaces the printed one but inherits the SAME
    // antecedents: normalizing the phrase cannot change which player its
    // controller anaphor names.
    let where_x = where_x.with_expression(licensed_where_x.as_deref().or(where_x.expression));

    // CR 107.3i: All instances of X on an object share one value at any given
    // time. Substitute X in this AbilityDefinition's condition before walking
    // into effect/sub_ability/etc. The recursion below visits every chained
    // SequentialSibling node, so each node's own `condition` is reached here.
    // CR 107.3c: set when this ability's where-X clause DEFINES X but the
    // definition has no typed home. Converted to a gap node after the walk (the
    // rewrites below hold mutable borrows of `def`'s fields).
    let mut unbound_where_x: Option<String> = None;
    if let Some(cond) = def.condition.as_mut() {
        apply_where_x_ability_condition(cond, where_x, &mut unbound_where_x);
    }
    if let Some(repeat_for) = def.repeat_for.take() {
        match apply_where_x_quantity_expression(repeat_for, where_x) {
            Some(bound) => def.repeat_for = Some(bound),
            None => {
                unbound_where_x = where_x.expression.map(str::to_string);
                // The dropped count takes its iteration relation with it.
                def.repeat_timing = RepeatForTiming::Sequential;
            }
        }
    }
    if let Some(spec) = def.multi_target.as_mut() {
        // `map_quantities` is infallible, so bind each quantity through the
        // shared authority and record an unrepresentable definition out-of-band
        // rather than fabricating one.
        spec.map_quantities(|expr| {
            let mut slot = expr;
            bind_where_x_quantity(&mut slot, where_x, &mut unbound_where_x);
            slot
        });
    }
    // CR 107.3i + CR 202.3: Rebind X in the target-set constraints (e.g. the
    // `TotalManaValue` cap on Ancient Brass Dragon, whose bound is the
    // `where X is the result` die value). Without this, the reflexive sub
    // inherits `Variable("X")` with no defining expression and the cap is
    // effectively unbounded.
    for constraint in def.target_constraints.iter_mut() {
        apply_where_x_to_target_constraint(constraint, where_x, &mut unbound_where_x);
    }
    apply_where_x_effect_expression(def.effect.as_mut(), where_x);
    // CR 115.1c + CR 608.2c: a direct single-player mill can count its own
    // target's unfiltered zone through the established target-zone quantity.
    // A count inherited from a different declaration still needs its group.
    if let (
        Some(group),
        None,
        Effect::Mill {
            count:
                QuantityExpr::Ref {
                    qty: qty @ QuantityRef::ObjectCount { .. },
                },
            target: TargetFilter::Player,
            ..
        },
    ) = (
        def.declares_chosen_group,
        &def.multi_target,
        def.effect.as_mut(),
    ) {
        let same_player = where_x.antecedents.is_some_and(|antecedents| {
            antecedents.declared_that_player == Some(ControllerRef::DeclaredPlayer { group })
        });
        if let Some(legacy) = where_x
            .expression
            .filter(|_| same_player)
            .and_then(nom_quantity::legacy_anaphoric_target_zone_count)
        {
            *qty = legacy;
        }
    }
    // CR 107.3c: the clause defines X, but we cannot represent that definition.
    // Report the gap instead of keeping a raw-text placeholder that resolves to
    // 0 while still reading as a supported dynamic quantity.
    if let Some(expression) = unbound_where_x {
        *def.effect = Effect::unimplemented("where_x_binding", format!("where X is {expression}"));
    }
    if let Some(sub) = def.sub_ability.as_mut() {
        apply_where_x_ability_expression(sub, where_x);
    }
    // CR 120.1 + CR 608.2c: `wrap_target_subject_damage` has already established
    // that this target-only picker supplies the damage source. A trailing
    // "where X is its power" binds after that wrapper is built, and the generic
    // where-X grammar correctly starts from its ordinary `Source` scope. Restore
    // the target-subject meaning after the binding so both direct damage legs
    // read the chosen creature's characteristics (Self-Destruct class).
    if where_x.expression.is_some() && matches!(def.effect.as_ref(), Effect::TargetOnly { .. }) {
        if let Some(sub) = def.sub_ability.as_deref_mut() {
            rebind_target_subject_damage_where_x(sub);
        }
    }
    if let Some(else_ability) = def.else_ability.as_mut() {
        apply_where_x_ability_expression(else_ability, where_x);
    }
    for mode_ability in &mut def.mode_abilities {
        apply_where_x_ability_expression(mode_ability, where_x);
    }
}

/// CR 120.1 + CR 608.2c: Walk the target-subject damage clause emitted beneath
/// `Effect::TargetOnly` and rebind only damage instructions whose source is the
/// chosen target. Other chained instructions are left alone.
fn rebind_target_subject_damage_where_x(def: &mut AbilityDefinition) {
    match def.effect.as_mut() {
        Effect::DealDamage {
            amount,
            damage_source: Some(DamageSource::Target),
            ..
        }
        | Effect::DamageAll {
            amount,
            damage_source: Some(DamageSource::Target),
            ..
        }
        | Effect::DamageEachPlayer {
            amount,
            damage_source: Some(DamageSource::Target),
            ..
        } => super::rebind_target_subject_object_scope(amount),
        _ => {}
    }
    if let Some(sub) = def.sub_ability.as_deref_mut() {
        rebind_target_subject_damage_where_x(sub);
    }
}

/// CR 107.3i: Substitute the X binding into every quantity expression nested
/// inside an `AbilityCondition`. Delegates leaf substitution to the existing
/// `apply_where_x_quantity_expression`; recurses through compound arms
/// (`And`/`Or`/`Not`/`ConditionInstead`). Leaf arms without quantity fields
/// fall through to the no-op `_` arm.
fn apply_where_x_ability_condition(
    cond: &mut AbilityCondition,
    where_x: WhereXBinding<'_>,
    unbound: &mut Option<String>,
) {
    match cond {
        AbilityCondition::QuantityCheck { lhs, rhs, .. } => {
            bind_where_x_quantity(lhs, where_x, unbound);
            bind_where_x_quantity(rhs, where_x, unbound);
        }
        AbilityCondition::QuantityQuality {
            quantity,
            quality: _,
        } => bind_where_x_quantity(quantity, where_x, unbound),
        AbilityCondition::And { conditions } | AbilityCondition::Or { conditions } => {
            for c in conditions.iter_mut() {
                apply_where_x_ability_condition(c, where_x, unbound);
            }
        }
        AbilityCondition::Not { condition } => {
            apply_where_x_ability_condition(condition, where_x, unbound);
        }
        AbilityCondition::ConditionInstead { inner } => {
            apply_where_x_ability_condition(inner, where_x, unbound);
        }
        _ => {}
    }
}

fn apply_where_x_static_condition(
    condition: &mut StaticCondition,
    where_x: WhereXBinding<'_>,
    unbound: &mut Option<String>,
) {
    match condition {
        StaticCondition::QuantityComparison { lhs, rhs, .. } => {
            bind_where_x_quantity(lhs, where_x, unbound);
            bind_where_x_quantity(rhs, where_x, unbound);
        }
        StaticCondition::QuantityQuality {
            quantity,
            quality: _,
        } => bind_where_x_quantity(quantity, where_x, unbound),
        StaticCondition::And { conditions } | StaticCondition::Or { conditions } => {
            for condition in conditions {
                apply_where_x_static_condition(condition, where_x, unbound);
            }
        }
        StaticCondition::Not { condition } => {
            apply_where_x_static_condition(condition, where_x, unbound);
        }
        _ => {}
    }
}

pub(crate) fn parse_pt_modifier(text: &str) -> Option<(PtValue, PtValue)> {
    let token = text.trim();
    let slash = token.find('/')?;
    let power = parse_signed_pt_component(token[..slash].trim())?;
    let toughness = parse_signed_pt_component(token[slash + 1..].trim())?;
    Some((power, toughness))
}

fn parse_signed_pt_component(text: &str) -> Option<PtValue> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }

    let (sign, body) = if let Ok((rest, _)) = tag::<_, _, OracleError<'_>>("+").parse(text) {
        (1, rest.trim())
    } else if let Ok((rest, _)) = tag::<_, _, OracleError<'_>>("-").parse(text) {
        (-1, rest.trim())
    } else {
        (1, text)
    };

    if body.eq_ignore_ascii_case("x") {
        return Some(if sign < 0 {
            PtValue::Variable("-X".to_string())
        } else {
            PtValue::Variable("X".to_string())
        });
    }

    let value = body.parse::<i32>().ok()?;
    Some(PtValue::Fixed(sign * value))
}

/// CR 122.6: Scan a remainder for a "with [N] [type] counter(s) on
/// it" suffix and lift the matched counter type + count into a
/// `Vec<(CounterType, QuantityExpr)>` slot for `Effect::ChangeZone.enter_with_counters`.
///
/// Matches the patterns:
///   * "with N <type> counter(s) on it" — fixed numeric (digits or English).
///   * "with a/an <type> counter on it" — singular article.
///   * Optional "additional " between count and type — purely a synonym in
///     this position; the counter is still added once during the move.
///   * Two or more of the above conjoined by `" and "` inside a single "with"
///     ("with a hexproof counter and an indestructible counter on it",
///     Perennation) — the returned `Vec` carries one entry per conjunct.
///
/// Returns an empty `Vec` when no clause is present, so the caller can stamp
/// it unconditionally.
///
/// Implemented as a `scan_preceded` over [`parse_enter_counters_clause_body`] —
/// the scanner advances at word boundaries, so the suffix can appear anywhere
/// after the destination phrase ("onto the battlefield tapped under your control
/// with two additional +1/+1 counters on it") without the caller having to
/// pre-trim.
pub(crate) fn parse_with_counters_suffix(lower: &str) -> Vec<(CounterType, QuantityExpr)> {
    parse_with_counters_suffix_spanned(lower).0
}

/// Like [`parse_with_counters_suffix`], but also reports the byte range in
/// `lower` that the matched `"with … counter(s) [on it]"` clause occupies —
/// `start` at the `"with "` token, `end` one past the last byte the clause
/// consumed. Returns `None` when no counter clause matched.
///
/// CR 122.1: counters are the marker this clause places.
///
/// The range is a full span, not a bare start offset, precisely so a caller can
/// excise ONLY the clause and keep whatever follows it. Counter clauses are
/// often not clause-final — "…with three +1/+1 counters on it and you become
/// the monarch" (Heart-Shaped Herb), "…with X +1/+1 counters on it and draw X
/// cards" (Cosima, God of the Voyage) — so a caller that truncates at `start`
/// silently discards a printed instruction. Exactly one call site still
/// truncates at `start` (`split_counterless_enter_counters`, mod.rs) and
/// documents in place why its tail is empty by construction.
///
/// The return-destination path does not use this function at all: it consumes
/// the counter clause as a leading entry rider via
/// [`parse_leading_enter_counters_clause`], which keeps its remainder a true
/// suffix rather than an excised span.
pub(crate) fn parse_with_counters_suffix_spanned(
    lower: &str,
) -> (
    Vec<(CounterType, QuantityExpr)>,
    Option<std::ops::Range<usize>>,
) {
    nom_primitives::scan_preceded(lower, parse_enter_counters_clause_body)
        .map(|(prefix, counters, rest)| {
            let span = prefix.len()..lower.len() - rest.len();
            (counters, Some(span))
        })
        .unwrap_or((Vec::new(), None))
}

/// CR 122.6: the body of a `"with …"` rider that gives counters as an object
/// enters the battlefield —
/// the `"with "` token followed by ONE OR MORE counter clauses conjoined by
/// `" and "`. The conjoined form is printed and load-bearing:
///   * "return target permanent card from your graveyard to the battlefield
///     with a hexproof counter and an indestructible counter on it"
///     (Perennation)
///   * "…return that card to the battlefield under its owner's control with a
///     vigilance counter and a lifelink counter on it" (Gilraen, Dúnedain
///     Protector)
///
/// Those two are the cards this combinator actually reaches, confirmed against
/// the CI parse diff. The self-referential "…enters with two +1/+1 counters and
/// a lifelink counter on it" shape (Dust Animus, Voidpouncer) prints the SAME
/// conjoined grammar but never reaches this combinator: a CR 614.1c
/// "[permanent] enters with …" line is an object-hosted REPLACEMENT, parsed by
/// `oracle_replacement::parse_enters_with_counters`, which carries its own
/// conjoined-list reader (`parse_enters_counter_entries_with_rest`). That reader already
/// lifts every conjunct — pinned by `gated_self_enters_with_conjoined_counters`
/// there — so there is no missing routing to add. Do NOT "unify" the two by
/// pointing the replacement seam at this list: the two count axes are not the
/// same. The replacement reader opens each element with
/// `oracle_util::parse_count_expr` (X, `twice X`, `half X, rounded up`,
/// `N plus/minus X`) and rewrites X to the entering object's `CostXPaid`, while
/// this list opens on `nom_primitives::parse_number`, which takes digits and
/// English number words only. Routing the replacement path through here would
/// REGRESS the X-counted enters-with cards (Astral Cornucopia, Sin, Unending
/// Cataclysm), not extend them.
///
/// What the two readers DO share is the ELEMENT grammar, and both take the
/// elided-count conjunct through the same combinator
/// ([`parse_countless_counter_element`]) so they cannot drift on it.
///
/// `many0` over a `preceded(separator, element)` — rather than a hand-rolled
/// loop — is what stops the list from swallowing a non-counter conjunct: nom
/// backtracks the whole `preceded` when the element fails, so on "…counters on
/// it and you become the monarch" the `" and "` separator matches, both element
/// arms reject "you" (no leading count; "you become the monarch" is not a
/// recognized counter type), and the list ends with the separator unconsumed so
/// the monarch instruction stays in the remainder. Same for "and draw X cards"
/// (Cosima) and "and with haste" (Voidpouncer).
///
/// It is `many0` over an explicit first element rather than `separated_list1`
/// because the two positions no longer take the same parser: only a NON-LEADING
/// element may elide its count.
pub(super) fn parse_enter_counters_clause_body(
    input: &str,
) -> OracleResult<'_, Vec<(CounterType, QuantityExpr)>> {
    let (rest, _) = tag("with ").parse(input)?;
    // The LEADING element must carry its own count — that mandatory
    // number is what anchors the list and stops it claiming arbitrary prose.
    // Later elements may elide it (see `parse_countless_counter_element`), so
    // the tail tries the counted form first and falls back to the elided one.
    let (rest, first) = parse_counter_suffix_body_combinator(rest)?;
    let (rest, tail) = many0(preceded(
        parse_counter_list_separator,
        alt((
            parse_counter_suffix_body_combinator,
            parse_countless_counter_element,
        )),
    ))
    .parse(rest)?;
    // "on it" terminates the LIST. A counted final element consumes it itself
    // (the `opt` inside `parse_counter_suffix_body_combinator`), an elided one
    // leaves it — strip it here either way so the consumed span is the same
    // shape for both, which is what `parse_with_counters_suffix_spanned`'s
    // callers slice on.
    let (rest, _) = opt(tag::<_, _, OracleError<'_>>(" on it")).parse(rest)?;

    let mut counters = Vec::with_capacity(1 + tail.len());
    counters.push(first);
    counters.extend(tail);
    Ok((rest, counters))
}

/// The separator between two elements of a conjoined counter list.
///
/// Covers all three printed joins, matching the sibling reader in
/// `oracle_replacement::parse_enters_counter_separator` so the two cannot
/// disagree about what counts as a list: a bare `" and "` for a two-element
/// list, and `", "` / `", and "` for the Oxford-comma form ("an additional
/// +1/+1 counter, reach counter, and trample counter on it").
///
/// ORDER IS LOAD-BEARING: `", and "` must precede `", "`, because `", "` is a
/// prefix of it and `alt` commits to the first arm that matches — leading arm
/// order reversed, the Oxford form would consume only `", "` and then hand
/// `"and trample counter"` to the element parser, which rejects it, silently
/// truncating the list at its second element.
///
/// Widening this does not widen what the LIST claims: a separator only survives
/// if the element after it parses, and `many0(preceded(sep, element))`
/// backtracks the whole pair otherwise. So "…with a +1/+1 counter, then draw a
/// card" still ends the list at the first counter, with the draw instruction
/// left on the remainder for its own parse.
fn parse_counter_list_separator(input: &str) -> OracleResult<'_, ()> {
    value((), alt((tag(", and "), tag(" and "), tag(", ")))).parse(input)
}

/// ONE element of a conjoined counter list whose count is ELIDED —
/// "…an additional +1/+1 counter and deathtouch counter on it" (March Toward
/// Perfection), "…an additional +1/+1 counter, reach counter, and trample
/// counter on it" (Arcane Archery), "…an additional +1/+1 counter, trample
/// counter, and vigilance counter on it" (Tenacious Pup). A corpus sweep over
/// every printed "enters/enter with … counter" and battlefield-rider line found
/// those three and no others, so this is the whole class, not a sample of it.
///
/// English coordination lets the leading element's determiner distribute across
/// the later conjuncts — "an additional [+1/+1 counter] and [deathtouch
/// counter]" — so a later element can carry no count of its own. Each such
/// element is a SINGULAR counter noun, so the elided count is exactly one.
///
/// NO CR section is cited on this function, deliberately. The elision is a fact
/// about English determiner scope, and the singular-means-one reading follows
/// from the noun, not from a rule — CR 122.1 only defines what a counter IS. The
/// rules content of the surrounding clause (that an enters-with instruction is a
/// replacement effect applied as the object enters, CR 614.1c) is annotated
/// where the counters are APPLIED, not on this grammar leaf.
///
/// Two guards keep this from over-claiming. `parse_counter_suffix_body_combinator`
/// is anchored by its mandatory leading number, and slices its counter type with
/// an unbounded `take_until(" counter")`; with the number gone that slice would
/// happily swallow any prose sitting in front of the word "counter". So instead:
///
///   * the type must be a RECOGNIZED counter — `parse_strict_counter_type`, i.e.
///     the P/T-modifier, keyword-counter and named-counter arms WITHOUT the
///     open-ended `take_till1 → Generic` fallback. An unrecognized token fails
///     the element rather than becoming a bogus `Generic`.
///   * the noun must be SINGULAR. A plural elided element ("two +1/+1 counters
///     and trample counters") is genuinely ambiguous about whether the head
///     count distributes across the conjunction; no card prints one, so it fails
///     closed instead of guessing.
///
/// Valid only in NON-LEADING position — the first element must still carry its
/// own count, which is what keeps the anchor on the list as a whole. Callers
/// enforce that by reaching for this only after a separator has matched.
///
/// Deliberately does NOT consume a trailing " on it": that filler terminates the
/// LIST, not the element, so both callers strip it once after their loop ends.
pub(crate) fn parse_countless_counter_element(
    input: &str,
) -> nom::IResult<&str, (CounterType, QuantityExpr), OracleError<'_>> {
    let (rest, counter_type) = nom_primitives::parse_strict_counter_type(input)?;
    let (rest, _) = tag(" counter").parse(rest)?;
    // Singular-only guard — see the plural note above. `not` does not consume,
    // so the terminator is left intact for the caller.
    not(tag::<_, _, OracleError<'_>>("s")).parse(rest)?;
    Ok((rest, (counter_type, QuantityExpr::Fixed { value: 1 })))
}

/// CR 122.6: the enter-with-counters rider in LEADING position, tolerating the
/// same optional `" and"` / `","` connector that [`parse_one_battlefield_rider`]
/// accepts — the two are sibling entry conditions printed in any order ("to the
/// battlefield tapped and with two stun counters on it"), so they must agree on
/// how conjuncts are joined.
///
/// Anchoring at the front (rather than scanning, as
/// [`parse_with_counters_suffix_spanned`] does) is what lets
/// `strip_return_destination_ext_with_remainder` CONSUME the clause — advancing
/// its entry offset past it — instead of cutting a span out of the middle of the
/// remainder. A consumed prefix leaves the remainder a genuine suffix slice, so
/// any instruction printed after the entry clauses stays reachable.
fn parse_leading_enter_counters_clause(
    input: &str,
) -> OracleResult<'_, Vec<(CounterType, QuantityExpr)>> {
    preceded(
        (opt(alt((tag(" and"), tag(",")))), tag(" ")),
        parse_enter_counters_clause_body,
    )
    .parse(input)
}

/// Combinator body for "[N|a|an] [additional ]<type> counter(s) on it". Used by
/// `parse_with_counters_suffix` AND by the exile-
/// anaphor counter clause in `oracle_replacement.rs` so both paths share the
/// same grammar.
///
/// Returns the parsed `(counter_type, count)` pair on success.
pub(crate) fn parse_counter_suffix_body_combinator(
    input: &str,
) -> nom::IResult<&str, (CounterType, QuantityExpr), OracleError<'_>> {
    // Count axis: dynamic "a number of … equal to <quantity>" FIRST, then the
    // fixed-number form. ORDER IS LOAD-BEARING: `parse_number` consumes the bare
    // article "a" as 1 (oracle_nom/primitives.rs:108/118), so the fixed path
    // would mis-parse "a number of …" by consuming "a" as count 1 and treating
    // "number of <type>" as the counter-type token. The dynamic arm gates on the
    // longer, more specific `tag("a number of ")`. A future `alt()` refactor
    // MUST keep dynamic before fixed for the same reason.
    match parse_dynamic_counter_suffix_body(input) {
        Ok((rest, body)) => return Ok((rest, body)),
        Err(err) => {
            if tag::<_, _, OracleError<'_>>("a number of ")
                .parse(input)
                .is_ok()
            {
                return Err(err);
            }
        }
    }

    // Count: digits, English word, or article ("a"/"an").
    let (rest, count) = nom_primitives::parse_number.parse(input)?;
    let (rest, _) = tag(" ").parse(rest)?;
    // "N fewer [type] counter(s)" — counter-relative-to-LKI pattern (Nine-Lives Familiar class).
    // CR 603.7c + CR 107.1b: The delayed trigger reads the source's pre-death counter count
    // via LKI and subtracts N, clamped to zero.
    if let Ok((fewer_rest, _)) = tag::<_, _, OracleError<'_>>("fewer ").parse(rest) {
        let (fewer_rest, type_token) = take_until(" counter").parse(fewer_rest)?;
        let counter_type = crate::types::counter::parse_counter_type(type_token);
        let (fewer_rest, _) = tag(" counter").parse(fewer_rest)?;
        let (fewer_rest, _) =
            nom::combinator::opt(tag::<_, _, OracleError<'_>>("s")).parse(fewer_rest)?;
        let (fewer_rest, _) =
            nom::combinator::opt(tag::<_, _, OracleError<'_>>(" on it")).parse(fewer_rest)?;
        return Ok((
            fewer_rest,
            (
                counter_type.clone(),
                QuantityExpr::ClampMin {
                    inner: Box::new(QuantityExpr::Offset {
                        inner: Box::new(QuantityExpr::Ref {
                            qty: QuantityRef::CountersOn {
                                scope: ObjectScope::Source,
                                counter_type: Some(counter_type),
                            },
                        }),
                        offset: -(count as i32),
                    }),
                    minimum: 0,
                },
            ),
        ));
    }
    // Optional "additional " — a synonym in this grammatical position.
    let (rest, _) =
        nom::combinator::opt(tag::<_, _, OracleError<'_>>("additional ")).parse(rest)?;

    // Counter type: parse the token up to " counter" / " counters". The body
    // accepts any non-whitespace name (including "+1/+1") followed by inline
    // tokens that don't terminate at " counter".
    let (rest, type_token) = take_until(" counter").parse(rest)?;
    let counter_type = crate::types::counter::parse_counter_type(type_token);
    let (rest, _) = tag(" counter").parse(rest)?;
    // Optional plural "s".
    let (rest, _) = nom::combinator::opt(tag::<_, _, OracleError<'_>>("s")).parse(rest)?;
    // "on it" is grammatical filler with no rules content — BOTH spellings are
    // printed, so the terminator is `opt` rather than required. Filler PRESENT:
    // "…with two stun counters on it." (Unstoppable Slasher), "…with a +1/+1
    // counter on it." Filler ABSENT: "…with a vigilance counter and a lifelink
    // counter on it." (Gilraen, Dúnedain Protector — the filler closes the
    // conjoined list, so the non-final element carries none), "…with two +1/+1
    // counters and a lifelink counter on it." (Dust Animus). This is an
    // observation about printed wording, not a rule; no CR section governs it,
    // which is why none is cited here. When a caller gives counters as an object
    // enters the battlefield, CR 122.6 describes that effect; this shared
    // grammar does not determine whether its caller is an entry clause.
    let (rest, _) = nom::combinator::opt(tag::<_, _, OracleError<'_>>(" on it")).parse(rest)?;

    Ok((
        rest,
        (
            counter_type,
            QuantityExpr::Fixed {
                value: count as i32,
            },
        ),
    ))
}

/// Parses "a number of <type> counter(s) on it equal to <quantity>" dynamic
/// counts for entry-counter clauses (e.g. The Eleventh Doctor) and post-token
/// counter effects (Oversimplify, Fractal Anomaly class). Delegates the quantity
/// to the shared `parse_cda_quantity` building block so any "<verb> a number of
/// X counters … equal to …" card parses composed dynamic quantities
/// (twice/half/aggregate/difference), not just bare refs.
pub(crate) fn parse_dynamic_counter_suffix_body(
    input: &str,
) -> nom::IResult<&str, (CounterType, QuantityExpr), OracleError<'_>> {
    let (rest, _) = tag("a number of ").parse(input)?;
    let (rest, type_token) = take_until(" counter").parse(rest)?;
    let counter_type = crate::types::counter::parse_counter_type(type_token);
    let (rest, _) = tag(" counter").parse(rest)?;
    let (rest, _) = nom::combinator::opt(tag::<_, _, OracleError<'_>>("s")).parse(rest)?;
    let (rest, _) = tag(" on it equal to ").parse(rest)?;
    // Quantity: delegate to the full CDA quantity grammar so composed forms
    // (twice/half/aggregate/difference/sum) parse in enter-with-counters slots.
    let qty_text = rest.trim_end_matches('.').trim();
    let Some(qty) = parse_cda_quantity(qty_text) else {
        return Err(nom::Err::Failure(OracleError::new(
            rest,
            nom::error::ErrorKind::Fail,
        )));
    };
    Ok(("", (counter_type, qty)))
}

#[cfg(test)]
mod tests {
    use super::{
        accepting_bindings_confined, accepting_player_bindings, operand_bindings,
        parse_each_damage_population, parse_effect_clause, target_filter_controller_ref,
        ParsedEffectClause,
    };
    use super::{
        extract_put_counter_multi_target, gate_other_revealed_card_on_multiplayer_reveal,
        match_create_of_those_tokens, nest_whenever_this_turn_token_cleanup_delayed_trigger,
        parse_enter_counters_clause_body, parse_where_x_quantity_expression,
        parse_where_x_quantity_expression_with_owner,
        patch_choose_from_zone_counter_continuation_target, relink_gated_token_referent_consumers,
        relink_gated_tracked_set_consumers, strip_redundant_flip_win_quantifier,
        strip_repeat_count_suffix, strip_return_destination_ext_with_remainder,
        strip_temporal_prefix, strip_temporal_suffix, strip_terminal_where_x,
        strip_trailing_duration, strip_trailing_where_x,
        value_quantity_clause_owns_this_turn_suffix, ControlClausePossessor,
    };
    use crate::parser::oracle_ir::ast::parsed_clause;
    use crate::parser::oracle_ir::context::ParseContext;

    #[test]
    fn mimic_vat_chooses_and_copies_during_its_paid_activation() {
        use crate::types::ability::{
            AbilityCost, ZoneChoiceCandidateSource, ZoneChoiceChooser, ZoneOwner,
        };
        use crate::types::mana::parse_mtgjson_mana_cost;

        let parsed = crate::parser::oracle::parse_oracle_text(
            "Imprint — Whenever a nontoken creature dies, you may exile that card. If you do, return each other card exiled with this artifact to its owner's graveyard.\n{3}, {T}: Create a token that's a copy of a card exiled with this artifact. It gains haste. Exile it at the beginning of the next end step.",
            "Mimic Vat", &[], &["Artifact".into()], &[],
        );
        let activation = &parsed.abilities[0];
        assert_eq!(
            activation.cost,
            Some(AbilityCost::Composite {
                costs: vec![
                    AbilityCost::Mana {
                        cost: parse_mtgjson_mana_cost("{3}")
                    },
                    AbilityCost::Tap,
                ]
            })
        );
        assert!(activation.multi_target.is_none());
        assert!(
            matches!(activation.effect.as_ref(), Effect::ChooseFromZone {
            zone: Zone::Exile, zone_owner: ZoneOwner::AllOwners, chooser: ZoneChoiceChooser::Controller,
            count: 1, up_to: false, candidate_source: ZoneChoiceCandidateSource::Direct,
            filter: Some(TargetFilter::And { filters }), ..
        } if filters.iter().any(|f| f == &TargetFilter::ExiledBySource))
        );
        let copy = activation.sub_ability.as_deref().expect("chosen donor");
        assert!(matches!(
            copy.effect.as_ref(),
            Effect::CopyTokenOf {
                target: TargetFilter::ParentTarget,
                ..
            }
        ));
        let haste = copy.sub_ability.as_deref().expect("haste grant");
        assert!(matches!(
            haste.effect.as_ref(),
            Effect::GenericEffect {
                target: Some(TargetFilter::LastCreated),
                ..
            }
        ));
        let delayed = haste.sub_ability.as_deref().expect("end-step trigger");
        assert!(
            matches!(delayed.effect.as_ref(), Effect::CreateDelayedTrigger { effect, .. }
            if matches!(effect.effect.as_ref(), Effect::ChangeZone { destination: Zone::Exile, target: TargetFilter::LastCreated, .. }))
        );
    }

    #[test]
    fn each_damage_population_subtracts_after_folding_object_legs() {
        // The measured corpus has no printed card with both object legs and a
        // qualified exception. Underworld Fires is the closest object-leg example.
        // Grammar boundary: combine the object legs of Underworld Fires with
        // a qualified token exception and leave the next sentence untouched.
        let (target, remainder) = parse_each_damage_population(
            "each creature and each planeswalker EXCEPT FOR Artifact    Tokens You control. Draw a card.",
            &mut ParseContext::default(),
        );
        assert_eq!(
            target,
            TargetFilter::And {
                filters: vec![
                    TargetFilter::Or {
                        filters: vec![
                            TargetFilter::Typed(TypedFilter::creature()),
                            TargetFilter::Typed(TypedFilter::new(TypeFilter::Planeswalker)),
                        ],
                    },
                    TargetFilter::Not {
                        filter: Box::new(TargetFilter::Typed(
                            TypedFilter::new(TypeFilter::Artifact)
                                .controller(ControllerRef::You)
                                .properties(vec![FilterProp::Token]),
                        )),
                    },
                ],
            }
        );
        assert_eq!(remainder, ". Draw a card.");
    }

    #[test]
    fn each_damage_population_leaves_unsupported_exceptions_intact() {
        let mut ctx = ParseContext::default();
        // The shared type reader can bind "they" to You in this context.
        ctx.with_player_scope(ControllerRef::You, |ctx| {
            for exception in [
                "except for tokens you controlled.",
                "except for tokens they control.",
                "except for Mageta you control.",
                "except for tokens you control with an unknown quality.",
                "except for you control.",
            ] {
                let text = format!("each creature {exception}");
                let (target, remainder) = parse_each_damage_population(&text, ctx);
                assert_eq!(
                    target,
                    TargetFilter::Typed(TypedFilter::creature()),
                    "{text}"
                );
                assert_eq!(remainder.trim_start(), exception);
            }
        });
    }

    #[test]
    fn where_x_with_owner_binds_bare_and_composed_pronouns_to_owner() {
        for (tail, check) in [
            (
                "its power",
                QuantityExpr::Ref {
                    qty: QuantityRef::Power {
                        scope: ObjectScope::EventSource,
                        target_slot: crate::types::ability::PowerTargetSlot::Derived,
                    },
                },
            ),
            (
                "its toughness",
                QuantityExpr::Ref {
                    qty: QuantityRef::Toughness {
                        scope: ObjectScope::EventSource,
                    },
                },
            ),
            (
                "its mana value",
                QuantityExpr::Ref {
                    qty: QuantityRef::ObjectManaValue {
                        scope: ObjectScope::EventSource,
                    },
                },
            ),
            (
                "2 plus its power",
                QuantityExpr::Offset {
                    inner: Box::new(QuantityExpr::Ref {
                        qty: QuantityRef::Power {
                            scope: ObjectScope::EventSource,
                            target_slot: crate::types::ability::PowerTargetSlot::Derived,
                        },
                    }),
                    offset: 2,
                },
            ),
            (
                "half its power",
                QuantityExpr::DivideRounded {
                    inner: Box::new(QuantityExpr::Ref {
                        qty: QuantityRef::Power {
                            scope: ObjectScope::EventSource,
                            target_slot: crate::types::ability::PowerTargetSlot::Derived,
                        },
                    }),
                    divisor: 2,
                    rounding: crate::types::ability::RoundingMode::Down,
                },
            ),
            (
                "twice its power",
                QuantityExpr::Multiply {
                    factor: 2,
                    inner: Box::new(QuantityExpr::Ref {
                        qty: QuantityRef::Power {
                            scope: ObjectScope::EventSource,
                            target_slot: crate::types::ability::PowerTargetSlot::Derived,
                        },
                    }),
                },
            ),
        ] {
            assert_eq!(
                parse_where_x_quantity_expression_with_owner(tail, ObjectScope::EventSource),
                Some(check),
                "tail {tail:?} must bind the owner structurally",
            );
        }
    }

    #[test]
    fn where_x_with_owner_preserves_explicit_self_reference() {
        assert_eq!(
            parse_where_x_quantity_expression_with_owner("~'s power", ObjectScope::EventSource),
            Some(QuantityExpr::Ref {
                qty: QuantityRef::Power {
                    scope: ObjectScope::Source,
                    target_slot: crate::types::ability::PowerTargetSlot::Derived,
                },
            }),
        );
    }

    #[test]
    fn where_x_default_still_binds_pronoun_to_source() {
        assert_eq!(
            parse_where_x_quantity_expression("2 plus its power"),
            Some(QuantityExpr::Offset {
                inner: Box::new(QuantityExpr::Ref {
                    qty: QuantityRef::Power {
                        scope: ObjectScope::Source,
                        target_slot: crate::types::ability::PowerTargetSlot::Derived,
                    },
                }),
                offset: 2,
            }),
        );
    }
    use crate::parser::oracle_ir::diagnostic::ClauseGapKind;
    use crate::parser::oracle_ir::effect_chain::AcceptingPlayerBinding;
    use crate::parser::oracle_util::TextPair;
    use crate::types::ability::{
        AbilityCondition, AbilityDefinition, AbilityKind, AggregateFunction, CardSelectionMode,
        Chooser, ContinuousModification, ControllerRef, DelayedTriggerCondition, Duration, Effect,
        EffectScope, FilterProp, ModalChoice, MultiTargetSpec, ObjectProperty, ObjectScope,
        OpponentMayScope, PerPlayerScope, PtValue, QuantityExpr, QuantityRef, SubAbilityLink,
        TapStateChange, TargetChoiceTiming, TargetFilter, TriggerDefinition, TypeFilter,
        TypedFilter, ZoneChoiceCandidateSource, ZoneOwner,
    };
    use crate::types::counter::CounterType;
    use crate::types::identifiers::TrackedSetId;
    use crate::types::keywords::KeywordKind;
    use crate::types::phase::Phase;
    use crate::types::triggers::{PlaneswalkRole, TriggerMode};
    use crate::types::zones::Zone;

    use crate::types::game_state_kinds::DistributionUnit;

    /// CR 608.2c + CR 608.2h + CR 107.1: the repeat-count suffix admits every
    /// `parse_count_expr` phrase before "times" (including the multi-word
    /// anaphoric "that many" and compositions), keeps the pre-existing literal /
    /// `X` / "twice" forms identical, and rejects non-count words before "times".
    #[test]
    fn strip_repeat_count_suffix_count_phrase_matrix() {
        let that_many = || QuantityExpr::Ref {
            qty: QuantityRef::EventContextAmount,
        };
        // New multi-word count phrases (the "investigate that many times" class).
        for (text, quantity, base) in [
            ("investigate that many times", that_many(), "investigate"),
            ("incubate 2 that many times", that_many(), "incubate 2"),
            (
                "investigate twice that many times",
                QuantityExpr::Multiply {
                    factor: 2,
                    inner: Box::new(that_many()),
                },
                "investigate",
            ),
            // Pre-existing forms stay identical (base keeps original case).
            (
                "investigate twice",
                QuantityExpr::Fixed { value: 2 },
                "investigate",
            ),
            (
                "investigate three times",
                QuantityExpr::Fixed { value: 3 },
                "investigate",
            ),
            (
                "Investigate X times",
                QuantityExpr::Ref {
                    qty: QuantityRef::Variable {
                        name: "X".to_string(),
                    },
                },
                "Investigate",
            ),
            (
                "incubate 3 X times",
                QuantityExpr::Ref {
                    qty: QuantityRef::Variable {
                        name: "X".to_string(),
                    },
                },
                "incubate 3",
            ),
            (
                "Incubate 2 five times",
                QuantityExpr::Fixed { value: 5 },
                "Incubate 2",
            ),
            ("scry 2 twice", QuantityExpr::Fixed { value: 2 }, "scry 2"),
        ] {
            assert_eq!(
                strip_repeat_count_suffix(text),
                (Some(quantity), base.to_string()),
                "{text:?} must peel its trailing repeat count",
            );
        }
        // Non-count words before "times", an unterminated phrase, an empty base,
        // and a trailing period are not repeat suffixes — the text is returned
        // unchanged. The positives above prove the scanner fires.
        for text in [
            "repeat this process two more times",
            "you may activate this ability any number of times",
            "flip a coin that many times or until you lose a flip",
            "investigate that many",
            "three times",
            "investigate that many times.",
        ] {
            assert_eq!(
                strip_repeat_count_suffix(text),
                (None, text.to_string()),
                "{text:?} must not peel a repeat count",
            );
        }
    }

    #[test]
    fn strip_redundant_flip_win_quantifier_accepts_number_and_tense_variants() {
        for prefix in [
            "For each flip you won, ",
            "For each flips you won, ",
            "For each flip you win, ",
            "For each flips you win, ",
        ] {
            assert_eq!(
                strip_redundant_flip_win_quantifier(&format!("{prefix}draw a card.")),
                Some("draw a card.".to_string()),
                "must strip {prefix:?}"
            );
        }
    }

    #[test]
    fn strip_redundant_flip_win_quantifier_accepts_trailing_form() {
        // CR 705.2: the per-win quantifier may trail the win clause (Crazed
        // Firecat); the loop already repeats the clause, so it is dropped.
        for suffix in [
            " for each flip you won",
            " for each flips you won",
            " for each flip you win",
        ] {
            for period in ["", "."] {
                assert_eq!(
                    strip_redundant_flip_win_quantifier(&format!(
                        "Put a +1/+1 counter on ~{suffix}{period}"
                    )),
                    Some(format!("Put a +1/+1 counter on ~{period}")),
                    "must strip {suffix:?}{period:?}"
                );
            }
        }
        // The cut is computed on the folded text, so a character whose
        // full-Unicode lowercase changes byte length must not shift it.
        assert_eq!(
            strip_redundant_flip_win_quantifier(
                "Put a +1/+1 counter on İstanbul Ward for each flip you won."
            ),
            Some("Put a +1/+1 counter on İstanbul Ward.".to_string())
        );
        // Only a quantifier that ends the clause is redundant; a countable
        // for-each or a quantifier with following text is left alone.
        for text in [
            "Put a +1/+1 counter on ~ for each creature you control",
            "Put a +1/+1 counter on ~ for each flip you won this turn",
            "Put a +1/+1 counter on ~ for each flip you lost",
        ] {
            assert_eq!(strip_redundant_flip_win_quantifier(text), None, "{text}");
        }
    }

    fn gated_token_creator_for_relink() -> AbilityDefinition {
        let mut creator = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Token {
                name: "Soldier".to_string(),
                power: PtValue::Fixed(1),
                toughness: PtValue::Fixed(1),
                types: vec!["Creature".to_string(), "Soldier".to_string()],
                colors: vec![],
                keywords: vec![],
                tapped: false,
                count: QuantityExpr::Fixed { value: 1 },
                owner: TargetFilter::Controller,
                attach_to: None,
                enters_attacking: false,
                attack_destination:
                    crate::types::ability::TokenAttackDestination::ControllerChooses,
                enters_blocking: None,
                supertypes: vec![],
                static_abilities: vec![],
                enter_with_counters: vec![],
                additional_members: Vec::new(),
            },
        );
        creator.condition = Some(AbilityCondition::WhenYouDo);
        creator
    }

    fn last_created_consumer_for_relink(target: TargetFilter) -> AbilityDefinition {
        let mut consumer = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::PutCounter {
                counter_type: CounterType::Plus1Plus1,
                count: QuantityExpr::Fixed { value: 1 },
                target,
            },
        );
        consumer.sub_link = SubAbilityLink::SequentialSibling;
        consumer
    }

    /// CR 603.12 + CR 608.2c: a token referent hidden by any `TargetFilter`
    /// wrapper still makes the following clause dependent on the gated token
    /// creator, so the false branch cannot bind an earlier resolution's token.
    #[test]
    fn relink_follows_last_created_through_target_filter_wrappers() {
        let wrapped_filters = [
            TargetFilter::Not {
                filter: Box::new(TargetFilter::LastCreated),
            },
            TargetFilter::TrackedSetFiltered {
                id: crate::types::identifiers::TrackedSetId(0),
                filter: Box::new(TargetFilter::LastCreated),
                caused_by: None,
            },
            TargetFilter::ChosenDamageSource {
                filter: Some(Box::new(TargetFilter::LastCreated)),
            },
        ];

        for filter in wrapped_filters {
            let mut defs = vec![
                gated_token_creator_for_relink(),
                last_created_consumer_for_relink(filter),
            ];
            relink_gated_token_referent_consumers(&mut defs);
            assert_eq!(
                defs[1].sub_link,
                SubAbilityLink::ContinuationStep,
                "a wrapped LastCreated reader must stay on the gated creator's continuation path"
            );
        }
    }

    /// CR 700.2 + CR 603.12: modal mode bodies are part of the containing
    /// definition for the re-link decision. A `LastCreated` reader in a chosen
    /// mode must not remain a standalone sibling of its gated token creator.
    #[test]
    fn relink_follows_last_created_through_modal_modes() {
        let modal = ModalChoice {
            min_choices: 1,
            max_choices: 1,
            mode_count: 1,
            ..Default::default()
        };
        let consumer = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
        )
        .with_modal(
            modal,
            vec![last_created_consumer_for_relink(TargetFilter::LastCreated)],
        );
        let mut defs = vec![gated_token_creator_for_relink(), consumer];
        defs[1].sub_link = SubAbilityLink::SequentialSibling;

        relink_gated_token_referent_consumers(&mut defs);

        assert_eq!(
            defs[1].sub_link,
            SubAbilityLink::ContinuationStep,
            "a modal LastCreated reader must keep its wrapper on the gated continuation path"
        );
    }

    /// CR 608.2c + CR 609.3 (M2): the gated tracked-set relink admits exactly
    /// the per-opponent battlefield choice followed by `DestroyAll` over the
    /// bare `TrackedSet(0)` sentinel. A gated SINGLE-POOL choice, a filtered
    /// tracked-set reader, or another consumer keeps its sibling link.
    ///
    /// REVERT PROBE: widen the publisher back to any conditional
    /// `ChooseFromZone` and the single-pool row is relinked.
    #[test]
    fn gated_tracked_set_relink_admits_only_the_per_opponent_destroy() {
        fn gated_choice(zone_owner: ZoneOwner) -> AbilityDefinition {
            let mut choice = AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::ChooseFromZone {
                    count: 1,
                    zone: Zone::Battlefield,
                    additional_zones: Vec::new(),
                    zone_owner,
                    filter: None,
                    chooser: Chooser::Controller.into(),
                    candidate_source: ZoneChoiceCandidateSource::Legacy,
                    reciprocal_role: None,
                    gather_role: None,
                    up_to: false,
                    constraint: None,
                    selection: CardSelectionMode::Chosen,
                },
            );
            choice.condition = Some(AbilityCondition::WhenYouDo);
            choice
        }
        fn consumer(effect: Effect) -> AbilityDefinition {
            let mut def = AbilityDefinition::new(AbilityKind::Spell, effect);
            def.sub_link = SubAbilityLink::SequentialSibling;
            def
        }
        let destroy_set = || {
            consumer(Effect::DestroyAll {
                target: TargetFilter::TrackedSet {
                    id: TrackedSetId(0),
                },
                cant_regenerate: false,
            })
        };

        let mut admitted = vec![
            gated_choice(ZoneOwner::Each(PerPlayerScope::Opponents)),
            destroy_set(),
        ];
        relink_gated_tracked_set_consumers(&mut admitted);
        assert_eq!(
            admitted[1].sub_link,
            SubAbilityLink::ContinuationStep,
            "reach: the per-opponent destroy is relinked"
        );

        let rejected: Vec<Vec<AbilityDefinition>> = vec![
            // A gated single-pool choice.
            vec![gated_choice(ZoneOwner::Controller), destroy_set()],
            // Another per-player population.
            vec![
                gated_choice(ZoneOwner::Each(PerPlayerScope::AllPlayers)),
                destroy_set(),
            ],
            // A filtered tracked-set reader.
            vec![
                gated_choice(ZoneOwner::Each(PerPlayerScope::Opponents)),
                consumer(Effect::DestroyAll {
                    target: TargetFilter::TrackedSetFiltered {
                        id: TrackedSetId(0),
                        filter: Box::new(TargetFilter::Any),
                        caused_by: None,
                    },
                    cant_regenerate: false,
                }),
            ],
            // Another consumer of the bare sentinel.
            vec![
                gated_choice(ZoneOwner::Each(PerPlayerScope::Opponents)),
                consumer(Effect::BounceAll {
                    target: TargetFilter::TrackedSet {
                        id: TrackedSetId(0),
                    },
                    destination: None,
                    count: None,
                }),
            ],
        ];
        for mut defs in rejected {
            relink_gated_tracked_set_consumers(&mut defs);
            assert_eq!(
                defs[1].sub_link,
                SubAbilityLink::SequentialSibling,
                "only the per-opponent destroy is relinked: {:?}",
                defs[0].effect
            );
        }
    }

    /// CR 608.2c: a `ChooseFromZone` head with a `RemoveCounter`/`PutCounter`
    /// `sub_ability` whose `target` is the `SelfRef` "it" anaphor (Amy Pond's
    /// "choose a suspended card you own and remove that many time counters from
    /// it") must rebind that target to `ParentTarget` so the counters land on the
    /// CHOSEN card, not the ability source.
    #[test]
    fn patch_binds_choose_from_zone_counter_continuation_to_chosen_card() {
        use crate::types::ability::{CardSelectionMode, Chooser, QuantityRef, ZoneOwner};

        let mut def = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::ChooseFromZone {
                count: 1,
                zone: Zone::Exile,
                additional_zones: vec![],
                zone_owner: ZoneOwner::Controller,
                filter: None,
                chooser: Chooser::Controller.into(),
                candidate_source: crate::types::ability::ZoneChoiceCandidateSource::Legacy,
                reciprocal_role: None,
                gather_role: None,
                up_to: false,
                selection: CardSelectionMode::Chosen,
                constraint: None,
            },
        );
        def.sub_ability = Some(Box::new(AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::RemoveCounter {
                counter_type: Some(CounterType::Time),
                count: QuantityExpr::Ref {
                    qty: QuantityRef::EventContextAmount,
                },
                target: TargetFilter::SelfRef,
                scope: crate::types::ability::EffectScope::Single,
            },
        )));

        patch_choose_from_zone_counter_continuation_target(&mut def);

        let sub = def.sub_ability.as_ref().expect("sub_ability preserved");
        assert!(
            matches!(
                &*sub.effect,
                Effect::RemoveCounter {
                    target: TargetFilter::ParentTarget,
                    ..
                }
            ),
            "the counter continuation's SelfRef must be rebound to ParentTarget, got {:?}",
            sub.effect
        );
    }

    /// Negative guard: a `RemoveCounter` head with NO `ChooseFromZone` parent keeps
    /// its `SelfRef` (the rebind is scoped to the choose-a-card anaphor only).
    #[test]
    fn patch_leaves_non_choose_from_zone_self_ref_counter_untouched() {
        let mut def = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::RemoveCounter {
                counter_type: Some(CounterType::Time),
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::SelfRef,
                scope: crate::types::ability::EffectScope::Single,
            },
        );
        patch_choose_from_zone_counter_continuation_target(&mut def);
        assert!(matches!(
            &*def.effect,
            Effect::RemoveCounter {
                target: TargetFilter::SelfRef,
                ..
            }
        ));
    }

    /// CR 707.10f + CR 702.10a + CR 603.1: Choreographed Sparks' mode-2 "Copy
    /// target creature spell you control. The copy gains haste and \"At the
    /// beginning of the end step, sacrifice ~.\"" must fold the grant into the
    /// `CopySpell.additional_modifications` (AddKeyword(Haste) + GrantTrigger),
    /// leaving no residual `Unimplemented` sub-ability.
    #[test]
    fn choreographed_sparks_folds_copy_gains_haste_and_sac_into_additional_mods() {
        const TEXT: &str = "This spell can't be copied.\nChoose one or both —\n• Copy target instant or sorcery spell you control. You may choose new targets for the copy.\n• Copy target creature spell you control. The copy gains haste and \"At the beginning of the end step, sacrifice this token.\"";
        let parsed = crate::parser::oracle::parse_oracle_text(
            TEXT,
            "Choreographed Sparks",
            &[],
            &["Instant".to_string()],
            &[],
        );
        let mods = parsed
            .abilities
            .iter()
            .filter_map(find_copy_spell_additional_mods)
            .find(|mods| !mods.is_empty())
            .expect("mode-2 CopySpell must carry additional_modifications after the fold");
        assert_copy_gains_haste_and_sac(&mods);
        assert!(
            !parsed
                .abilities
                .iter()
                .any(ability_chain_has_unimplemented_copy_grant),
            "the 'the copy gains...' clause must no longer be Unimplemented"
        );
    }

    /// CR 707.10f + CR 603.1: Nalfeshnee's grant lives in a TRIGGER-execute chain
    /// ("Whenever you cast a spell from exile, copy it. ... the copy gains haste
    /// and \"...\""), which bypasses the `parse_effect_chain` wrappers. Folding at
    /// the `lower_effect_chain_ir` chokepoint (not the wrappers) is what makes
    /// this byte-identical grant flip supported too — the ≥2-class proof.
    #[test]
    fn nalfeshnee_trigger_folds_copy_gains_haste_and_sac_into_additional_mods() {
        const TEXT: &str = "Flying\nWhenever you cast a spell from exile, copy it. You may choose new targets for the copy. If it's a permanent spell, the copy gains haste and \"At the beginning of the end step, sacrifice this permanent.\" (A copy of a permanent spell becomes a token.)";
        let parsed = crate::parser::oracle::parse_oracle_text(
            TEXT,
            "Nalfeshnee",
            &[],
            &["Creature".to_string()],
            &["Beast".to_string(), "Demon".to_string()],
        );
        let mods = parsed
            .triggers
            .iter()
            .filter_map(|t| t.execute.as_deref())
            .filter_map(find_copy_spell_additional_mods)
            .find(|mods| !mods.is_empty())
            .expect("Nalfeshnee's trigger-execute CopySpell must carry additional_modifications");
        assert_copy_gains_haste_and_sac(&mods);
        assert!(
            !parsed
                .triggers
                .iter()
                .filter_map(|t| t.execute.as_deref())
                .any(ability_chain_has_unimplemented_copy_grant),
            "the 'the copy gains...' clause must no longer be Unimplemented"
        );
    }

    /// Walk a def chain for a `CopySpell` and return its `additional_modifications`.
    fn find_copy_spell_additional_mods(
        def: &AbilityDefinition,
    ) -> Option<Vec<ContinuousModification>> {
        let mut cur = Some(def);
        while let Some(d) = cur {
            if let Effect::CopySpell {
                additional_modifications,
                ..
            } = d.effect.as_ref()
            {
                return Some(additional_modifications.clone());
            }
            cur = d.sub_ability.as_deref();
        }
        None
    }

    /// The clause the two negatives below guard. Rename-proof: key on the CLAUSE a gap
    /// would record, not on the gap's name — once gaps are named by verdict rather than
    /// by the clause's first word, a `name == "the"` compare can never be true and the
    /// guard stops guarding silently.
    const COPY_GRANT_PHRASE: &str = "the copy gains haste";

    fn ability_chain_has_unimplemented_copy_grant(def: &AbilityDefinition) -> bool {
        let mut cur = Some(def);
        while let Some(d) = cur {
            if d.effect
                .unimplemented_description()
                .is_some_and(|desc| desc.to_lowercase().contains(COPY_GRANT_PHRASE))
            {
                return true;
            }
            cur = d.sub_ability.as_deref();
        }
        false
    }

    fn assert_copy_gains_haste_and_sac(mods: &[ContinuousModification]) {
        use crate::types::keywords::Keyword;
        assert!(
            mods.iter().any(|m| matches!(
                m,
                ContinuousModification::AddKeyword {
                    keyword: Keyword::Haste
                }
            )),
            "expected AddKeyword(Haste); got {mods:?}"
        );
        assert!(
            mods.iter().any(|m| matches!(
                m,
                ContinuousModification::GrantTrigger { trigger }
                    if matches!(trigger.execute.as_deref().map(|e| e.effect.as_ref()),
                        Some(Effect::Sacrifice { .. }))
            )),
            "expected GrantTrigger wrapping an end-step Sacrifice; got {mods:?}"
        );
    }

    /// CR 702.62b + CR 122.1 + CR 608.2c: Amy Pond's combat-damage trigger effect
    /// must lower to `ChooseFromZone { Exile }` whose NESTED `sub_ability` is
    /// `RemoveCounter { Time, EventContextAmount, ParentTarget }` — not two flat
    /// sibling clauses. The §C chain split, the §B choose recognizer, the
    /// `EventContextAmount` "that many" amount, and the §D anaphor rebind all land
    /// in one pass.
    #[test]
    fn amy_pond_trigger_effect_nests_remove_counter_under_choose_from_zone() {
        use crate::types::ability::QuantityRef;

        // Mimic the trigger's self-ref subject so "it" lowers to SelfRef pre-patch.
        let mut ctx = crate::parser::oracle_ir::context::ParseContext {
            subject: Some(TargetFilter::SelfRef),
            ..Default::default()
        };
        let def = crate::parser::oracle_effect::parse_effect_chain_with_context(
            "choose a suspended card you own and remove that many time counters from it",
            AbilityKind::Spell,
            &mut ctx,
        );

        assert!(
            matches!(
                &*def.effect,
                Effect::ChooseFromZone {
                    zone: Zone::Exile,
                    ..
                }
            ),
            "head must be ChooseFromZone {{ Exile }}, got {:?}",
            def.effect
        );
        let sub = def
            .sub_ability
            .as_ref()
            .expect("RemoveCounter must be NESTED as ChooseFromZone.sub_ability");
        match &*sub.effect {
            Effect::RemoveCounter {
                counter_type,
                count,
                target,
                scope: crate::types::ability::EffectScope::Single,
            } => {
                assert_eq!(*counter_type, Some(CounterType::Time));
                assert!(
                    matches!(
                        count,
                        QuantityExpr::Ref {
                            qty: QuantityRef::EventContextAmount
                        }
                    ),
                    "\"that many\" must be EventContextAmount, got {count:?}"
                );
                assert_eq!(
                    *target,
                    TargetFilter::ParentTarget,
                    "\"it\" must rebind to the chosen card (ParentTarget)"
                );
            }
            other => panic!("expected nested RemoveCounter, got {other:?}"),
        }
    }

    /// CR 107.3c: the "create N of those tokens" anaphor binds its count to a
    /// trailing ", where X is <expr>" clause when present (Adipose Offspring and
    /// The Final Days), and otherwise keeps the spell's announced {X}
    /// (Starnheim Unleashed / Conqueror's Pledge).
    #[test]
    fn match_create_of_those_tokens_binds_trailing_where_x_clause() {
        // CR 107.3c: cost-paid-object possessive → Toughness { CostPaidObject }.
        let adipose = Effect::unimplemented(
            "create",
            "create x of those tokens, where x is the sacrificed creature's toughness",
        );
        assert_eq!(
            match_create_of_those_tokens(&adipose),
            Some(QuantityExpr::Ref {
                qty: QuantityRef::Toughness {
                    scope: ObjectScope::CostPaidObject,
                },
            }),
        );

        // Boy-scout: The Final Days' graveyard-creature-count where-clause.
        let final_days = Effect::unimplemented(
            "create",
            "create x of those tokens, where x is the number of creature cards in your \
             graveyard",
        );
        assert!(
            matches!(
                match_create_of_those_tokens(&final_days),
                Some(QuantityExpr::Ref {
                    qty: QuantityRef::ZoneCardCount { .. }
                })
            ),
            "graveyard creature-count where-clause must bind, got {:?}",
            match_create_of_those_tokens(&final_days)
        );

        // No where-clause → the count stays the spell's announced {X}.
        let bare = Effect::unimplemented("create", "create x of those tokens");
        assert_eq!(
            match_create_of_those_tokens(&bare),
            Some(QuantityExpr::Ref {
                qty: QuantityRef::Variable {
                    name: "X".to_string(),
                },
            }),
        );
    }

    // CR 101.4 + CR 608.2c: the comma-prefixed per-player imperative scope ("for
    // each player, <imperative> ... that player controls") strips to PlayerFilter::All
    // plus the bare imperative residual. Building block for The Curse of Fenric I.
    #[test]
    fn for_each_player_comma_prefix_strips_to_all_scope() {
        use crate::types::ability::PlayerFilter;
        let (scope, residual) = super::strip_each_player_subject(
            "for each player, destroy up to one target creature that player controls",
            false,
        );
        assert_eq!(scope, Some(PlayerFilter::All));
        assert_eq!(
            residual, "destroy up to one target creature that player controls",
            "residual must be the bare imperative"
        );
    }

    // CR 608.2c + CR 109.4 + CR 608.2h: "each player other than its controller
    // <verb>" strips to `PlayerFilter::AllExcept { ParentObjectTargetController }`
    // and leaves the deconjugated imperative residual. The "each player other
    // than " arm must beat the bare "each player " arm. Building block for
    // Fractured Identity and the "each player other than ⟨ref⟩ does X" class.
    #[test]
    fn each_player_other_than_its_controller_strips_to_all_except_scope() {
        use crate::types::ability::{PlayerFilter, PlayerRelation};
        let (scope, residual) = super::strip_each_player_subject(
            "each player other than its controller creates a token that's a copy of it.",
            false,
        );
        assert_eq!(
            scope,
            Some(PlayerFilter::AllExcept {
                exclude: Box::new(PlayerFilter::ParentObjectTargetController),
                relation: PlayerRelation::All,
            }),
        );
        assert_eq!(
            residual, "create a token that's a copy of it.",
            "residual must be the deconjugated imperative with the exclusion stripped"
        );
    }

    // CR 115.1a + CR 601.2c: "each player other than target player/opponent
    // <verb>" DECLARES a cast-time player target, which the
    // `(Option<PlayerFilter>, String)` strip seam cannot carry — a scope
    // without its declaration would misresolve. The strip declines with
    // `(None, whole)` so the intact shape reaches
    // `try_parse_each_player_other_than_target` (the whole-clause distributor
    // in `mod.rs`), which wraps the scoped body in a `TargetOnly` head.
    // Building block for Death by Dragons and the declaring-anchor half of
    // the "each player other than <ref>" class.
    #[test]
    fn each_player_other_than_target_player_declines_strip() {
        use crate::types::ability::PlayerFilter;
        for text in [
            "each player other than target player creates a 5/5 red Dragon creature token with flying.",
            "each player other than target opponent creates a 1/1 white Soldier creature token.",
        ] {
            let (scope, residual) = super::strip_each_player_subject(text, false);
            assert_eq!(
                scope, None,
                "declaring-anchor shape must decline the strip: {text}"
            );
            assert_eq!(residual, text, "residual must be the intact text: {text}");
        }
        // Reach-guard: the guard is narrow — the non-declaring anchor keeps
        // its existing strip route (mirrors the sibling test above).
        let (scope, _) = super::strip_each_player_subject(
            "each player other than its controller creates a token that's a copy of it.",
            false,
        );
        assert!(
            matches!(scope, Some(PlayerFilter::AllExcept { .. })),
            "its-controller anchor must still strip"
        );
    }

    // CR 122.1 + CR 402.1: "each opponent who has N or more poison counters"
    // and sibling hand-size / cards-drawn attr clauses share the quantity-path
    // attribute grammar via `parse_player_attribute_attr_clause`.
    #[test]
    fn each_opponent_who_has_poison_counters_strips_player_attribute_scope() {
        use crate::types::ability::{
            Comparator, CountScope, PlayerFilter, PlayerRelation, QuantityExpr, QuantityRef,
        };
        use crate::types::player::PlayerCounterKind;
        let (scope, residual) = super::strip_each_player_subject(
            "each opponent who has three or more poison counters exiles the top card of their library",
            false,
        );
        assert_eq!(
            scope,
            Some(PlayerFilter::PlayerAttribute {
                relation: PlayerRelation::Opponent,
                attr: Box::new(QuantityRef::PlayerCounter {
                    kind: PlayerCounterKind::Poison,
                    scope: CountScope::ScopedPlayer,
                }),
                comparator: Comparator::GE,
                value: Box::new(QuantityExpr::Fixed { value: 3 }),
            })
        );
        assert_eq!(
            residual, "exile the top card of their library",
            "residual must be the deconjugated imperative after the attr clause"
        );
    }

    #[test]
    fn each_opponent_with_cards_in_hand_strips_hand_size_attribute_scope() {
        use crate::types::ability::{
            Comparator, PlayerFilter, PlayerRelation, PlayerScope, QuantityExpr, QuantityRef,
        };
        let (scope, residual) = super::strip_each_player_subject(
            "each opponent with two or more cards in hand discards a card",
            false,
        );
        assert_eq!(
            scope,
            Some(PlayerFilter::PlayerAttribute {
                relation: PlayerRelation::Opponent,
                attr: Box::new(QuantityRef::HandSize {
                    player: PlayerScope::ScopedPlayer,
                }),
                comparator: Comparator::GE,
                value: Box::new(QuantityExpr::Fixed { value: 2 }),
            })
        );
        assert_eq!(residual, "discard a card");
    }

    // CR 406.2 + CR 610.3: "the owner of each card exiled with ~ " strips to the
    // OwnersOfCardsExiledBySource player scope. Building block for Trial of a Time
    // Lord IV (and unblocks the Possibility Storm owner-of-exiled sibling).
    #[test]
    fn owner_of_each_card_exiled_with_source_strips_scope() {
        use crate::types::ability::PlayerFilter;
        let (scope, residual) = super::strip_player_scope_subject(
            "the owner of each card exiled with ~ puts that card on the bottom of their library",
            false,
        );
        assert_eq!(scope, Some(PlayerFilter::OwnersOfCardsExiledBySource));
        assert_eq!(
            residual, "put that card on the bottom of their library",
            "residual must be the deconjugated imperative"
        );
    }

    // CR 406.2 + CR 610.3: end-to-end — the owner-of-exiled return clause lowers
    // to PutAtLibraryPosition with target ExiledBySource and Bottom position (the
    // "that card" anaphor rebinds to the source-linked exile pool).
    #[test]
    fn owner_of_each_card_exiled_lowers_to_bottom_of_library() {
        use crate::types::ability::{LibraryPosition, TargetFilter};
        let def = super::super::parse_effect_chain(
            "the owner of each card exiled with ~ puts that card on the bottom of their library",
            AbilityKind::Spell,
        );
        match *def.effect {
            Effect::PutAtLibraryPosition {
                ref target,
                position: LibraryPosition::Bottom,
                ..
            } => assert!(
                matches!(target, TargetFilter::ExiledBySource),
                "expected ExiledBySource target, got {target:?}"
            ),
            ref other => panic!("expected PutAtLibraryPosition(Bottom), got {other:?}"),
        }
    }

    /// CR 601.2c + CR 115.3: the counter-placement recovery stamps "each of <N|X>
    /// target …" with an exact count, keeps the "up to" quantifier, and declines a
    /// non-target recipient phrase.
    #[test]
    fn extract_put_counter_multi_target_recovers_each_of_exact_count() {
        let x = QuantityExpr::Ref {
            qty: QuantityRef::Variable {
                name: "X".to_string(),
            },
        };
        assert_eq!(
            extract_put_counter_multi_target("put a +1/+1 counter on each of x target creatures"),
            Some(MultiTargetSpec::exact(x))
        );
        assert_eq!(
            extract_put_counter_multi_target(
                "put two -1/-1 counters on each of two target creatures"
            ),
            Some(MultiTargetSpec::exact(QuantityExpr::Fixed { value: 2 }))
        );
        assert_eq!(
            extract_put_counter_multi_target(
                "put a +1/+1 counter on each of up to two target creatures"
            ),
            Some(MultiTargetSpec::fixed(0, 2))
        );
        assert_eq!(
            extract_put_counter_multi_target("put a +1/+1 counter on each of those creatures"),
            None
        );
    }

    #[test]
    fn extract_required_target_count_admits_put_only_with_target_article() {
        assert_eq!(
            super::extract_exact_target_multi_target(
                "put two target lands on top of their owners' libraries"
            ),
            Some(MultiTargetSpec::exact(QuantityExpr::Fixed { value: 2 }))
        );
        let bounded = "put one, two, or three target creature cards from graveyards onto the battlefield under your control";
        assert_eq!(
            super::extract_bounded_target_multi_target(bounded),
            Some(MultiTargetSpec::fixed(1, 3))
        );
        assert_eq!(super::extract_exact_target_multi_target(bounded), None);
        for text in [
            "put two +1/+1 counters on target creature",
            "put two land cards from your hand onto the battlefield",
        ] {
            assert_eq!(super::extract_exact_target_multi_target(text), None);
            assert_eq!(super::extract_bounded_target_multi_target(text), None);
        }
        assert_eq!(
            super::extract_bounded_target_multi_target(
                "return one or two target permanent cards from your graveyard to your hand"
            ),
            Some(MultiTargetSpec::fixed(1, 2))
        );
    }

    #[test]
    fn extract_optional_target_multi_target_recovers_tap_up_to_four() {
        use crate::types::ability::MultiTargetSpec;
        let effect = Effect::SetTapState {
            target: TargetFilter::Any,
            scope: EffectScope::Single,
            state: crate::types::ability::TapStateChange::Tap,
        };
        let spec = super::extract_optional_target_multi_target(
            "tap up to four target permanents",
            &effect,
        )
        .expect("Elder Deep-Fiend cast trigger shape");
        assert_eq!(
            spec,
            MultiTargetSpec::up_to(QuantityExpr::Fixed { value: 4 })
        );
    }

    #[test]
    fn extract_verb_up_to_multi_target_recovers_untap_lands() {
        use crate::types::ability::MultiTargetSpec;
        let spec = super::extract_verb_up_to_multi_target("untap up to five lands")
            .expect("Peregrine Drake ETB shape");
        assert_eq!(
            spec,
            MultiTargetSpec::up_to(QuantityExpr::Fixed { value: 5 })
        );
    }

    #[test]
    fn distribute_damage_power_equal_pattern() {
        // Gap 1: "damage equal to its power" — Pattern B where qty follows "damage equal to"
        use crate::types::game_state_kinds::DistributionUnit;
        let text = "deal damage equal to its power divided as you choose among any number of target creatures and/or players";
        let lower = text.to_lowercase();
        let clause = super::try_parse_distribute_damage(
            &lower,
            text,
            &mut crate::parser::oracle_ir::context::ParseContext::default(),
        )
        .expect("Gap 1 should parse");
        assert!(matches!(clause.distribute, Some(DistributionUnit::Damage)));
        assert!(
            clause.multi_target.is_some(),
            "must have multi_target for distribute"
        );
        assert!(matches!(clause.effect, Effect::DealDamage { .. }));
    }

    /// V4-bb: CR 601.2d / CR 608.2d — the division-marker combinator's chooser
    /// and unit axes, and its non-matches.
    #[test]
    fn division_marker_arms_and_non_matches() {
        assert_eq!(
            super::parse_division_marker("divided as you choose among x"),
            Ok(("x", (DistributionUnit::Damage, None)))
        );
        assert_eq!(
            super::parse_division_marker("divided as its controller chooses among x"),
            Ok((
                "x",
                (
                    DistributionUnit::Damage,
                    Some(TargetFilter::ParentTargetController)
                )
            ))
        );
        assert_eq!(
            super::parse_division_marker("divided evenly, rounded down, among x"),
            Ok(("x", (DistributionUnit::EvenSplitDamage, None)))
        );
        assert!(super::parse_division_marker("divided as they choose among x").is_err());
        assert!(super::parse_division_marker("divided evenly among x").is_err());
    }

    /// V4-bb: CR 608.2d + CR 115.10a — "any number of those <type>" is the
    /// chain's tracked set narrowed by the type; a targeted phrase or a trailing
    /// conjunct is not this shape.
    #[test]
    fn untargeted_division_recipient_is_the_tracked_population() {
        let tracked = |filter: TypedFilter| TargetFilter::TrackedSetFiltered {
            id: TrackedSetId(0),
            filter: Box::new(TargetFilter::Typed(filter)),
            caused_by: None,
        };
        assert_eq!(
            super::parse_untargeted_division_recipient("any number of those Wolves"),
            Some(tracked(TypedFilter::new(TypeFilter::Subtype(
                "Wolf".to_string()
            ))))
        );
        assert_eq!(
            super::parse_untargeted_division_recipient("any number of those creatures."),
            Some(tracked(TypedFilter::creature()))
        );
        assert_eq!(
            super::parse_untargeted_division_recipient("any number of target creatures"),
            None
        );
        assert_eq!(
            super::parse_untargeted_division_recipient(
                "any number of those Wolves you control and target player"
            ),
            None
        );
    }

    /// V4-bb: `try_parse_distribute_damage` records a non-controller chooser only
    /// for an untargeted division; a targeted division with a non-controller
    /// announcer is unattested and falls through (CR 601.2d).
    #[test]
    fn distribute_damage_chooser_axis() {
        let targeted = "deal damage equal to its power divided as its controller chooses among any number of target creatures";
        let mut ctx = ParseContext::default();
        assert!(
            super::try_parse_distribute_damage(&targeted.to_lowercase(), targeted, &mut ctx)
                .is_none()
        );
        assert_eq!(ctx.target_chooser, None);

        let untargeted = "deal damage equal to its power divided as its controller chooses among any number of those Wolves";
        let mut ctx = ParseContext::default();
        let clause =
            super::try_parse_distribute_damage(&untargeted.to_lowercase(), untargeted, &mut ctx)
                .expect("untargeted division parses");
        assert_eq!(clause.distribute, Some(DistributionUnit::Damage));
        assert!(clause.multi_target.is_none());
        assert!(matches!(
            clause.effect,
            Effect::DealDamage {
                target: TargetFilter::TrackedSetFiltered { .. },
                ..
            }
        ));
        assert_eq!(
            ctx.target_chooser,
            Some(TargetFilter::ParentTargetController)
        );
    }

    #[test]
    fn distribute_counters_third_person_predicate() {
        // Gap 2: "distributes" (3rd-person) verb after subject stripping
        use crate::types::game_state_kinds::DistributionUnit;
        let text = "distributes 3 +1/+1 counters among any number of target creatures you control";
        let lower = text.to_lowercase();
        let clause =
            super::try_parse_distribute_counters(&lower, text).expect("Gap 2 should parse");
        // Counter distribution uses DistributionUnit::Counters, NOT Damage
        assert!(matches!(
            clause.distribute,
            Some(DistributionUnit::Counters(_))
        ));
        assert!(clause.multi_target.is_some());
    }

    #[test]
    fn distribute_prevent_damage_fixed() {
        // Gap 3: fixed-N prevent-divide
        use crate::types::ability::PreventionAmount;
        use crate::types::game_state_kinds::DistributionUnit;
        let text =
            "prevent the next 5 damage divided as you choose among any number of target creatures";
        let clause = super::try_parse_prevent_distribute(text).expect("Gap 3 should parse");
        assert!(matches!(clause.distribute, Some(DistributionUnit::Damage)));
        assert!(clause.multi_target.is_some());
        assert!(matches!(
            clause.effect,
            Effect::PreventDamage {
                amount: PreventionAmount::Next(5),
                ..
            }
        ));
    }

    /// CR 615 (issue #1094): the bidirectional interceptor must NOT claim a
    /// "distributed among" clause — it lacks the "dealt to and dealt by"
    /// marker, so `try_parse_bidirectional_prevent` returns `None` and the
    /// distribute path (tried next in the family arm) still owns it. Regression
    /// guard on the step-9 ordering.
    #[test]
    fn bidirectional_prevent_ignores_distribute_clause() {
        let text =
            "prevent the next 5 damage divided as you choose among any number of target creatures";
        assert!(
            super::try_parse_bidirectional_prevent(text, true).is_none(),
            "distribute clause must not be claimed by the bidirectional interceptor"
        );
        // And the distribute path still parses it (ordering safety).
        assert!(super::try_parse_prevent_distribute(text).is_some());
    }

    /// CR 615 + CR 608.2c (issue #1094): the bidirectional split with the gate
    /// enabled produces a recipient ("to") node bound to `ParentTarget` and a
    /// source-only ("by") SequentialSibling with `damage_source_filter ==
    /// Some(ParentTarget)`. Driven at the interceptor level so the two-node
    /// structure is asserted directly.
    #[test]
    fn bidirectional_prevent_splits_into_to_and_by_nodes() {
        use crate::types::ability::{PreventionScope, SubAbilityLink, TargetFilter};
        let text =
            "prevent all combat damage that would be dealt to and dealt by that creature this turn";
        let clause = super::try_parse_bidirectional_prevent(text, true)
            .expect("bidirectional split with gate enabled");
        match &clause.effect {
            Effect::PreventDamage {
                target,
                damage_source_filter,
                scope,
                ..
            } => {
                assert_eq!(*target, TargetFilter::ParentTarget);
                assert!(damage_source_filter.is_none());
                assert_eq!(*scope, PreventionScope::CombatDamage);
            }
            other => panic!("expected 'to' PreventDamage, got {other:?}"),
        }
        let by = clause.sub_ability.as_deref().expect("'by' sub_ability");
        assert_eq!(by.sub_link, SubAbilityLink::SequentialSibling);
        match &*by.effect {
            Effect::PreventDamage {
                target,
                damage_source_filter,
                ..
            } => {
                assert_eq!(*target, TargetFilter::Any);
                assert_eq!(
                    damage_source_filter.as_ref(),
                    Some(&TargetFilter::ParentTarget)
                );
            }
            other => panic!("expected 'by' PreventDamage, got {other:?}"),
        }
        // Gate off ⇒ no split.
        assert!(
            super::try_parse_bidirectional_prevent(text, false).is_none(),
            "gate false ⇒ interceptor is a no-op"
        );
    }

    /// CR 615.7 + CR 107.3a: the bidirectional interceptor never falls back to a
    /// `Next(1)` shield for a dynamic quantity the count grammar left unconsumed
    /// ("the next X plus X damage ..."); it claims the clause with the explicit
    /// unconsumed-quantity receipt and no `by` sibling. An unresolved anaphor still
    /// declines the clause (`None`), exactly as before the amount was validated.
    ///
    /// No printed card has this shape; the nearest is Maze of Ith ("Prevent all
    /// combat damage that would be dealt to and dealt by that creature this turn").
    /// The "the next X damage" form is the positive reach guard: both halves publish
    /// the announced-X shield, so the negative cannot pass by the marker or the
    /// anaphor having been rejected upstream.
    #[test]
    fn bidirectional_prevent_unconsumed_quantity_fails_closed() {
        let announced_x = Some(QuantityExpr::Ref {
            qty: QuantityRef::Variable {
                name: "X".to_string(),
            },
        });

        // Reach guard: the consumed quantity splits into two announced-X shields.
        let consumed =
            "prevent the next x damage that would be dealt to and dealt by that creature this turn";
        let clause = super::try_parse_bidirectional_prevent(consumed, true)
            .expect("a consumed announced-X quantity still splits");
        let Effect::PreventDamage {
            amount_dynamic: to_dynamic,
            ..
        } = &clause.effect
        else {
            panic!("expected 'to' PreventDamage, got {:?}", clause.effect);
        };
        assert_eq!(
            *to_dynamic, announced_x,
            "'to' half carries the announced X"
        );
        let by = clause.sub_ability.as_deref().expect("'by' sub_ability");
        let Effect::PreventDamage {
            amount_dynamic: by_dynamic,
            damage_source_filter,
            ..
        } = &*by.effect
        else {
            panic!("expected 'by' PreventDamage, got {:?}", by.effect);
        };
        assert_eq!(
            *by_dynamic, announced_x,
            "'by' half carries the announced X"
        );
        assert_eq!(
            damage_source_filter.as_ref(),
            Some(&TargetFilter::ParentTarget)
        );

        // The unconsumed "plus X" operand is claimed as a receipt, with no split.
        let unconsumed = "prevent the next x plus x damage that would be dealt to and dealt by that creature this turn";
        let clause = super::try_parse_bidirectional_prevent(unconsumed, true)
            .expect("the unconsumed quantity is claimed as an explicit receipt");
        assert!(
            matches!(
                &clause.effect,
                Effect::Unimplemented { name, .. }
                    if name == super::super::imperative::PREVENT_UNCONSUMED_QUANTITY_GAP
            ),
            "expected the unconsumed-quantity receipt, got {:?}",
            clause.effect
        );
        assert!(
            clause.sub_ability.is_none(),
            "no 'by' shield may follow a receipt"
        );

        // Gate off: the anaphor is unresolved, so the interceptor does not claim it.
        assert!(
            super::try_parse_bidirectional_prevent(unconsumed, false).is_none(),
            "gate false => the interceptor is a no-op, receipt or not"
        );
    }

    /// CR 400.7 + CR 700.4: A per-turn VALUE quantity's " this turn" suffix must
    /// not be claimed as an outer effect duration. Both the value-ownership
    /// predicate and the mid-clause ", or " duration stripper must defer to the
    /// quantity grammar so a binary-choice alternative branch is never amputated.
    #[test]
    fn value_quantity_owns_died_this_turn_suffix() {
        assert!(value_quantity_clause_owns_this_turn_suffix(
            "each of your opponents loses life equal to the total power of daleks that died this turn"
        ));
        // The mid-clause ", or …" stripper must leave the whole choice intact.
        let (rest, dur) = strip_trailing_duration(
            "Destroy all Dalek creatures and each of your opponents loses life equal to the total power of Daleks that died this turn, or destroy all non-Dalek creatures",
        );
        assert_eq!(
            rest,
            "Destroy all Dalek creatures and each of your opponents loses life equal to the total power of Daleks that died this turn, or destroy all non-Dalek creatures"
        );
        assert_eq!(dur, None);
    }

    /// A genuine "this turn" duration before ", or " that is NOT a per-turn
    /// quantity must still strip — the guard is scoped to value quantities only.
    #[test]
    fn genuine_this_turn_before_or_still_strips() {
        let (rest, dur) =
            strip_trailing_duration("creatures you control get +2/+2 this turn, or +0/+0");
        assert_eq!(dur, Some(Duration::UntilEndOfTurn));
        assert_eq!(rest, "creatures you control get +2/+2");
    }

    /// CR 119.3: A plain "lose 2 life this turn" with no dynamic quantity does
    /// NOT trigger value-ownership; the suffix is a real duration boundary.
    #[test]
    fn plain_this_turn_not_owned_by_value_quantity() {
        assert!(!value_quantity_clause_owns_this_turn_suffix(
            "creatures you control get +1/+1 this turn"
        ));
    }

    /// The shared dynamic counter grammar accepts composed quantities.
    #[test]
    fn dynamic_counter_suffix_parses_aggregate_equal_to() {
        use super::parse_dynamic_counter_suffix_body;
        let (_, (counter_type, count)) = parse_dynamic_counter_suffix_body(
            "a number of +1/+1 counters on it equal to the greatest mana value among cards in exile",
        )
        .unwrap();
        assert_eq!(counter_type, CounterType::Plus1Plus1);
        assert!(matches!(
            count,
            QuantityExpr::Ref {
                qty: QuantityRef::PropertyAggregate(aggregate)
            }
            if aggregate.function() == AggregateFunction::Max
                && aggregate.property() == ObjectProperty::ManaValue
        ));
    }

    /// CR 122.6 + CR 110.2a + issue #1498: a counter clause with no `" on it"`
    /// filler must lift its counters onto `enter_with_counters`, and — the
    /// discriminating half — whatever is printed AFTER it must survive and reach
    /// the normal entry-clause path rather than being truncated away. Here the
    /// trailing "under its owner's control" must land on `dest.control`; under
    /// the old start-offset truncation it was discarded outright, so `control`
    /// came back `None` and this test fails if that behavior returns.
    ///
    /// SYNTHETIC INPUT — not a printed card. This text was once attributed to
    /// Unstoppable Slasher; that attribution was fabricated. The real card reads
    /// "…return it to the battlefield tapped under its owner's control with two
    /// stun counters on it." (filler present, clause-final). The filler-less
    /// shape this test pins IS real, but only clause-finally ("…with a vigilance
    /// counter and a lifelink counter on it", where the non-final element
    /// carries no filler); the trailing controller clause is an artificial
    /// stress case for the consumption path, kept because no printed card
    /// exercises an entry clause after the counters.
    #[test]
    fn return_to_battlefield_lifts_stun_counters_without_on_it_filler() {
        let (target, dest, remainder) = strip_return_destination_ext_with_remainder(
            "it to the battlefield tapped and with two stun counters under its owner's control",
        );
        assert_eq!(target, "it");
        let dest = dest.expect("expected a battlefield return destination");
        assert_eq!(dest.zone, Zone::Battlefield);
        assert!(dest.enter_tapped);
        assert_eq!(
            dest.enter_with_counters,
            vec![(CounterType::Stun, QuantityExpr::Fixed { value: 2 })]
        );
        // DISCRIMINATING: the clause printed after the counters is consumed as
        // an entry clause, not dropped. Truncating at the counter clause's start
        // offset (the previous behavior) left this `None`.
        assert_eq!(
            dest.control,
            Some(ControlClausePossessor::Owner),
            "the control clause printed after the counters must survive, got {:?}",
            dest.control
        );
        assert_eq!(
            remainder, "",
            "every entry clause is consumed, so nothing dangles, got {remainder:?}"
        );
    }

    /// CR 725.1 + CR 608.2c + CR 122.1: Heart-Shaped Herb. An instruction
    /// printed after the counter clause is NOT part of the destination and must
    /// be handed back as the remainder for normal clause processing. This is
    /// the unit-level discriminator for the bug the PR fixes: the old
    /// start-offset truncation returned "" here, so the monarch instruction
    /// never reached a dispatcher.
    ///
    /// The full-sentence form is split upstream by `starts_bare_and_clause`
    /// (sequence.rs) before this function sees it; this test pins the seam
    /// itself so the destination parser stops depending on that split for
    /// correctness.
    #[test]
    fn return_to_battlefield_keeps_instruction_printed_after_counters() {
        let (target, dest, remainder) = strip_return_destination_ext_with_remainder(
            "that card to the battlefield under its owner's control with three +1/+1 counters on it and you become the monarch",
        );
        assert_eq!(target, "that card");
        let dest = dest.expect("expected a battlefield return destination");
        assert_eq!(dest.zone, Zone::Battlefield);
        assert_eq!(dest.control, Some(ControlClausePossessor::Owner));
        assert_eq!(
            dest.enter_with_counters,
            vec![(CounterType::Plus1Plus1, QuantityExpr::Fixed { value: 3 })]
        );
        // DISCRIMINATING: `" and you become the monarch"` is not a counter, a
        // rider or a control clause, so it must come back untouched.
        assert_eq!(
            remainder, " and you become the monarch",
            "the trailing instruction must survive the counter-clause consumption, got {remainder:?}"
        );
    }

    /// CR 122.1: conjoined counter clauses inside ONE "with …" rider.
    /// Verbatim Oracle text of Perennation; Gilraen, Dúnedain Protector prints
    /// the same shape after a control clause. Parsing only the first conjunct
    /// (the previous behavior) silently dropped the second counter.
    #[test]
    fn return_to_battlefield_lifts_conjoined_counter_clauses() {
        let (_, dest, remainder) = strip_return_destination_ext_with_remainder(
            "target permanent card from your graveyard to the battlefield with a hexproof counter and an indestructible counter on it",
        );
        let dest = dest.expect("expected a battlefield return destination");
        assert_eq!(
            dest.enter_with_counters,
            vec![
                (
                    CounterType::Keyword(KeywordKind::Hexproof),
                    QuantityExpr::Fixed { value: 1 }
                ),
                (
                    CounterType::Keyword(KeywordKind::Indestructible),
                    QuantityExpr::Fixed { value: 1 }
                ),
            ],
            "both conjuncts of the counter rider must be lifted"
        );
        assert_eq!(remainder, "");
    }

    /// The conjoined-counter list must NOT swallow a non-counter conjunct: nom
    /// backtracks the `" and "` separator when the element parser rejects the
    /// text after it, because every element must open with a count or article.
    /// Pins the boundary against the conjunct shapes printed after a counter
    /// rider — a subject+predicate ("and you become the monarch",
    /// Heart-Shaped Herb), an imperative verb ("and draw two cards", the shape
    /// Cosima, God of the Voyage prints with an X count) and a second `"with"`
    /// rider ("and with haste", Voidpouncer).
    ///
    /// Cosima's literal `"with X +1/+1 counters"` is deliberately NOT used here:
    /// `parse_counter_suffix_body_combinator` opens on
    /// `nom_primitives::parse_number`, which accepts digits and English number
    /// words but not `"x"`, so an X-counted rider never reaches this list at
    /// all. That is a pre-existing gap in the count axis, unrelated to the
    /// conjunct boundary this test pins.
    #[test]
    fn counter_clause_list_stops_at_non_counter_conjunct() {
        for (input, expected_rest) in [
            (
                "with three +1/+1 counters on it and you become the monarch",
                " and you become the monarch",
            ),
            (
                "with two +1/+1 counters on it and draw two cards",
                " and draw two cards",
            ),
            // Voidpouncer: a second "with" rider, not a second counter.
            (
                "with two +1/+1 counters and a trample counter on it and with haste",
                " and with haste",
            ),
        ] {
            let (rest, counters) =
                parse_enter_counters_clause_body(input).expect("counter rider must parse");
            assert_eq!(rest, expected_rest, "wrong stop point for {input:?}");
            assert!(
                !counters.is_empty(),
                "reach guard: the rider itself must have parsed for {input:?}"
            );
        }
    }

    /// The list must carry elided conjuncts across ALL THREE printed joins, not
    /// just a bare `" and "`. The Oxford-comma form is what Arcane Archery and
    /// Tenacious Pup print, and it reaches this reader through the imperative
    /// path's `parse_with_counters_suffix_spanned` as well as the
    /// battlefield-rider path.
    ///
    /// Each case is DISCRIMINATING on element count: with a `" and "`-only
    /// separator the three-element rows stop at 1, and the `", and "`-before-
    /// `", "` ordering inside the separator is what keeps the Oxford row from
    /// stopping at 2.
    #[test]
    fn counter_clause_list_carries_elided_conjuncts_across_separators() {
        use crate::types::keywords::KeywordKind;

        let one = || QuantityExpr::Fixed { value: 1 };
        for (input, expected) in [
            // Oxford comma: ", " then ", and ".
            (
                "with an additional +1/+1 counter, reach counter, and trample counter on it",
                vec![
                    (CounterType::Plus1Plus1, one()),
                    (CounterType::Keyword(KeywordKind::Reach), one()),
                    (CounterType::Keyword(KeywordKind::Trample), one()),
                ],
            ),
            // Bare comma list, no trailing "and".
            (
                "with an additional +1/+1 counter, vigilance counter on it",
                vec![
                    (CounterType::Plus1Plus1, one()),
                    (CounterType::Keyword(KeywordKind::Vigilance), one()),
                ],
            ),
            // Mixed: counted element after a comma, elided after ", and".
            (
                "with two +1/+1 counters, a lifelink counter, and menace counter on it",
                vec![
                    (CounterType::Plus1Plus1, QuantityExpr::Fixed { value: 2 }),
                    (CounterType::Keyword(KeywordKind::Lifelink), one()),
                    (CounterType::Keyword(KeywordKind::Menace), one()),
                ],
            ),
        ] {
            let (rest, counters) = parse_enter_counters_clause_body(input)
                .unwrap_or_else(|e| panic!("{input:?} must parse: {e:?}"));
            assert_eq!(counters, expected, "wrong conjunct list for {input:?}");
            assert_eq!(rest, "", "list must consume its terminator for {input:?}");
        }
    }

    /// A comma is only a list separator when a counter actually follows it —
    /// `many0(preceded(sep, element))` backtracks the pair otherwise. Pins that
    /// widening the separator did not widen what the list claims.
    #[test]
    fn comma_separator_does_not_swallow_a_non_counter_clause() {
        for (input, expected_rest) in [
            (
                "with a +1/+1 counter on it, then draw a card",
                ", then draw a card",
            ),
            (
                "with a +1/+1 counter, and you become the monarch",
                ", and you become the monarch",
            ),
        ] {
            let (rest, counters) =
                parse_enter_counters_clause_body(input).expect("leading element must parse");
            assert_eq!(counters.len(), 1, "over-claimed on {input:?}: {counters:?}");
            assert_eq!(rest, expected_rest, "wrong stop point for {input:?}");
        }
    }

    /// A NON-LEADING conjunct may elide its count, and the elided
    /// count is one. Building-block coverage for the battlefield-rider list —
    /// the printed cards for this shape (March Toward Perfection, Arcane
    /// Archery, Tenacious Pup) all reach the sibling reader in
    /// `oracle_replacement`, so without this the element grammar would only ever
    /// be exercised from one of its two callers.
    #[test]
    fn counter_clause_list_accepts_elided_count_conjunct() {
        use crate::types::keywords::KeywordKind;

        let (rest, counters) = parse_enter_counters_clause_body(
            "with an additional +1/+1 counter and deathtouch counter on it",
        )
        .expect("elided-count conjunct must parse");
        assert_eq!(rest, "", "the list-level \" on it\" must be consumed");
        assert_eq!(
            counters,
            vec![
                (CounterType::Plus1Plus1, QuantityExpr::Fixed { value: 1 }),
                (
                    CounterType::Keyword(KeywordKind::Deathtouch),
                    QuantityExpr::Fixed { value: 1 }
                ),
            ]
        );
    }

    /// The elided element has no leading number to anchor it, so its two guards
    /// carry the whole burden of not over-claiming. Each input must yield a
    /// ONE-element list, with the unclaimed text left on the remainder:
    ///
    ///   * an unrecognized type is rejected by `parse_strict_counter_type`
    ///     rather than becoming a `CounterType::Generic`. Note the conjunct here
    ///     carries NO article — with one it would take the COUNTED arm, whose
    ///     open-ended `take_until(" counter")` maps any token to `Generic`; that
    ///     arm is anchored by its number and is out of scope for this guard.
    ///   * a PLURAL elided conjunct is ambiguous about whether the head count
    ///     distributes, so it fails closed;
    ///   * the leading element still REQUIRES its count — an elided head would
    ///     let the list start anywhere.
    #[test]
    fn elided_count_conjunct_guards() {
        for (input, expected_rest) in [
            // Not a counter type — must not become Generic("fresh idea").
            (
                "with a +1/+1 counter and fresh idea counter on it",
                " and fresh idea counter on it",
            ),
            // Plural elided conjunct — fails closed.
            (
                "with two +1/+1 counters and trample counters on it",
                " and trample counters on it",
            ),
        ] {
            let (rest, counters) =
                parse_enter_counters_clause_body(input).expect("leading element must still parse");
            assert_eq!(counters.len(), 1, "over-claimed on {input:?}: {counters:?}");
            assert_eq!(rest, expected_rest, "wrong stop point for {input:?}");
        }

        // An elided LEADING element is not a list at all.
        assert!(
            parse_enter_counters_clause_body("with trample counter on it").is_err(),
            "the leading element must carry its own count"
        );
    }

    fn variable_x() -> QuantityExpr {
        QuantityExpr::Ref {
            qty: QuantityRef::Variable {
                name: "X".to_string(),
            },
        }
    }

    #[test]
    fn strip_trailing_where_x_stops_at_next_sentence() {
        let text = "put x +1/+1 counters on another target creature you control, where x is halana and alena's power. that creature gains haste until end of turn.";
        let lower = text.to_ascii_lowercase();
        let expr = strip_trailing_where_x(TextPair::new(text, &lower))
            .1
            .expect("where-x");
        assert_eq!(expr, "halana and alena's power");
    }

    #[test]
    fn strip_trailing_where_x_stops_at_non_enumerated_comma_continuation() {
        let text = "draw x cards, where x is the number of creatures you control, draw a card.";
        let lower = text.to_ascii_lowercase();
        let (without_where_x, expr) = strip_trailing_where_x(TextPair::new(text, &lower));

        assert_eq!(without_where_x.original, "draw x cards");
        assert_eq!(expr.as_deref(), Some("the number of creatures you control"));
    }

    /// The terminal form accepts only a definition that ends the input text, so a
    /// caller that lowers nothing after it cannot drop a following instruction.
    /// Paired negatives: a comma continuation the general helper bounds at, and a
    /// following sentence. (A definition the quantity grammar cannot parse is
    /// returned whole instead; the definition-level totality guard owns that case.)
    #[test]
    fn strip_terminal_where_x_requires_the_definition_to_end_the_input() {
        let text = "empower jace x, where x is that excess damage";
        let lower = text.to_ascii_lowercase();
        let (stripped, expr) = strip_terminal_where_x(TextPair::new(text, &lower))
            .expect("a terminal definition is accepted");
        assert_eq!(stripped.original, "empower jace x");
        assert_eq!(expr, "that excess damage");

        for text in [
            // A later instruction in the same sentence.
            "empower jace x, where x is the number of creatures you control, draw a card",
            // A later sentence.
            "empower jace x, where x is that excess damage. draw a card",
        ] {
            let lower = text.to_ascii_lowercase();
            assert!(
                strip_terminal_where_x(TextPair::new(text, &lower)).is_none(),
                "{text:?} must not be treated as terminal"
            );
        }
    }

    #[test]
    fn where_x_comparator_bounds_preserve_variable_x() {
        for expression in [
            "less than or equal to the amount of life you gained",
            "less than the amount of life you gained",
            "greater than the number of creatures you control",
            "greater than or equal to the number of cards in your hand",
            "equal to the number of opponents",
        ] {
            assert_eq!(
                parse_where_x_quantity_expression(expression),
                Some(variable_x()),
                "{expression}"
            );
        }
    }

    #[test]
    fn token_cleanup_nesting_splits_only_cleanup_node_from_sibling_chain() {
        let token_creator = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Token {
                name: "Warrior".to_string(),
                power: PtValue::Fixed(1),
                toughness: PtValue::Fixed(1),
                types: vec!["Creature".to_string(), "Warrior".to_string()],
                colors: vec![],
                keywords: vec![],
                tapped: true,
                count: QuantityExpr::Fixed { value: 2 },
                owner: TargetFilter::Controller,
                attach_to: None,
                enters_attacking: true,
                attack_destination:
                    crate::types::ability::TokenAttackDestination::ControllerChooses,
                enters_blocking: None,
                supertypes: vec![],
                static_abilities: vec![],
                enter_with_counters: vec![],
                additional_members: Vec::new(),
            },
        );
        let mut cleanup = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::CreateDelayedTrigger {
                condition: DelayedTriggerCondition::AtNextPhase { phase: Phase::End },
                effect: Box::new(AbilityDefinition::new(
                    AbilityKind::Spell,
                    Effect::Sacrifice {
                        target: TargetFilter::ParentTarget,
                        count: QuantityExpr::Fixed { value: 2 }.into(),
                        min_count: 0,
                    },
                )),
                uses_tracked_set: false,
            },
        );
        let mut following_sibling = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
        );
        following_sibling.sub_link = crate::types::ability::SubAbilityLink::SequentialSibling;
        cleanup.sub_ability = Some(Box::new(following_sibling));
        let mut outer = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::CreateDelayedTrigger {
                condition: DelayedTriggerCondition::WheneverEvent {
                    trigger: Box::new(TriggerDefinition::new(TriggerMode::YouAttack)),
                    expiry: crate::types::ability::WheneverEventExpiry::EndOfTurn,
                },
                effect: Box::new(token_creator),
                uses_tracked_set: false,
            },
        );
        outer.sub_ability = Some(Box::new(cleanup));

        nest_whenever_this_turn_token_cleanup_delayed_trigger(&mut outer);

        let Effect::CreateDelayedTrigger { effect: inner, .. } = outer.effect.as_ref() else {
            panic!("expected outer delayed trigger");
        };
        let nested_cleanup = inner
            .sub_ability
            .as_deref()
            .expect("cleanup node must move under token creator");
        let Effect::CreateDelayedTrigger {
            effect: cleanup_effect,
            ..
        } = nested_cleanup.effect.as_ref()
        else {
            panic!("expected nested cleanup delayed trigger");
        };
        assert!(
            nested_cleanup.sub_ability.is_none(),
            "only the cleanup node should move under the token creator"
        );
        assert!(
            matches!(
                cleanup_effect.effect.as_ref(),
                Effect::Sacrifice {
                    target: TargetFilter::LastCreated,
                    ..
                }
            ),
            "nested cleanup target must be rewritten to LastCreated"
        );
        assert!(
            matches!(
                outer
                    .sub_ability
                    .as_deref()
                    .map(|ability| ability.effect.as_ref()),
                Some(Effect::Draw { .. })
            ),
            "sibling effects after the cleanup must remain on the outer ability"
        );
    }

    /// CR 603.7a + CR 500.7: the anaphoric "at the beginning of that turn's end
    /// step" (extra-turn-with-a-cost cards) is recognized by both temporal
    /// recognizers as the end step of a granted turn, left unbound (`turn: None`)
    /// until the delayed trigger is created.
    #[test]
    fn that_turns_end_step_temporal_names_the_granted_turn() {
        let expected = DelayedTriggerCondition::AtBeginningOfGrantedTurn {
            phase: Phase::End,
            turn: None,
        };

        let (rest, cond) =
            strip_temporal_prefix("at the beginning of that turn's end step, you lose the game");
        assert_eq!(rest, "you lose the game");
        assert_eq!(cond, Some(expected.clone()));

        let (rest, cond) =
            strip_temporal_suffix("you lose the game at the beginning of that turn's end step");
        assert_eq!(rest, "you lose the game");
        assert_eq!(cond, Some(expected));
    }

    /// CR 511.2 + CR 603.7b: "At this turn's next end of combat, …" prefix-form
    /// delayed trigger waits for the next end-of-combat step of the current turn
    /// and lapses at cleanup unfired (`DelayedTriggerLifetime::ThisTurn`).
    /// Covers Triton Tactics, Glyph of Doom. Bare "at end of combat, " has no
    /// turn bound and stays `AtNextPhase`.
    #[test]
    fn strip_temporal_prefix_at_this_turns_next_end_of_combat() {
        let (text, cond) =
            strip_temporal_prefix("at this turn's next end of combat, untap that creature");
        assert_eq!(text, "untap that creature");
        assert_eq!(
            cond,
            Some(DelayedTriggerCondition::WhenNextEvent {
                trigger: Box::new(
                    crate::types::ability::TriggerDefinition::new(
                        crate::types::triggers::TriggerMode::Phase,
                    )
                    .phase(Phase::EndCombat),
                ),
                or_trigger: None,
                lifetime: crate::types::ability::DelayedTriggerLifetime::ThisTurn,
            })
        );

        let (text, cond) = strip_temporal_prefix("at end of combat, exile it");
        assert_eq!(text, "exile it");
        assert_eq!(
            cond,
            Some(DelayedTriggerCondition::AtNextPhase {
                phase: Phase::EndCombat,
            })
        );
    }

    /// CR 603.7a + CR 500.6: "at the beginning of that combat" is the anaphor
    /// for the combat phase the preceding instruction added, so it parses to
    /// the added-phase condition, unbound (`entry: None`; bound at creation).
    /// Every printed producer (Moraug, Fury of Akoum; World at War; Swinging
    /// Ship) carries it as the sibling of its `AdditionalPhase`. Negative: "at
    /// the beginning of the next end step" stays an occurrence filter.
    #[test]
    fn that_combat_prefix_parses_to_an_unbound_added_phase_condition() {
        fn delayed_condition_in(def: &AbilityDefinition) -> Option<DelayedTriggerCondition> {
            match &*def.effect {
                Effect::CreateDelayedTrigger { condition, .. } => Some(condition.clone()),
                _ => def.sub_ability.as_deref().and_then(delayed_condition_in),
            }
        }
        let that_combat = DelayedTriggerCondition::AtBeginningOfAddedPhase {
            phase: Phase::BeginCombat,
            entry: None,
        };

        let (body, condition) = strip_temporal_prefix(
            "at the beginning of that combat, untap all creatures you control",
        );
        assert_eq!(body, "untap all creatures you control");
        assert_eq!(condition, Some(that_combat.clone()));

        let (_, next_end) =
            strip_temporal_prefix("at the beginning of the next end step, sacrifice it");
        assert_eq!(
            next_end,
            Some(DelayedTriggerCondition::AtNextPhase { phase: Phase::End })
        );

        let moraug = crate::parser::oracle::parse_oracle_text(
            "Each creature you control gets +1/+0 for each time it has attacked this turn.\nLandfall — Whenever a land you control enters, if it's your main phase, there's an additional combat phase after this phase. At the beginning of that combat, untap all creatures you control.",
            "Moraug, Fury of Akoum",
            &[],
            &["Legendary".to_string(), "Creature".to_string()],
            &["Minotaur".to_string(), "Warrior".to_string()],
        );
        let world_at_war = crate::parser::oracle::parse_oracle_text(
            "After the second main phase this turn, there's an additional combat phase followed by an additional main phase. At the beginning of that combat, untap all creatures that attacked this turn.\nRebound (If you cast this spell from your hand, exile it as it resolves. At the beginning of your next upkeep, you may cast this card from exile without paying its mana cost.)",
            "World at War",
            &["Rebound".to_string()],
            &["Sorcery".to_string()],
            &[],
        );
        let swinging_ship = crate::parser::oracle::parse_oracle_text(
            "Visit — After the first combat phase this turn, there's an additional combat phase. At the beginning of that combat, untap all creatures that attacked this turn.",
            "Swinging Ship",
            &[],
            &["Artifact".to_string()],
            &["Attraction".to_string()],
        );
        for (card, parsed) in [
            ("Moraug", &moraug),
            ("World at War", &world_at_war),
            ("Swinging Ship", &swinging_ship),
        ] {
            let found = parsed
                .abilities
                .iter()
                .chain(parsed.triggers.iter().filter_map(|t| t.execute.as_deref()))
                .find_map(delayed_condition_in);
            assert_eq!(found, Some(that_combat.clone()), "{card}");
        }
    }

    /// CR 603.7a + CR 701.31: the inline "When a player planeswalks, …" delayed
    /// trigger prefix strips to its body and yields a `WhenNextEvent` condition
    /// keyed to `Planeswalked { role: Any }`, no `or_trigger`, `Persistent` lifetime
    /// (CR 603.7b — no stated duration). The Doctor's Childhood Barn's delayed
    /// phase-in.
    #[test]
    fn strip_temporal_prefix_when_a_player_planeswalks() {
        let (body, cond) =
            strip_temporal_prefix("when a player planeswalks, those permanents phase in");
        assert_eq!(body, "those permanents phase in");
        assert_eq!(
            cond,
            Some(DelayedTriggerCondition::WhenNextEvent {
                trigger: Box::new(TriggerDefinition::new(TriggerMode::Planeswalked {
                    role: PlaneswalkRole::Any,
                })),
                or_trigger: None,
                lifetime: crate::types::ability::DelayedTriggerLifetime::Persistent,
            })
        );
    }

    /// Build-the-class: the extra-turn-with-a-cost family parses to BOTH an
    /// `ExtraTurn` effect AND a delayed `LoseTheGame` trigger fired at the extra
    /// turn's end step (CR 603.7a). Previously the second sentence was dropped as
    /// an `Effect:at` gap, so these cards became a downside-free extra turn.
    #[test]
    fn extra_turn_then_lose_parses_delayed_lose_the_game() {
        use crate::parser::oracle_effect::parse_effect_chain;

        // Recursively collect every effect in the def + sub_ability chain,
        // descending into CreateDelayedTrigger's inner effect.
        fn collect<'a>(def: &'a AbilityDefinition, out: &mut Vec<&'a Effect>) {
            out.push(&def.effect);
            if let Effect::CreateDelayedTrigger { effect, .. } = &*def.effect {
                collect(effect, out);
            }
            if let Some(sub) = def.sub_ability.as_deref() {
                collect(sub, out);
            }
        }

        for text in [
            "Take an extra turn after this one. At the beginning of that turn's end step, you lose the game.",
            "Creatures you control gain indestructible. Take an extra turn after this one. At the beginning of that turn's end step, you lose the game.",
        ] {
            let def = parse_effect_chain(text, AbilityKind::Spell);
            let mut effects = Vec::new();
            collect(&def, &mut effects);

            assert!(
                effects
                    .iter()
                    .any(|e| matches!(e, Effect::ExtraTurn { .. })),
                "expected an ExtraTurn effect in {text:?}, got {effects:?}"
            );
            let delayed_lose = effects.iter().any(|e| {
                matches!(
                    e,
                    Effect::CreateDelayedTrigger {
                        condition: DelayedTriggerCondition::AtBeginningOfGrantedTurn {
                            phase: Phase::End,
                            turn: None,
                        },
                        effect,
                        ..
                    } if matches!(&*effect.effect, Effect::LoseTheGame { .. })
                )
            });
            assert!(
                delayed_lose,
                "expected a delayed LoseTheGame at the extra turn's end step in {text:?}, got {effects:?}"
            );
        }
    }

    /// Issue #528: Nine-Lives Familiar — "return it to the battlefield with one
    /// fewer revival counter on it" must produce a ClampMin(Offset(CountersOn))
    /// quantity, not a bogus counter type "fewer revival".
    #[test]
    fn return_to_battlefield_with_one_fewer_counter_produces_offset_quantity() {
        let (target, dest, remainder) = strip_return_destination_ext_with_remainder(
            "it to the battlefield with one fewer revival counter on it",
        );
        assert_eq!(target, "it");
        let dest = dest.expect("expected a battlefield return destination");
        assert_eq!(dest.zone, Zone::Battlefield);
        assert_eq!(dest.enter_with_counters.len(), 1);
        let (ct, qty) = &dest.enter_with_counters[0];
        assert_eq!(*ct, CounterType::Generic("revival".to_string()));
        // ClampMin { Offset { Ref { CountersOn { Source, revival } }, -1 }, 0 }
        match qty {
            QuantityExpr::ClampMin { inner, minimum } => {
                assert_eq!(*minimum, 0);
                match inner.as_ref() {
                    QuantityExpr::Offset { inner, offset } => {
                        assert_eq!(*offset, -1);
                        match inner.as_ref() {
                            QuantityExpr::Ref {
                                qty:
                                    QuantityRef::CountersOn {
                                        scope,
                                        counter_type,
                                    },
                            } => {
                                assert_eq!(*scope, ObjectScope::Source);
                                assert_eq!(
                                    *counter_type,
                                    Some(CounterType::Generic("revival".to_string()))
                                );
                            }
                            other => panic!("expected CountersOn ref, got {other:?}"),
                        }
                    }
                    other => panic!("expected Offset, got {other:?}"),
                }
            }
            other => panic!("expected ClampMin, got {other:?}"),
        }
        assert_eq!(remainder, "");
    }

    /// V14 — CR 608.2c: the `OtherRevealedCard` honesty gate mints a stable
    /// snake_case CATEGORY key belonging to a named producer, not a clause-gap
    /// verdict and not the clause's first word.
    ///
    /// Exercise the gate directly with an anaphor whose reveal proof is absent.
    #[test]
    fn other_revealed_card_gap_uses_a_category_key_not_a_clause_gap_verdict() {
        const CLASS_FRAGMENT: &str =
            "lose life equal to the mana value of the card revealed by the other player";

        // A `LoseLife` whose amount reads the `OtherRevealedCard` anaphor in a chain
        // with NO multiplayer `RevealTop`, so the gate must fire.
        let mut def = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::LoseLife {
                amount: QuantityExpr::Ref {
                    qty: QuantityRef::ObjectManaValue {
                        scope: ObjectScope::OtherRevealedCard,
                    },
                },
                target: None,
            },
        );
        def.description = Some(CLASS_FRAGMENT.to_string());

        gate_other_revealed_card_on_multiplayer_reveal(&mut def);

        // Reach-guard: the gate demonstrably fired rather than returning early.
        let Effect::Unimplemented { name, .. } = def.effect.as_ref() else {
            panic!(
                "the unanchored anaphor must be rewritten to a gap; got {:?}",
                def.effect
            );
        };
        assert_eq!(name, "other_revealed_card_quantity");
        assert_eq!(
            def.effect.unimplemented_description(),
            Some(CLASS_FRAGMENT),
            "the class fragment is recorded unchanged"
        );
        assert_eq!(
            ClauseGapKind::from_unimplemented_name(name),
            None,
            "a named producer's category key must NOT decode as a clause-gap verdict"
        );
    }

    // ===== D15a building blocks: the accepting-player seed =====

    fn creature_controlled_by(controller: ControllerRef) -> TargetFilter {
        TargetFilter::Typed(TypedFilter::creature().controller(controller))
    }

    fn tap(target: TargetFilter) -> Effect {
        Effect::SetTapState {
            target,
            scope: EffectScope::Single,
            state: TapStateChange::Tap,
        }
    }

    fn goad(target: TargetFilter) -> Effect {
        Effect::Goad { target }
    }

    fn with_sub(mut clause: ParsedEffectClause, sub: AbilityDefinition) -> ParsedEffectClause {
        clause.sub_ability = Some(Box::new(sub));
        clause
    }

    fn binding(node: usize) -> AcceptingPlayerBinding {
        AcceptingPlayerBinding {
            node,
            unseeded: creature_controlled_by(ControllerRef::You),
            seeded: creature_controlled_by(ControllerRef::ScopedPlayer),
        }
    }

    /// CR 608.2c + CR 608.2d + CR 118.12: `operand_bindings` admits a seed
    /// difference only in a direct operand of the clause's own chain; any other
    /// difference withholds the seed from the whole clause.
    #[test]
    fn operand_bindings_admit_only_direct_operand_differences() {
        let you = || creature_controlled_by(ControllerRef::You);
        let scoped = || creature_controlled_by(ControllerRef::ScopedPlayer);
        let spell = |effect: Effect| AbilityDefinition::new(AbilityKind::Spell, effect);

        // (a) only the head's operand differs.
        assert_eq!(
            operand_bindings(&parsed_clause(tap(you())), parsed_clause(tap(scoped()))),
            Some(vec![binding(0)])
        );
        // (b) the head's operand and its duration differ.
        let mut seeded = parsed_clause(tap(scoped()));
        seeded.duration = Some(Duration::UntilEndOfTurn);
        assert_eq!(operand_bindings(&parsed_clause(tap(you())), seeded), None);
        // (c) only a sub node's condition differs.
        let mut conditioned = spell(goad(you()));
        conditioned.condition = Some(AbilityCondition::IsYourTurn);
        assert_eq!(
            operand_bindings(
                &with_sub(parsed_clause(tap(you())), spell(goad(you()))),
                with_sub(parsed_clause(tap(you())), conditioned),
            ),
            None
        );
        // (d) identical parses: no binding.
        assert_eq!(
            operand_bindings(&parsed_clause(tap(you())), parsed_clause(tap(you()))),
            Some(vec![])
        );
        // (f) equal heads; only the `Goad` sub node's operand differs.
        assert_eq!(
            operand_bindings(
                &with_sub(parsed_clause(tap(you())), spell(goad(you()))),
                with_sub(parsed_clause(tap(you())), spell(goad(scoped()))),
            ),
            Some(vec![binding(1)])
        );
    }

    /// CR 608.2c + CR 608.2d + CR 118.12: the probe parses an accepting body
    /// with and without the seed. Reservoir Kraken's body binds its "they" to the
    /// accepting player (e); a body whose seed also moves a context side channel
    /// (the "of their choice" chooser) is withheld (g).
    #[test]
    fn accepting_player_bindings_probe_the_seeded_parse() {
        // (e) Reservoir Kraken's accepting body.
        let bindings = accepting_player_bindings(
            "tap an untapped creature they control",
            &ParseContext::default(),
        );
        assert_eq!(bindings.len(), 1, "{bindings:?}");
        assert_eq!(bindings[0].node, 0);
        assert_eq!(
            target_filter_controller_ref(&bindings[0].unseeded),
            Some(ControllerRef::You)
        );
        assert_eq!(
            target_filter_controller_ref(&bindings[0].seeded),
            Some(ControllerRef::ScopedPlayer)
        );

        // (g) the seed also sets `target_chooser`.
        let text = "destroy target creature they control of their choice";
        let destroy_controller = |clause: &ParsedEffectClause| match &clause.effect {
            Effect::Destroy { target, .. } => target_filter_controller_ref(target),
            other => panic!("reach-guard: expected Destroy, got {other:?}"),
        };
        let mut unseeded_ctx = ParseContext::default().clone_throwaway();
        let unseeded = parse_effect_clause(text, &mut unseeded_ctx);
        let mut seeded_ctx = ParseContext::default().clone_throwaway();
        let seeded = seeded_ctx.with_player_scope(ControllerRef::ScopedPlayer, |ctx| {
            parse_effect_clause(text, ctx)
        });
        assert_eq!(destroy_controller(&unseeded), Some(ControllerRef::You));
        assert_eq!(unseeded_ctx.target_chooser, None);
        assert_eq!(
            destroy_controller(&seeded),
            Some(ControllerRef::ScopedPlayer)
        );
        assert_eq!(seeded_ctx.target_chooser, Some(TargetFilter::ScopedPlayer));
        assert_eq!(
            accepting_player_bindings(text, &ParseContext::default()),
            Vec::new()
        );
    }

    /// CR 608.2c + CR 608.2d + CR 115.10a: the seeded assembly is admitted only
    /// where every difference sits in the direct operand of a `Resolution`-timed
    /// node of an accepting frame (a node with `optional_for` and its
    /// `sub_ability` chain).
    #[test]
    fn accepting_bindings_confined_admits_only_resolution_operands_in_an_accepting_frame() {
        let you = || creature_controlled_by(ControllerRef::You);
        let scoped = || creature_controlled_by(ControllerRef::ScopedPlayer);
        let node = |effect: Effect, timing: TargetChoiceTiming| {
            let mut def = AbilityDefinition::new(AbilityKind::Spell, effect);
            def.target_choice_timing = timing;
            def
        };
        let frame = |effect: Effect, timing: TargetChoiceTiming| {
            let mut def = node(effect, timing);
            def.optional_for = Some(OpponentMayScope::AnyOpponent);
            def
        };
        let with_sub = |mut def: AbilityDefinition, sub: AbilityDefinition| {
            def.sub_ability = Some(Box::new(sub));
            def
        };

        // (a) a `Resolution` node of an accepting frame.
        assert!(accepting_bindings_confined(
            &frame(tap(you()), TargetChoiceTiming::Resolution),
            &frame(tap(scoped()), TargetChoiceTiming::Resolution),
        ));
        // (b) a `Stack` node of an accepting frame.
        assert!(!accepting_bindings_confined(
            &frame(tap(you()), TargetChoiceTiming::Stack),
            &frame(tap(scoped()), TargetChoiceTiming::Stack),
        ));
        // (c) a `Resolution` `Goad` sub node under an accepting head.
        assert!(accepting_bindings_confined(
            &with_sub(
                frame(tap(you()), TargetChoiceTiming::Resolution),
                node(goad(you()), TargetChoiceTiming::Resolution),
            ),
            &with_sub(
                frame(tap(you()), TargetChoiceTiming::Resolution),
                node(goad(scoped()), TargetChoiceTiming::Resolution),
            ),
        ));
        // (d) a `Resolution` node outside any accepting frame.
        assert!(!accepting_bindings_confined(
            &node(tap(you()), TargetChoiceTiming::Resolution),
            &node(tap(scoped()), TargetChoiceTiming::Resolution),
        ));
        // (e) as (a), plus a condition difference.
        let mut conditioned = frame(tap(scoped()), TargetChoiceTiming::Resolution);
        conditioned.condition = Some(AbilityCondition::IsYourTurn);
        assert!(!accepting_bindings_confined(
            &frame(tap(you()), TargetChoiceTiming::Resolution),
            &conditioned,
        ));
    }

    /// The nodes after the head of a parsed chain.
    fn followers(def: &AbilityDefinition) -> Vec<&AbilityDefinition> {
        std::iter::successors(def.sub_ability.as_deref(), |node| {
            node.sub_ability.as_deref()
        })
        .collect()
    }

    /// Building block (CR 608.2c): a host follower names the parent's object only
    /// through its object slots. Followers that act on "it" / "that permanent" /
    /// "that land's controller" and nothing else are admitted; a follower whose
    /// slots also name only the parent's object but which reads an object as the
    /// source of its damage (CR 120.1) or as a number (CR 608.2h) is refused.
    /// Every text is a printed card's Oracle text.
    #[test]
    fn parent_anaphor_follower_refuses_damage_source_and_object_quantity_reads() {
        use super::{is_host_anaphor, is_parent_anaphor_follower};
        use crate::parser::oracle_effect::parse_effect_chain;
        use crate::types::ability::effect_parent_ref_slots;
        let admitted = [
            // Wellspring
            "Untap enchanted land. You gain control of that land until end of turn.",
            // Frenzied Fugue
            "Gain control of enchanted permanent until end of turn. Untap that permanent. It gains haste until end of turn.",
            // Venarian Gold
            "Tap enchanted creature and put X sleep counters on it.",
            // Stunning Strike
            "Tap enchanted creature and remove it from combat.",
        ];
        for text in admitted {
            let def = parse_effect_chain(text, AbilityKind::Spell);
            let followers = followers(&def);
            assert!(!followers.is_empty(), "reach: {text} has followers");
            for follower in followers {
                assert!(
                    is_parent_anaphor_follower(follower),
                    "{text}: {:?} should be a host follower",
                    follower.effect
                );
            }
        }
        // (text, axis guard): each guard pins the read the refusal rests on.
        // Named so the array's element type stays readable (clippy::type_complexity).
        type RefusalGuard = Box<dyn Fn(&Effect) -> bool>;
        let damage_source = |effect: &Effect| {
            matches!(
                effect,
                Effect::DealDamage {
                    damage_source: Some(_),
                    ..
                }
            )
        };
        let reads_scope = |scope: ObjectScope| {
            move |effect: &Effect| {
                let mut found = false;
                effect.for_each_quantity_expr(&mut |quantity| {
                    found |= crate::types::ability::quantity_expr_contains_scope(quantity, scope);
                });
                found
            }
        };
        let refused: [(&str, &str, RefusalGuard); 5] = [
            (
                "Asmoranomardicadaistinaculdacar",
                "Target creature deals 6 damage to itself.",
                Box::new(move |effect| {
                    damage_source(effect)
                        && !reads_scope(ObjectScope::Target)(effect)
                        && !reads_scope(ObjectScope::Anaphoric)(effect)
                }),
            ),
            (
                "Phthisis",
                "Destroy target creature. Its controller loses life equal to its power plus its toughness.",
                Box::new(move |effect| {
                    !damage_source(effect) && reads_scope(ObjectScope::Anaphoric)(effect)
                }),
            ),
            (
                "Grisly Spectacle",
                "Destroy target nonartifact creature. Its controller mills cards equal to that creature's power.",
                Box::new(reads_scope(ObjectScope::Demonstrative)),
            ),
            (
                "Subdue",
                "Prevent all combat damage that would be dealt by target creature this turn. That creature gets +0/+X until end of turn, where X is its mana value.",
                Box::new(reads_scope(ObjectScope::Recipient)),
            ),
            (
                "Traitor's Roar",
                "Tap target untapped creature. It deals damage equal to its power to its controller.",
                Box::new(move |effect| {
                    damage_source(effect) && reads_scope(ObjectScope::Anaphoric)(effect)
                }),
            ),
        ];
        for (card, text, guard) in refused {
            let def = parse_effect_chain(text, AbilityKind::Spell);
            let follower = *followers(&def)
                .last()
                .unwrap_or_else(|| panic!("reach: {card} has a follower"));
            assert!(
                follower.effect.target_filter().is_some_and(is_host_anaphor)
                    && effect_parent_ref_slots(&follower.effect)
                        .into_iter()
                        .all(is_host_anaphor),
                "reach: {card}'s follower names only the parent's object in its slots: {:?}",
                follower.effect
            );
            assert!(
                guard(&follower.effect),
                "reach: {card}'s follower has the read under test: {:?}",
                follower.effect
            );
            assert!(
                !is_parent_anaphor_follower(follower),
                "{card}: a follower that reads an object beyond its slots is not a host follower"
            );
        }
    }

    fn not_last_zone_changed() -> TargetFilter {
        TargetFilter::Not {
            filter: Box::new(TargetFilter::LastZoneChanged),
        }
    }

    /// The `And` legs of every `ChangeZoneAll` reachable from `def` through its
    /// sub- and else-ability chains, paired with whether its direct parent
    /// effect is an exile `ChangeZone`.
    fn change_zone_all_piles(def: &AbilityDefinition, out: &mut Vec<(bool, Vec<TargetFilter>)>) {
        if let Some(sub) = def.sub_ability.as_deref() {
            if let Effect::ChangeZoneAll {
                target: TargetFilter::And { filters },
                ..
            } = sub.effect.as_ref()
            {
                let parent_exiles = crate::parser::oracle_effect::chain_clause_is_exile_producer(
                    def.effect.as_ref(),
                );
                out.push((parent_exiles, filters.clone()));
            }
            change_zone_all_piles(sub, out);
        }
        if let Some(els) = def.else_ability.as_deref() {
            change_zone_all_piles(els, out);
        }
    }

    fn piles_of(
        text: &str,
        name: &str,
        types: &[&str],
        subtypes: &[&str],
    ) -> Vec<(bool, Vec<TargetFilter>)> {
        let types: Vec<String> = types.iter().map(|t| t.to_string()).collect();
        let subtypes: Vec<String> = subtypes.iter().map(|t| t.to_string()).collect();
        let parsed = crate::parser::oracle::parse_oracle_text(text, name, &[], &types, &subtypes);
        let mut out = Vec::new();
        for def in parsed
            .triggers
            .iter()
            .filter_map(|trigger| trigger.execute.as_deref())
            .chain(parsed.abilities.iter())
        {
            change_zone_all_piles(def, &mut out);
        }
        out
    }

    /// CR 608.2c + CR 607.2a: "each other card exiled with ~" in the sub-ability
    /// that follows an exile spells "other than the card just exiled" as a
    /// `Not { LastZoneChanged }` leg on the linked pile's `And`, whatever gates
    /// the return: Mysterious Limousine ("If a creature is put into exile this
    /// way") and Mimic Vat ("If you do"), and after a mass exile (Duplicity, Moonring Mirror). Northampton Farm's "Return each other
    /// card exiled with this land" follows no exile instruction, so it gains no
    /// leg (its pile shape is the control, not a card that never parses).
    #[test]
    fn other_exiled_with_pile_after_an_exile_excludes_the_card_just_exiled() {
        let other_card_pile = || {
            vec![
                TargetFilter::Typed(TypedFilter {
                    type_filters: vec![TypeFilter::Card],
                    controller: None,
                    properties: vec![crate::types::ability::FilterProp::Another],
                }),
                TargetFilter::ExiledBySource,
            ]
        };
        let with_leg = || {
            let mut legs = other_card_pile();
            legs.push(not_last_zone_changed());
            legs
        };

        let limousine = piles_of(
            "Whenever this Vehicle enters or attacks, exile up to one other target creature until this Vehicle leaves the battlefield. If a creature is put into exile this way, return each other card exiled with this Vehicle to the battlefield under its owner's control.\nCrew 2",
            "Mysterious Limousine",
            &["Artifact"],
            &["Vehicle"],
        );
        assert_eq!(limousine, vec![(true, with_leg())]);

        let vat = piles_of(
            "Imprint \u{2014} Whenever a nontoken creature dies, you may exile that card. If you do, return each other card exiled with this artifact to its owner's graveyard.\n{3}, {T}: Create a token that's a copy of a card exiled with this artifact. It gains haste. Exile it at the beginning of the next end step.",
            "Mimic Vat",
            &["Artifact"],
            &[],
        );
        assert_eq!(vat, vec![(true, with_leg())]);

        // Duplicity and Moonring Mirror: the exiling parent is a mass `ChangeZoneAll`.
        for (name, text, types) in [
            (
                "Duplicity",
                "When this enchantment enters, exile the top five cards of your library face down.\nAt the beginning of your upkeep, you may exile all cards from your hand face down. If you do, put all other cards you own exiled with this enchantment into your hand.\nAt the beginning of your end step, discard a card.\nWhen you lose control of this enchantment, put all cards exiled with this enchantment into their owner's graveyard.",
                "Enchantment",
            ),
            (
                "Moonring Mirror",
                "Whenever you draw a card, exile the top card of your library face down.\nAt the beginning of your upkeep, you may exile all cards from your hand face down. If you do, put all other cards you own exiled with this artifact into your hand.",
                "Artifact",
            ),
        ] {
            let piles = piles_of(text, name, &[types], &[]);
            assert!(
                piles.len() == 1
                    && piles[0].0
                    && piles[0].1.last() == Some(&not_last_zone_changed())
                    && piles[0].1.contains(&TargetFilter::ExiledBySource),
                "{name}: the return after the hand exile excludes the cards just exiled, got {piles:?}"
            );
        }

        // Northampton Farm is a printed land; this is its full Oracle text, checked verbatim against the MTGJSON card data (data/card-data.json, key "northampton farm").
        let farm = piles_of(
            "{T}: Add {C}.\n{1}, {T}: Exile target creature you own.\n{2}, {T}, Sacrifice this land: Return a creature card exiled with this land to the battlefield under your control. Return each other card exiled with this land to its owner's hand.",
            "Northampton Farm",
            &["Land"],
            &[],
        );
        assert!(
            farm.iter().any(|(_, legs)| *legs == other_card_pile()),
            "reach: the Farm's other-card pile parses to the same shape, got {farm:?}"
        );
        assert!(
            farm.iter()
                .all(|(parent_exiles, legs)| !*parent_exiles
                    && !legs.contains(&not_last_zone_changed())),
            "no exile instruction precedes the Farm's return, so no leg: {farm:?}"
        );
    }
}
#[cfg(test)]
mod where_x_tests {
    use super::{
        parse_where_x_quantity_expression, strip_trailing_duration, WhereXBinding, WhereXSlot,
    };
    use crate::types::ability::TurnWindow;
    use crate::types::ability::{
        AbilityDefinition, AbilityKind, Comparator, ContinuousModification, ControllerRef,
        DigSource, Duration, Effect, FilterProp, ObjectScope, PlayerScope, PtValue, QuantityExpr,
        QuantityRef, SharedQualityRelation, StaticDefinition, TargetFilter, TriggerDefinition,
        TypeFilter, TypedFilter,
    };
    use crate::types::counter::CounterType;
    use crate::types::triggers::TriggerMode;
    use crate::types::zones::Zone;

    const QUARTZWOOD_DAMAGE: &str = "the amount of damage those creatures dealt to that player";

    #[test]
    fn where_x_trigger_demonstratives_bind_the_event_in_each_carrier() {
        use crate::parser::oracle::parse_oracle_text;

        enum Carrier {
            Pump,
            Earthbend,
            Dig,
            Counters,
            Endure,
            SacrificeThenToken,
            Token,
            Discover,
            Intensify,
        }
        use Carrier::*;
        let power = QuantityRef::Power {
            scope: ObjectScope::EventSource,
            target_slot: crate::types::ability::PowerTargetSlot::Derived,
        };
        let toughness = QuantityRef::Toughness {
            scope: ObjectScope::EventSource,
        };
        let mana_value = QuantityRef::ObjectManaValue {
            scope: ObjectScope::EventSource,
        };
        for (name, text, carrier, qty) in [
            ("Arni, Renowned Champion", "Trample\nWhenever another creature you control enters, Arni gets +X/+0 until end of turn, where X is that creature's power.", Pump, &power),
            ("Beifong's Bounty Hunters", "Whenever a nonland creature you control dies, earthbend X, where X is that creature's power. (Target land you control becomes a 0/0 creature with haste that's still a land. Put X +1/+1 counters on it. When it dies or is exiled, return it to the battlefield tapped.)", Earthbend, &power),
            ("Cream of the Crop", "Whenever a creature you control enters, you may look at the top X cards of your library, where X is that creature's power. If you do, put one of those cards on top of your library and the rest on the bottom of your library in any order.", Dig, &power),
            ("Hamletback Goliath", "Whenever another creature enters, you may put X +1/+1 counters on this creature, where X is that creature's power.", Counters, &power),
            ("Hamza, Might of the Yathan", "Whenever a creature you control is turned face up, it endures X, where X is that creature's toughness.\nLandfall — Whenever a land you control enters, seek a creature card and manifest it.", Endure, &toughness),
            ("Kresh the Bloodbraided", "Whenever another creature dies, you may put X +1/+1 counters on Kresh, where X is that creature's power.", Counters, &power),
            ("Monkey Cage", "When a creature enters, sacrifice this artifact and create X 2/2 green Monkey creature tokens, where X is that creature's mana value.", SacrificeThenToken, &mana_value),
            ("One with the Kami", "Flash\nEnchant creature you control\nWhenever enchanted creature or another modified creature you control dies, create X 1/1 colorless Spirit creature tokens, where X is that creature's power. (Equipment, Auras you control, and counters are modifications.)", Token, &power),
            ("Pantlaza, Sun-Favored", "Whenever Pantlaza or another Dinosaur you control enters, you may discover X, where X is that creature's toughness. Do this only once each turn. (Exile cards from the top of your library until you exile a nonland card with that mana value or less. Cast it without paying its mana cost or put it into your hand. Put the rest on the bottom in a random order.)", Discover, &toughness),
            ("Quickbeast Amulet", "Starting intensity 0\nEquipped creature gets +X/+X, where X is this Equipment's intensity.\nWhenever a creature you control enters, this Equipment intensifies by X, where X is that creature's power.\nEquip {2}", Intensify, &power),
            ("Radagast the Brown", "Whenever Radagast or another nontoken creature you control enters, look at the top X cards of your library, where X is that creature's mana value. You may reveal a creature card that doesn't share a creature type with a creature you control from among those cards and put it into your hand. Put the rest on the bottom of your library in a random order.", Dig, &mana_value),
        ] {
            let types = if matches!(carrier, SacrificeThenToken) {
                vec!["Artifact".to_string()]
            } else {
                Vec::new()
            };
            let parsed = parse_oracle_text(text, name, &[], &types, &[]);
            let body = parsed.triggers.first().and_then(|trigger| trigger.execute.as_ref())
                .unwrap_or_else(|| panic!("{name}: missing trigger body"));
            let slot = match (carrier, body.effect.as_ref()) {
                (Dig, Effect::Dig { count, .. })
                | (Counters, Effect::PutCounter { count, .. })
                | (Token, Effect::Token { count, .. })
                | (Discover, Effect::Discover { mana_value_limit: count, .. })
                | (Endure, Effect::Endure { amount: count, .. })
                | (Intensify, Effect::Intensify { amount: count, .. }) => count,
                (Pump, Effect::Pump { power: PtValue::Quantity(count), .. }) => {
                    let QuantityExpr::ClampMin { inner, minimum: 0 } = count else {
                        panic!("{name}: expected signed X adjustment, got {count:?}");
                    };
                    inner.as_ref()
                }
                (Earthbend, Effect::Animate { .. }) => {
                    let Effect::PutCounter { count, .. } = body.sub_ability.as_ref().expect("earthbend counter step").effect.as_ref() else {
                        panic!("{name}: missing earthbend counters: {body:?}");
                    };
                    count
                }
                (SacrificeThenToken, Effect::Sacrifice { .. }) => {
                    let Effect::Token { count, .. } = body.sub_ability.as_ref().expect("post-sacrifice token step").effect.as_ref() else {
                        panic!("{name}: missing token step: {body:?}");
                    };
                    count
                }
                (_, effect) => panic!("{name}: unexpected X carrier {effect:?}"),
            };
            assert_eq!(slot, &QuantityExpr::Ref { qty: qty.clone() }, "{name}");
        }
    }

    #[test]
    fn where_x_thickest_in_the_thicket_counts_the_announced_target() {
        let parsed = crate::parser::oracle::parse_oracle_text(
            "When this enchantment enters, put X +1/+1 counters on target creature, where X is that creature's power.\nAt the beginning of your end step, draw two cards if you control the creature with the greatest power or tied for the greatest power.",
            "Thickest in the Thicket",
            &[],
            &["Enchantment".to_string()],
            &[],
        );
        let body = parsed.triggers[0].execute.as_deref().expect("ETB body");
        assert!(
            matches!(
                body.effect.as_ref(),
                Effect::PutCounter {
                    count: QuantityExpr::Ref {
                        qty: QuantityRef::Power {
                            scope: ObjectScope::Target,
                            ..
                        }
                    },
                    ..
                }
            ),
            "{body:?}"
        );
    }

    #[test]
    fn where_x_announced_target_must_match_the_demonstrative_noun() {
        // No printed card combines these clauses. Feeding Grounds and Thickest
        // in the Thicket announce a creature for the counters. Radagast the
        // Brown reads the mana value of the creature named by its trigger.
        for (oracle, names_creature, qty) in [
            (
                "Whenever another creature you control enters, put X +1/+1 counters on target creature, where X is that creature's power.",
                true,
                QuantityRef::Power { scope: ObjectScope::Target, target_slot: crate::types::ability::PowerTargetSlot::Derived, },
            ),
            (
                "Whenever another creature you control enters, put X +1/+1 counters on target creature, where X is that creature's mana value.",
                true,
                QuantityRef::ObjectManaValue { scope: ObjectScope::Target },
            ),
            (
                "Whenever another creature you control enters, put X +1/+1 counters on target noncreature permanent, where X is that creature's mana value.",
                false,
                QuantityRef::ObjectManaValue { scope: ObjectScope::EventSource },
            ),
            (
                "Whenever another creature you control enters, put X +1/+1 counters on target permanent, where X is that creature's mana value.",
                false,
                QuantityRef::ObjectManaValue { scope: ObjectScope::EventSource },
            ),
            (
                "Whenever another creature you control enters, put X +1/+1 counters on target permanent, where X is that permanent's mana value.",
                false,
                QuantityRef::ObjectManaValue { scope: ObjectScope::Target },
            ),
            (
                "Whenever another creature you control enters, put X +1/+1 counters on target artifact, where X is that permanent's mana value.",
                false,
                QuantityRef::ObjectManaValue { scope: ObjectScope::Target },
            ),
            (
                "Whenever another creature you control enters, put X +1/+1 counters on target artifact or creature, where X is that permanent's mana value.",
                false,
                QuantityRef::ObjectManaValue { scope: ObjectScope::Target },
            ),
            (
                "Whenever another creature you control enters, put X +1/+1 counters on target artifact, where X is that creature's mana value.",
                false,
                QuantityRef::ObjectManaValue { scope: ObjectScope::EventSource },
            ),
        ] {
            let trigger = crate::parser::oracle_trigger::parse_trigger_line(oracle, "Synthetic");
            let body = trigger.execute.expect("trigger body");
            let Effect::PutCounter { count, target, .. } = body.effect.as_ref() else {
                panic!("expected a counter effect: {body:?}");
            };
            assert!(super::target_filter_names_type(target, super::DemonstrativeNoun::Permanent), "{oracle}: {target:?}");
            assert_eq!(
                super::target_filter_names_creature(target),
                names_creature,
                "{oracle}"
            );
            assert_eq!(count, &QuantityExpr::Ref { qty }, "{oracle}");
        }
    }

    #[test]
    fn where_x_permanent_demonstrative_requires_a_battlefield_target() {
        // No printed card has this shape. Deliver from Chaos reads the mana value
        // of its artifact-or-creature target. Radagast the Brown reads the mana
        // value of the creature named by its trigger.
        for (target, scope) in [
            ("artifact", ObjectScope::Target),
            ("artifact card from a graveyard", ObjectScope::EventSource),
        ] {
            let oracle = format!(
                "Whenever another creature you control enters, put X +1/+1 counters on target {target}, where X is that permanent's mana value."
            );
            let trigger = crate::parser::oracle_trigger::parse_trigger_line(&oracle, "Synthetic");
            let body = trigger.execute.expect("trigger body");
            let Effect::PutCounter { count, .. } = body.effect.as_ref() else {
                panic!("expected a counter effect: {body:?}");
            };
            assert_eq!(
                count,
                &QuantityExpr::Ref {
                    qty: QuantityRef::ObjectManaValue { scope }
                },
                "{oracle}"
            );
        }
    }

    #[test]
    fn where_x_existing_cost_and_target_referents_keep_their_scopes() {
        use crate::parser::oracle::parse_oracle_text;
        use ObjectScope::{CostPaidObject, Target};

        fn collect_scopes(value: &serde_json::Value, scopes: &mut Vec<ObjectScope>) {
            match value {
                serde_json::Value::Object(fields) => {
                    if matches!(
                        fields.get("type").and_then(serde_json::Value::as_str),
                        Some("Power" | "Toughness" | "ObjectManaValue")
                    ) {
                        if let Some(scope) = fields.get("scope") {
                            scopes.push(serde_json::from_value(scope.clone()).unwrap());
                        }
                    }
                    for value in fields.values() {
                        collect_scopes(value, scopes);
                    }
                }
                serde_json::Value::Array(items) => {
                    for item in items {
                        collect_scopes(item, scopes);
                    }
                }
                _ => {}
            }
        }

        let mut mismatches = Vec::new();
        for (name, text, expected) in [
            // The creature announced by the counter instruction.
            ("Thickest in the Thicket", "When this enchantment enters, put X +1/+1 counters on target creature, where X is that creature's power.\nAt the beginning of your end step, draw two cards if you control the creature with the greatest power or tied for the greatest power.", Some(Target)),
            // The creature chosen for haste and the pump.
            ("Xenagos, God of Revels", "Indestructible\nAs long as your devotion to red and green is less than seven, Xenagos isn't a creature.\nAt the beginning of combat on your turn, another target creature you control gains haste and gets +X/+X until end of turn, where X is that creature's power.", Some(Target)),
            // The creature sacrificed during resolution.
            ("Disciple of Bolas", "When this creature enters, sacrifice another creature. You gain X life and draw X cards, where X is that creature's power.", Some(CostPaidObject)),
            // The creature sacrificed on the optional branch.
            ("Disciple of Freyalise", "When this creature enters, you may sacrifice another creature. If you do, you gain X life and draw X cards, where X is that creature's power.", Some(CostPaidObject)),
            // The nontoken creature sacrificed on the optional branch.
            ("Altar of the Wretched", "When this artifact enters, you may sacrifice a nontoken creature. If you do, draw X cards, then mill X cards, where X is that creature's power.\nCraft with one or more creatures {2}{B}{B}\n{2}{B}: Return this card from your graveyard to your hand.", Some(CostPaidObject)),
            // The sacrificed creature. the existing Target read has no announced target.
            ("Industrial Advancement", "At the beginning of your end step, you may sacrifice a creature. If you do, look at the top X cards of your library, where X is that creature's mana value. You may put a creature card from among them onto the battlefield. Put the rest on the bottom of your library in a random order.", Some(Target)),
            // The creature sacrificed as an activation cost.
            ("Shadowheart, Dark Justiciar", "{1}{B}, {T}, Sacrifice another creature: Draw X cards, where X is that creature's power.\nChoose a Background (You can have a Background as a second commander.)", Some(CostPaidObject)),
            // The creature sacrificed to set up the reflexive damage.
            ("Minsc & Boo, Timeless Heroes", "When Minsc & Boo enters and at the beginning of your upkeep, you may create Boo, a legendary 1/1 red Hamster creature token with trample and haste.\n[+1]: Put three +1/+1 counters on up to one target creature with trample or haste.\n[−2]: Sacrifice a creature. When you do, Minsc & Boo deals X damage to any target, where X is that creature's power. If the sacrificed creature was a Hamster, draw X cards.\nMinsc & Boo, Timeless Heroes can be your commander.", Some(CostPaidObject)),
            // The creature chosen for destruction.
            ("Azog, Moria's Ruin", "When Azog enters, destroy up to one other target creature. Its controller amasses Goblins X, where X is that creature's power. If you controlled that creature, draw a card. (To amass Goblins X, that player puts X +1/+1 counters on an Army they control. It's also a Goblin. If they don't control an Army, they create a 0/0 black Goblin Army creature token first.)", Some(Target)),
            // The creature chosen for the chaos counters.
            ("Feeding Grounds", "Red spells cost {1} less to cast.\nGreen spells cost {1} less to cast.\nWhenever chaos ensues, put X +1/+1 counters on target creature, where X is that creature's mana value.", Some(Target)),
            // The recipient of the pump.
            ("Nantuko Mentor", "{2}{G}, {T}: Target creature gets +X/+X until end of turn, where X is that creature's power.", Some(Target)),
            // The creature chosen for counters.
            ("Soul's Might", "Put X +1/+1 counters on target creature, where X is that creature's power.", Some(Target)),
            // The returned creature.
            ("Aether Mutation", "Return target creature to its owner's hand. Create X 1/1 green Saproling creature tokens, where X is that creature's mana value.", Some(Target)),
            // The destroyed creature.
            ("Death Mutation", "Destroy target nonblack creature. It can't be regenerated. Create X 1/1 green Saproling creature tokens, where X is that creature's mana value.", Some(Target)),
            // The exiled permanent.
            ("Deliver from Chaos", "Exile target artifact or creature. Create X 1/1 colorless Borg artifact creature tokens, where X is that permanent's mana value.", Some(Target)),
            // The creature chosen for counters.
            ("Living Armor", "{T}, Sacrifice this artifact: Put X +0/+1 counters on target creature, where X is that creature's mana value.", Some(Target)),
            // The recipient of trample and the pump.
            ("Surge of Strength", "As an additional cost to cast this spell, discard a red or green card.\nTarget creature gains trample and gets +X/+0 until end of turn, where X is that creature's mana value.", Some(Target)),
            // The attacking creature sacrificed during resolution.
            ("Entrapment Maneuver", "Target player sacrifices an attacking creature of their choice. You create X 1/1 white Soldier creature tokens, where X is that creature's toughness.", Some(CostPaidObject)),
            // The creature its controller sacrifices.
            ("Mercy Killing", "Target creature's controller sacrifices it, then creates X 1/1 green and white Elf Warrior creature tokens, where X is that creature's power.", Some(CostPaidObject)),
            // The chosen non-Wall creature. the payment quantity is an existing gap.
            ("Arcum's Whistle", "{3}, {T}: Choose target non-Wall creature the active player has controlled continuously since the beginning of the turn. That player may pay {X}, where X is that creature's mana value. If they don't pay, the creature attacks this turn if able, and at the beginning of the next end step, destroy it if it didn't attack this turn. Activate only before attackers are declared.", None),
        ] {
            let parsed = parse_oracle_text(text, name, &[], &[], &[]);
            let mut scopes = Vec::new();
            collect_scopes(&serde_json::to_value(parsed).unwrap(), &mut scopes);
            let matches_base = expected.map_or(scopes.is_empty(), |scope| {
                !scopes.is_empty() && scopes.iter().all(|found| *found == scope)
            });
            if !matches_base {
                mismatches.push(format!("{name}: expected {expected:?}, found {scopes:?}"));
            }
        }
        assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
    }

    #[test]
    fn where_x_damage_dealt_binds_trigger_event_amount() {
        let expected = Some(QuantityExpr::Ref {
            qty: QuantityRef::EventContextAmount,
        });
        for expression in [
            "the damage dealt",
            "the amount of damage dealt",
            QUARTZWOOD_DAMAGE,
        ] {
            assert_eq!(
                parse_where_x_quantity_expression(expression),
                expected,
                "{expression}"
            );
        }
    }

    #[test]
    fn where_x_damage_dealt_preserves_suffix_meaning() {
        use crate::types::ability::{AggregateFunction, DamageChannel, DamageKindFilter};

        assert_eq!(
            parse_where_x_quantity_expression("the damage dealt to target opponent this turn"),
            Some(QuantityExpr::Ref {
                qty: QuantityRef::DamageDealtThisTurn {
                    source: Box::new(TargetFilter::Any),
                    target: Box::new(TargetFilter::And {
                        filters: vec![
                            TargetFilter::Player,
                            TargetFilter::Typed(
                                TypedFilter::default().controller(ControllerRef::TargetPlayer),
                            ),
                        ],
                    }),
                    aggregate: AggregateFunction::Sum,
                    group_by: None,
                    damage_kind: DamageKindFilter::Any,
                    channel: DamageChannel::Total,
                },
            })
        );
        assert_eq!(
            parse_where_x_quantity_expression("the damage dealt this way"),
            Some(QuantityExpr::Ref {
                qty: QuantityRef::PreviousEffectAmount {
                    aggregate: AggregateFunction::Sum,
                    channel: DamageChannel::Total,
                },
            })
        );
        assert_eq!(
            parse_where_x_quantity_expression(&format!("{QUARTZWOOD_DAMAGE} this turn")),
            None
        );
        assert_eq!(
            parse_where_x_quantity_expression(QUARTZWOOD_DAMAGE),
            Some(QuantityExpr::Ref {
                qty: QuantityRef::EventContextAmount
            })
        );
    }

    #[test]
    fn where_x_damage_dealt_explicit_grammar_requires_printed_subject() {
        use crate::parser::oracle_nom::quantity::parse_quantity_ref_complete;

        for subject in ["they", "it", "this creature"] {
            let expression = format!("the amount of damage {subject} dealt to that player");
            assert!(
                parse_quantity_ref_complete(&expression).is_err(),
                "{expression}"
            );
        }
        assert_eq!(
            parse_quantity_ref_complete(QUARTZWOOD_DAMAGE),
            Ok(("", QuantityRef::EventContextAmount))
        );
    }

    #[test]
    fn where_x_damage_dealt_binds_quartzwood_token_stats() {
        use crate::types::ability::DamageKindFilter;

        let parsed = crate::parser::oracle::parse_oracle_text(
            "Trample\nWhenever one or more creatures you control with trample deal combat damage to a player, create an X/X green Dinosaur Beast creature token with trample, where X is the amount of damage those creatures dealt to that player.",
            "Quartzwood Crasher",
            &[],
            &["Creature".to_string()],
            &["Dinosaur".to_string(), "Beast".to_string()],
        );
        let [trigger] = parsed.triggers.as_slice() else {
            panic!("expected one trigger, got {:?}", parsed.triggers);
        };
        assert_eq!(trigger.mode, TriggerMode::DamageDoneOnceByController);
        assert_eq!(trigger.damage_kind, DamageKindFilter::CombatOnly);
        assert_eq!(trigger.valid_target, Some(TargetFilter::Player));
        assert!(trigger.batched);
        assert!(trigger.valid_card.is_none());
        assert_eq!(
            trigger.valid_source,
            Some(TargetFilter::Typed(
                TypedFilter::creature()
                    .controller(ControllerRef::You)
                    .properties(vec![FilterProp::WithKeyword {
                        value: crate::types::keywords::Keyword::Trample,
                    }]),
            ))
        );
        let effect = trigger
            .execute
            .as_ref()
            .expect("expected trigger effect")
            .effect
            .as_ref();
        let Effect::Token {
            count,
            power,
            toughness,
            ..
        } = effect
        else {
            panic!("expected token effect, got {effect:?}");
        };
        let stat = PtValue::Quantity(QuantityExpr::Ref {
            qty: QuantityRef::EventContextAmount,
        });
        assert_eq!(*count, QuantityExpr::Fixed { value: 1 });
        assert_eq!(*power, stat);
        assert_eq!(*toughness, stat);
    }

    /// CR 706.2 + CR 706.4: "where X is the result" (of a die roll / coin flip)
    /// binds X to the rolled value via `EventContextAmount` — the same channel
    /// the inline "equal to the result" class uses. Building-block guard for
    /// Ancient Bronze Dragon's reflexive "put X +1/+1 counters … where X is the
    /// result" (issue #1602, Deliverable 1).
    #[test]
    fn where_x_is_the_result_binds_event_context_amount() {
        assert_eq!(
            parse_where_x_quantity_expression("the result"),
            Some(QuantityExpr::Ref {
                qty: QuantityRef::EventContextAmount,
            })
        );
    }

    #[test]
    fn where_x_tokens_created_this_turn_binds_typed_quantity() {
        use crate::types::ability::{FilterProp, PlayerScope, TargetFilter, TypedFilter};

        assert_eq!(
            parse_where_x_quantity_expression("the number of tokens you created this turn"),
            Some(QuantityExpr::Ref {
                qty: QuantityRef::TokensCreatedThisTurn {
                    player: PlayerScope::Controller,
                    filter: TargetFilter::Typed(TypedFilter {
                        type_filters: vec![],
                        controller: None,
                        properties: vec![FilterProp::Token],
                    }),
                },
            })
        );
    }

    #[test]
    fn where_x_life_lost_this_turn_binds_typed_quantity() {
        assert_eq!(
            parse_where_x_quantity_expression("the life you've lost this turn"),
            Some(QuantityExpr::Ref {
                qty: QuantityRef::LifeLost {
                    player: PlayerScope::Controller,
                    window: TurnWindow::ThisTurn,
                },
            })
        );
    }

    /// Issue #1993: Halana and Alena, Partners — "where X is [name]'s power".
    #[test]
    fn where_x_printed_name_possessive_power_is_source() {
        assert_eq!(
            parse_where_x_quantity_expression("Halana and Alena's power"),
            Some(QuantityExpr::Ref {
                qty: QuantityRef::Power {
                    scope: ObjectScope::Source,
                    target_slot: crate::types::ability::PowerTargetSlot::Derived,
                },
            })
        );
    }

    #[test]
    fn strip_trailing_duration_preserves_tokens_created_this_turn_phrase() {
        use super::strip_trailing_duration;

        let text = "create X 1/1 white Spirit creature tokens with flying, where X is the number of tokens you created this turn.";
        let (stripped, duration) = strip_trailing_duration(text);
        assert!(
            duration.is_none(),
            "quantity tracker must not become a duration"
        );
        assert_eq!(stripped, text);
    }

    /// CR 113.1a: a duration inside a quoted granted ability belongs to that
    /// ability (Predators' Hour); the same duration outside the quote is the
    /// granting clause's own.
    #[test]
    fn strip_trailing_duration_leaves_a_quoted_abilitys_duration_alone() {
        let quoted = "creatures you control gain \"Whenever ~ deals combat damage to a player, exile the top card of that player's library. You may play that card for as long as it remains exiled.\"";
        let (stripped, duration) = strip_trailing_duration(quoted);
        assert_eq!(duration, None, "the quoted ability keeps its duration");
        assert_eq!(stripped, quoted);

        // The mid-clause form (a duration before ", where …") inside a quote.
        let quoted_mid = "creatures you control gain \"Whenever ~ attacks, it gets +X/+0 until end of turn, where X is the number of cards in your hand.\"";
        let (stripped, duration) = strip_trailing_duration(quoted_mid);
        assert_eq!(duration, None, "the quoted ability keeps its duration");
        assert_eq!(stripped, quoted_mid);

        // Green on main too: the first duration here sits after the quote.
        let outside = "creatures you control gain \"Whenever ~ deals combat damage to a player, draw a card.\" for as long as you control ~.";
        let (stripped, duration) = strip_trailing_duration(outside);
        assert!(
            duration.is_some(),
            "a duration after the closing quote is still the clause's: {duration:?}"
        );
        assert_eq!(
            stripped,
            "creatures you control gain \"Whenever ~ deals combat damage to a player, draw a card.\""
        );

        // A quoted duration does not hide the clause's own after the quote.
        let both = "creatures you control gain \"You may play that card for as long as it remains exiled.\" for as long as you control ~.";
        let (stripped, duration) = strip_trailing_duration(both);
        assert!(
            duration.is_some(),
            "the duration after the quote is found past the quoted one: {duration:?}"
        );
        assert_eq!(
            stripped,
            "creatures you control gain \"You may play that card for as long as it remains exiled.\""
        );
    }

    #[test]
    fn strip_trailing_duration_preserves_where_x_life_lost_this_turn_phrase() {
        use super::strip_trailing_duration;

        let text = "draw X cards, where X is the life you've lost this turn.";
        let (stripped, duration) = strip_trailing_duration(text);
        assert!(
            duration.is_none(),
            "quantity tracker must not become a duration"
        );
        assert_eq!(stripped, text);
    }

    #[test]
    fn strip_trailing_duration_preserves_life_lost_this_turn_phrase() {
        use super::strip_trailing_duration;

        let text = "draw a card for each opponent who lost life this turn.";
        let (stripped, duration) = strip_trailing_duration(text);
        assert!(duration.is_none());
        assert_eq!(stripped, text);
    }

    #[test]
    fn strip_trailing_duration_still_strips_outer_duration_after_where_x_clause() {
        use super::strip_trailing_duration;

        let text = "draw X cards, where X is the life you've lost this turn, then target creature gets +1/+1 this turn.";
        let (stripped, duration) = strip_trailing_duration(text);
        assert_eq!(
            duration,
            Some(Duration::UntilEndOfTurn),
            "outer duration must still be recognized"
        );
        assert_eq!(
            stripped,
            "draw X cards, where X is the life you've lost this turn, then target creature gets +1/+1"
        );
    }

    /// Issue #4735 — Admiral Beckett Brass end-to-end: the end-step steal trigger
    /// must lower to `Effect::GainControl` with NO duration (a control-change with
    /// no stated duration is permanent, CR 611.2a) — the "this turn" from the
    /// look-back target clause must not leak onto the effect as `UntilEndOfTurn`.
    #[test]
    fn beckett_brass_gain_control_has_no_duration() {
        use crate::types::ability::Effect;
        let parsed = crate::parser::oracle::parse_oracle_text(
            "Other Pirates you control get +1/+1.\nAt the beginning of your end step, gain control of target nonland permanent controlled by a player who was dealt combat damage by three or more Pirates this turn.",
            "Admiral Beckett Brass",
            &[],
            &["Creature".to_string()],
            &["Human".to_string(), "Pirate".to_string()],
        );
        let steal = parsed
            .triggers
            .iter()
            .find(|t| {
                matches!(
                    &*t.execute.as_ref().unwrap().effect,
                    Effect::GainControl { .. }
                )
            })
            .expect("Beckett's end-step trigger must lower to GainControl");
        let execute = steal.execute.as_ref().unwrap();
        assert_eq!(
            execute.duration, None,
            "the steal is permanent (CR 611.2a) — no phantom UntilEndOfTurn from the look-back clause, got {:?}",
            execute.duration
        );
    }

    /// Issue #4735 — Admiral Beckett Brass: the end-step steal target must now
    /// carry the CONTROLLER PREDICATE `FilterProp::ControllerMatches` wrapping
    /// `OpponentDealtDamage { CombatOnly, Some(Typed(Pirate)) }` (the object-side
    /// bridge into the PlayerFilter enum), and the whole card must lower with ZERO
    /// `Effect::Unimplemented` (positive reach-guard: the target now parses
    /// semantically, not just structurally for duration purposes). The numeric
    /// "three or more" is a documented DEFERRED gap — consumed, not enforced.
    #[test]
    fn beckett_brass_gain_control_target_carries_controller_matches() {
        use crate::types::ability::{
            DamageKindFilter, Effect, FilterProp, PlayerFilter, PlayerRelation, TargetFilter,
            TypeFilter,
        };
        let parsed = crate::parser::oracle::parse_oracle_text(
            "Other Pirates you control get +1/+1.\nAt the beginning of your end step, gain control of target nonland permanent controlled by a player who was dealt combat damage by three or more Pirates this turn.",
            "Admiral Beckett Brass",
            &[],
            &["Creature".to_string()],
            &["Human".to_string(), "Pirate".to_string()],
        );

        // Positive reach-guard: nothing on this card lowered to Unimplemented.
        assert!(
            !parsed.triggers.iter().any(|t| {
                t.execute
                    .as_ref()
                    .is_some_and(|e| matches!(&*e.effect, Effect::Unimplemented { .. }))
            }),
            "Beckett must not produce any Unimplemented effect once the look-back target parses"
        );

        let steal = parsed
            .triggers
            .iter()
            .find_map(|t| match &*t.execute.as_ref()?.effect {
                Effect::GainControl { target } => Some(target.clone()),
                _ => None,
            })
            .expect("Beckett's end-step trigger must lower to GainControl");

        let TargetFilter::Typed(typed) = &steal else {
            panic!("expected a Typed GainControl target, got {steal:?}");
        };
        let has_predicate = typed.properties.iter().any(|p| {
            matches!(
                p,
                FilterProp::ControllerMatches { player }
                    if matches!(
                        &**player,
                        PlayerFilter::OpponentDealtDamage {
                            kind: DamageKindFilter::CombatOnly,
                            source: Some(src),
                            // "three or more Pirates" → the count threshold is
                            // enforced (not dropped), so min_sources must be 3.
                            min_sources: 3,
                            // CR 608.2c: "a player who …" names no opponent.
                            relation: PlayerRelation::All,
                        } if matches!(
                            &**src,
                            TargetFilter::Typed(t)
                                if t.type_filters
                                    .contains(&TypeFilter::Subtype("Pirate".to_string()))
                        )
                    )
            )
        });
        assert!(
            has_predicate,
            "GainControl target must carry ControllerMatches{{OpponentDealtDamage{{CombatOnly, Some(Pirate), min_sources: 3, All}}}}, got {:?}",
            typed.properties
        );
    }

    /// Issue #3248 — Steel Hellkite: the `{X}` destroy line must carry the CONTROLLER
    /// PREDICATE `FilterProp::ControllerMatches` wrapping `OpponentDealtDamage {
    /// CombatOnly, Some(SelfRef), min_sources: 1 }` — the "whose controller was dealt
    /// combat damage by this creature this turn" relative clause is the
    /// possessive-relative subject form of the object-side controller-predicate bridge
    /// (CR 109.4 + CR 608.2i; CR 120.2a combat damage),
    /// not a dropped tail. Without it the ability destroys every MV-X nonland.
    #[test]
    fn steel_hellkite_destroy_target_carries_controller_damage_predicate() {
        use crate::types::ability::{
            DamageKindFilter, Effect, FilterProp, PlayerFilter, PlayerRelation, TargetFilter,
        };
        let parsed = crate::parser::oracle::parse_oracle_text(
            "Flying\n{2}: This creature gets +1/+0 until end of turn.\n{X}: Destroy each nonland permanent with mana value X whose controller was dealt combat damage by this creature this turn. Activate only once each turn.",
            "Steel Hellkite",
            &["Flying".to_string()],
            &["Artifact".to_string(), "Creature".to_string()],
            &["Dragon".to_string()],
        );

        // Positive reach-guards: the `{X}` ability lowers to DestroyAll (not
        // Unimplemented), keeps its Cmc prop, and raises no swallow warnings.
        let destroy = parsed
            .abilities
            .iter()
            .find_map(|a| match &*a.effect {
                Effect::DestroyAll { target, .. } => Some(target.clone()),
                _ => None,
            })
            .expect("Hellkite's {X} line must lower to DestroyAll");
        assert!(
            !parsed
                .abilities
                .iter()
                .any(|a| matches!(&*a.effect, Effect::Unimplemented { .. })),
            "Hellkite must not produce any Unimplemented effect"
        );
        let TargetFilter::Typed(typed) = &destroy else {
            panic!("expected a Typed DestroyAll target, got {destroy:?}");
        };
        assert!(
            typed
                .properties
                .iter()
                .any(|p| matches!(p, FilterProp::Cmc { .. })),
            "the Cmc EQ Ref(X) prop must be retained, got {:?}",
            typed.properties
        );
        assert!(
            parsed.parse_warnings.is_empty(),
            "no swallow detector may fire once the clause is captured (pre-fix: also empty — the drop was silent), got {:?}",
            parsed.parse_warnings
        );

        let has_predicate = typed.properties.iter().any(|p| {
            matches!(
                p,
                FilterProp::ControllerMatches { player }
                    if matches!(
                        &**player,
                        PlayerFilter::OpponentDealtDamage {
                            kind: DamageKindFilter::CombatOnly,
                            source: Some(src),
                            min_sources: 1,
                            // CR 608.2c: "whose controller …" names no opponent.
                            relation: PlayerRelation::All,
                        } if matches!(&**src, TargetFilter::SelfRef)
                    )
            )
        });
        assert!(
            has_predicate,
            "DestroyAll target must carry ControllerMatches{{OpponentDealtDamage{{CombatOnly, Some(SelfRef), min_sources: 1, All}}}}, got {:?}",
            typed.properties
        );
    }

    #[test]
    fn strip_trailing_duration_still_strips_genuine_this_turn_duration() {
        use super::strip_trailing_duration;

        let (stripped, duration) = strip_trailing_duration("that creature gains haste this turn.");
        assert_eq!(duration, Some(Duration::UntilEndOfTurn));
        assert_eq!(stripped, "that creature gains haste");
    }

    /// Issue #4735 — Admiral Beckett Brass: the "this turn" belongs to the
    /// "controlled by a player who was dealt combat damage … this turn" look-back
    /// relative clause on the target, NOT to the control-change's duration (which
    /// is permanent, CR 611.2a). The `who`-introduced player look-back guard must
    /// preserve the whole clause and yield no duration.
    #[test]
    fn strip_trailing_duration_preserves_who_dealt_combat_damage_lookback() {
        use super::strip_trailing_duration;

        let text = "gain control of target nonland permanent controlled by a player who was dealt combat damage by three or more pirates this turn.";
        let (stripped, duration) = strip_trailing_duration(text);
        assert!(
            duration.is_none(),
            "the player look-back 'this turn' must not become an effect duration, got {duration:?}"
        );
        // The guard preserves the full clause (trailing period retained, as for
        // the other `preserves_*` guard tests).
        assert_eq!(stripped, text.trim());
    }

    /// Issue #3248 — Steel Hellkite: the "this turn" belongs to the "whose
    /// controller was dealt combat damage … this turn" look-back relative clause on
    /// the target, NOT to the destroy effect's duration (which states none,
    /// CR 610.1). The possessive-relative look-back guard must preserve the whole
    /// clause and yield no duration — otherwise the stripper amputates the "this
    /// turn" the target parser's shared leaves require, and the clause is dropped.
    #[test]
    fn strip_trailing_duration_preserves_whose_controller_damage_lookback() {
        use super::strip_trailing_duration;

        let text = "destroy each nonland permanent with mana value x whose controller was dealt combat damage by ~ this turn.";
        let (stripped, duration) = strip_trailing_duration(text);
        assert!(
            duration.is_none(),
            "the whose-controller look-back 'this turn' must not become an effect duration, got {duration:?}"
        );
        assert_eq!(stripped, text.trim());
    }

    /// CR 608.2i + CR 611.2a (#9179): the window closing a combat-history
    /// relative clause ("each creature it blocked this combat", "all creatures it
    /// blocked this turn") belongs to the clause, not to the effect — no duration
    /// is stripped and the clause text survives intact for the target parser.
    #[test]
    fn strip_trailing_duration_preserves_combat_history_relative_clause() {
        use super::strip_trailing_duration;

        for text in [
            "it deals 6 damage to each creature it blocked this combat.",
            "destroy it and all creatures it blocked this turn.",
        ] {
            let (stripped, duration) = strip_trailing_duration(text);
            assert_eq!(duration, None, "{text}");
            assert_eq!(stripped, text, "{text}");
        }
    }

    /// Hostile fixtures for the combat-history guard: a GENUINE outer duration
    /// after the clause still strips (the guard requires the clause to run to end
    /// of input), and a bare "this combat" effect duration with no blocked-history
    /// clause keeps its `UntilEndOfCombat` (CR 511.2).
    #[test]
    fn strip_trailing_duration_combat_history_guard_does_not_over_suppress() {
        use super::strip_trailing_duration;

        let (stripped, duration) = strip_trailing_duration(
            "creatures it blocked this turn gain flying until end of turn.",
        );
        assert_eq!(duration, Some(Duration::UntilEndOfTurn));
        assert_eq!(stripped, "creatures it blocked this turn gain flying");

        let (stripped, duration) =
            strip_trailing_duration("creatures you control can't block this combat.");
        assert_eq!(duration, Some(Duration::UntilEndOfCombat));
        assert_eq!(stripped, "creatures you control can't block");
    }

    /// Hostile fixture (review requirement): a `who`-introduced look-back
    /// relative clause followed by a GENUINE outer "until end of turn" duration —
    /// the outer duration must still strip, the guard must NOT over-suppress it.
    #[test]
    fn strip_trailing_duration_who_lookback_plus_genuine_outer_duration() {
        use super::strip_trailing_duration;

        let text = "target creature controlled by a player who lost life this turn gains haste until end of turn.";
        let (stripped, duration) = strip_trailing_duration(text);
        assert_eq!(
            duration,
            Some(Duration::UntilEndOfTurn),
            "the genuine outer 'until end of turn' must still be recognized"
        );
        assert_eq!(
            stripped,
            "target creature controlled by a player who lost life this turn gains haste"
        );
    }

    /// The new delegation must NOT shadow `parse_cda_quantity`: "the number of
    /// …" expressions still route through the CDA-quantity path (the event-
    /// context combinator returns `None` for them).
    #[test]
    fn cda_quantity_returns_none_for_the_result() {
        // Precondition for the "CDA first, event-context fallback" ordering:
        // `parse_cda_quantity` does not classify the bare die-result phrase, so
        // the event-context delegation can safely catch it without shadowing any
        // CDA-handled where-X binding.
        assert_eq!(
            crate::parser::oracle_quantity::parse_cda_quantity("the result"),
            None
        );
    }

    #[test]
    fn where_x_number_of_phrase_not_shadowed_by_event_context() {
        // "the number of creatures you control" is a CDA-quantity object count,
        // not an event-context amount — must not resolve to EventContextAmount.
        let parsed = parse_where_x_quantity_expression("the number of creatures you control");
        assert_ne!(
            parsed,
            Some(QuantityExpr::Ref {
                qty: QuantityRef::EventContextAmount,
            }),
            "the number-of phrase must route through parse_cda_quantity, not the \
             event-context delegation"
        );
    }

    /// CR 107.3i + CR 115.1: a where-X count may depend on objects controlled
    /// by a target player. The shared where-X parser owns that count grammar;
    /// effect-specific parsers only surface the companion target slot.
    #[test]
    fn where_x_number_of_target_player_controlled_type_binds_target_player_count() {
        let parsed =
            parse_where_x_quantity_expression("the number of Islands target opponent controls");
        let Some(QuantityExpr::Ref {
            qty: QuantityRef::ObjectCount { filter },
        }) = parsed
        else {
            panic!("expected target-player object count, got {parsed:?}");
        };
        let TargetFilter::Typed(typed) = filter else {
            panic!("expected typed object count filter, got {filter:?}");
        };
        // CR 109.4: "target opponent controls" now lowers to the opponent-constrained
        // ControllerRef::TargetOpponent (was the looser TargetPlayer).
        assert_eq!(typed.controller, Some(ControllerRef::TargetOpponent));
        assert!(
            typed
                .type_filters
                .contains(&TypeFilter::Subtype("Island".to_string())),
            "expected Island subtype in object-count filter, got {:?}",
            typed.type_filters
        );
    }

    /// CR 107.3i + CR 202.3: the where-X traversal rebinds a `TotalManaValue`
    /// target constraint's `Variable("X")` cap to the die-result
    /// `EventContextAmount` (Ancient Brass Dragon's "where X is the result").
    /// CR 601.2a-b + CR 602.2b: the announce-lock recognizer is a BUILDING BLOCK, so it is
    /// tested across its input range, not on one card. Both wordings name the same
    /// announcement step (602.2b makes activating follow 601.2b-i identically), so one
    /// `alt()` must accept both; anything else must fall through untouched, because a
    /// false positive here would FREEZE a value CR 107.3c says may change while on the
    /// stack.
    #[test]
    fn strip_announce_lock_accepts_both_wordings_and_nothing_else() {
        // SPELL surface (CR 601.2a-b)
        assert_eq!(
            super::strip_announce_lock(
                "the number of Mountains you control as you cast this spell"
            ),
            Some("the number of Mountains you control")
        );
        // ACTIVATED-ABILITY surface (CR 602.2b) — same channel, same combinator
        assert_eq!(
            super::strip_announce_lock(
                "the number of Bobbleheads you control as you activate this ability"
            ),
            Some("the number of Bobbleheads you control")
        );
        // Trailing period + mixed case: the returned slice keeps ORIGINAL case.
        assert_eq!(
            super::strip_announce_lock(
                "the greatest power among creatures you control As You Cast This Spell."
            ),
            Some("the greatest power among creatures you control")
        );

        // NEGATIVE: an UNLOCKED text-defined X (CR 107.3c) must not match — it is a live
        // value and freezing it would be rules-wrong.
        assert_eq!(
            super::strip_announce_lock("the number of creatures you control"),
            None
        );
        // NEGATIVE: a lock-shaped phrase that is not the announce qualifier.
        assert_eq!(
            super::strip_announce_lock("the number of cards you drew as you cast your last spell"),
            None
        );
        // NEGATIVE: the qualifier must TERMINATE the tail (eof), not sit mid-phrase.
        assert_eq!(
            super::strip_announce_lock("X as you cast this spell plus the number of Islands"),
            None
        );
    }

    #[test]
    fn apply_where_x_to_target_constraint_binds_total_mana_value_cap() {
        use crate::types::ability::Comparator;
        use crate::types::game_state_kinds::TargetSelectionConstraint;

        let mut constraint = TargetSelectionConstraint::TotalManaValue {
            comparator: Comparator::LE,
            value: QuantityExpr::Ref {
                qty: QuantityRef::Variable { name: "X".into() },
            },
        };
        let mut unbound = None;
        super::apply_where_x_to_target_constraint(
            &mut constraint,
            WhereXBinding::bare(Some("the result")),
            &mut unbound,
        );
        assert_eq!(
            unbound, None,
            "\"the result\" is representable, so no gap is recorded"
        );
        assert_eq!(
            constraint,
            TargetSelectionConstraint::TotalManaValue {
                comparator: Comparator::LE,
                value: QuantityExpr::Ref {
                    qty: QuantityRef::EventContextAmount,
                },
            }
        );
    }

    #[test]
    fn parse_total_mana_value_target_constraint_preserves_fixed_cap() {
        use crate::types::ability::Comparator;
        use crate::types::game_state_kinds::TargetSelectionConstraint;

        assert_eq!(
            super::parse_total_mana_value_target_constraint(
                "target creature cards with total mana value 6 or less from graveyards"
            ),
            Some(TargetSelectionConstraint::TotalManaValue {
                comparator: Comparator::LE,
                value: QuantityExpr::Fixed { value: 6 },
            })
        );
    }

    #[test]
    fn strip_trailing_where_x_stops_at_following_sentence() {
        let (_, expr) = super::strip_trailing_where_x(crate::parser::oracle_util::TextPair::new(
            "creature card with mana value X or less, where X is 2 plus the sacrificed creature's mana value. Put that card onto the battlefield",
            "creature card with mana value x or less, where x is 2 plus the sacrificed creature's mana value. put that card onto the battlefield",
        ));
        assert_eq!(
            expr.as_deref(),
            Some("2 plus the sacrificed creature's mana value")
        );
    }

    /// Constraints without a quantity bound are left untouched.
    #[test]
    fn apply_where_x_to_target_constraint_leaves_non_quantity_unchanged() {
        use crate::types::game_state_kinds::TargetSelectionConstraint;

        let mut constraint = TargetSelectionConstraint::ObjectControllers {
            relation: SharedQualityRelation::DoesNotShare,
        };
        let mut unbound = None;
        super::apply_where_x_to_target_constraint(
            &mut constraint,
            WhereXBinding::bare(Some("the result")),
            &mut unbound,
        );
        assert_eq!(
            constraint,
            TargetSelectionConstraint::ObjectControllers {
                relation: SharedQualityRelation::DoesNotShare
            }
        );
    }

    #[test]
    fn apply_where_x_quantity_expression_recurses_sum_max_difference_power() {
        fn x_ref() -> QuantityExpr {
            QuantityExpr::Ref {
                qty: QuantityRef::Variable { name: "X".into() },
            }
        }

        let expression = QuantityExpr::Sum {
            exprs: vec![
                x_ref(),
                QuantityExpr::Max {
                    exprs: vec![
                        x_ref(),
                        QuantityExpr::Difference {
                            left: Box::new(x_ref()),
                            right: Box::new(QuantityExpr::Power {
                                base: 2,
                                exponent: Box::new(x_ref()),
                            }),
                        },
                    ],
                },
            ],
        };

        let rewritten = super::apply_where_x_quantity_expression(
            expression,
            WhereXBinding::bare(Some("the result")),
        )
        .expect("\"the result\" is representable, so the bind must succeed");
        let QuantityExpr::Sum { exprs } = rewritten else {
            panic!("expected Sum");
        };
        assert!(
            exprs.iter().all(|expr| !expr.contains_x()),
            "all nested X refs must be rewritten, got {exprs:?}"
        );
        fn has_event_context_amount(expr: &QuantityExpr) -> bool {
            match expr {
                QuantityExpr::Ref {
                    qty: QuantityRef::EventContextAmount,
                } => true,
                QuantityExpr::Offset { inner, .. }
                | QuantityExpr::ClampMin { inner, .. }
                | QuantityExpr::Multiply { inner, .. }
                | QuantityExpr::DivideRounded { inner, .. }
                | QuantityExpr::UpTo { max: inner }
                | QuantityExpr::Power {
                    exponent: inner, ..
                } => has_event_context_amount(inner),
                QuantityExpr::Sum { exprs } | QuantityExpr::Max { exprs } => {
                    exprs.iter().any(has_event_context_amount)
                }
                QuantityExpr::Difference { left, right } => {
                    has_event_context_amount(left) || has_event_context_amount(right)
                }
                QuantityExpr::Fixed { .. } | QuantityExpr::Ref { .. } => false,
            }
        }

        assert!(
            exprs.iter().all(has_event_context_amount),
            "rewritten expression should contain the where-X event amount in every branch: {exprs:?}"
        );
    }

    /// CR 701.20a + CR 107.3i: a reveal count is a `QuantityExpr` slot, so a
    /// trailing "where X is …" binds it exactly as it binds a discard count.
    #[test]
    fn where_x_binds_reveal_cost_count() {
        use crate::types::ability::AbilityCost;
        use crate::types::mana::ManaColor;
        let expression = "the number of cards in your hand";
        let expected = parse_where_x_quantity_expression(expression)
            .expect("the where-X expression is representable");
        let filter =
            TargetFilter::Typed(TypedFilter::card().properties(vec![FilterProp::HasColor {
                color: ManaColor::Red,
            }]));
        let mut cost = AbilityCost::Reveal {
            count: QuantityExpr::Ref {
                qty: QuantityRef::Variable { name: "X".into() },
            },
            filter: Some(filter.clone()),
            shared_quality: None,
        };
        let mut unbound = None;
        super::apply_where_x_to_ability_cost(
            &mut cost,
            WhereXBinding::bare(Some(expression)),
            &mut unbound,
        );
        assert_eq!(unbound, None);
        assert_eq!(
            cost,
            AbilityCost::Reveal {
                count: expected,
                filter: Some(filter),
                shared_quality: None,
            }
        );
    }

    /// CR 115.1 + CR 608.2c: a clause that announces its own "target creature"
    /// supplies the antecedent for a bare demonstrative "that creature's power",
    /// so the magnitude must read the ANNOUNCED TARGET, not the CR 608.2k
    /// cost/trigger referent the context-free phrase lowers to.
    ///
    /// Drives the gate's target axis across the shapes that actually ship: a
    /// creature-typed slot rebinds (Thickest in the Thicket, Soul's Might); a
    /// bare `Any` slot (Minsc & Boo, Timeless Heroes' reflexive "deals X damage
    /// to any target") and a player slot (its "draw X cards" sibling) name no
    /// creature and must keep `CostPaidObject`, which is what makes them still
    /// read the sacrificed creature.
    #[test]
    fn where_x_target_creature_anaphor_rebinds_only_for_a_creature_typed_target() {
        fn put_counter(target: TargetFilter) -> Effect {
            Effect::PutCounter {
                counter_type: CounterType::Plus1Plus1,
                count: QuantityExpr::Ref {
                    qty: QuantityRef::Variable {
                        name: "X".to_string(),
                    },
                },
                target,
            }
        }
        fn bound_count(effect: &Effect) -> &QuantityExpr {
            let Effect::PutCounter { count, .. } = effect else {
                panic!("expected PutCounter");
            };
            count
        }
        fn power(scope: ObjectScope) -> QuantityExpr {
            QuantityExpr::Ref {
                qty: QuantityRef::Power {
                    scope,
                    target_slot: crate::types::ability::PowerTargetSlot::Derived,
                },
            }
        }

        let creature = TargetFilter::Typed(TypedFilter::new(TypeFilter::Creature));
        for (label, target, expected) in [
            ("target creature", creature.clone(), ObjectScope::Target),
            (
                "another target creature",
                TargetFilter::And {
                    filters: vec![
                        creature.clone(),
                        TargetFilter::Not {
                            filter: Box::new(TargetFilter::SelfRef),
                        },
                    ],
                },
                ObjectScope::Target,
            ),
            ("any target", TargetFilter::Any, ObjectScope::CostPaidObject),
            (
                "a player",
                TargetFilter::Controller,
                ObjectScope::CostPaidObject,
            ),
            (
                "the source itself",
                TargetFilter::SelfRef,
                ObjectScope::CostPaidObject,
            ),
        ] {
            let mut effect = put_counter(target);
            super::apply_where_x_effect_expression(
                &mut effect,
                WhereXBinding::bare(Some("that creature's power")),
            );
            assert_eq!(
                bound_count(&effect),
                &power(expected),
                "{label}: demonstrative anaphor bound to the wrong object scope"
            );
        }
    }

    /// CR 613.4c: the same rule on the layer-7 pump magnitude, whose value is a
    /// `PtValue` rather than a bare `QuantityExpr` (Nantuko Mentor: "Target
    /// creature gets +X/+X until end of turn, where X is that creature's
    /// power"). Both halves of the P/T pair must move together.
    #[test]
    fn where_x_target_creature_anaphor_rebinds_pump_magnitude() {
        let mut effect = Effect::Pump {
            power: PtValue::Variable("X".to_string()),
            toughness: PtValue::Variable("X".to_string()),
            target: TargetFilter::Typed(TypedFilter::new(TypeFilter::Creature)),
        };

        super::apply_where_x_effect_expression(
            &mut effect,
            WhereXBinding::bare(Some("that creature's power")),
        );

        let expected = PtValue::Quantity(QuantityExpr::ClampMin {
            inner: Box::new(QuantityExpr::Ref {
                qty: QuantityRef::Power {
                    scope: ObjectScope::Target,
                    target_slot: crate::types::ability::PowerTargetSlot::Derived,
                },
            }),
            minimum: 0,
        });
        let Effect::Pump {
            power, toughness, ..
        } = effect
        else {
            panic!("expected Pump");
        };
        assert_eq!(power, expected, "pump power must read the announced target");
        assert_eq!(
            toughness, expected,
            "pump toughness must read the announced target"
        );
    }

    /// CR 608.2k: the gate's OTHER axis. A participle cost referent ("the
    /// sacrificed creature's power" — Shadowheart, Dark Justiciar) is not the
    /// bare demonstrative, so a creature-typed target slot must NOT drag it onto
    /// the announced target; it stays the cost/trigger referent.
    #[test]
    fn where_x_participle_cost_referent_is_not_rebound_by_a_creature_target() {
        let mut effect = Effect::PutCounter {
            counter_type: CounterType::Plus1Plus1,
            count: QuantityExpr::Ref {
                qty: QuantityRef::Variable {
                    name: "X".to_string(),
                },
            },
            target: TargetFilter::Typed(TypedFilter::new(TypeFilter::Creature)),
        };

        super::apply_where_x_effect_expression(
            &mut effect,
            WhereXBinding::bare(Some("the sacrificed creature's power")),
        );

        let Effect::PutCounter { count, .. } = effect else {
            panic!("expected PutCounter");
        };
        assert_eq!(
            count,
            QuantityExpr::Ref {
                qty: QuantityRef::Power {
                    scope: ObjectScope::CostPaidObject,
                    target_slot: crate::types::ability::PowerTargetSlot::Derived,
                },
            },
            "a participle cost referent must keep the CR 608.2k scope"
        );
    }

    #[test]
    fn apply_where_x_effect_expression_rewrites_token_count_and_pt() {
        let mut effect = Effect::Token {
            name: "Ooze".to_string(),
            power: PtValue::Variable("X".to_string()),
            toughness: PtValue::Variable("X".to_string()),
            types: vec!["Creature".to_string(), "Ooze".to_string()],
            colors: vec![],
            keywords: vec![],
            tapped: false,
            count: QuantityExpr::Ref {
                qty: QuantityRef::Variable {
                    name: "X".to_string(),
                },
            },
            owner: TargetFilter::Controller,
            attach_to: None,
            enters_attacking: false,
            attack_destination: crate::types::ability::TokenAttackDestination::ControllerChooses,
            enters_blocking: None,
            supertypes: vec![],
            static_abilities: vec![],
            enter_with_counters: vec![],
            additional_members: Vec::new(),
        };

        super::apply_where_x_effect_expression(
            &mut effect,
            WhereXBinding::bare(Some("that spell's mana value")),
        );

        let expected = QuantityExpr::Ref {
            qty: QuantityRef::ObjectManaValue {
                scope: ObjectScope::EventSource,
            },
        };
        let Effect::Token {
            count,
            power,
            toughness,
            ..
        } = effect
        else {
            panic!("expected Token");
        };
        assert_eq!(count, expected.clone(), "token count must bind where-X");
        assert_eq!(
            power,
            PtValue::Quantity(expected.clone()),
            "token power must bind where-X"
        );
        assert_eq!(
            toughness,
            PtValue::Quantity(expected),
            "token toughness must bind where-X"
        );
    }

    #[test]
    fn where_x_rewrites_grant_trigger_execute_for_emergent_woodwurm() {
        fn x_ref() -> QuantityExpr {
            QuantityExpr::Ref {
                qty: QuantityRef::Variable { name: "X".into() },
            }
        }

        let mut effect = Effect::GenericEffect {
            static_abilities: vec![StaticDefinition::continuous().modifications(vec![
                ContinuousModification::GrantTrigger {
                    trigger: Box::new(TriggerDefinition::new(TriggerMode::Attacks).execute(
                        AbilityDefinition::new(
                            AbilityKind::Spell,
                            Effect::Dig {
                                player: TargetFilter::Controller,
                                count: x_ref(),
                                destination: Some(Zone::Battlefield),
                                keep_count: Some(1),
                                keep_count_expr: None,
                                up_to: true,
                                filter: TargetFilter::Typed(
                                    TypedFilter::new(TypeFilter::Permanent).properties(vec![
                                        FilterProp::Cmc {
                                            comparator: Comparator::LE,
                                            value: x_ref(),
                                        },
                                    ]),
                                ),
                                rest_destination: Some(Zone::Library),
                                rest_remainder: crate::types::ability::DigRestRemainder::Route,
                                rest_split_top_count: None,
                                rest_order: crate::types::ability::DigRestOrder::Preserve,
                                reveal: true,
                                enter_tapped: false,
                                enters_attacking: false,
                                source: DigSource::Library,
                                enter_with_counters: vec![],
                                second_keep: None,
                            },
                        ),
                    )),
                },
            ])],
            duration: Some(Duration::UntilEndOfTurn),
            target: None,
            end_cost: None,
        };

        super::apply_where_x_effect_expression(&mut effect, WhereXBinding::bare(Some("its power")));

        let Effect::GenericEffect {
            static_abilities, ..
        } = effect
        else {
            panic!("expected GenericEffect");
        };
        let [static_def] = static_abilities.as_slice() else {
            panic!("expected one static definition, got {static_abilities:?}");
        };
        let [ContinuousModification::GrantTrigger { trigger }] =
            static_def.modifications.as_slice()
        else {
            panic!(
                "expected one GrantTrigger, got {:?}",
                static_def.modifications
            );
        };
        let execute = trigger.execute.as_ref().expect("grant trigger execute");
        let Effect::Dig { count, filter, .. } = execute.effect.as_ref() else {
            panic!("expected Dig execute, got {:?}", execute.effect);
        };
        assert!(
            !count.contains_x(),
            "Dig count must bind where-X: {count:?}"
        );
        let TargetFilter::Typed(typed) = filter else {
            panic!("expected typed Dig filter, got {filter:?}");
        };
        let Some(FilterProp::Cmc { value, .. }) = typed
            .properties
            .iter()
            .find(|prop| matches!(prop, FilterProp::Cmc { .. }))
        else {
            panic!("expected Cmc filter property, got {:?}", typed.properties);
        };
        assert!(
            !value.contains_x(),
            "Dig filter Cmc must bind where-X: {value:?}"
        );
    }

    /// Issue #1375 — CR 608.2c + CR 115.10a + CR 202.3: "where X is that card's
    /// mana value" is an anaphoric reference to a card revealed by an earlier
    /// instruction in the same ability (Twilight Prophet, Erratic Mutation, …),
    /// NOT a target (CR 115.10a — no "target" word). It must bind to
    /// `ObjectScope::Demonstrative` (resolved via `effect_context_object`), not
    /// `Target` (which reads the empty target slot and yields 0). Reverting the
    /// guard makes this bind `Target` — the failing assertion below.
    #[test]
    fn where_x_that_cards_mana_value_binds_demonstrative() {
        assert_eq!(
            parse_where_x_quantity_expression("that card's mana value"),
            Some(QuantityExpr::Ref {
                qty: QuantityRef::ObjectManaValue {
                    scope: ObjectScope::Demonstrative,
                },
            })
        );
        // CR 202.3 synonym: "converted mana cost" routes identically.
        assert_eq!(
            parse_where_x_quantity_expression("that card's converted mana cost"),
            Some(QuantityExpr::Ref {
                qty: QuantityRef::ObjectManaValue {
                    scope: ObjectScope::Demonstrative,
                },
            })
        );
        // Trailing sentence punctuation must resolve identically — the guard
        // matches the trimmed phrase, so the demonstrative binding must be built
        // from the trimmed text, not the raw "that card's mana value." input.
        assert_eq!(
            parse_where_x_quantity_expression("that card's mana value."),
            Some(QuantityExpr::Ref {
                qty: QuantityRef::ObjectManaValue {
                    scope: ObjectScope::Demonstrative,
                },
            })
        );
    }

    /// G2 no-regression — "that spell's mana value" in the SAME where-X path
    /// must stay on its current `EventSource` binding (Draining Whelk / Spell
    /// Swindle class). The "that card's MV" guard matches only the literal
    /// `card` possessive, never `spell`, so `parse_event_context_quantity`
    /// (which would emit `Demonstrative` for "that spell's") is never consulted
    /// for spells.
    #[test]
    fn where_x_that_spells_mana_value_stays_event_source() {
        assert_eq!(
            parse_where_x_quantity_expression("that spell's mana value"),
            Some(QuantityExpr::Ref {
                qty: QuantityRef::ObjectManaValue {
                    scope: ObjectScope::EventSource,
                },
            })
        );
    }

    /// G1 safety proof — "that creature's mana value" (targeted where-X cards
    /// like Feeding Grounds / Living Armor) must stay `Target`. The guard
    /// deliberately excludes `creature`/`permanent`/`planeswalker` because those
    /// are correctly the targeted object in these bindings; flipping them to
    /// Demonstrative would regress those cards to 0.
    #[test]
    fn where_x_that_creatures_mana_value_stays_target() {
        assert_eq!(
            parse_where_x_quantity_expression("that creature's mana value"),
            Some(QuantityExpr::Ref {
                qty: QuantityRef::ObjectManaValue {
                    scope: ObjectScope::Target,
                },
            })
        );
        assert_eq!(
            parse_where_x_quantity_expression("that permanent's mana value"),
            Some(QuantityExpr::Ref {
                qty: QuantityRef::ObjectManaValue {
                    scope: ObjectScope::Target,
                },
            })
        );
    }

    /// Issue #1375 full-card — Twilight Prophet's real Oracle text. BOTH the
    /// upkeep trigger's `LoseLife.amount` and `GainLife.amount` must bind
    /// `ObjectManaValue { scope: Demonstrative }` (was `Target` → 0/0 drain).
    #[test]
    fn twilight_prophet_upkeep_drains_bind_demonstrative_mana_value() {
        use crate::types::ability::Effect;

        let parsed = crate::parser::oracle::parse_oracle_text(
            "Ascend (If you control ten or more permanents, you get the city's blessing for the rest of the game.)\nAt the beginning of your upkeep, if you have the city's blessing, reveal the top card of your library and put it into your hand. Each opponent loses X life and you gain X life, where X is that card's mana value.",
            "Twilight Prophet",
            &["Ascend".to_string()],
            &["Creature".to_string()],
            &["Vampire".to_string(), "Cleric".to_string()],
        );

        // Walk the upkeep trigger's execute chain, collecting every LoseLife /
        // GainLife amount. (test-only tree walk over parsed AbilityDefinitions —
        // not parser dispatch.)
        fn collect_life_amounts(
            def: &crate::types::ability::AbilityDefinition,
            lose: &mut Vec<QuantityExpr>,
            gain: &mut Vec<QuantityExpr>,
        ) {
            match &*def.effect {
                Effect::LoseLife { amount, .. } => lose.push(amount.clone()),
                Effect::GainLife { amount, .. } => gain.push(amount.clone()),
                _ => {}
            }
            if let Some(sub) = def.sub_ability.as_ref() {
                collect_life_amounts(sub, lose, gain);
            }
        }

        let mut lose = Vec::new();
        let mut gain = Vec::new();
        for trigger in &parsed.triggers {
            if let Some(exec) = trigger.execute.as_ref() {
                collect_life_amounts(exec, &mut lose, &mut gain);
            }
        }

        let demonstrative_mv = QuantityExpr::Ref {
            qty: QuantityRef::ObjectManaValue {
                scope: ObjectScope::Demonstrative,
            },
        };
        assert!(
            lose.contains(&demonstrative_mv),
            "each-opponent LoseLife.amount must bind Demonstrative mana value, got {lose:?}"
        );
        assert!(
            gain.contains(&demonstrative_mv),
            "you-gain GainLife.amount must bind Demonstrative mana value, got {gain:?}"
        );
    }

    fn power(scope: ObjectScope) -> QuantityExpr {
        QuantityExpr::Ref {
            qty: QuantityRef::Power {
                scope,
                target_slot: crate::types::ability::PowerTargetSlot::Derived,
            },
        }
    }

    fn event_object_rung() -> crate::parser::oracle_ir::context::PlayerAntecedents {
        crate::parser::oracle_ir::context::PlayerAntecedents {
            characteristic_pronoun_owner: Some(ObjectScope::EventSource),
            ..Default::default()
        }
    }

    /// CR 608.2k: the antecedent-threaded where-X entry reads the set's
    /// characteristic rung as the owner of a possessive pronoun, bare or
    /// composed; an explicit self-reference and an empty set keep `Source`.
    #[test]
    fn where_x_antecedent_rung_binds_pronoun_characteristic() {
        use super::parse_where_x_quantity_expression_with_antecedents as with_antecedents;
        let rung = event_object_rung();
        assert_eq!(
            with_antecedents("its power", &rung),
            Some(power(ObjectScope::EventSource))
        );
        assert_eq!(
            with_antecedents("twice its power", &rung),
            Some(QuantityExpr::Multiply {
                factor: 2,
                inner: Box::new(power(ObjectScope::EventSource)),
            })
        );
        assert_eq!(
            with_antecedents("its toughness", &rung),
            Some(QuantityExpr::Ref {
                qty: QuantityRef::Toughness {
                    scope: ObjectScope::EventSource,
                },
            })
        );
        assert_eq!(
            with_antecedents("~'s power", &rung),
            Some(power(ObjectScope::Source))
        );
        assert_eq!(
            with_antecedents("its power", &Default::default()),
            Some(power(ObjectScope::Source))
        );
    }

    /// CR 107.1b + CR 613.4c: every X feeding a signed P/T adjustment is clamped
    /// at zero, whatever bound it; a count slot keeps the bare reading.
    #[test]
    fn where_x_pt_adjustment_clamps_every_x() {
        use crate::types::ability::PtValue;
        let clamp = |inner: QuantityExpr| QuantityExpr::ClampMin {
            inner: Box::new(inner),
            minimum: 0,
        };
        let rung = event_object_rung();
        let clamped = clamp(power(ObjectScope::EventSource));
        let adjustment = WhereXBinding::new(Some("its power"), &rung).as_pt_adjustment();
        assert_eq!(
            adjustment.resolve_quantity("its power"),
            Some(clamped.clone())
        );
        assert_eq!(
            super::apply_where_x_expression(PtValue::Variable("-X".to_string()), adjustment),
            Some(PtValue::Quantity(QuantityExpr::Multiply {
                factor: -1,
                inner: Box::new(clamped.clone()),
            }))
        );

        // A count slot keeps the bare reading: its handler clamps itself.
        assert_eq!(
            WhereXBinding::new(Some("its power"), &rung).resolve_quantity("its power"),
            Some(power(ObjectScope::EventSource))
        );
        let empty = Default::default();
        assert_eq!(
            WhereXBinding::new(Some("its power"), &empty)
                .as_pt_adjustment()
                .resolve_quantity("its power"),
            Some(clamp(power(ObjectScope::Source)))
        );
        let creatures = WhereXBinding::new(Some("the number of creatures you control"), &rung)
            .as_pt_adjustment()
            .resolve_quantity("the number of creatures you control");
        assert!(
            matches!(
                &creatures,
                Some(QuantityExpr::ClampMin { inner, minimum: 0 })
                    if matches!(**inner, QuantityExpr::Ref { qty: QuantityRef::ObjectCount { .. } })
            ),
            "{creatures:?}"
        );
        assert_eq!(
            WhereXBinding::new(Some("~'s power"), &rung)
                .as_pt_adjustment()
                .resolve_quantity("~'s power"),
            Some(clamp(power(ObjectScope::Source)))
        );
        // An already-floored X is not wrapped twice.
        assert_eq!(WhereXSlot::PtAdjustment.bind(clamped.clone()), clamped);
    }

    /// CR 613.4c + CR 107.1b + CR 608.2k: the pump-clause consumer marks its X
    /// as a signed adjustment, so every reading is clamped at zero; under a
    /// trigger subject "its power" reads the event object, while an explicit
    /// self-reference ("~'s power") and a context-free clause read `Source`.
    #[test]
    fn where_x_pump_clause_marks_signed_adjustment_under_event_subject() {
        use crate::parser::oracle_ir::context::ParseContext;
        use crate::types::ability::PtValue;
        let event_subject = ParseContext {
            subject: Some(TargetFilter::Typed(TypedFilter::creature())),
            ..Default::default()
        };
        let pump = |text: &str, ctx: &ParseContext| {
            let (power, toughness, _) = super::parse_pump_clause_with_context(text, ctx)
                .unwrap_or_else(|| panic!("{text} must lower"));
            assert_eq!(power, toughness, "{text}");
            power
        };
        assert_eq!(
            pump(
                "gets +X/+X until end of turn, where X is its power",
                &event_subject
            ),
            PtValue::Quantity(QuantityExpr::ClampMin {
                inner: Box::new(power(ObjectScope::EventSource)),
                minimum: 0,
            })
        );
        assert_eq!(
            pump(
                "gets +X/+X until end of turn, where X is ~'s power",
                &event_subject
            ),
            PtValue::Quantity(QuantityExpr::ClampMin {
                inner: Box::new(power(ObjectScope::Source)),
                minimum: 0,
            })
        );
        assert_eq!(
            pump(
                "gets +X/+X until end of turn, where X is its power",
                &ParseContext::default()
            ),
            PtValue::Quantity(QuantityExpr::ClampMin {
                inner: Box::new(power(ObjectScope::Source)),
                minimum: 0,
            })
        );
    }
}

#[cfg(test)]
mod search_subject_publisher_tests {
    use super::*;

    /// SHAPE — CR 701.20a: choosing an unrevealed search result does not
    /// publish a revealed subject for the following type condition.
    #[test]
    fn only_revealing_library_searches_publish_a_revealed_subject() {
        for (oracle, expected) in [
            ("Search your library for a card.", false),
            ("Search your library for a card and reveal it.", true),
        ] {
            let search =
                crate::parser::oracle_effect::parse_effect_chain(oracle, AbilityKind::Spell);
            assert!(
                matches!(search.effect.as_ref(), Effect::SearchLibrary { reveal, .. } if *reveal == expected)
            );
            assert_eq!(effect_publishes_revealed_subject(&search.effect), expected);
        }
    }
}

#[cfg(test)]
mod token_anaphor_rewrite_tests {
    use super::*;

    /// CR 608.2c + CR 611.2c: Token-anaphor lowering must rebind the outer
    /// `GenericEffect.target` even when the granted static's own `affected`
    /// filter intentionally names a different object set. This is the
    /// quoted-static shape: the token receives the static ability, and that
    /// static ability affects another class of objects.
    #[test]
    fn generic_effect_rewrites_outer_target_without_inner_affected_rewrite() {
        let mut effect = Effect::GenericEffect {
            static_abilities: vec![StaticDefinition::continuous()
                .affected(TargetFilter::Typed(TypedFilter::creature()))
                .modifications(vec![ContinuousModification::GrantStaticAbility {
                    definition: Box::new(
                        StaticDefinition::continuous()
                            .affected(TargetFilter::Typed(TypedFilter::creature()))
                            .modifications(vec![ContinuousModification::AddPower { value: 1 }]),
                    ),
                }])],
            duration: None,
            target: Some(TargetFilter::ParentTarget),
            end_cost: None,
        };

        rewrite_parent_target_to_last_created(&mut effect, false);

        match effect {
            Effect::GenericEffect {
                static_abilities,
                duration,
                target,
                end_cost: _,
            } => {
                assert_eq!(target, Some(TargetFilter::LastCreated));
                assert_eq!(duration, Some(Duration::Permanent));
                assert!(
                    matches!(static_abilities[0].affected, Some(TargetFilter::Typed(_))),
                    "inner affected filter must stay on the granted static's object set"
                );
            }
            other => panic!("expected GenericEffect, got {other:?}"),
        }
    }

    /// CR 508.4: "create two of those tokens" rebuilds the antecedent token
    /// with the new count and keeps the defender the antecedent named.
    #[test]
    fn those_tokens_rewrite_keeps_the_antecedent_attack_destination() {
        use crate::types::ability::{NamedDefenderScope, TokenAttackDestination};

        let destination = TokenAttackDestination::Player {
            player: ControllerRef::DefendingPlayer {
                reading: AttackRelationReading::Current,
            },
            scope: NamedDefenderScope::Player,
        };
        let antecedent = Effect::Token {
            name: "Goblin".to_string(),
            power: PtValue::Fixed(1),
            toughness: PtValue::Fixed(1),
            types: vec!["Creature".to_string(), "Goblin".to_string()],
            colors: Vec::new(),
            keywords: Vec::new(),
            tapped: true,
            count: QuantityExpr::Fixed { value: 1 },
            owner: TargetFilter::Controller,
            attach_to: None,
            enters_attacking: true,
            attack_destination: destination.clone(),
            enters_blocking: None,
            supertypes: Vec::new(),
            static_abilities: Vec::new(),
            enter_with_counters: Vec::new(),
            additional_members: Vec::new(),
        };
        let mut cur = Effect::unimplemented("create", "create two of those tokens");
        rewrite_those_tokens_from_antecedent(&mut cur, &antecedent);
        let Effect::Token {
            count,
            attack_destination,
            ..
        } = cur
        else {
            panic!("the rewrite builds a Token, got {cur:?}");
        };
        assert_eq!(
            count,
            QuantityExpr::Fixed { value: 2 },
            "reach guard: the rewrite ran"
        );
        assert_eq!(attack_destination, destination);
    }

    /// CR 508.4: the same rewrite over a copy-token antecedent.
    #[test]
    fn those_tokens_rewrite_keeps_the_copy_antecedent_attack_destination() {
        use crate::types::ability::{NamedDefenderScope, TokenAttackDestination};

        let destination = TokenAttackDestination::Player {
            player: ControllerRef::DefendingPlayer {
                reading: AttackRelationReading::Current,
            },
            scope: NamedDefenderScope::Player,
        };
        let antecedent = Effect::CopyTokenOf {
            target: TargetFilter::ParentTarget,
            owner: TargetFilter::Controller,
            source_filter: None,
            enters_attacking: true,
            attack_destination: destination.clone(),
            tapped: true,
            count: QuantityExpr::Fixed { value: 1 },
            extra_keywords: Vec::new(),
            additional_modifications: Vec::new(),
        };
        let mut cur = Effect::unimplemented("create", "create two of those tokens");
        rewrite_those_tokens_from_antecedent(&mut cur, &antecedent);
        let Effect::CopyTokenOf {
            count,
            attack_destination,
            ..
        } = cur
        else {
            panic!("the rewrite builds a CopyTokenOf, got {cur:?}");
        };
        assert_eq!(
            count,
            QuantityExpr::Fixed { value: 2 },
            "reach guard: the rewrite ran"
        );
        assert_eq!(attack_destination, destination);
    }

    /// `Attach { SelfRef onto ParentTarget }`: "… attached to it".
    fn attach_to_parent() -> AbilityDefinition {
        use crate::types::ability::{AttachCardinality, AttachSelection};
        AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Attach {
                attachment: TargetFilter::SelfRef,
                target: TargetFilter::ParentTarget,
                selection: AttachSelection::AtResolution {
                    count: AttachCardinality::One,
                },
            },
        )
    }

    fn attach_host(def: &AbilityDefinition) -> &TargetFilter {
        match &*def.effect {
            Effect::Attach { target, .. } => target,
            other => panic!("expected Attach, got {other:?}"),
        }
    }

    /// CR 608.2c: the post-token pass skips a def whose `repeat_for`
    /// iterates a published population, sub chain included, and only that
    /// def. Synthetic defs [Token, D1, D2]: D1 repeats over `repeat_for` with
    /// an `Attach { SelfRef, ParentTarget }` sub, D2 is the same `Attach`
    /// after it. The Token def is Liberated Livestock's Cat clause, parsed.
    /// No printed card has a population consumer followed by
    /// another token-anaphor def; the nearest printed cards are Liberated
    /// Livestock and Dack Fayden, Helping Hand.
    #[test]
    fn population_consumer_survives_the_post_token_pass() {
        let token = crate::parser::oracle_effect::parse_effect_chain(
            "Create a 1/1 white Cat creature token with lifelink.",
            AbilityKind::Spell,
        );
        assert!(matches!(&*token.effect, Effect::Token { .. }));
        let run = |repeat_for: QuantityExpr| -> Vec<AbilityDefinition> {
            let mut consumer = AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::unimplemented("consumer", "the consumer's own effect"),
            );
            consumer.repeat_for = Some(repeat_for);
            consumer.sub_ability = Some(Box::new(attach_to_parent()));
            let mut defs = vec![token.clone(), consumer, attach_to_parent()];
            resolve_populated_token_anaphors(&mut defs);
            defs
        };
        let population = QuantityExpr::Ref {
            qty: QuantityRef::ObjectCount {
                filter: TargetFilter::reveal_population_on_battlefield(
                    crate::types::identifiers::TrackedSetId(0),
                ),
            },
        };
        let tracked_set_size = QuantityExpr::Ref {
            qty: QuantityRef::TrackedSetSize,
        };
        for repeat_for in [population, tracked_set_size] {
            let defs = run(repeat_for.clone());
            assert_eq!(
                attach_host(defs[1].sub_ability.as_deref().expect("the sub")),
                &TargetFilter::ParentTarget,
                "{repeat_for:?}: the consumer's member host survives"
            );
            assert_eq!(
                attach_host(&defs[2]),
                &TargetFilter::LastCreated,
                "{repeat_for:?}: the def after the consumer is still rewritten"
            );
        }
        // Reach guard: a fixed repeat is not a population, so the Attach arm
        // rewrites the same shape.
        let fixed = run(QuantityExpr::Fixed { value: 2 });
        assert_eq!(
            attach_host(fixed[1].sub_ability.as_deref().expect("the sub")),
            &TargetFilter::LastCreated
        );
    }
}

#[cfg(test)]
mod strip_optional_effect_prefix_tests {
    use super::strip_optional_effect_prefix;

    #[test]
    fn choose_new_targets_is_not_generic_optional() {
        let text = "you may choose new targets for target spell or ability";
        let (is_optional, _, _, rest) = strip_optional_effect_prefix(text);
        assert!(
            !is_optional,
            "retarget clauses must keep the full surface form"
        );
        assert_eq!(rest, text);
    }

    #[test]
    fn generic_you_may_still_strips() {
        let (is_optional, _, _, rest) = strip_optional_effect_prefix("you may draw a card");
        assert!(is_optional);
        assert_eq!(rest, "draw a card");
    }

    #[test]
    fn beseech_style_you_may_cast_still_strips() {
        let (is_optional, _, _, rest) = strip_optional_effect_prefix(
            "you may cast the exiled card without paying its mana cost",
        );
        assert!(is_optional);
        assert_eq!(rest, "cast the exiled card without paying its mana cost");
    }
}

/// DynQty subgroup D — "[once] for each ⟨player-set⟩" lift for fieldless Investigate.
/// Building-block tests for the shared split refactor (byte-identity), the player-set
/// lift helper, and the wrapper-vs-`_ref` non-domination guard.
#[cfg(test)]
mod dq_d_player_set_lift_tests {
    use super::{
        for_each_repeatable_repeat_for, strip_for_each_repeat_suffix, strip_player_scope_subject,
    };
    use crate::parser::oracle_nom::quantity::parse_for_each_clause_ref;
    use crate::types::ability::{MultiTargetSpec, PlayerFilter, QuantityExpr, QuantityRef};

    // Matrix #3 — the shared `split_for_each_suffix` refactor is byte-identical:
    // each input yields the SAME `(Option<QuantityExpr>, String)` as pre-refactor.
    // Reverting to a byte-changing split (or admitting `PlayerCount` into the gate)
    // flips one of these assertions.
    #[test]
    fn strip_for_each_repeat_suffix_byte_identity_corpus() {
        // (a) CommanderCast "for each" lift is preserved.
        let (qty, base) = strip_for_each_repeat_suffix(
            "copy it for each time you've cast your commander from the command zone this game",
        );
        assert!(
            matches!(
                qty,
                Some(QuantityExpr::Ref {
                    qty: QuantityRef::CommanderCastFromCommandZoneCount
                })
            ),
            "CommanderCast lift must survive the refactor: {qty:?}"
        );
        assert_eq!(base, "copy it");

        // (b) Thousand-Year Storm's trigger-bound history is lifted by the
        // CopySpell seam and keeps the triggering-spell boundary typed.
        let (qty, base) = strip_for_each_repeat_suffix(
            "copy it for each other instant and sorcery spell you've cast before it this turn",
        );
        assert!(
            matches!(
                qty,
                Some(QuantityExpr::Ref {
                    qty: QuantityRef::SpellsCastBeforeTriggeringSpell { .. }
                })
            ),
            "trigger-bound spell history must be lifted for CopySpell: {qty:?}"
        );
        assert_eq!(base, "copy it");

        // (c) a player-set for-each is REJECTED by this gate (routes through the
        // fieldless-Investigate seam instead) → `(None, <full text>)`.
        let input = "investigate for each opponent who lost life this turn";
        let (qty, base) = strip_for_each_repeat_suffix(input);
        assert!(
            qty.is_none(),
            "PlayerCount must not be lifted here: {qty:?}"
        );
        assert_eq!(base, input);

        // (d) the Zada distinct-copy ObjectCount lift is preserved: strip lifts
        // "other creature you control that the spell could target" to an
        // `ObjectCount{CouldBeTargetedByTriggeringSpell}` and returns the base "copy
        // that spell". Byte-identical to the pre-refactor `_ref + eof` path, and proves
        // the new player-set routing did not disturb the CopySpell/Zada gate.
        let (qty, base) = strip_for_each_repeat_suffix(
            "copy that spell for each other creature you control that the spell could target",
        );
        assert!(
            matches!(
                qty,
                Some(QuantityExpr::Ref {
                    qty: QuantityRef::ObjectCount { .. }
                })
            ),
            "Zada ObjectCount lift must survive the refactor: {qty:?}"
        );
        assert_eq!(base, "copy that spell");

        // (e) no "for each" suffix at all → unchanged passthrough.
        let (qty, base) = strip_for_each_repeat_suffix("draw a card");
        assert!(qty.is_none());
        assert_eq!(base, "draw a card");
    }

    // Matrix #4 — the repeatable member-count lift helper (widened: player-set OR object-set).
    #[test]
    fn for_each_repeatable_repeat_for_lifts_any_repeatable_count() {
        // Teysa: OpponentLostLife → PlayerCount.
        let teysa =
            for_each_repeatable_repeat_for("investigate for each opponent who lost life this turn");
        assert!(
            matches!(
                teysa,
                Some(QuantityExpr::Ref {
                    qty: QuantityRef::PlayerCount {
                        filter: PlayerFilter::OpponentLostLife
                    }
                })
            ),
            "Teysa must lift OpponentLostLife: {teysa:?}"
        );

        // Wojek: PlayerAttribute (comparative hand size). REVERT PROBE: switching the
        // helper body from the `parse_for_each_clause` wrapper to `parse_for_each_clause_ref`
        // makes THIS case return `None` (the `_ref` alt has no PlayerAttribute arm) —
        // that is the wrapper-vs-`_ref` guard.
        let wojek = for_each_repeatable_repeat_for(
            "investigate once for each opponent who has more cards in hand than you",
        );
        assert!(
            matches!(
                wojek,
                Some(QuantityExpr::Ref {
                    qty: QuantityRef::PlayerCount {
                        filter: PlayerFilter::PlayerAttribute { .. }
                    }
                })
            ),
            "Wojek must lift PlayerAttribute via the wrapper: {wojek:?}"
        );

        // Object for-each now DOES lift (parameterized gate-widen). "attacking creature
        // you control" is an already-supported typed filter (needs no Gap A / FilterProp::
        // Goaded), so the widened helper lifts it to `ObjectCount`. REVERT PROBE: narrowing
        // the gate back to `PlayerCount`-only flips this assertion to None.
        let object_lift =
            for_each_repeatable_repeat_for("investigate for each attacking creature you control");
        assert!(
            matches!(
                object_lift,
                Some(QuantityExpr::Ref {
                    qty: QuantityRef::ObjectCount { .. }
                })
            ),
            "object for-each must now lift to ObjectCount: {object_lift:?}"
        );

        // Amount-ref for-each is NOT lifted (fail-closed member-count restriction).
        // Tamiyo Meets the Story Circle's "investigate twice for each card discarded this
        // way" parses the tail to a contextual `FilteredTrackedSetSize`, NOT a member
        // count. Lifting it would silently drop the leading "twice" Fixed multiplier
        // (N Clues instead of 2×N — CR 701.16a). REVERT PROBE: broadening the body back to
        // `parse_for_each_clause(&tail).map(...)` makes this return `Some` and FAILS.
        assert!(
            for_each_repeatable_repeat_for("investigate twice for each card discarded this way")
                .is_none(),
            "a contextual amount-ref (FilteredTrackedSetSize) must NOT be lifted"
        );

        // No "for each" suffix → None.
        assert!(for_each_repeatable_repeat_for("investigate").is_none());
    }

    // Matrix #2 — non-domination: the bare `_ref` combinator does NOT consume Wojek's
    // comparative tail. This is why the helper MUST use the wrapper (which reaches the
    // `oracle_quantity` PlayerAttribute producer). If `_ref` DID consume this to empty,
    // matrix #4/#6's discriminator would be vacuous.
    #[test]
    fn parse_for_each_clause_ref_does_not_dominate_comparative_hand_size() {
        let tail = "opponent who has more cards in hand than you";
        match parse_for_each_clause_ref(tail) {
            Err(_) => {} // rejected outright — non-dominating
            Ok((rest, _)) => assert!(
                !rest.is_empty(),
                "_ref must NOT consume the comparative tail to empty (would make the \
                 wrapper's `rest.is_empty()` gate fire): rest={rest:?}"
            ),
        }
    }

    // ─────────────────────────────────────────────────────────────────────
    // CR 601.2c + CR 115.4 — the "to each of ⟨cardinality⟩ ⟨noun⟩" matrix.
    // ─────────────────────────────────────────────────────────────────────

    fn x_expr() -> QuantityExpr {
        QuantityExpr::Ref {
            qty: QuantityRef::Variable {
                name: "X".to_string(),
            },
        }
    }

    fn fixed(n: i32) -> QuantityExpr {
        QuantityExpr::Fixed { value: n }
    }

    /// Claim 1 — all six cells of the cardinality × noun matrix parse, plus the
    /// X-count and larger-literal leaves.
    ///
    /// CR 601.2c (announced count) × CR 115.4 (bare-plural damage target class)
    /// / CR 115.1a (typed target).
    #[test]
    fn parse_each_of_target_distribution_covers_the_full_cardinality_noun_matrix() {
        use super::{parse_each_of_target_distribution, EachOfTargetNoun};

        // Cell 1 — bounded × bare plural. REGRESSION: Prismari Charm, Storm of Steel.
        // ORDERING GUARD (load-bearing): this must be `fixed(1, 2)` with an EMPTY
        // remainder, NOT `exact(1)` with remainder "or two targets". If the exact
        // arm ever wins here, "one or two targets" silently becomes a one-target
        // spell.
        assert_eq!(
            parse_each_of_target_distribution("one or two targets"),
            Some((
                MultiTargetSpec::fixed(1, 2),
                EachOfTargetNoun::AnyTargets,
                ""
            )),
            "bounded × bare-plural must win over the exact arm's leading \"one\""
        );

        // Cell 2 — bounded × typed (new leaf). The noun is NOT consumed.
        assert_eq!(
            parse_each_of_target_distribution("one or two target creatures"),
            Some((
                MultiTargetSpec::fixed(1, 2),
                EachOfTargetNoun::Typed,
                "target creatures"
            ))
        );

        // Cells 1b / 2b — the SECOND `BOUNDED_TARGET_CARDINALITIES` member.
        // `parse_bounded_target_cardinality` composes its noun off that shared
        // const, so both entries must be exercised or the second can regress (or
        // be shadowed by the exact arm) without a matrix failure. Same ordering
        // guard as cell 1: `fixed(1, 3)`, never `exact(1)` with a stranded
        // remainder.
        assert_eq!(
            parse_each_of_target_distribution("one, two, or three targets"),
            Some((
                MultiTargetSpec::fixed(1, 3),
                EachOfTargetNoun::AnyTargets,
                ""
            )),
            "the three-target bounded stem must win over the exact arm's leading \"one\""
        );
        assert_eq!(
            parse_each_of_target_distribution("one, two, or three target creatures"),
            Some((
                MultiTargetSpec::fixed(1, 3),
                EachOfTargetNoun::Typed,
                "target creatures"
            ))
        );

        // Cell 3 — optional × bare plural (new leaf). NEW: Shower of Coals,
        // Jaya's Immolating Inferno, Myojin of Roaring Blades.
        assert_eq!(
            parse_each_of_target_distribution("up to three targets"),
            Some((
                MultiTargetSpec::up_to(fixed(3)),
                EachOfTargetNoun::AnyTargets,
                ""
            ))
        );

        // Cell 4 — optional × typed. REGRESSION: Dual Shot, Wrap in Flames.
        assert_eq!(
            parse_each_of_target_distribution("up to two target creatures"),
            Some((
                MultiTargetSpec::up_to(fixed(2)),
                EachOfTargetNoun::Typed,
                "target creatures"
            ))
        );

        // Cell 5 — exact × bare plural (new leaf). NEW: Furious Reprisal,
        // Pinnacle of Rage.
        assert_eq!(
            parse_each_of_target_distribution("two targets"),
            Some((
                MultiTargetSpec::exact(fixed(2)),
                EachOfTargetNoun::AnyTargets,
                ""
            ))
        );

        // Cell 5b — exact × bare plural, X count. NEW: Firestorm, Meteor Blast.
        assert_eq!(
            parse_each_of_target_distribution("x targets"),
            Some((
                MultiTargetSpec::exact(x_expr()),
                EachOfTargetNoun::AnyTargets,
                ""
            ))
        );

        // Cell 6 — exact × typed (new leaf). NEW: Jagged Lightning, Swelter,
        // Twinstrike.
        assert_eq!(
            parse_each_of_target_distribution("two target creatures"),
            Some((
                MultiTargetSpec::exact(fixed(2)),
                EachOfTargetNoun::Typed,
                "target creatures"
            ))
        );

        // Cell 6b — optional × bare plural, X count. Batroc the Leaper.
        assert_eq!(
            parse_each_of_target_distribution("up to x targets"),
            Some((
                MultiTargetSpec::up_to(x_expr()),
                EachOfTargetNoun::AnyTargets,
                ""
            ))
        );

        // Cell 6c — Chandra, the Firebrand's [−6].
        assert_eq!(
            parse_each_of_target_distribution("up to six targets"),
            Some((
                MultiTargetSpec::up_to(fixed(6)),
                EachOfTargetNoun::AnyTargets,
                ""
            ))
        );

        // Cell 6d — Fall of the Titans, Chandra Hope's Beacon.
        assert_eq!(
            parse_each_of_target_distribution("up to two targets"),
            Some((
                MultiTargetSpec::up_to(fixed(2)),
                EachOfTargetNoun::AnyTargets,
                ""
            ))
        );

        // Grandfathered lexical `other` on the TYPED arm only (CR 115.3
        // distinctness is applied downstream by `parse_target_with_ctx`, not by
        // the cardinality head).
        assert_eq!(
            parse_each_of_target_distribution("up to two other target creatures"),
            Some((
                MultiTargetSpec::up_to(fixed(2)),
                EachOfTargetNoun::Typed,
                "other target creatures"
            ))
        );

        // FENCE GUARD — `targets` must not match inside a longer word. This pins
        // `not(satisfy(char::is_alphanumeric))`; dropping the fence makes this
        // return `Some(exact(2), AnyTargets, "omething")`.
        assert_eq!(
            parse_each_of_target_distribution("two targetsomething"),
            None,
            "the bare-plural arm must be fenced at a word boundary"
        );

        // Original casing is preserved in the remainder handed to
        // `parse_target_with_ctx`.
        assert_eq!(
            parse_each_of_target_distribution("two target Goblins"),
            Some((
                MultiTargetSpec::exact(fixed(2)),
                EachOfTargetNoun::Typed,
                "target Goblins"
            ))
        );
    }

    /// Claim 2 — hostile negatives, each paired with a positive reach-guard in
    /// the SAME test so no `None` assertion is vacuous.
    #[test]
    fn parse_each_of_target_distribution_rejects_non_cardinality_heads() {
        use super::{parse_each_of_target_distribution, EachOfTargetNoun};

        // REACH-GUARD: the combinator is live in this test.
        assert_eq!(
            parse_each_of_target_distribution("two targets"),
            Some((
                MultiTargetSpec::exact(fixed(2)),
                EachOfTargetNoun::AnyTargets,
                ""
            )),
            "reach-guard: the positive path must still parse, so the None \
             assertions below are not vacuous"
        );

        // "~ deals N damage to each of your opponents" — must fall through to
        // `parse_damage_each_player_scope` (DamageEachPlayer), not this seam.
        assert_eq!(
            parse_each_of_target_distribution("your opponents"),
            None,
            "player-scope heads belong to parse_damage_each_player_scope"
        );

        // No "of": "each creature" never reaches this combinator, but the head
        // itself must not parse either.
        assert_eq!(parse_each_of_target_distribution("each creature"), None);

        // VERBATIM Shower of Coals Threshold anaphor. It must NOT parse — the
        // second sentence stays dropped (an anaphor to the already-chosen
        // targets), which is what keeps that card an honest PARTIAL fix.
        assert_eq!(
            parse_each_of_target_distribution("those permanents and/or players instead"),
            None,
            "the Threshold anaphor must not be mistaken for a cardinality head"
        );

        assert_eq!(parse_each_of_target_distribution("them"), None);

        // A bare count with no noun at all.
        assert_eq!(parse_each_of_target_distribution("two"), None);

        // CR 115.3: Drakuseth's "up to two other targets" is the bare plural
        // with "other"; the noun is consumed like plain "targets".
        assert_eq!(
            parse_each_of_target_distribution("up to two other targets"),
            Some((
                MultiTargetSpec::fixed(0, 2),
                EachOfTargetNoun::AnyOtherTargets,
                ""
            )),
        );
    }

    #[test]
    fn prepositional_player_scope_preserves_opponent_iteration() {
        let (scope, body) = strip_player_scope_subject(
            "For each opponent, you create a 2/2 black Zombie creature token unless they sacrifice a creature.",
            false,
        );
        assert_eq!(scope, Some(PlayerFilter::Opponent));
        assert_eq!(
            body,
            "create a 2/2 black Zombie creature token unless they sacrifice a creature."
        );
    }

    /// CR 107.1a: "for every" is a marker spelling of "for each"; numbered
    /// clauses lower through the shared grouped-quantity authority
    /// (`parse_for_each_clause_expr`), never through group-size handling at the
    /// suffix seam. Every row compares the two markers, and accepting rows are
    /// pinned to `Some(..)` so `None == None` cannot pass.
    #[test]
    fn for_every_marker_agrees_with_for_each_through_shared_grouped_authority() {
        use super::parse_for_each_multiplier_prefix;
        use crate::parser::oracle_quantity::parse_for_each_clause_expr;
        use crate::types::ability::{QuantityExpr, RoundingMode};

        // Reach guard: the grouped form is the floor over the same inner the
        // ungrouped grammar emits, and equals the authority called directly.
        let per_each = parse_for_each_multiplier_prefix(" for each card in your graveyard")
            .expect("for-each regression: the existing marker must still parse");
        let grouped = parse_for_each_multiplier_prefix(" for every three cards in your graveyard");
        assert_eq!(
            grouped,
            Some(QuantityExpr::DivideRounded {
                inner: Box::new(per_each),
                divisor: 3,
                rounding: RoundingMode::Down,
            })
        );
        assert_eq!(
            grouped,
            parse_for_each_clause_expr("three cards in your graveyard"),
            "the suffix seam must defer to the shared authority"
        );

        let is_grouped = |q: &Option<QuantityExpr>| {
            matches!(
                q,
                Some(QuantityExpr::DivideRounded {
                    rounding: RoundingMode::Down,
                    ..
                })
            )
        };
        let is_ref = |q: &Option<QuantityExpr>| matches!(q, Some(QuantityExpr::Ref { .. }));
        let is_none = |q: &Option<QuantityExpr>| q.is_none();
        type ShapeCheck = dyn Fn(&Option<QuantityExpr>) -> bool;
        let rows: &[(&str, &ShapeCheck)] = &[
            ("three cards in your graveyard", &is_grouped),
            ("3 cards in your graveyard", &is_grouped),
            ("five counters on it", &is_grouped),
            ("five counters removed this way", &is_grouped),
            ("two other creatures you control", &is_grouped),
            ("three cards in your graveyard.", &is_grouped),
            ("creature you control", &is_ref),
            ("one card in your graveyard", &is_none),
            ("0 cards in your graveyard", &is_none),
            ("zero cards in your graveyard", &is_none),
            (
                "three cards in your graveyard and each land you control",
                &is_none,
            ),
            ("three frobnications", &is_none),
        ];
        for (clause, expected) in rows {
            let every = parse_for_each_multiplier_prefix(&format!(" for every {clause}"));
            let each = parse_for_each_multiplier_prefix(&format!(" for each {clause}"));
            assert_eq!(every, each, "markers disagree on {clause:?}");
            assert!(
                expected(&every),
                "unexpected shape for {clause:?}: {every:?}"
            );
        }

        // Marker boundary: other spellings and a bare marker decline.
        assert_eq!(
            parse_for_each_multiplier_prefix(" for any three cards in your graveyard"),
            None
        );
        assert_eq!(parse_for_each_multiplier_prefix(" for every"), None);
    }
}

#[cfg(test)]
mod change_zone_target_choice_timing_tests {
    use super::*;

    fn creature_in(zones: &[Zone]) -> TargetFilter {
        TargetFilter::Typed(
            TypedFilter::creature().properties(vec![if zones.len() == 1 {
                FilterProp::InZone { zone: zones[0] }
            } else {
                FilterProp::InAnyZone {
                    zones: zones.to_vec(),
                }
            }]),
        )
    }

    /// CR 400.1 + CR 115.10a + CR 608.2d: a multi-origin filter is a resolution choice even
    /// when the producer suppressed the single `origin` field. A single-zone
    /// off-battlefield filter without `origin` keeps its historical Stack
    /// default (Deadly Cover-Up's class), and printed "target" still wins.
    #[test]
    fn multi_zone_target_is_a_resolution_choice_without_an_explicit_origin() {
        let fragment = "put a creature card onto the battlefield";
        assert_eq!(
            change_zone_target_choice_timing(
                None,
                &creature_in(&[Zone::Hand, Zone::Command]),
                false,
                fragment,
            ),
            TargetChoiceTiming::Resolution,
        );
        assert_eq!(
            change_zone_target_choice_timing(
                None,
                &creature_in(&[Zone::Exile, Zone::Graveyard]),
                false,
                fragment,
            ),
            TargetChoiceTiming::Resolution,
        );
        assert_eq!(
            change_zone_target_choice_timing(
                None,
                &creature_in(&[Zone::Hand, Zone::Command]),
                false,
                "put target creature card onto the battlefield",
            ),
            TargetChoiceTiming::Stack,
            "a printed target word stays a stack-time target",
        );
        assert_eq!(
            change_zone_target_choice_timing(
                None,
                &creature_in(&[Zone::Graveyard]),
                false,
                fragment,
            ),
            TargetChoiceTiming::Stack,
            "single-zone off-battlefield seeds without an origin keep their historical timing",
        );
        assert_eq!(
            change_zone_target_choice_timing(
                Some(Zone::Hand),
                &creature_in(&[Zone::Hand]),
                false,
                fragment,
            ),
            TargetChoiceTiming::Resolution,
            "an explicit off-battlefield origin is unchanged",
        );
    }

    /// Real-card witness for the wider class the multi-zone timing rule covers:
    /// a hand/graveyard put that reaches this classifier through the literal
    /// origin table rather than the new zone-list grammar. Swift Warkite is one
    /// of nine cards whose put choice was still Stack-timed at base.
    #[test]
    fn real_hand_or_graveyard_put_is_resolution_timed() {
        let parsed = crate::parser::oracle::parse_oracle_text(
            "Flying\nWhen this creature enters, you may put a creature card with mana value 3 or less from your hand or graveyard onto the battlefield. That creature gains haste. Return it to your hand at the beginning of the next end step.",
            "Swift Warkite",
            &[],
            &["Creature".to_string()],
            &[],
        );
        let trigger = parsed.triggers.first().expect("Swift Warkite ETB trigger");
        let execute = trigger.execute.as_ref().expect("ETB execute");
        assert_eq!(
            execute.target_choice_timing,
            TargetChoiceTiming::Resolution,
            "the hand/graveyard put is a resolution choice, not a stack target"
        );
        let Effect::ChangeZone { origin, target, .. } = execute.effect.as_ref() else {
            panic!(
                "Swift Warkite ETB must be ChangeZone, got {:?}",
                execute.effect
            );
        };
        assert_eq!(origin, &None);
        let zones = target.extract_zones();
        assert!(zones.contains(&Zone::Hand));
        assert!(zones.contains(&Zone::Graveyard));
    }
}

#[cfg(test)]
mod earthbend_after_token_tests {
    use crate::parser::oracle::parse_oracle_text;
    use crate::types::ability::{AbilityDefinition, DelayedTriggerCondition, Effect, TargetFilter};
    use crate::types::zones::Zone;

    /// Walk the sub-ability chain for the earthbend `CreateDelayedTrigger`.
    fn delayed_return(def: &AbilityDefinition) -> Option<(&DelayedTriggerCondition, &Effect)> {
        let mut cur = Some(def);
        while let Some(d) = cur {
            if let Effect::CreateDelayedTrigger {
                condition, effect, ..
            } = d.effect.as_ref()
            {
                return Some((condition, effect.effect.as_ref()));
            }
            cur = d.sub_ability.as_deref();
        }
        None
    }

    /// CR 701.66a + CR 603.7c: the earthbend return acts on the land that died,
    /// even when an earlier clause of the same spell created a token (Bumi's
    /// Feast Lecture: "Create a Food token. Then earthbend X ...").
    #[test]
    fn earthbend_return_after_token_creation_targets_the_dying_land() {
        let text = "Create a Food token. Then earthbend X, where X is twice the number of Foods you control. (A Food token is an artifact with \"{2}, {T}, Sacrifice this token: You gain 3 life.\" To earthbend X, target land you control becomes a 0/0 creature with haste that's still a land. Put X +1/+1 counters on it. When it dies or is exiled, return it to the battlefield tapped.)";
        let parsed = parse_oracle_text(
            text,
            "Bumi's Feast Lecture",
            &[],
            &["Sorcery".to_string()],
            &[],
        );
        let spell = parsed.abilities.first().expect("spell ability");
        let (condition, effect) = delayed_return(spell).expect("earthbend delayed return");
        assert!(matches!(
            condition,
            DelayedTriggerCondition::WhenDiesOrExiled { .. }
        ));
        let Effect::ChangeZone {
            origin,
            destination,
            target,
            ..
        } = effect
        else {
            panic!("expected ChangeZone, got {effect:?}");
        };
        assert_eq!(*target, TargetFilter::TriggeringSource);
        assert_eq!(*origin, None);
        assert_eq!(*destination, Zone::Battlefield);
    }
}

#[cfg(test)]
#[test]
fn where_x_entries_reject_unbound_player_populations() {
    for expression in [
        "the greatest power among creatures they control",
        "the number of creatures they control of the chosen type",
        "the number of instant and sorcery cards in that player's graveyard",
    ] {
        assert!(
            parse_where_x_quantity_expression(expression).is_none(),
            "{expression}"
        );
        assert!(
            parse_where_x_quantity_core(expression).is_none(),
            "{expression}"
        );
        assert!(
            parse_where_x_quantity_expression_with_antecedents(
                expression,
                &PlayerAntecedents::default(),
            )
            .is_none(),
            "{expression}"
        );
    }
}
