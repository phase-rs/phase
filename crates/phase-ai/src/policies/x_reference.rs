//! X-reference detection — the single authority for "does this spell/ability's
//! payoff depend on the chosen X?", shared by the ramp policy (`x_value.rs`,
//! which prefers max X) and the no-op gate (`x_cast_gate.rs`, which vetoes or
//! discourages a cast whose only affordable X is 0). Both also share the proof
//! that an amount is zero at X=0 ([`quantity_is_proven_zero_at_x_zero`]).
//!
//! All detectors walk an ability/effect/static tree and delegate the per-`QuantityExpr`
//! test to the engine's single authority `QuantityExpr::contains_x`
//! (`QuantityRef::Variable { name: "X" }`), extended here for two cast-context
//! references the ramp/gate also treat as X-scaled:
//!
//! - `CostXPaid` (CR 107.3m) — the announced X after payment, carried on the
//!   spell object. Dynamic P/T statics granted by `{X}` abilities (Mirror
//!   Entity) reference X this way once on the stack.
//! - the engine's `QuantityRef::PreviousEffectAmount` — the numeric result of
//!   the immediately preceding chain effect. When that predecessor is itself
//!   X-scaled, this is transitively 0 at X=0 (Exsanguinate's "gain life equal to
//!   the life lost this way").
//!
//! Building for the class: the gate keys on these structural detectors, never a
//! card name, so every {X}-cost spell/ability whose payoff scales with X is
//! covered.

use engine::types::ability::{
    AbilityDefinition, ContinuousModification, Effect, FilterProp, PtValue, QuantityExpr,
    QuantityRef, ReplacementDefinition, StaticDefinition, TargetFilter, TriggerDefinition,
};
use engine::types::game_state::GameState;
use engine::types::identifiers::ObjectId;
use engine::types::statics::{HandSizeModification, StaticMode};

use super::registry::CRITICAL_MAX;
use crate::ability_chain::{collect_scoped_nodes, AbilityScope, AbilityWalk};

/// Penalty for spending a card, or a prepared copy, on X=0 and getting nothing.
/// Sits at the bottom of the critical band: the strongest finite discouragement,
/// so passing outranks the waste, while a line the search finds worth it (a
/// creature dying for revolt) can still be chosen.
pub(crate) const X_ZERO_WASTE_PENALTY: f64 = -CRITICAL_MAX;

/// Check the spell object's own definitions as well as its resolving abilities.
/// Hydroid Krasis gains life and draws cards for half X (rounded down) on cast,
/// then enters with X counters. The entry replacement reads `CostXPaid`
/// (CR 107.3m), including inside expressions such as twice X.
pub(crate) fn spell_object_references_x(state: &GameState, object_id: ObjectId) -> bool {
    let Some(obj) = state.objects.get(&object_id) else {
        return false;
    };
    // Spell-cast triggers / dies / etc. on the stack object.
    for trigger in obj
        .trigger_definitions
        .iter_unchecked()
        .map(|entry| &entry.definition)
    {
        if let Some(exec) = &trigger.execute {
            if ability_definition_references_x(exec) {
                return true;
            }
        }
    }
    // ETB-X-counter and similar self-replacements stamped on the spell
    // object (consumed when the permanent enters the battlefield).
    if obj
        .replacement_definitions
        .iter_unchecked()
        .any(replacement_definition_references_x)
    {
        return true;
    }
    // The printed abilities themselves may reference X via repeat_for /
    // sub_ability chains (rare but cheap to scan).
    for ability in obj.abilities.iter() {
        if ability_definition_references_x(ability) {
            return true;
        }
    }
    // X-cost creatures can carry their payoff as static definitions instead
    // of spell/trigger/replacement effects, e.g. dynamic P/T or granted
    // ability/static payloads. Scan both live and printed baselines: live
    // definitions may be layer-filtered, while base definitions are the
    // authoritative printed shape for the stack object.
    for static_def in obj.static_definitions.iter_unchecked() {
        if static_definition_references_x(static_def) {
            return true;
        }
    }
    for static_def in obj.base_static_definitions.iter() {
        if static_definition_references_x(static_def) {
            return true;
        }
    }
    false
}

pub(crate) fn ability_definition_references_x(ability: &AbilityDefinition) -> bool {
    if effect_references_x(&ability.effect) {
        return true;
    }
    if let Some(expr) = &ability.repeat_for {
        if expr.contains_x() {
            return true;
        }
    }
    if let Some(sub) = &ability.sub_ability {
        if ability_definition_references_x(sub) {
            return true;
        }
    }
    if let Some(else_branch) = &ability.else_ability {
        if ability_definition_references_x(else_branch) {
            return true;
        }
    }
    false
}

