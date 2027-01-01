//! Oracle static ability parser (CR 604 / CR 613).

mod prelude {
    #![allow(unused_imports)]

    pub(super) use std::borrow::Cow;
    pub(super) use std::str::FromStr;

    pub(super) use crate::parser::oracle_nom::error::OracleError;
    pub(super) use nom::branch::alt;
    pub(super) use nom::bytes::complete::{tag, tag_no_case, take_until, take_while1};
    pub(super) use nom::character::complete::{alpha1, space0, space1};
    pub(super) use nom::combinator::{all_consuming, eof, map, opt, peek, recognize, rest, value};
    pub(super) use nom::multi::{many0, separated_list1};
    pub(super) use nom::sequence::{preceded, terminated};
    pub(super) use nom::Parser;

    pub(super) use super::super::oracle_cost::{
        line_reduces_colored_mana_only, parse_gerund_cost, parse_oracle_cost,
    };
    #[cfg(test)]
    pub(super) use super::super::oracle_effect::parse_effect_chain_with_context;
    pub(super) use super::super::oracle_effect::subject::{
        parse_restriction_modes, static_mode_needs_grant_propagation,
    };
    pub(super) use super::super::oracle_effect::{parse_effect_chain, strip_trailing_duration};
    pub(super) use super::super::oracle_ir::context::ParseContext;
    pub(super) use super::super::oracle_ir::static_ir::StaticIr;
    pub(super) use super::super::oracle_nom::bridge::{nom_on_lower, nom_parse_lower};
    pub(super) use super::super::oracle_nom::condition as nom_condition;
    pub(super) use super::super::oracle_nom::error::OracleResult;
    pub(super) use super::super::oracle_nom::filter as nom_filter;
    pub(super) use super::super::oracle_nom::primitives as nom_primitives;
    pub(super) use super::super::oracle_nom::quantity as nom_quantity;
    pub(super) use super::super::oracle_nom::target as nom_target;
    pub(super) use super::super::oracle_quantity::{
        parse_cda_quantity, parse_event_context_quantity, parse_for_each_clause, parse_quantity_ref,
    };
    pub(super) use super::super::oracle_target::{
        distribute_controller_to_or, parse_block_exception_phrase, parse_block_filter_phrase,
        parse_combat_status_prefix, parse_counter_suffix, parse_filter_phrase_union,
        parse_mana_value_suffix, parse_target, parse_that_clause_suffix, parse_type_phrase_folding,
        scope_target_spell_phrase, type_filter_includes_card, BlockFilterPhrase,
    };
    pub(super) use super::super::oracle_util::{
        has_unconsumed_conditional, infer_core_type_for_subtype, parse_comparator_prefix,
        parse_mana_symbols, parse_number, parse_subtype, strip_after, strip_reminder_text,
        TextPair, SELF_REF_PARSE_ONLY_PHRASES, SELF_REF_TYPE_PHRASES,
    };
    pub(super) use crate::types::ability::{
        AbilityCost, AbilityDefinition, AbilityKind, AbilityTag, ActivationRestriction,
        AttachmentKind, BasicLandType, CardPlayMode, ChosenSubtypeKind, ColorChangeMode,
        CombatRelation, CombatRelationSubject, Comparator, ContinuousModification, ControllerRef,
        CostCategory, CountScope, DamageAssignmentBasis, FilterProp, ObjectScope, ParsedCondition,
        PlayerFilter, PlayerRelation, PtStat, PtValueScope, QuantityExpr, QuantityRef,
        RoundingMode, SharedQuality, SharedQualityRelation, StaticCondition, StaticDefinition,
        TargetFilter, TypeFilter, TypedFilter,
    };
    pub(super) use crate::types::card_type::{
        noncreature_subtype_set, CoreType, SubtypeSet, Supertype,
    };
    pub(super) use crate::types::counter::{parse_counter_type, CounterMatch};
    pub(super) use crate::types::event_kinds::ActivatedAbilityKind;
    pub(super) use crate::types::keywords::{Keyword, KeywordKind};
    pub(super) use crate::types::mana::{ManaColor, ManaCost, ManaType, SpecialAction};
    pub(super) use crate::types::phase::Phase;
    pub(super) use crate::types::statics::{
        ActivationExemption, AdditionalCostTaxAction, AttackDefenderScope, BlockExceptionKind,
        CastCostMode, CastExtraCost, CastFreeOrigin, CastFrequency, CastingProhibitionCondition,
        CausingObject, CombatAloneAction, CombatAloneRequirement, ControlledCreatureEvent,
        CostModifyMode, CostPaymentProhibition, CostReductionReach, CrewAction,
        CrewContributionKind, ExileCardPool, ExileCastCost, ExileCastGrantee, ExileCastTiming,
        GraveyardPermissionPool, HandSizeModification, PermissionCastLimit, PlayerCauseAction,
        ProhibitionScope, RequiredDefender, SearchProhibitionSubject, StaticMode,
        SuppressedTriggerEvent, TriggerCause, ZoneChangeQualifier,
    };
    pub(super) use crate::types::zones::Zone;
}