pub(crate) fn static_definition_references_x(static_def: &StaticDefinition) -> bool {
    static_mode_references_x(&static_def.mode)
        || static_def
            .modifications
            .iter()
            .any(continuous_modification_references_x)
        // RC1: a granted static whose AFFECTED subject filter references X (Day
        // of Black Sun — "each creature with mana value X or less") scales with
        // X even though its modifications (RemoveAllAbilities) do not.
        || static_def
            .affected
            .as_ref()
            .is_some_and(target_filter_references_x)
}

fn static_mode_references_x(mode: &StaticMode) -> bool {
    match mode {
        StaticMode::MaximumHandSize {
            modification: HandSizeModification::EqualTo(expr),
        } => expr.contains_x(),
        StaticMode::ModifyCost {
            dynamic_count: Some(qty),
            ..
        }
        | StaticMode::ReduceAbilityCost {
            dynamic_count: Some(qty),
            ..
        } => quantity_ref_references_x(qty),
        _ => false,
    }
}

fn continuous_modification_references_x(modification: &ContinuousModification) -> bool {
    match modification {
        ContinuousModification::CopyValues { values, .. } => {
            values.abilities.iter().any(ability_definition_references_x)
                || values
                    .trigger_definitions
                    .iter()
                    .any(trigger_definition_references_x)
                || values
                    .replacement_definitions
                    .iter()
                    .any(replacement_definition_references_x)
                || values
                    .static_definitions
                    .iter()
                    .any(static_definition_references_x)
        }
        ContinuousModification::GrantAbility { definition } => {
            ability_definition_references_x(definition)
        }
        ContinuousModification::GrantTrigger { trigger } => {
            trigger_definition_references_x(trigger)
        }
        ContinuousModification::GrantStaticAbility { definition } => {
            static_definition_references_x(definition)
        }
        ContinuousModification::GrantReplacement { replacement } => {
            replacement_definition_references_x(replacement)
        }
        // RC1: dynamic P/T, keyword, and enter-counter magnitudes may reference
        // the chosen X either directly (`Variable "X"`) or via `CostXPaid` (the
        // announced X carried on the granting object — Mirror Entity's
        // `SetPowerDynamic { CostXPaid }`). Route through `expr_references_chosen_x`
        // so both forms are detected without touching the engine's `contains_x`.
        ContinuousModification::SetDynamicPower { value }
        | ContinuousModification::SetDynamicToughness { value }
        | ContinuousModification::SetPowerDynamic { value }
        | ContinuousModification::SetToughnessDynamic { value }
        | ContinuousModification::AddDynamicPower { value }
        | ContinuousModification::AddDynamicToughness { value }
        | ContinuousModification::AddDynamicKeyword { value, .. }
        | ContinuousModification::AddCounterOnEnter { count: value, .. } => {
            expr_references_chosen_x(value)
        }
        // CR 707.2c (Metamorphic Alteration): inert copy marker references no X.
        ContinuousModification::CopyChosen
        | ContinuousModification::SetName { .. }
        | ContinuousModification::SetTextName { .. }
        | ContinuousModification::AddPower { .. }
        | ContinuousModification::AddToughness { .. }
        | ContinuousModification::SetPower { .. }
        | ContinuousModification::SetToughness { .. }
        | ContinuousModification::AddKeyword { .. }
        | ContinuousModification::RemoveKeyword { .. }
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
        | ContinuousModification::SwitchPowerToughness
        | ContinuousModification::AssignDamageFrom { .. }
        | ContinuousModification::AssignDamageAsThoughUnblocked
        | ContinuousModification::AssignNoCombatDamage
        | ContinuousModification::ChangeController
        // Designation-anchored control (Fealty): binds no X.
        | ContinuousModification::ChangeControllerToDesignation { .. }
        | ContinuousModification::SetBasicLandType { .. }
        | ContinuousModification::SetChosenBasicLandType
        | ContinuousModification::SetChosenName
        | ContinuousModification::SubstituteTextWord { .. }
        | ContinuousModification::RetainPrintedTriggerFromSource { .. }
        | ContinuousModification::RetainPrintedAbilityFromSource { .. }
        | ContinuousModification::RetainAllOtherAbilitiesFromSource
        | ContinuousModification::AddSupertype { .. }
        | ContinuousModification::RemoveSupertype { .. }
        | ContinuousModification::SetStartingLoyalty { .. }
        | ContinuousModification::AddKeywordWithDerivedCost { .. }
        | ContinuousModification::RemoveManaCost => false,
    }
}

fn trigger_definition_references_x(trigger: &TriggerDefinition) -> bool {
    trigger
        .execute
        .as_ref()
        .is_some_and(|exec| ability_definition_references_x(exec))
}

fn replacement_definition_references_x(replacement: &ReplacementDefinition) -> bool {
    replacement
        .execute
        .as_ref()
        .is_some_and(|exec| ability_definition_references_x(exec))
}

fn quantity_ref_references_x(qty: &QuantityRef) -> bool {
    matches!(qty, QuantityRef::Variable { name } if name == "X")
}

/// Entry replacements can carry the announced X even inside a wrapped count.
pub(super) fn chosen_x_counter_count(effect: &Effect) -> Option<&QuantityExpr> {
    match effect {
        Effect::PutCounter { count, .. } if expr_references_chosen_x(count) => Some(count),
        _ => None,
    }
}

/// Check effect quantities and filters for variable X, including the paid-X
/// encoding in counter placements and granted statics.
pub(crate) fn effect_references_x(effect: &Effect) -> bool {
    match effect {
        Effect::DealDamage { amount, .. }
        | Effect::DamageAll { amount, .. }
        | Effect::DamageEachPlayer { amount, .. }
        | Effect::GainLife { amount, .. }
        | Effect::LoseLife { amount, .. } => amount.contains_x(),
        Effect::PutCounter { .. } => chosen_x_counter_count(effect).is_some(),
        Effect::Draw { count, .. }
        | Effect::Mill { count, .. }
        | Effect::Discard { count, .. }
        | Effect::Scry { count, .. }
        | Effect::Surveil { count, .. }
        | Effect::Dig { count, .. }
        | Effect::ExileTop { count, .. }
        | Effect::PutAtLibraryPosition { count, .. }
        | Effect::PutCounterAll { count, .. }
        | Effect::CopyTokenOf { count, .. }
        | Effect::SearchLibrary { count, .. } => count.contains_x(),
        Effect::Sacrifice { count, .. } => count.count_expr().is_some_and(QuantityExpr::contains_x),
        Effect::Token {
            count,
            enter_with_counters,
            ..
        } => count.contains_x() || enter_with_counters.iter().any(|(_, qty)| qty.contains_x()),
        // A pump's magnitude is a `PtValue`, the one effect payload that can
        // carry X outside a `QuantityExpr` — the parser encodes the sign in the
        // variable NAME, so "-X/-X" (Slice from the Shadows) arrives as
        // `Variable("-X")`. Without this arm the ramp policy scored every X the
        // same and the fallback announced X = 0, casting the spell for nothing.
        Effect::Pump {
            power, toughness, ..
        }
        | Effect::PumpAll {
            power, toughness, ..
        } => pt_value_references_x(power) || pt_value_references_x(toughness),
        // RC1: `GenericEffect` carries its X payoff inside granted static
        // definitions (Mirror Entity's dynamic P/T via `CostXPaid`; Day of
        // Black Sun's `RemoveAllAbilities` over an `X`-filtered subject) or in a
        // top-level `Cmc`/`Counters`-X subject filter.
        Effect::GenericEffect {
            static_abilities,
            target,
            ..
        } => {
            static_abilities.iter().any(static_definition_references_x)
                || target.as_ref().is_some_and(target_filter_references_x)
        }
        _ => false,
    }
}

/// CR 107.3 + CR 608.2c: a `Token` whose own chain later puts counters on it
/// (a created-token placement) is sized by that placement, exactly as
/// [`effect_references_x`] / [`effect_references_previous_amount`] read
/// `Token { enter_with_counters }`. True iff `pred(effect)`, or `effect` is the
/// `Token` of one of the walk's created-token pairs whose placement satisfies
/// `pred`.
///
/// `pred` is one of this module's per-effect X predicates; the walk supplies
/// the ability whose branch chains the pairing is read from
/// ([`AbilityWalk::created_token_pairs`], shared with the filtering view), so a
/// `Token` in an `else_ability` or mode branch is sized by its own branch's
/// placement and never by another chain's.
pub(crate) fn effect_matches_in_walk(
    walk: &AbilityWalk<'_>,
    effect: &Effect,
    pred: fn(&Effect) -> bool,
) -> bool {
    if pred(effect) {
        return true;
    }
    if !matches!(effect, Effect::Token { .. }) {
        return false;
    }
    walk.created_token_pairs()
        .iter()
        .any(|pair| std::ptr::eq(pair.token, effect) && pred(pair.placement))
}

/// True when a `Pump` power/toughness modifier scales with the chosen X.
/// `PtValue::Quantity` delegates to the engine's `contains_x` authority like
/// every other detector in this module; `PtValue::Variable` is the one
/// non-`QuantityExpr` carrier, and its name embeds the sign ("X" for a buff,
/// "-X" for a shrink), so the sign is stripped before the comparison.
fn pt_value_references_x(value: &PtValue) -> bool {
    match value {
        PtValue::Fixed(_) => false,
        PtValue::Variable(name) => name.strip_prefix('-').unwrap_or(name) == "X",
        PtValue::Quantity(expr) => expr.contains_x(),
    }
}