pub(super) use super::{
    oracle, oracle_effect, oracle_keyword, oracle_modal, oracle_nom, oracle_quantity,
    oracle_trigger,
};

mod anthem;
mod cda;
mod coin_flip;
mod cost_mod;
mod dispatch;
mod evasion;
mod grammar;
mod keyword_grant;
mod loyalty;
mod mana_transform;
mod restriction;
mod same_is_true;
mod shared;
mod static_helpers;
mod type_change;

pub(crate) use anthem::PrintedSubject;
pub(crate) use shared::parse_affected_scoped_static_condition;
pub(crate) use shared::parse_commander_subject_filter_prefix;
pub(crate) use shared::peel_color_quality_prefix;
pub(crate) use shared::{add_property, properties_allow_only_battlefield};

pub(crate) use dispatch::is_speed_unlock_sentence;
pub(crate) use dispatch::parse_damage_prevention_disabled_static;
pub(crate) use dispatch::parse_may_look_at_face_down_filter;
pub(crate) use dispatch::try_parse_counts_as_named_static;
pub(crate) use dispatch::{
    is_global_damage_result_static, is_lethal_damage_determined_by_power_static,
};
use dispatch::{parse_static_line_inner, InvertedAsLongAs};
pub(crate) use keyword_grant::is_nth_qualified_spell_flash_permission;
pub(crate) use loyalty::parse_activate_as_instant_permission_body;
use prelude::StaticIr;
pub(crate) use restriction::is_activation_spend_static;
pub(crate) use restriction::is_control_players_during_own_library_search;
pub(crate) use restriction::is_graveyard_cast_permission_lead;
pub(crate) use restriction::parse_legend_rule_exemption;
pub(crate) use restriction::try_parse_exclusive_own_cast_permission;
pub(crate) use restriction::try_parse_parenthesized_own_cast_zone_rule;

mod support {
    pub(super) use super::anthem::{
        bind_where_x_in_quantity_expr, parse_base_pt_dynamic, parse_base_pt_mana_value_dynamic,
        parse_base_pt_mod, parse_continuous_gets_has,
        parse_controlled_compound_continuous_subject_filter,
        parse_dynamic_for_each_pt_modifications, parse_dynamic_pt_in_text,
        parse_typed_you_control_subject_filter,
    };
    pub(super) use super::cost_mod::parse_cost_payment_prohibition_statics;
    pub(super) use super::evasion::{
        classify_block_exception, parse_compound_subject_keyword_static,
        parse_compound_subject_rule_static, parse_leading_except_for_rule_static,
        parse_property_descriptor, parse_rule_static_separator_nom,
        try_defender_exception_with_companion, try_parse_compound_subtypes,
        try_parse_scoped_must_attack_block, try_split_and_can_attack_despite_defender,
        try_split_and_can_block_additional, try_split_and_cant_activate_abilities,
        try_split_and_cant_attack, try_split_and_cant_attack_or_block,
        try_split_and_cant_attack_scoped, try_split_and_cant_be_attached,
        try_split_and_cant_be_blocked, try_split_and_cant_be_sacrificed,
        try_split_and_cant_be_targeted, try_split_and_cant_block, try_split_and_doesnt_untap,
        try_split_and_foreign_subject_grant, try_split_and_must_attack_block,
    };
    pub(super) use super::grammar::*;
    pub(super) use super::keyword_grant::{
        apply_spell_keyword_subject_constraints, fold_grant_cap_rider,
        parse_chosen_qualifier_subject, parse_continuous_modifications,
        parse_quoted_ability_modifications, push_grant_clause_modifications, split_keyword_list,
        with_protection_does_not_remove, RuleStaticPredicate,
    };
    pub(super) use super::restriction::{
        parse_cant_be_activated_exemption_in_text, parse_cant_draw_cards_or_gain_life,
        parse_cast_and_activate_only_during, parse_loss_exemption_statics,
        parse_relative_count_typed_cast_prohibitions, parse_temporal_prefix_cant_cast_or_activate,
        strip_casting_prohibition_subject,
    };
    pub(super) use super::shared::*;
    pub(super) use super::static_helpers::*;
    pub(super) use super::type_change::{
        parse_additive_type_clause, parse_additive_type_clause_modifications,
        parse_bare_becomes_type_replacement_modifications,
        parse_becomes_type_addition_modifications, parse_enchanted_is_type,
    };
    pub(super) use super::{lower_static_ir, parse_static_line};
}