/// True when `effect`'s numeric amount/count references
/// `QuantityRef::PreviousEffectAmount` — the result of the immediately
/// preceding chain effect. Mirrors [`effect_references_x`]'s
/// per-variant amount/count extraction. Used by the gate's chain-aware no-op
/// walk to treat "gain life equal to the life lost this way" (Exsanguinate) as
/// 0 at X=0 whenever its predecessor is X-scaled.
pub(crate) fn effect_references_previous_amount(effect: &Effect) -> bool {
    match effect {
        Effect::DealDamage { amount, .. }
        | Effect::DamageAll { amount, .. }
        | Effect::DamageEachPlayer { amount, .. }
        | Effect::GainLife { amount, .. }
        | Effect::LoseLife { amount, .. } => expr_contains_previous_amount(amount),
        Effect::Draw { count, .. }
        | Effect::Mill { count, .. }
        | Effect::Discard { count, .. }
        | Effect::Scry { count, .. }
        | Effect::Surveil { count, .. }
        | Effect::Dig { count, .. }
        | Effect::ExileTop { count, .. }
        | Effect::PutAtLibraryPosition { count, .. }
        | Effect::PutCounter { count, .. }
        | Effect::PutCounterAll { count, .. }
        | Effect::CopyTokenOf { count, .. }
        | Effect::SearchLibrary { count, .. } => expr_contains_previous_amount(count),
        Effect::Sacrifice { count, .. } => count
            .count_expr()
            .is_some_and(expr_contains_previous_amount),
        Effect::Token {
            count,
            enter_with_counters,
            ..
        } => {
            expr_contains_previous_amount(count)
                || enter_with_counters
                    .iter()
                    .any(|(_, qty)| expr_contains_previous_amount(qty))
        }
        _ => false,
    }
}

/// The scalar payloads whose zero behavior is explicit. Effects outside this
/// set still report X-dependence through `x_reference`, but are `Unknown` for
/// the modal veto rather than guessed to be zero.
pub(crate) fn effect_quantity(effect: &Effect) -> Option<&QuantityExpr> {
    match effect {
        Effect::DealDamage { amount, .. }
        | Effect::DamageAll { amount, .. }
        | Effect::DamageEachPlayer { amount, .. }
        | Effect::GainLife { amount, .. }
        | Effect::LoseLife { amount, .. } => Some(amount),
        Effect::Draw { count, .. }
        | Effect::Mill { count, .. }
        | Effect::Discard { count, .. }
        | Effect::Scry { count, .. }
        | Effect::Surveil { count, .. }
        | Effect::Dig { count, .. }
        | Effect::ExileTop { count, .. }
        | Effect::PutAtLibraryPosition { count, .. }
        | Effect::PutCounter { count, .. }
        | Effect::PutCounterAll { count, .. }
        | Effect::CopyTokenOf { count, .. }
        | Effect::SearchLibrary { count, .. } => Some(count),
        Effect::Sacrifice { count, .. } => count.count_expr(),
        Effect::Token { count, .. } => Some(count),
        _ => None,
    }
}

/// Exact structural zero proof for a `QuantityExpr` that already references X.
/// In particular, an `Offset { inner: X, offset: 1 }` (X+1) is not zero.
///
/// CR 107.3a + CR 107.3m: an entry replacement reads the X announced for the
/// spell as `CostXPaid`, so both forms are zero when X is announced as 0.
pub(crate) fn quantity_is_proven_zero_at_x_zero(expr: &QuantityExpr) -> bool {
    match expr {
        QuantityExpr::Ref {
            qty: QuantityRef::Variable { name },
        } => name == "X",
        QuantityExpr::Ref {
            qty: QuantityRef::CostXPaid,
        } => true,
        QuantityExpr::Fixed { value } => *value == 0,
        QuantityExpr::Offset { inner, offset } => {
            *offset == 0 && quantity_is_proven_zero_at_x_zero(inner)
        }
        QuantityExpr::ClampMin { inner, minimum } => {
            *minimum <= 0 && quantity_is_proven_zero_at_x_zero(inner)
        }
        QuantityExpr::Multiply { inner, .. }
        | QuantityExpr::DivideRounded { inner, .. }
        | QuantityExpr::UpTo { max: inner } => quantity_is_proven_zero_at_x_zero(inner),
        QuantityExpr::Sum { exprs } | QuantityExpr::Max { exprs } => {
            !exprs.is_empty() && exprs.iter().all(quantity_is_proven_zero_at_x_zero)
        }
        QuantityExpr::Difference { left, right } => {
            quantity_is_proven_zero_at_x_zero(left) && quantity_is_proven_zero_at_x_zero(right)
        }
        QuantityExpr::Power { .. } | QuantityExpr::Ref { .. } => false,
    }
}

/// The node of `definition` that carries `effect`, when that effect happens
/// whatever branch or mode is taken: it sits in the unconditional chain and has
/// no condition of its own. `effect` must be a node of `definition`'s tree.
pub(crate) fn unconditional_node<'a>(
    definition: &'a AbilityDefinition,
    effect: &Effect,
) -> Option<&'a AbilityDefinition> {
    collect_scoped_nodes(definition, AbilityScope::Unconditional)
        .into_iter()
        .find(|node| node.condition.is_none() && std::ptr::eq(&*node.effect, effect))
}

/// CR 107.3a + CR 601.2c: "up to X" and "X target" objects are none at X=0, so
/// the node affects nothing.
pub(crate) fn chooses_nothing_at_x_zero(node: &AbilityDefinition) -> bool {
    node.multi_target
        .as_ref()
        .and_then(|spec| spec.max.as_ref())
        .is_some_and(|max| expr_references_chosen_x(max) && quantity_is_proven_zero_at_x_zero(max))
}

/// True when `expr` references the chosen X either as the on-stack
/// `Variable { name: "X" }` (engine authority) or as the post-announcement
/// `CostXPaid` (CR 107.3m) carried on the granting object.
pub(crate) fn expr_references_chosen_x(expr: &QuantityExpr) -> bool {
    expr.contains_x() || expr_matches_ref(expr, is_cost_x_paid)
}

fn expr_contains_previous_amount(expr: &QuantityExpr) -> bool {
    expr_matches_ref(expr, is_previous_amount)
}

fn is_cost_x_paid(qty: &QuantityRef) -> bool {
    matches!(qty, QuantityRef::CostXPaid)
}

fn is_previous_amount(qty: &QuantityRef) -> bool {
    // Both channels (total and excess) are amounts left by the preceding
    // effect, so the AI's X-reference detection treats them alike — it cares
    // that the value is chain-derived, not which tally it came from, and every
    // aggregate reduces the same table, so the detection is aggregate-agnostic
    // too.
    //
    // The former CR 120.10 tag is STRUCK, not relocated. Read in full, that
    // rule scopes triggered abilities that check whether a permanent has been
    // dealt EXCESS DAMAGE; it says nothing about amounts one effect leaves for
    // the next, and nothing about aggregate-agnostic detection. An AI scoring
    // heuristic implements no game rule and needs no CR annotation. The
    // rationale above is kept verbatim.
    matches!(qty, QuantityRef::PreviousEffectAmount { .. })
}

/// Structural recursion over a `QuantityExpr` tree, returning true if any leaf
/// `Ref { qty }` satisfies `pred`. Mirrors the wrapper set walked by
/// `QuantityExpr::contains_x` so a new `QuantityExpr` variant forces this to be
/// reconsidered rather than silently returning false.
fn expr_matches_ref(expr: &QuantityExpr, pred: fn(&QuantityRef) -> bool) -> bool {
    match expr {
        QuantityExpr::Ref { qty } => pred(qty),
        QuantityExpr::Offset { inner, .. }
        | QuantityExpr::ClampMin { inner, .. }
        | QuantityExpr::Multiply { inner, .. }
        | QuantityExpr::DivideRounded { inner, .. }
        | QuantityExpr::UpTo { max: inner }
        | QuantityExpr::Power {
            exponent: inner, ..
        } => expr_matches_ref(inner, pred),
        QuantityExpr::Sum { exprs } | QuantityExpr::Max { exprs } => {
            exprs.iter().any(|e| expr_matches_ref(e, pred))
        }
        QuantityExpr::Difference { left, right } => {
            expr_matches_ref(left, pred) || expr_matches_ref(right, pred)
        }
        QuantityExpr::Fixed { .. } => false,
    }
}

/// True when a subject/target filter's `Cmc` or `Counters` threshold references
/// X (Day of Black Sun's "mana value X or less"). Walks `Not`/`Or`/`And`
/// composition; other structural filters carry no numeric threshold.
pub(crate) fn target_filter_references_x(filter: &TargetFilter) -> bool {
    match filter {
        TargetFilter::Typed(typed) => typed.properties.iter().any(filter_prop_references_x),
        TargetFilter::Not { filter } => target_filter_references_x(filter),
        TargetFilter::Or { filters } | TargetFilter::And { filters } => {
            filters.iter().any(target_filter_references_x)
        }
        _ => false,
    }
}