pub(crate) use coin_flip::is_win_first_coin_flip_set_each_turn_static;
pub(crate) use cost_mod::{
    parse_activated_ability_cost_head, parse_alt_cost_frequency_prefix,
    parse_alternative_keyword_cost, parse_cast_spells_alternative_cost_multi,
    parse_collect_evidence_alt_cost, parse_spells_alternative_cost, ActivatedAbilityCostHead,
};
pub(crate) use evasion::{
    classify_block_exception, is_can_block_while_tapped_static, is_extra_blockers_static_candidate,
    is_forced_block_static_candidate, parse_forced_block_blocker_slot,
};
pub(crate) use grammar::cant_block_object_mode;
pub(crate) use grammar::is_all_creature_types_phrase;
pub(crate) use grammar::map_keyword;
pub(crate) use grammar::parse_pt_mod;
pub(crate) use grammar::promote_nested_ability_quotes;
pub(crate) use grammar::source_cant_be_blocked_by_population;
pub(crate) use grammar::split_type_retention_clause;
pub(crate) use grammar::typed_filter_for_subtype;
pub use keyword_grant::{classify_quoted_inner, parse_quoted_ability_modifications};
pub(crate) use keyword_grant::{
    find_refused_loyalty_grant_sentence, parse_chosen_qualifier_subject,
    parse_continuous_modifications, parse_graveyard_granted_keyword_kind, split_keyword_list,
    strip_enclosing_sentence_comma, try_parse_graveyard_keyword_grant_clause,
    try_parse_graveyard_keyword_grant_static,
};
pub(crate) use mana_transform::{
    is_unspent_mana_loss_causes_life_loss_static, try_parse_retain_unspent_mana_static,
};
pub(crate) use restriction::parse_cant_be_activated_exemption_in_text;
pub(crate) use restriction::parse_passive_cant_be_cast_spell_filter;
pub(crate) use restriction::try_parse_top_of_library_cast_permission;
pub(crate) use same_is_true::is_compound_owned_card_type_static;
pub(crate) use shared::canonicalize_anchor_label;
pub(crate) use shared::parse_activated_abilities_cant_be_activated;
pub(crate) use shared::parse_block_object_filter;
pub(crate) use shared::parse_cant_attack_defended_scope_nom;
pub(crate) use shared::parse_conditional_protection_grant_list;
pub(crate) use shared::parse_continuous_subject_filter;
pub(crate) use shared::parse_dynamic_x_clause;
pub(crate) use shared::parse_ignore_hexproof_static;
pub use shared::parse_static_line_multi;
pub(crate) use shared::parse_subtype_or_list_insensitive_prefix;
pub(crate) use shared::parse_targeting_bypass_tail;
pub(crate) use shared::split_functional_zones;
pub(crate) use shared::target_filter_is_your_graveyard;
pub(crate) use shared::GrantedCastKeywordKind;
pub(crate) use shared::{
    is_tiered_enters_with_additional_counters_static,
    parse_tiered_enters_with_additional_counters_pattern,
};
pub(crate) use shared::{
    parse_recipient_qualified_grants, recipient_qualified_definitions, RecipientQualifiedGrant,
};
pub(crate) use static_helpers::apply_raw_parenthetical_cant_cast_gate;
pub(crate) use static_helpers::bind_shares_quality_to_linked_exile;
pub(crate) use static_helpers::parse_basic_land_type_plural;
pub(crate) use static_helpers::parse_leading_turn_scope;
pub(crate) use static_helpers::peel_compound_all_quantified_conjuncts;
pub use static_helpers::unenforceable_gate_marker;
pub(crate) use type_change::parse_additive_type_clause_modifications;
pub(crate) use type_change::parse_inverted_base_pt_type_grant;
pub(crate) use type_change::parse_replacement_type_with_quoted_ability;