fn filter_prop_references_x(prop: &FilterProp) -> bool {
    match prop {
        FilterProp::Cmc { value, .. } => value.contains_x(),
        FilterProp::Counters { count, .. } => count.contains_x(),
        _ => false,
    }
}

#[cfg(test)]
mod pump_x_tests {
    use super::*;
    use engine::parser::oracle::parse_oracle_text;
    use engine::types::ability::AbilityKind;

    fn pump(power: PtValue, toughness: PtValue) -> Effect {
        Effect::Pump {
            power,
            toughness,
            target: TargetFilter::Any,
        }
    }

    /// Slice from the Shadows: without a `Pump` arm every X scored identically
    /// and `XValuePolicy`'s fallback announced X = 0, casting a `-0/-0` spell.
    #[test]
    fn pump_with_negative_x_references_x() {
        let parsed = parse_oracle_text(
            "Target creature gets -X/-X until end of turn.",
            "Slice from the Shadows",
            &[],
            &["Instant".to_string()],
            &[],
        );
        let spell = parsed
            .abilities
            .iter()
            .find(|a| a.kind == AbilityKind::Spell)
            .expect("Slice from the Shadows parses to a spell ability");
        assert!(effect_references_x(&spell.effect));
        // The whole-ability walker mirrors `XValuePolicy`'s own `ability_references_x`.
        assert!(ability_definition_references_x(spell));
    }

    /// The unsigned variable is the same carrier, so the sign strip must not be
    /// what makes the detector fire.
    #[test]
    fn pump_with_positive_x_references_x() {
        assert!(effect_references_x(&pump(
            PtValue::Variable("X".to_string()),
            PtValue::Variable("X".to_string()),
        )));
    }

    /// Discriminator: a variable that is not X (a `*` characteristic-defining
    /// P/T, "-1" style names) must not be mistaken for the announced X.
    #[test]
    fn pump_with_non_x_variable_does_not_reference_x() {
        assert!(!effect_references_x(&pump(
            PtValue::Variable("*".to_string()),
            PtValue::Fixed(0),
        )));
        assert!(!effect_references_x(&pump(
            PtValue::Fixed(1),
            PtValue::Fixed(1),
        )));
    }

    /// The `QuantityExpr` carrier still routes through the engine's
    /// `contains_x` authority, including under the negating `Multiply`.
    #[test]
    fn pump_with_negated_quantity_x_references_x() {
        let negated = PtValue::Quantity(QuantityExpr::Multiply {
            factor: -1,
            inner: Box::new(QuantityExpr::Ref {
                qty: QuantityRef::Variable {
                    name: "X".to_string(),
                },
            }),
        });
        assert!(effect_references_x(&pump(negated, PtValue::Fixed(0))));
        // Boundary: this detector keeps the module's discipline of delegating
        // to the engine's `contains_x`, so the post-announcement `CostXPaid`
        // form is NOT in class here (it is `expr_references_chosen_x`'s job on
        // granted statics).
        assert!(!effect_references_x(&pump(
            PtValue::Quantity(QuantityExpr::Multiply {
                factor: -1,
                inner: Box::new(QuantityExpr::Ref {
                    qty: QuantityRef::CostXPaid,
                }),
            }),
            PtValue::Fixed(0),
        )));
    }

    /// `PumpAll` shares the P/T slots, so the mass form scales with X too.
    #[test]
    fn pump_all_references_x() {
        assert!(effect_references_x(&Effect::PumpAll {
            power: PtValue::Variable("-X".to_string()),
            toughness: PtValue::Variable("-X".to_string()),
            target: TargetFilter::Any,
        }));
    }
}

#[cfg(test)]
mod tests {
    /// The `CR 120.10` strike on `is_previous_amount` is load-bearing, so it is
    /// asserted rather than left to review. Read in full, CR 120.10 governs
    /// triggered abilities that check whether a permanent has been dealt excess
    /// damage — it does not govern "amounts left by the preceding effect", and
    /// an AI scoring heuristic implements no game rule at all.
    ///
    /// Reads this file's own source so the assertion is about the annotation as
    /// shipped, not about a value re-derived from it.
    ///
    /// REVERT PROBE (RUN, not reasoned): restore the tag, i.e. change the
    /// comment's first line back to `// CR 120.10: both channels (total and
    /// excess) are amounts left by`. Observed failure — "an AI scoring heuristic
    /// implements no game rule, so it carries no CR annotation".
    #[test]
    fn previous_amount_detection_carries_its_rationale_without_a_cr_tag() {
        let source = include_str!("x_reference.rs");
        let start = source
            .find("fn is_previous_amount(")
            .expect("the detection helper exists");
        let body = &source[start..start + 900];

        assert!(
            body.contains("chain-derived"),
            "the rationale for treating both channels alike must survive the strike"
        );
        // Matched on the ANNOTATION FORM, not on one punctuation variant: an
        // earlier revision asserted only on `"CR 120.10:"`, which a re-added
        // `// CR 120.10 both channels …` (no colon) would have slipped past —
        // while the surrounding window deliberately contains the prose "The
        // former CR 120.10 tag is STRUCK", so a bare substring test cannot be
        // used either. Any comment line whose first token after `//` is the
        // citation is a restored annotation.
        assert!(
            !body
                .lines()
                .any(|line| line.trim_start().starts_with("// CR 120.10")),
            "an AI scoring heuristic implements no game rule, so it carries no CR annotation"
        );
    }