/// Parse a static/continuous ability line into a `StaticDefinition`.
#[tracing::instrument(level = "debug")]
pub fn parse_static_line(text: &str) -> Option<crate::types::ability::StaticDefinition> {
    let ir = parse_static_line_ir(text)?;
    Some(lower_static_ir(&ir))
}

/// CR 702.34a + CR 601.2f: Parse a self-spell cost modifier trailing a proven
/// Flashback clause (Visions of Ruin class).
pub(crate) fn parse_flashback_trailing_self_spell_cost_reduction(
    text: &str,
) -> Option<crate::types::ability::StaticDefinition> {
    let text = crate::parser::oracle_util::strip_reminder_text(text);
    let lower = text.to_lowercase();
    let mut def = static_helpers::try_parse_cost_modification(
        &text,
        &lower,
        Some(crate::types::game_state_kinds::CastingVariant::Flashback),
    )?;
    shared::populate_active_zones_from_condition(&mut def);
    Some(def)
}

/// IR production: parse a static line into `StaticIr` (pre-lowering).
pub(crate) fn parse_static_line_ir(text: &str) -> Option<StaticIr> {
    let definition = parse_static_line_inner(text, InvertedAsLongAs::Allow)?;
    Some(StaticIr {
        definition,
        source_text: text.to_string(),
        body_ir: None,
    })
}

/// Lowering: apply post-parse transforms to produce the final `StaticDefinition`.
///
/// **Every transform added here must be idempotent.** Recognizers that already
/// call `parse_static_line` (which lowers internally, above) and then hand the
/// result to `StaticIr::from_definition` cause this function to run a second
/// time over an already-lowered definition — the Class level-section arms in
/// `oracle_class.rs` are the current example, and they interpose
/// `wrap_static_with_class_level` between the two passes, so a transform must
/// also be stable under a condition it did not see on the first pass. Both
/// transforms below satisfy this today: `populate_active_zones_from_condition`
/// self-guards on `active_zones.is_empty()` and its collector ignores
/// `ClassLevelGE`, and `bind_counter_anaphor_to_recipient` rewrites only
/// `ObjectScope::Anaphoric`, of which none survive the first pass, and the
/// counter-kind census's `SelfRef` pronoun placeholder only when binding it to
/// the recipient — the rewritten filter is no longer `SelfRef`, and a
/// self-scoped static leaves `SelfRef` as it is, so a second pass is a no-op. A
/// non-idempotent transform added here would silently double-apply across every
/// such site.
pub(crate) fn lower_static_ir(ir: &StaticIr) -> crate::types::ability::StaticDefinition {
    let mut def = ir.definition.clone();
    shared::populate_active_zones_from_condition(&mut def);
    // CR 611.3a: a bare counter anaphor in a per-recipient continuous static
    // names the affected object, not the source. Rebound here — after every
    // builder has produced its definition — so the transform is single-authority
    // rather than repeated in anthem / type_change / grammar.
    shared::bind_counter_anaphor_to_recipient(&mut def);
    def
}

#[cfg(test)]
mod tests;

/// Test helpers shared by `tests.rs` and the tests relocated out of it.
#[cfg(any(test, feature = "test-support"))]
pub mod test_helpers {
    /// The interposed player class Weathered Sentinels prints, shared by every
    /// static-side row below so the three-production rows cannot drift from the card.
    pub const P3_SEG: &str = "players who attacked you during their last turn";
}

#[cfg(test)]
mod snapshot_tests;