    use super::*;
    use crate::cast_facts::collect_definition_effects;
    use crate::policies::tests::created_token_placement_parity::{
        effect_chain, last_created_placement, token_effect, x_quantity,
    };
    use engine::types::ability::{
        AbilityKind, AggregateFunction, DamageChannel, SubAbilityLink, TypedFilter,
    };
    use engine::types::counter::CounterType;

    #[test]
    fn x_entry_counter_references_survive_quantity_wrappers() {
        use crate::policies::context::{PolicyContext, SearchDepth};
        use crate::policies::x_value::XValuePolicy;
        use engine::database::CardDatabase;
        use engine::game::scenario::{GameScenario, P0};
        use engine::game::scenario_db::GameScenarioDbExt;
        use engine::types::actions::GameAction;
        use engine::types::game_state::WaitingFor;
        use engine::types::phase::Phase;
        use engine::types::zones::Zone;

        let db = CardDatabase::from_integration_fixture_cached().unwrap();
        let paid = QuantityExpr::Ref {
            qty: QuantityRef::CostXPaid,
        };
        for (name, expected) in [
            ("Walking Ballista", paid.clone()),
            ("Chalice of the Void", paid.clone()),
            (
                "Primo, the Unbounded",
                QuantityExpr::Multiply {
                    factor: 2,
                    inner: Box::new(paid),
                },
            ),
        ] {
            let mut scenario = GameScenario::new();
            scenario.at_phase(Phase::PreCombatMain);
            for land in ["Forest", "Forest", "Forest", "Forest", "Island"] {
                scenario.add_real_card(P0, land, Zone::Battlefield, &db);
            }
            let id = scenario.add_real_card(P0, name, Zone::Hand, &db);
            let mut runner = scenario.build();
            let cast = engine::ai_support::candidate_actions(runner.state()).into_iter()
                .find(|c| matches!(c.action, GameAction::CastSpell { object_id, .. } if object_id == id))
                .expect("issued cast");
            runner.act(cast.action).unwrap();
            let state = runner.state();
            let facts = crate::cast_facts::cast_facts_for_object(&state.objects[&id]);
            let replacement = facts
                .immediate_replacements
                .first()
                .expect("self-entry replacement");
            let effect = &replacement.execute.as_ref().unwrap().effect;
            assert_eq!(chosen_x_counter_count(effect), Some(&expected), "{name}");
            assert!(replacement_definition_references_x(replacement));
            assert!(spell_object_references_x(state, id));
            let decision = engine::ai_support::build_decision_context(state);
            assert!(matches!(&decision.waiting_for, WaitingFor::ChooseXValue {
                player: P0, min: 0, max: 2, pending_cast, ..
            } if pending_cast.object_id == id));
            let config = crate::config::AiConfig::default();
            let context = crate::context::AiContext::empty(&config.weights);
            for value in 0..=2 {
                let candidate = decision
                    .candidates
                    .iter()
                    .find(|c| c.action == GameAction::ChooseX { value })
                    .expect("issued X");
                let score = XValuePolicy.score(&PolicyContext {
                    state,
                    decision: &decision,
                    candidate,
                    ai_player: P0,
                    config: &config,
                    context: &context,
                    cast_facts: None,
                    search_depth: SearchDepth::Root,
                });
                assert_eq!(score, f64::from(value) / 2.0, "{name}");
            }
        }
        let placement = |count| last_created_placement(CounterType::Plus1Plus1, count);
        assert!(effect_references_x(&placement(x_quantity())));
        assert!(!effect_references_x(&placement(QuantityExpr::Fixed {
            value: 1
        })));
    }

    fn chain_of(effects: Vec<Effect>) -> AbilityDefinition {
        effect_chain(
            AbilityKind::Spell,
            SubAbilityLink::ContinuationStep,
            effects,
        )
    }

    /// Whether the chain entry at `index` is X-scaled, read in its own walk.
    fn x_scaled_at(ability: &AbilityDefinition, index: usize, pred: fn(&Effect) -> bool) -> bool {
        let walk = AbilityWalk::unconditional(ability);
        let effect = walk.effects()[index];
        effect_matches_in_walk(&walk, effect, pred)
    }

    /// CR 107.3 + CR 608.2c: a `Token` whose created-token placement is
    /// X-scaled is X-scaled itself, as `Token { enter_with_counters: X }` is.
    #[test]
    fn token_is_sized_by_its_x_scaled_placement() {
        let ability = chain_of(vec![
            token_effect(0, 0, vec![]),
            last_created_placement(CounterType::Plus1Plus1, x_quantity()),
        ]);
        // Reach guard: the bare `Token` is not X-scaled on its own.
        assert!(!effect_references_x(&ability.effect));
        assert!(x_scaled_at(&ability, 0, effect_references_x));
        // The declarative twin reads the same through the plain predicate.
        let declarative = token_effect(0, 0, vec![(CounterType::Plus1Plus1, x_quantity())]);
        assert!(effect_references_x(&declarative));
    }

    /// Only the nearest preceding `Token` is sized, and only by a placement on
    /// the token it created whose count satisfies the predicate.
    #[test]
    fn only_the_paired_token_is_sized() {
        let nearest = chain_of(vec![
            token_effect(0, 0, vec![]),
            token_effect(0, 0, vec![]),
            last_created_placement(CounterType::Plus1Plus1, x_quantity()),
        ]);
        assert!(!x_scaled_at(&nearest, 0, effect_references_x));
        assert!(x_scaled_at(&nearest, 1, effect_references_x));

        let fixed = chain_of(vec![
            token_effect(0, 0, vec![]),
            last_created_placement(CounterType::Plus1Plus1, QuantityExpr::Fixed { value: 2 }),
        ]);
        assert!(!x_scaled_at(&fixed, 0, effect_references_x));

        let typed = chain_of(vec![
            token_effect(0, 0, vec![]),
            Effect::PutCounter {
                counter_type: CounterType::Plus1Plus1,
                count: x_quantity(),
                target: TargetFilter::Typed(TypedFilter::creature()),
            },
        ]);
        assert!(!x_scaled_at(&typed, 0, effect_references_x));

        // A walk with no ability behind it never pairs.
        let walk = AbilityWalk::unpaired(vec![&*nearest.effect]);
        assert!(!effect_matches_in_walk(
            &walk,
            &nearest.effect,
            effect_references_x
        ));
    }

    /// N3 (CR 700.2): a mode's own `[Token, P(X)]` sizes that mode's `Token`
    /// under the definition walk; a `Token` in one mode is never sized by a
    /// placement in another, and a bare `Token` is not X-scaled.
    #[test]
    fn branch_token_is_sized_by_its_branch_placement() {
        let mut modal = AbilityDefinition::new(AbilityKind::Spell, Effect::NoOp);
        modal.mode_abilities = vec![chain_of(vec![
            token_effect(0, 0, vec![]),
            last_created_placement(CounterType::Plus1Plus1, x_quantity()),
        ])];
        let walk = AbilityWalk::of(&modal, collect_definition_effects(&modal));
        let mode_token = &modal.mode_abilities[0].effect;
        assert!(!effect_references_x(mode_token), "reach guard: bare Token");
        assert!(effect_matches_in_walk(
            &walk,
            mode_token,
            effect_references_x
        ));

        let mut split = AbilityDefinition::new(AbilityKind::Spell, Effect::NoOp);
        split.mode_abilities = vec![
            chain_of(vec![token_effect(0, 0, vec![])]),
            chain_of(vec![last_created_placement(
                CounterType::Plus1Plus1,
                x_quantity(),
            )]),
        ];
        let walk = AbilityWalk::of(&split, collect_definition_effects(&split));
        assert!(!effect_matches_in_walk(
            &walk,
            &split.mode_abilities[0].effect,
            effect_references_x
        ));
    }

    /// The companion is parameterized: the gate's chain-relative
    /// `PreviousEffectAmount` reading pairs the same way.
    #[test]
    fn token_is_sized_by_a_previous_amount_placement() {
        let previous = QuantityExpr::Ref {
            qty: QuantityRef::PreviousEffectAmount {
                channel: DamageChannel::Total,
                aggregate: AggregateFunction::Sum,
            },
        };
        let ability = chain_of(vec![
            token_effect(0, 0, vec![]),
            last_created_placement(CounterType::Plus1Plus1, previous),
        ]);
        assert!(!effect_references_previous_amount(&ability.effect));
        assert!(x_scaled_at(&ability, 0, effect_references_previous_amount));
        assert!(!x_scaled_at(&ability, 0, effect_references_x));
    }
}
