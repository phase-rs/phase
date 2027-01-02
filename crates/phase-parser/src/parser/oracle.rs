mod printed_clause;
use crate::types::ability::PrintedProducer;
use std::{borrow::Cow, num::NonZeroU8, ops::ControlFlow};

use crate::parser::oracle_nom::error::{OracleError, OracleResult};
use nom::branch::alt;
use nom::bytes::complete::{tag, take_till, take_until, take_while};
use nom::character::complete::{anychar, multispace0};
use nom::combinator::{all_consuming, map, not, opt, recognize, value};
use nom::multi::{many1, separated_list1};
use nom::sequence::{preceded, terminated};
use nom::Parser;
use serde::{Deserialize, Serialize};

use crate::types::ability::{
    filter_contains, filter_contains_filter_prop, graveyard_destination_rider,
    is_graveyard_exile_rider_subability, rebind_chosen_parity_to_source,
    retarget_chosen_card_type_to_creature_type, AbilityCondition, AbilityCost, AbilityDefinition,
    AbilityKind, AbilityTag, ActivationManaPaymentRestriction, ActivationRestriction,
    AdditionalCost, CardPlayMode, CastFromZoneDriver, CastManaSpentMetric, CastTimingPermission,
    CastingPermission, CastingRestriction, ChoiceType, ChosenSubtypeKind, ContinuousModification,
    ControllerRef, CostReduction, CounterSourceRider, DamageRedirectTarget,
    DelayedTriggerCondition, DelayedTriggerLifetime, Duration, Effect, EffectScope, FilterProp,
    GuardReading, LingeringCastBudget, ModalChoice, ParitySource, ParsedCondition,
    PermissionGrantee, PlayerFilter, QuantityExpr, QuantityRef, ReplacementDefinition,
    ReplacementMode, ResolutionCastWindow, SolveCondition, SpellCastingOption, StaticCondition,
    StaticDefinition, SubAbilityLink, TapStateChange, TargetFilter, TriggerCondition,
    TriggerDefinition, TypeFilter, TypedFilter, UnloweredGuard, VoteSubject,
};
use crate::types::ability_visit::{
    granter_symbols, visit_ability_def_scoped, visit_direct_effect_ability_payloads,
    DefinitionNode, ResolutionScope,
};
use crate::types::card::DraftEffect;
use crate::types::card_type::CoreType;
use crate::types::format::{DeckCopyLimit, DeckSizeOverride, PregameColorChoice};
use crate::types::keywords::{EscapeCost, FlashbackCost, Keyword, KeywordKind};
use crate::types::mana::{ManaCost, ManaSpellGrant};
use crate::types::phase::Phase;
use crate::types::player::PlayerId;
use crate::types::replacements::ReplacementEvent;
use crate::types::statics::{
    CastFrequency, GraveyardPermissionPool, PermissionCastLimit, StaticMode,
};
use crate::types::triggers::TriggerMode;
use crate::types::zones::Zone;

use super::oracle_nom::bridge::{nom_on_lower, nom_parse_lower, split_once_on_lower};
use super::oracle_nom::condition::{parse_graveyard_keyword_grant_sentence, parse_inner_condition};
use super::oracle_nom::prevention::has_each_time_event_relative_prevention;
use super::oracle_nom::primitives::{
    parse_number as nom_parse_number, parse_object_recipient_pronoun, parse_period_sentences,
    scan_at_word_boundaries, scan_contains, scan_last_at_word_boundaries_with_offset,
    scan_preceded,
};

use super::oracle_attraction::parse_attraction_visit_triggers;
use super::oracle_casting::{
    additional_cost_line_text, extract_spend_only_on_x_prefix, is_cast_this_spell_only_line,
    parse_additional_cost_copy_trigger, parse_additional_cost_line, parse_casting_restriction_line,
    parse_conditional_self_payment, parse_spell_casting_option_line,
    split_additional_cost_trailing_spell_reduction, split_additional_cost_when_you_do,
};
use super::oracle_class::parse_class_oracle_text;
use super::oracle_classifier::{
    has_roll_die_pattern, has_trigger_prefix, is_ability_activate_cost_static,
    is_alternative_keyword_cost_pattern, is_as_enters_becomes_choice_pattern,
    is_cant_win_lose_compound, is_cast_spells_alternative_cost_pattern,
    is_collect_evidence_alt_cost_pattern, is_compound_turn_limit, is_defiler_cost_pattern,
    is_enters_tapped_cant_untap_compound, is_enters_with_counter_replacement_line,
    is_enters_with_counter_trigger, is_flashback_equal_mana_cost, is_granted_static_line,
    is_instead_replacement_line, is_instruction_led_replacement_rider, is_one_time_boon_grant_line,
    is_opening_hand_begin_game, is_pay_life_as_colored_mana_pattern, is_replacement_pattern,
    is_spells_alternative_cost_pattern, is_static_pattern, is_vehicle_tier_line, lower_starts_with,
    should_defer_spell_to_effect, split_flashback_trailing_self_spell_cost_reduction,
    strip_entry_this_way_riders,
};
use super::oracle_condition::parse_restriction_condition;
use super::oracle_cost::{parse_activation_cost, parse_single_cost, try_parse_cost_reduction};
use super::oracle_dispatch::{dispatch_line_nom, NomDispatchIr};
use super::oracle_effect::gap_diagnosis;
use super::oracle_effect::imperative::{
    PREVENT_DEALT_BY_TARGET_GAP, PREVENT_RECIPIENT_TARGET_ROLE_GAP, PREVENT_UNCONSUMED_QUANTITY_GAP,
};
use super::oracle_effect::sequence::try_parse_same_is_true_continuation;
use super::oracle_effect::{
    ability_chain_grants_chosen_color_keyword, append_to_deepest_sub_ability,
    contains_mass_population_anaphor, continuous_grant_population, each_target_filter_mut,
    lower_ability_ir, mass_population_filter, parse_ability_ir_standalone,
    parse_ability_ir_with_context, parse_additional_cost_instead_condition_fragment,
    parse_effect_chain_with_context_and_provenance, parse_phase_name_set,
    parse_windowed_replacement_install_ir, pending_tracked_set_before_roll,
    rewrite_condition_keyword, rewrite_conditional_grant_parent_to_filter,
    target_filter_controller_ref, try_parse_temporal_delayed_trigger_ability,
};
use super::oracle_ir::ast::parsed_clause;
use super::oracle_ir::context::{
    sole_single_object_cost_binding, ChainPriorPublishers, ParseContext, PrintedActivationBody,
    ResolvedChainRoot, SpellAnaphorBinding,
};
use super::oracle_ir::diagnostic::ClauseGapKind;
use super::oracle_ir::diagnostic::OracleDiagnostic;
use super::oracle_ir::doc::{
    stamp_printed_ability_slot, stamp_printed_trigger_slot, OracleDocBuilder, OracleDocIr,
    OracleItemId, OracleItemIr, OracleNodeIr, OracleSourceSpan, OracleUnitSource,
    PrintedAbilityIndex, PrintedTriggerIndex, RelationSynthesisIr, SpellPayloadIr,
    UnsupportedAbilityCategory, UnsupportedAbilityIr,
};
use super::oracle_ir::effect_chain::{
    AbilityIr, AbilityRootTransform, AbilityShellIr, EffectChainIr, InjectedColorChoice,
    ResidualConditionPolicy, ShellStage,
};
use super::oracle_ir::feature::ItemIdTracks;
use super::oracle_ir::relation::{DocumentRelationIr, LinkedChoiceKind, LinkedExileOutcome};
use super::oracle_ir::replacement::ReplacementIr;
use super::oracle_ir::static_ir::StaticIr;
use super::oracle_ir::trace::{
    document_candidate, parsed_candidate, OuterRoute, ParseObserver, ParserTrace,
    PayloadVisibility, TraceStage,
};
use super::oracle_ir::trigger::{TriggerBody, TriggerIr, TriggerNodeIr};
pub use super::oracle_keyword::keyword_display_name;
use super::oracle_keyword::{
    is_keyword_cost_line, is_kicker_family_line, is_splice_declaration,
    parse_kicker_additional_cost_line, parse_router_keyword_fragment, parse_router_keyword_line,
    parse_router_keyword_list, raise_suspend_x_floor,
};
use super::oracle_level::parse_level_blocks;
use super::oracle_modal::{
    extract_ability_word_reminder_body, lower_oracle_block_ir, parse_oracle_block,
    split_short_label_prefix, strip_ability_word, strip_ability_word_with_name,
    strip_flavor_word_with_name, AnchorModeIr, OracleBlockIr, FLAVOR_WORD_COST_LABEL_MAX_WORDS,
};
#[cfg(test)]
use super::oracle_replacement::parse_as_enters_one_shot_replacement;
use super::oracle_replacement::{
    as_long_as_gate_is_unparsed, damage_prevention_fails_closed, enters_with_fails_closed,
    find_copy_verb_present, is_as_self_enters_frame, lower_as_enters_becomes_choice_modal,
    lower_as_enters_or_face_up_counters, lower_replacement_ir,
    parse_as_enters_one_shot_replacement_with_provenance, parse_bidirectional_damage_prevention,
    parse_escape_entry_counter_override, parse_oneshot_damage_replacement, parse_replacement_line,
    parse_replacement_line_ir, parse_whenever_you_cast_enters_with_outcome,
    parse_windowed_graveyard_redirect_install, CastEntersWithOutcome, EntersWithGap,
};
use super::oracle_saga::{is_saga_chapter, parse_saga_chapters};
use super::oracle_spacecraft::parse_spacecraft_threshold_lines;
use super::oracle_special::{
    normalize_self_refs_for_static, parse_cumulative_upkeep_keyword, parse_defiler_cost_reduction,
    parse_die_result_branches_ir, parse_harmonize_keyword, parse_mayhem_keyword,
    parse_solve_condition, try_parse_die_roll_table,
};
use super::oracle_static::{
    find_refused_loyalty_grant_sentence, is_graveyard_cast_permission_lead,
    is_speed_unlock_sentence, lower_static_ir, parse_alternative_keyword_cost,
    parse_cast_spells_alternative_cost_multi, parse_collect_evidence_alt_cost,
    parse_flashback_trailing_self_spell_cost_reduction, parse_spells_alternative_cost,
    parse_static_line_multi, try_parse_exclusive_own_cast_permission,
    try_parse_graveyard_keyword_grant_clause, try_parse_graveyard_keyword_grant_static,
    try_parse_parenthesized_own_cast_zone_rule, try_parse_top_of_library_cast_permission,
    GrantedCastKeywordKind,
};
use super::oracle_target::LinkedExileReturnHost;
use super::oracle_trigger::{
    lower_trigger_ir, lower_trigger_node_ir, parse_trigger_lines_at_index,
    parse_trigger_lines_at_index_ir,
};
use super::oracle_util::{
    mask_multiline_reminder_text, normalize_card_name_refs, normalize_card_name_refs_reporting,
    parse_mana_symbols, parse_number, render_granting_self_reference,
    split_same_is_true_static_tail, strip_reminder_text, TextPair,
};

/// Collected parsed abilities from Oracle text.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParsedAbilities {
    pub abilities: Vec<AbilityDefinition>,
    pub triggers: Vec<TriggerDefinition>,
    pub statics: Vec<StaticDefinition>,
    pub replacements: Vec<ReplacementDefinition>,
    /// Keywords extracted from Oracle text keyword-only lines (e.g. "Protection from multicolored").
    /// Merged with MTGJSON keywords in the loader to form the complete keyword set.
    pub extracted_keywords: Vec<Keyword>,
    /// Modal spell metadata, set when Oracle text begins with "Choose one —" etc.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modal: Option<ModalChoice>,
    /// Additional casting cost parsed from "As an additional cost..." text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub additional_cost: Option<AdditionalCost>,
    /// Spell-casting restrictions parsed from Oracle text.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub casting_restrictions: Vec<CastingRestriction>,
    /// Spell-casting options parsed from Oracle text.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub casting_options: Vec<SpellCastingOption>,
    /// CR 720.3a: Solve condition for Case enchantments.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub solve_condition: Option<SolveCondition>,
    /// CR 207.2c + CR 601.2f: Strive per-target surcharge cost.
    /// "This spell costs {X} more to cast for each target beyond the first."
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strive_cost: Option<ManaCost>,
    /// Typed diagnostic warnings from silent fallback patterns during parsing (D-12).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parse_warnings: Vec<OracleDiagnostic>,
}

fn merge_kicker_additional_cost(slot: &mut Option<AdditionalCost>, incoming: AdditionalCost) {
    match incoming {
        AdditionalCost::Kicker {
            costs: incoming_costs,
            repeatability: crate::types::ability::AdditionalCostRepeatability::Once,
        } => {
            if let Some(AdditionalCost::Kicker {
                costs,
                repeatability: crate::types::ability::AdditionalCostRepeatability::Once,
            }) = slot.as_mut()
            {
                costs.extend(incoming_costs);
            } else {
                *slot = Some(AdditionalCost::Kicker {
                    costs: incoming_costs,
                    repeatability: crate::types::ability::AdditionalCostRepeatability::Once,
                });
            }
        }
        incoming => *slot = Some(incoming),
    }
}

fn definition_grants_flashback(def: &AbilityDefinition) -> bool {
    let grants_here = match &*def.effect {
        Effect::GenericEffect {
            static_abilities, ..
        } => static_abilities.iter().any(|static_def| {
            static_def.modifications.iter().any(|modification| {
                matches!(
                    modification,
                    crate::types::ability::ContinuousModification::AddKeyword { keyword }
                        if keyword.kind() == KeywordKind::Flashback
                )
            })
        }),
        _ => false,
    };

    grants_here
        || def
            .sub_ability
            .as_deref()
            .is_some_and(definition_grants_flashback)
}

pub fn parse_attack_exert_header(input: &str) -> OracleResult<'_, Option<StaticCondition>> {
    map(parse_attack_exert_header_parts, |header| header.condition).parse(input)
}

/// CR 508.1g + CR 701.43a: the parts of an "[if <condition>, ]you may exert <object> as
/// <subject> attacks" header, so the swallow audit can tie the gate to the same attacker
/// without re-implementing this grammar.
pub(super) struct AttackExertHeader<'a> {
    pub condition: Option<StaticCondition>,
    pub exerted_object: &'a str,
    pub attacking_subject: &'a str,
}

pub(super) fn parse_attack_exert_header_parts(
    input: &str,
) -> OracleResult<'_, AttackExertHeader<'_>> {
    let (input, condition) = opt(preceded(
        tag("if "),
        terminated(parse_inner_condition, tag(", ")),
    ))
    .parse(input)?;
    let (input, _) = tag("you may exert ").parse(input)?;
    let (input, exerted_object) = take_until(" as ").parse(input)?;
    let (input, _) = tag(" as ").parse(input)?;
    let (input, attacking_subject) =
        alt((tag("it"), tag("he"), tag("she"), tag("they"))).parse(input)?;
    let (input, _) = tag(" attacks").parse(input)?;
    Ok((
        input,
        AttackExertHeader {
            condition,
            exerted_object,
            attacking_subject,
        },
    ))
}

pub fn parse_unknown_conditioned_attack_exert_header(input: &str) -> OracleResult<'_, ()> {
    let (input, _) = tag("if ").parse(input)?;
    let (input, _) = take_until(", you may exert ").parse(input)?;
    let (input, _) = tag(", you may exert ").parse(input)?;
    let (input, _) = take_until(" as ").parse(input)?;
    let (input, _) = tag(" as ").parse(input)?;
    let (input, _) = alt((tag("it"), tag("he"), tag("she"), tag("they"))).parse(input)?;
    value((), tag(" attacks")).parse(input)
}

fn parse_commander_permission_sentence(input: &str) -> nom::IResult<&str, (), OracleError<'_>> {
    let (input, subject) = take_until(" can be your commander").parse(input)?;
    if subject.trim().is_empty() {
        return Err(nom::Err::Error(OracleError::new(
            input,
            nom::error::ErrorKind::Fail,
        )));
    }
    let (input, _) = tag(" can be your commander").parse(input)?;
    let (input, _) = opt(tag(".")).parse(input)?;
    Ok((input, ()))
}

/// Deck-construction permission text has no runtime ability to resolve.
pub fn is_commander_permission_sentence(line: &str) -> bool {
    let lower = line.trim().to_ascii_lowercase();
    let parsed = all_consuming(parse_commander_permission_sentence)
        .parse(lower.as_str())
        .is_ok();
    parsed
}

/// `Ok(Some(_))`: every sentence is a replacement; `Ok(None)`: not this shape
/// (the caller retries the line whole); `Err(gap)`: a sentence fails closed, so
/// the whole line is one gap.
fn parse_replacement_sentence_sequence_ir(
    line: &str,
    card_name: &str,
) -> Result<Option<Vec<ReplacementIr>>, EntersWithGap> {
    // CR 614.1c: Effects that read "[This permanent] enters with ...",
    // "As [this permanent] enters ...", or "[This permanent] enters as ..."
    // are replacement effects.
    // CR 614.12: Some replacement effects modify how a permanent enters the battlefield.
    let Ok((_, sentences)) = parse_replacement_sentences(line) else {
        return Ok(None);
    };
    if sentences.len() < 2 {
        return Ok(None);
    }

    let mut replacements = Some(Vec::with_capacity(sentences.len()));
    let mut sentences = sentences.into_iter().peekable();
    while let Some(sentence) = sentences.next() {
        if !is_replacement_pattern(&sentence.to_lowercase()) {
            return Ok(None);
        }
        if let Some(next) = sentences.peek().copied() {
            if let Some(pair) = parse_escape_entry_counter_override(sentence, next, card_name) {
                sentences.next();
                if let Some(parsed) = replacements.as_mut() {
                    parsed.extend(pair);
                }
                continue;
            }
        }
        match parse_replacement_line_ir(sentence, card_name) {
            Some(ir) => {
                if let Some(parsed) = replacements.as_mut() {
                    parsed.push(ir);
                }
            }
            // CR 614.1c + CR 122.6: a sentence that prints a counter placement
            // no reader reads fails closed for the whole line. Retrying the line
            // whole would read only the FIRST sentence's "with" payload and drop
            // this one while reporting the line supported.
            None if enters_with_fails_closed(sentence, card_name)
                == Some(EntersWithGap::Clause) =>
            {
                return Err(EntersWithGap::Clause);
            }
            None => replacements = None,
        }
    }
    Ok(replacements)
}

/// Split a replacement line into its period-terminated sentences, requiring the
/// line to be fully consumed (a trailing unterminated fragment rejects the whole
/// line, so the multi-sentence replacement path never sees a partial tail).
///
/// Segmentation itself is delegated to `oracle_nom::primitives::parse_period_sentences`,
/// the single authority shared with `oracle_classifier::strip_entry_this_way_riders`.
fn parse_replacement_sentences(input: &str) -> OracleResult<'_, Vec<&str>> {
    all_consuming(parse_period_sentences).parse(input)
}

// CR 100.2a / CR 903.5b: Deck-construction overrides like "A deck can have
// any number of cards named X." (Tempest Hawk, Rat Colony, Relentless Rats,
// Persistent Petitioners, Shadowborn Apostle, etc.) and bounded variants like
// "A deck can have up to seven cards named Seven Dwarves." (also Nazgûl → 9)
// are deck-construction metadata that override CR 100.2a's four-of limit and
// the CR 903.5b Commander singleton rule. They have no runtime effect to
// resolve. The same combinator both extracts the typed `DeckCopyLimit` (for
// deck validation) and recognizes the line so it does not fall through to
// `Effect::Unimplemented { name: "static_structure", .. }`.

/// Consume the trailing card-name subject of a deck-construction sentence.
///
/// Rejects an empty subject so "... named ." cannot match. The predicate
/// accepts the raw card name, the engine's normalized self-reference "~", and
/// Unicode letters (Rust `char::is_alphanumeric` accepts "û" in "Nazgûl").
fn parse_deck_limit_subject(input: &str) -> OracleResult<'_, &str> {
    let (rest, subject) = take_while(|c: char| {
        c.is_alphanumeric() || c == ' ' || c == '\'' || c == ',' || c == '-' || c == '~'
    })
    .parse(input)?;
    if subject.trim().is_empty() {
        return Err(nom::Err::Error(OracleError::new(
            input,
            nom::error::ErrorKind::Fail,
        )));
    }
    Ok((rest, subject))
}

/// Consume " card named " / " cards named " (plural tried first; `tag` is
/// all-or-nothing so the singular cannot shadow the plural).
fn parse_card_s_named(input: &str) -> OracleResult<'_, ()> {
    value((), alt((tag(" cards named "), tag(" card named ")))).parse(input)
}

/// CR 100.2a / CR 903.5b: Parse a single deck-construction copy-limit sentence
/// into a typed [`DeckCopyLimit`]. Accepts the optional "DCI ruling — " /
/// "DCI ruling - " prefix (Once More with Feeling). The caller wraps this in
/// `all_consuming` so the subject must be fully consumed (no trailing remainder
/// regresses the card to Unimplemented).
fn parse_deck_copy_limit(input: &str) -> OracleResult<'_, DeckCopyLimit> {
    let (input, _) = opt(alt((tag("dci ruling \u{2014} "), tag("dci ruling - ")))).parse(input)?;
    let (input, limit) = alt((
        // Variant 1: "a deck can have any number of cards named X" — Unlimited.
        (
            tag("a deck can have any number of cards named "),
            parse_deck_limit_subject,
        )
            .map(|_| DeckCopyLimit::Unlimited),
        // Variants 2/3/4: "a deck can have {up to|only} N card(s) named X" — UpTo(N).
        preceded(
            tag("a deck can have "),
            (
                alt((value((), tag("up to ")), value((), tag("only ")))),
                nom_parse_number,
                parse_card_s_named,
                parse_deck_limit_subject,
            ),
        )
        .map(|(_, n, _, _)| DeckCopyLimit::UpTo(n)),
        // Variant 5: Megalegendary reminder body — singleton, no subject.
        value(
            DeckCopyLimit::UpTo(1),
            tag("your deck can have only one copy of this card"),
        ),
    ))
    .parse(input)?;
    let (input, _) = opt(tag(".")).parse(input)?;
    Ok((input, limit))
}

/// CR 100.2a / CR 903.5b: Run the copy-limit combinator over a single
/// lowercased fragment, tolerating leading prose by trying each sentence within
/// it. The deck-limit sentence is sometimes its own line ("...\nA deck can
/// have...") and sometimes the tail sentence of a multi-sentence line
/// ("...you control. A deck can have..."), so both must be reachable.
fn copy_limit_from_fragment(fragment: &str) -> Option<DeckCopyLimit> {
    let lower = fragment.trim().to_ascii_lowercase();
    // Each ". "-separated sentence is a candidate; the combinator's trailing
    // `opt(".")` absorbs a present period and tolerates its absence.
    for sentence in lower.split(". ") {
        if let Ok((_, limit)) =
            all_consuming(parse_deck_copy_limit).parse(sentence.trim_end_matches('.').trim())
        {
            return Some(limit);
        }
    }
    None
}

/// CR 100.2a / CR 903.5b: Extract the deck-construction copy limit from a card's
/// full Oracle text, scanning each line AND each parenthesized reminder-text
/// body (Vazal, the Compleat's Megalegendary limit lives only in the reminder
/// body). The first match wins.
pub fn compute_deck_copy_limit_from_text(text: &str) -> Option<DeckCopyLimit> {
    for line in text.lines() {
        if let Some(limit) = copy_limit_from_fragment(line) {
            return Some(limit);
        }
        // Reminder-text bodies, e.g. "Megalegendary (Your deck can have ...)".
        let mut rest = line;
        while let Some(open) = rest.find('(') {
            let after = &rest[open + 1..];
            let Some(close) = after.find(')') else { break };
            if let Some(limit) = copy_limit_from_fragment(&after[..close]) {
                return Some(limit);
            }
            rest = &after[close + 1..];
        }
    }
    None
}

/// Recognizer for deck-construction copy-limit sentences — deck-construction
/// text consumed silently by the parser so it does not fall through to
/// `Effect::Unimplemented { name: "static_structure", .. }`. Also matches the
/// bare "Megalegendary" keyword line, whose copy limit lives in the reminder
/// body of the same logical line (handled by `compute_deck_copy_limit_from_text`).
pub fn is_deck_construction_copy_limit_sentence(line: &str) -> bool {
    let lower = line.trim().to_ascii_lowercase();
    all_consuming(parse_deck_copy_limit)
        .parse(lower.as_str())
        .is_ok()
        || lower.trim() == "megalegendary"
}

/// CR 207.2c / CR 207.2d: Strip one leading italic label from a deck-construction sentence.
///
/// The label is an ability word or a flavor word ("Rulebreaker", "Impossible Girl") and
/// carries no rules meaning. It is a run of alphanumeric words before " — " or " - ".
/// Sentence punctuation (a comma, a period, a brace) ends the run, so no ordinary sentence
/// reads as a label. Every caller is an all-consuming recognizer that re-validates the
/// remainder, so no word cap applies. Combinators only: `opt` backtracks when no dash
/// follows, leaving the input untouched.
fn strip_deck_construction_label(input: &str) -> OracleResult<'_, ()> {
    use nom::bytes::complete::take_while1;
    opt(terminated(
        separated_list1(
            tag(" "),
            take_while1(|character: char| character.is_alphanumeric()),
        ),
        alt((tag(" \u{2014} "), tag(" - "))),
    ))
    .parse(input)
    .map(|(rest, _)| (rest, ()))
}

/// Parse `"if <this card> is your commander, "`, binding the subject to this face.
///
/// The subject is this face's own name or `~`. Shared by the CR 903.5a maximum-size sentence
/// and the CR 903.4b pre-game color choice; a partner that merely shares the deck never
/// matches. `~` is tried first, so an empty card name cannot short-circuit the `alt`.
fn parse_if_this_card_is_your_commander<'a>(
    input: &'a str,
    card_name_lower: &str,
) -> OracleResult<'a, ()> {
    value(
        (),
        (
            tag("if "),
            alt((tag("~"), tag(card_name_lower))),
            tag(" is your commander, "),
        ),
    )
    .parse(input)
}

/// CR 903.5a: Parse a deck-construction maximum-size sentence into ().
/// Class A (Whtz, the Bibliophile): "a deck with this commander has no
/// maximum deck size". Class B (Covert Blue Mage): "if <subject> is your
/// commander, your starting deck can contain any number of cards beyond the
/// maximum deck size" — the subject must be this face (card name or "~"), bound
/// by [`parse_if_this_card_is_your_commander`]; a partner that merely shares the
/// deck MUST NOT match (the hostile partner-neither-Rulebreaker row). Class C/D
/// (companions, Rulebreaker keyword) never reach this shape. The leading
/// ability-word label is stripped by [`strip_deck_construction_label`].
fn parse_deck_size_sentence<'a>(input: &'a str, card_name_lower: &str) -> OracleResult<'a, ()> {
    let (input, _) = strip_deck_construction_label(input)?;
    alt((
        // Class A: no-maximum marker (Whtz).
        value(
            (),
            terminated(
                tag("a deck with this commander has no maximum deck size"),
                opt(tag(".")),
            ),
        ),
        // Class B: beyond-maximum marker (Covert Blue Mage).
        (|input: &'a str| -> OracleResult<'a, ()> {
            let (input, _) = parse_if_this_card_is_your_commander(input, card_name_lower)?;
            let (input, _) = tag(
                "your starting deck can contain any number of cards beyond the maximum deck size",
            )
            .parse(input)?;
            let (input, _) = opt(tag(".")).parse(input)?;
            Ok((input, ()))
        }),
    ))
    .parse(input)
}

/// CR 903.5a: Recognize a deck-construction maximum-size sentence so the line
/// is consumed as [`DeckSizeOverride`] metadata (see
/// `compute_no_maximum_deck_size_from_text`, read by deck validation) instead
/// of falling through to an unimplemented gap (see `Effect::unimplemented`).
pub fn is_deck_construction_size_sentence(line: &str, card_name: &str) -> bool {
    let lower = line.trim().to_ascii_lowercase();
    let card_name_lower = card_name.trim().to_ascii_lowercase();
    let mut recognize = all_consuming(|input| parse_deck_size_sentence(input, &card_name_lower));
    recognize.parse(lower.as_str()).is_ok()
}

/// CR 903.5a: Extract the deck-construction no-maximum marker from a card's
/// full Oracle text, scanning each line. The marker sentence is its own
/// printed line ("Rulebreaker — A deck with this commander has no maximum
/// deck size."), so unlike the copy-limit tail sentences no per-sentence
/// split is needed; the same combinator both extracts the marker (for deck
/// validation) and recognizes the line. The first match wins. Reminder text
/// is stripped per line before matching: the Class B sentence carries its
/// 120-card example as a parenthetical on the same printed line, which would
/// otherwise defeat the all-consuming recognizer. Reminder-text bodies carry
/// no size sentence of their own, so they are stripped, never scanned.
pub fn compute_no_maximum_deck_size_from_text(
    text: &str,
    card_name: &str,
) -> Option<DeckSizeOverride> {
    for line in text.lines() {
        let stripped = strip_reminder_text(line);
        if stripped.is_empty() {
            continue;
        }
        if is_deck_construction_size_sentence(&stripped, card_name) {
            return Some(DeckSizeOverride::NoMaximum);
        }
    }
    None
}

/// CR 903.4b + CR 607.2p: Parse a commander's pre-game color choice paragraph into its choice.
///
/// Both sentences are required: the choice and the characteristic-defining ability printed
/// with it in the same paragraph are linked, and only the pair is the ability CR 903.4b
/// describes. Both subjects must be this face, its own name or `~`. The paragraph may sit
/// behind a flavor word ("Impossible Girl — "), stripped by [`strip_deck_construction_label`].
fn parse_pregame_color_choice_paragraph<'a>(
    input: &'a str,
    card_name_lower: &str,
) -> OracleResult<'a, PregameColorChoice> {
    let (input, _) = strip_deck_construction_label(input)?;
    let (input, _) = parse_if_this_card_is_your_commander(input, card_name_lower)?;
    // "Choose a color" has the player choose exactly one color. Every printed member of the
    // class says this, so the parser never produces another count.
    let (input, choice) = value(
        PregameColorChoice::Colors(NonZeroU8::MIN),
        tag("choose a color"),
    )
    .parse(input)?;
    let (input, _) = tag(" before the game begins. ").parse(input)?;
    // CR 607.2p: the linked characteristic-defining ability, whose subject is this face too.
    let (input, _) = alt((tag("~"), tag(card_name_lower))).parse(input)?;
    let (input, _) = tag(" is the chosen color").parse(input)?;
    let (input, _) = opt(tag(".")).parse(input)?;
    Ok((input, choice))
}

/// CR 903.4b + CR 607.2p: Extract a commander's pre-game color choice from its Oracle text.
///
/// The paragraph is one printed line, optionally behind a flavor word ("Impossible Girl — "
/// on Clara Oswald). Reminder text is stripped per line and the first match wins. The
/// card-data build is the only caller. Line dispatch and the coverage skip lists never call
/// it, so the paragraph's "~ is the chosen color" sentence still parses as unimplemented and
/// the card stays red in coverage until the prompt for a choice the deck leaves open and the
/// Layer-5 color are modelled (phase-rs/phase#5819).
pub fn compute_pregame_color_choice_from_text(
    text: &str,
    card_name: &str,
) -> Option<PregameColorChoice> {
    let card_name_lower = card_name.trim().to_ascii_lowercase();
    for line in text.lines() {
        let lower = strip_reminder_text(line).trim().to_ascii_lowercase();
        // Bound to locals so no temporary parser outlives `lower`.
        let mut recognize =
            all_consuming(|input| parse_pregame_color_choice_paragraph(input, &card_name_lower));
        let parsed = recognize.parse(lower.as_str());
        if let Ok((_, choice)) = parsed {
            return Some(choice);
        }
    }
    None
}

/// Recognizer for draft-time procedural sentences on Conspiracy / "draft
/// matters" cards (CR 905). These instruct the booster draft itself — "Draft
/// this card face up.", "As you draft a card, …", "During the draft, …",
/// "Immediately after the draft, …", "Instead of drafting …", "As long as this
/// card is face up during the draft, …" — and have no function during normal
/// play, where the engine never simulates a draft. Consumed silently so they
/// do not fall through to `Effect::Unimplemented`; any constructed-play
/// abilities printed on the same card (keywords, ETBs, activated abilities)
/// still parse through the normal line dispatch.
pub fn is_draft_matters_sentence(line: &str) -> bool {
    let lower = line.trim().to_ascii_lowercase();
    lower_starts_with(&lower, "draft this card face up")
        || lower_starts_with(&lower, "as you draft ")
        || lower_starts_with(&lower, "if you do, put this card into that booster pack")
        || lower_starts_with(&lower, "during the draft")
        || lower_starts_with(&lower, "immediately after the draft")
        || lower_starts_with(&lower, "instead of drafting ")
        || lower_starts_with(&lower, "as long as this card is face up during the draft")
        || lower_starts_with(&lower, "each player passes the last card")
}

/// CR 905.1a + CR 905.2: Identify a draft-time ability that changes the
/// booster-draft procedure rather than constructed-game resolution.
pub fn draft_effect_from_oracle_text(oracle_text: &str) -> Option<DraftEffect> {
    let lower = oracle_text.to_lowercase();
    let pair = TextPair::new(oracle_text, &lower);
    let parsed = nom_on_lower(pair.original, pair.lower, |input| {
        all_consuming(terminated(
            (
                terminated(
                    value((), tag("draft this card face up")),
                    tag("."),
                ),
                preceded(
                    multispace0,
                    terminated(
                        value(
                            (),
                            tag("as you draft a card, you may draft an additional card from that booster pack"),
                        ),
                        tag("."),
                    ),
                ),
                preceded(
                    multispace0,
                    terminated(
                        value((), tag("if you do, put this card into that booster pack")),
                        opt(tag(".")),
                    ),
                ),
            ),
            multispace0,
        ))
        .parse(input)
    });
    parsed.is_some().then_some(DraftEffect::AdditionalPick)
}

/// Whether Oracle text explicitly permits this card to be a commander.
pub fn oracle_text_allows_commander(oracle_text: &str, card_name: &str) -> bool {
    let normalized = normalize_card_name_refs(oracle_text, card_name);
    normalized.lines().any(is_commander_permission_sentence)
        || scan_contains(&oracle_text.to_ascii_lowercase(), "can be your commander")
}

/// CR 103.5b: "Any time you could mulligan and ~ is in your hand, you may ..."
/// (Serum Powder, No-Regrets Egret). Classified as `AbilityKind::Mulligan` —
/// the runtime path lives in `mulligan.rs`, never the stack resolver. The
/// inner effect is parsed via the normal effect-chain path so coverage / debug
/// tooling can read the shape of the action; the resolution guard in
/// `effects/mod.rs` skips it during stack resolution regardless of what the
/// inner effect happens to be.
///
/// # The conversion is by construction, not by corpus (Plan 05b U0-43)
///
/// `parse_effect_chain(t, k)` **is**
/// `lower_ability_ir(&parse_ability_ir_standalone(t, k))` — that is the entire
/// body of `parse_effect_chain` in `oracle_effect/mod.rs`, not a claim about it.
/// So splitting it into its two halves moves *where* the lowering happens
/// without changing *what* it produces, and both root stamps ride the shell,
/// applied after lowering exactly as the two lines they replace applied them.
/// No property of any card's text participates in the argument, so a future
/// printing reaching this recognizer is covered too.
///
/// `parse_ability_ir_standalone` is the mode-pinned wrapper for a site whose
/// original called `parse_effect_chain`; the argument list is unchanged, so the
/// `ChainLoweringMode` is inherited mechanically rather than by judgment.
///
/// **`clauses[0].parsed.optional` is deliberately NOT used.** CR 103.5b's "you
/// may perform that action" is a property of the whole printed ability, and the
/// shell stamps it unconditionally after lowering. Routing it through clause 0
/// instead would subject it to `assemble_effect_chain`'s conditional clause→root
/// mapping (four suppressions plus the `SearchOutsideGame` fold, which moves the
/// flag into an up-to count) and would additionally assume clause 0 becomes the
/// emitted root, which `ClauseDisposition` does not guarantee. See
/// `AbilityShellIr::optional`.
fn try_parse_mulligan_time_ability(line: &str, lower: &str) -> Option<AbilityIr> {
    let (_, rest) = nom_on_lower(line, lower, |input| {
        let (input, _) = tag("any time you could mulligan and ").parse(input)?;
        let (input, _) = alt((
            tag("~ is in your hand, you may "),
            tag("this card is in your hand, you may "),
        ))
        .parse(input)?;
        Ok((input, ()))
    })?;

    let mut ir = parse_ability_ir_standalone(rest, AbilityKind::Mulligan);
    // CR 103.5b: "the player MAY perform that action" — the optionality is
    // printed on the ability, so it is stamped on the shell, not on a clause.
    ir.shell.optional = true;
    ir.shell.description = Some(line.to_string());
    Some(ir)
}

/// CR 614.1c + CR 603.6d: emit the "As ~ enters, <one-shot>" replacement for
/// `line` when the gated arm accepts it. Shared by the two routing sites (the
/// Priority-7 static-shaped reroute and the post-Priority-8 last resort).
fn emit_as_enters_one_shot(
    emitter: &mut DocEmitter<'_>,
    item_line: usize,
    line: &str,
    card_name: &str,
) -> bool {
    let Some(definition) = parse_as_enters_one_shot_replacement_with_provenance(line, card_name)
    else {
        return false;
    };
    emitter.emit_at(
        item_line,
        OracleNodeIr::Replacement(ReplacementIr {
            history: definition.history,
            definition: definition.value,
            source_text: line.to_string(),
            execute_ir: None,
        }),
        OuterRoute::Replacement,
    );
    true
}

/// CR 614.1c + CR 608.2c: record the line-owned `enters_with_clause` gap for
/// `line` when the enters-with parser fails it closed with `Clause` (a clause
/// it owns but cannot carry, or a source enters-with sentence beside other
/// instructions). A `Gate` decline is left to the routes after this one, as in
/// the Class fallback. Shared by the trigger-prefixed (Priority 5-pre) and
/// for-each (Priority 7) replacement routes, which otherwise hand such a line to
/// a later parser that claims only part of it.
fn emit_enters_with_clause_gap(
    emitter: &mut DocEmitter<'_>,
    item_line: usize,
    line: &str,
    card_name: &str,
) -> bool {
    if enters_with_fails_closed(line, card_name) != Some(EntersWithGap::Clause) {
        return false;
    }
    emitter.ability_at(item_line, EntersWithGap::Clause.gap_ability(line));
    true
}

fn opening_hand_delay_phrase(input: &str) -> OracleResult<'_, DelayedTriggerCondition> {
    preceded(
        tag("at the beginning of "),
        alt((
            preceded(
                tag("your first "),
                map(
                    alt((
                        value(Phase::Upkeep, tag("upkeep")),
                        // CR 505.1a: The first main phase of the turn is precombat.
                        value(Phase::PreCombatMain, tag("main phase of the game")),
                    )),
                    |phase| DelayedTriggerCondition::AtNextPhaseForPlayer {
                        phase,
                        player: PlayerId(0),
                        gate: crate::types::ability::TurnGate::None,
                        binding: crate::types::ability::DelayedTriggerPlayerBinding::Controller,
                    },
                ),
            ),
            value(
                DelayedTriggerCondition::AtNextPhase {
                    phase: Phase::Upkeep,
                },
                tag("the first upkeep"),
            ),
        )),
    )
    .parse(input)
}

fn try_parse_opening_hand_reveal_delayed_trigger(
    line: &str,
    lower: &str,
) -> Option<crate::parser::oracle_ir::history_provenance::Lowered<AbilityDefinition>> {
    let (clause, _) = tag::<_, _, OracleError<'_>>(
        "you may reveal this card from your opening hand. if you do, ",
    )
    .parse(lower)
    .ok()?;
    let original_clause = &line[lower.len() - clause.len()..];
    let (condition, body) = nom_on_lower(original_clause, clause, |input| {
        terminated(opening_hand_delay_phrase, tag(", ")).parse(input)
    })
    .or_else(|| {
        let (offset, condition, _) = scan_last_at_word_boundaries_with_offset(clause, |input| {
            all_consuming(terminated(opening_hand_delay_phrase, opt(tag(".")))).parse(input)
        })?;
        let body = original_clause[..offset].trim_end();
        (!body.is_empty()).then_some((condition, body))
    })?;

    // CR 603.7 + CR 608.2k: delayed body, no announced parent target. Keep the
    // Standalone lowering mode this builder already used.
    let mut lowered = crate::parser::oracle_effect::lower_ability_ir_with_provenance(
        &crate::parser::oracle_effect::parse_ability_ir_standalone_with_spell_anaphor(
            body,
            AbilityKind::Spell,
            SpellAnaphorBinding::EventSource,
        ),
    );
    if has_unimplemented(&lowered.value) {
        return None;
    }

    let delayed = AbilityDefinition::new(
        AbilityKind::Spell,
        Effect::create_delayed_trigger(condition, lowered.value, None),
    );

    let mut def = AbilityDefinition::new(
        AbilityKind::BeginGame,
        Effect::Reveal {
            target: TargetFilter::SelfRef,
        },
    )
    .sub_ability(delayed)
    .description(line.to_string());
    def.optional = true;
    for record in &mut lowered.history {
        record
            .prepend(crate::parser::oracle_ir::history_provenance::InstructionStep::DelayedPayload);
        record.prepend(crate::parser::oracle_ir::history_provenance::InstructionStep::SubAbility);
    }
    Some(crate::parser::oracle_ir::history_provenance::Lowered {
        value: def,
        history: lowered.history,
    })
}

/// CR 103.6 / CR 103.6a: Parse an "opening hand, begin the game with ~ on the
/// battlefield" line into a `BeginGame` `AbilityDefinition`.
///
/// This is the sole detector for the begin-game class — the parser IS the
/// detector. It is built entirely from nom combinators; the preamble is matched
/// with explicit `alt`/`tag` over its known forms (never `take_until`, which
/// would skip arbitrary text and weaken the detector).
///
/// Two pieces of text the previous hardcoded branch dropped are now captured:
///   1. CR 122.1: an optional "with [N] [type] counter(s) on it" clause →
///      populates `Effect::ChangeZone::enter_with_counters`.
///   2. An optional "If you do, [effect]" follow-up sentence → becomes a
///      `sub_ability` gated by `AbilityCondition::effect_performed()`, so the dependent
///      effect only fires when the player accepts the begin-game opt-in.
///
/// Mirrors `try_parse_opening_hand_reveal_delayed_trigger` end-to-end shape and
/// is near-isomorphic to Forsaken City's `optional: true` + `IfYouDo`
/// sub-ability layout (Forsaken City proves `parse_effect_chain` handles the
/// "exile a card from your hand" tail).
fn parse_begin_game_clause(
    line: &str,
    lower: &str,
) -> Option<crate::parser::oracle_ir::history_provenance::Lowered<AbilityDefinition>> {
    // Closure consumes the structural prefix on the lowercased view. It returns
    // (not_starting_player, counters); the original-case remainder (mapped back
    // by `nom_on_lower`) is the "If you do, [effect]" tail — empty when absent.
    let ((not_starting_player, enter_with_counters), effect_text) = nom_on_lower(
        line,
        lower,
        |input| {
            // Preamble — explicit known forms, each ending in "you may ".
            // CR 103.6a (begin the game with that card on the battlefield);
            // Gemstone Caverns additionally gates on not being the starting player
            // (CR 103.1), captured as a bool so the condition is encoded below.
            let (input, not_starting_player) = alt((
                value(
                    true,
                    tag(
                        "if this card is in your opening hand and you're not the starting player, you may ",
                    ),
                ),
                value(false, tag("if this card is in your opening hand, you may ")),
                value(false, tag("if ~ is in your opening hand, you may ")),
            ))
            .parse(input)?;
            let (input, _) = tag("begin the game with ").parse(input)?;
            // Self-reference: `~` after normalization, or an object pronoun
            // (routed through the shared recipient-pronoun combinator).
            let (input, _) = alt((tag("~"), parse_object_recipient_pronoun)).parse(input)?;
            let (input, _) = tag(" on the battlefield").parse(input)?;

            // Optional "with [N] [type] counter(s) on it" clause (CR 122.1).
            let (input, counters) = opt(parse_begin_game_counter_clause).parse(input)?;

            // First sentence terminator.
            let (input, _) = tag(".").parse(input)?;

            // Optional "If you do, " follow-up prefix. When present, the remainder
            // is the dependent effect text; when absent, the remainder is empty.
            let (input, _) = opt(alt((tag(" if you do, "), tag(" if you do ")))).parse(input)?;

            Ok((input, (not_starting_player, counters.unwrap_or_default())))
        },
    )?;

    let mut def = AbilityDefinition::new(
        AbilityKind::BeginGame,
        // CR 103.6a: the card is put onto the battlefield from the opening hand.
        Effect::ChangeZone {
            actor: crate::types::ability::LibraryInstructionActor::Controller,
            library_shuffle: Default::default(),
            destination: Zone::Battlefield,
            target: TargetFilter::SelfRef,
            origin: Some(Zone::Hand),
            owner_library: false,
            enter_transformed: false,
            enters_under: None,
            enter_tapped: crate::types::zones::EtbTapState::Unspecified,
            enters_attacking: false,
            up_to: false,
            // CR 122.1: entry counters parsed from "with [N] [type] counter(s) on it".
            enter_with_counters,
            conditional_enter_with_counters: vec![],
            face_down_profile: None,
            enters_modified_if: None,
        },
    )
    .description(line.to_string());
    def.optional = true;

    // CR 103.1: the starting player is determined before mulligans. Gemstone
    // Caverns gates its begin-game ability on NOT being the starting player.
    if not_starting_player {
        def = def.condition(AbilityCondition::Not {
            condition: Box::new(AbilityCondition::WasStartingPlayer {
                controller: ControllerRef::You,
            }),
        });
    }

    // Optional "If you do, [effect]" dependent sub-ability. A non-empty
    // remainder means the line carried a follow-up sentence.
    let mut history = Vec::new();
    let effect_text = effect_text.trim().trim_end_matches('.').trim();
    if !effect_text.is_empty() {
        // CR 701.13a: "exile a card from your hand" resolves to a player-choice
        // exile via `parse_effect_chain` (proven by Forsaken City's identical
        // tail). The `IfYouDo` condition gates it so it only fires when the
        // player accepted the begin-game opt-in.
        let mut lowered = crate::parser::oracle_effect::parse_effect_chain_with_provenance(
            effect_text,
            AbilityKind::Spell,
        );
        if has_unimplemented(&lowered.value) {
            return None;
        }
        for record in &mut lowered.history {
            record
                .prepend(crate::parser::oracle_ir::history_provenance::InstructionStep::SubAbility);
        }
        history.extend(lowered.history);
        def = def.sub_ability(
            lowered
                .value
                .condition(AbilityCondition::effect_performed()),
        );
    }

    Some(crate::parser::oracle_ir::history_provenance::Lowered {
        value: def,
        history,
    })
}

/// Parse the "with [N] [type] counter(s) on it" sub-clause of a begin-game line.
///
/// CR 122.1: counters placed on the permanent as it enters. The count defaults
/// to 1 ("a"/"an") and the type word is canonicalized through
/// `types::counter::parse_counter_type` (single authority).
fn parse_begin_game_counter_clause(
    input: &str,
) -> super::oracle_nom::error::OracleResult<
    '_,
    Vec<(crate::types::counter::CounterType, QuantityExpr)>,
> {
    use nom::bytes::complete::take_while1;
    use nom::character::complete::{char as nom_char, digit1};

    let (input, _) = tag(" with ").parse(input)?;
    // Count: a number, or the article "a"/"an" (→ 1).
    let (input, count) = alt((
        nom::combinator::map_res(digit1, |d: &str| d.parse::<u32>()),
        value(1u32, alt((tag("an "), tag("a ")))),
    ))
    .parse(input)?;
    let (input, _) = opt(nom_char(' ')).parse(input)?;
    // Counter type word (e.g. "luck"). Canonicalized by the single authority.
    let (input, type_word) =
        take_while1(|c: char| c.is_ascii_alphabetic() || c == '-').parse(input)?;
    let (input, _) = alt((tag(" counters"), tag(" counter"))).parse(input)?;
    let (input, _) = tag(" on it").parse(input)?;

    let counter_type = crate::types::counter::parse_counter_type(type_word);
    Ok((
        input,
        vec![(
            counter_type,
            QuantityExpr::Fixed {
                value: count as i32,
            },
        )],
    ))
}

fn lower_spell_node(node: &OracleNodeIr) -> Option<AbilityDefinition> {
    node.spell_payload().map(|payload| match payload {
        SpellPayloadIr::Ir(ir) => lower_ability_ir(ir),
        SpellPayloadIr::Lowered(def) => def.clone(),
        SpellPayloadIr::Residual {
            unsupported,
            min_x_value,
        } => lower_unsupported_node(unsupported, min_x_value),
    })
}

fn parsed_result_recently_granted_flashback(emitter: &DocEmitter<'_>) -> bool {
    // u4-c2: reads the emitter's last-emitted-per-category peeks instead of
    // `result.{abilities,triggers,statics}.last()` (the vectors moved into the
    // source-ordered builder). Same semantics: was flashback just granted?
    emitter
        .last_ability_definition()
        .is_some_and(|definition| definition_grants_flashback(&definition))
        || emitter.last_trigger().is_some_and(|trigger| {
            trigger
                .execute
                .as_deref()
                .is_some_and(definition_grants_flashback)
        })
        || emitter.last_static().is_some_and(|static_def| {
            static_def.modifications.iter().any(|modification| {
                matches!(
                    modification,
                    crate::types::ability::ContinuousModification::AddKeyword { keyword }
                        if keyword.kind() == KeywordKind::Flashback
                )
            })
        })
}

pub(crate) fn parse_graveyard_keyword_continuation(
    text: &str,
    kind: GrantedCastKeywordKind,
) -> Option<Keyword> {
    fn continuation_fully_consumed(rest: &str) -> bool {
        rest.trim().trim_end_matches('.').trim().is_empty()
    }

    fn parse_self_mana_cost_suffix(text: &str) -> Option<&str> {
        let lower = text.to_lowercase();
        let (_, rest) = nom_on_lower(text, &lower, |i| {
            let (i, _) = alt((tag("that card's"), tag("the card's"), tag("its"))).parse(i)?;
            let (i, _) = tag(" mana cost").parse(i)?;
            Ok((i, ()))
        })?;
        Some(rest)
    }

    /// CR 601.2f: Parse an optional "reduced by {N}" suffix on a granted
    /// "[keyword] cost is equal to its mana cost" continuation (Dream Devourer's
    /// "reduced by {2}", Aminatou's "reduced by {4}"). Returns the GENERIC
    /// component of the parsed cost as the reduction (colored pips in the
    /// reduction phrase would be non-generic and ignored — real cards state
    /// generic-only reductions), or `0` when the suffix is absent. The remaining
    /// slice after the (optional) suffix is returned so the caller can enforce
    /// `continuation_fully_consumed`.
    fn parse_reduced_by_generic_suffix(text: &str) -> (u32, &str) {
        let lower = text.to_lowercase();
        nom_on_lower(text, &lower, |i| {
            let (i, reduction) = opt(preceded(
                (
                    nom::character::complete::space0,
                    tag("reduced by "),
                    nom::character::complete::space0,
                ),
                super::oracle_nom::primitives::parse_mana_cost,
            ))
            .parse(i)?;
            let generic = match reduction {
                Some(ManaCost::Cost { generic, .. }) => generic,
                _ => 0,
            };
            Ok((i, generic))
        })
        .map_or((0, text), |(generic, rest)| (generic, rest))
    }

    let lower = text.to_lowercase();

    match kind {
        GrantedCastKeywordKind::Flashback => {
            let (_, rest) = nom_on_lower(text, &lower, |i| {
                value((), tag("the flashback cost is equal to ")).parse(i)
            })?;
            let rest = parse_self_mana_cost_suffix(rest)?;
            if !continuation_fully_consumed(rest) {
                return None;
            }
            Some(Keyword::Flashback(FlashbackCost::Mana(
                ManaCost::SelfManaCost,
            )))
        }
        GrantedCastKeywordKind::Escape => {
            let (_, rest) = nom_on_lower(text, &lower, |i| {
                value((), tag("the escape cost is equal to ")).parse(i)
            })?;
            let rest = parse_self_mana_cost_suffix(rest)?;
            let rest_lower = rest.to_lowercase();
            let (_, rest) = nom_on_lower(rest, &rest_lower, |i| {
                value((), tag(" plus exile ")).parse(i)
            })?;
            let (exile_count, rest) = parse_number(rest)?;
            let rest_lower = rest.to_lowercase();
            let (_, rest) = nom_on_lower(rest, &rest_lower, |i| {
                value((), tag("other cards from your graveyard")).parse(i)
            })?;
            if !continuation_fully_consumed(rest) {
                return None;
            }
            // CR 702.138a: The granted escape cost is "[card's mana cost] plus
            // exile N other cards from your graveyard". Build the compound
            // `EscapeCost::NonMana(Composite[Mana(SelfManaCost), Exile{N,gy}])`
            // so the runtime split (`split_escape_cost_components`) extracts the
            // mana sub-cost for normal payment and routes the exile residual
            // through `pay_additional_cost`.
            Some(Keyword::Escape(EscapeCost::NonMana(
                AbilityCost::Composite {
                    costs: vec![
                        AbilityCost::Mana {
                            cost: ManaCost::SelfManaCost,
                        },
                        AbilityCost::Exile {
                            count: exile_count,
                            zone: Some(Zone::Graveyard),
                            filter: None,
                        },
                    ],
                },
            )))
        }
        GrantedCastKeywordKind::Mayhem => {
            // CR 702.187b: "The mayhem cost is equal to [its/that card's/the
            // card's] mana cost." (Green Goblin's Goblin Formula). Mirrors the
            // Flashback continuation; the cost resolves to the card's own mana
            // cost via `ManaCost::SelfManaCost`.
            let (_, rest) = nom_on_lower(text, &lower, |i| {
                value((), tag("the mayhem cost is equal to ")).parse(i)
            })?;
            let rest = parse_self_mana_cost_suffix(rest)?;
            if !continuation_fully_consumed(rest) {
                return None;
            }
            Some(Keyword::Mayhem(ManaCost::SelfManaCost))
        }
        GrantedCastKeywordKind::Scavenge => {
            // CR 702.97a: "The scavenge cost is equal to its mana cost." (Varolz,
            // the Scar-Striped; Young Deathclaws; The Cave of Skulls). Mirrors the
            // Flashback continuation; cost resolves to the card's own mana cost.
            let (_, rest) = nom_on_lower(text, &lower, |i| {
                value(
                    (),
                    alt((
                        tag("the scavenge cost is equal to "),
                        tag("its scavenge cost is equal to "),
                    )),
                )
                .parse(i)
            })?;
            let rest = parse_self_mana_cost_suffix(rest)?;
            if !continuation_fully_consumed(rest) {
                return None;
            }
            Some(Keyword::Scavenge(ManaCost::SelfManaCost))
        }
        GrantedCastKeywordKind::Encore => {
            // CR 702.141a: "Its encore cost is equal to its mana cost." (Wire
            // Surgeons). Same shape as scavenge.
            let (_, rest) = nom_on_lower(text, &lower, |i| {
                value(
                    (),
                    alt((
                        tag("its encore cost is equal to "),
                        tag("the encore cost is equal to "),
                    )),
                )
                .parse(i)
            })?;
            let rest = parse_self_mana_cost_suffix(rest)?;
            if !continuation_fully_consumed(rest) {
                return None;
            }
            Some(Keyword::Encore(ManaCost::SelfManaCost))
        }
        GrantedCastKeywordKind::Embalm => {
            // CR 702.128a: "Its embalm cost is equal to its mana cost."
            // (Naktamun). Same shape as scavenge/encore.
            let (_, rest) = nom_on_lower(text, &lower, |i| {
                value(
                    (),
                    alt((
                        tag("its embalm cost is equal to "),
                        tag("the embalm cost is equal to "),
                    )),
                )
                .parse(i)
            })?;
            let rest = parse_self_mana_cost_suffix(rest)?;
            if !continuation_fully_consumed(rest) {
                return None;
            }
            Some(Keyword::Embalm(crate::types::keywords::EmbalmCost::Mana(
                ManaCost::SelfManaCost,
            )))
        }
        GrantedCastKeywordKind::Foretell => {
            // CR 702.143a + CR 601.2f: "Its foretell cost is equal to its mana
            // cost reduced by {N}." (Dream Devourer, reduced by {2}). The bare
            // "reduced by {0}"-absent form yields `SelfManaCost`; a nonzero
            // reduction yields `SelfManaCostReduced`, both concretized at the
            // runtime stamp point (`resolve_keyword_mana_cost`).
            let (_, rest) = nom_on_lower(text, &lower, |i| {
                value(
                    (),
                    alt((
                        tag("its foretell cost is equal to "),
                        tag("the foretell cost is equal to "),
                    )),
                )
                .parse(i)
            })?;
            let rest = parse_self_mana_cost_suffix(rest)?;
            let (reduction, rest) = parse_reduced_by_generic_suffix(rest);
            if !continuation_fully_consumed(rest) {
                return None;
            }
            Some(Keyword::Foretell(if reduction == 0 {
                ManaCost::SelfManaCost
            } else {
                ManaCost::SelfManaCostReduced { reduction }
            }))
        }
        GrantedCastKeywordKind::Miracle => {
            // CR 702.94a + CR 601.2f: "Its miracle cost is equal to its mana cost
            // reduced by {N}." (Aminatou, Veil Piercer, reduced by {4}). Same
            // shape as the foretell continuation.
            let (_, rest) = nom_on_lower(text, &lower, |i| {
                value(
                    (),
                    alt((
                        tag("its miracle cost is equal to "),
                        tag("the miracle cost is equal to "),
                    )),
                )
                .parse(i)
            })?;
            let rest = parse_self_mana_cost_suffix(rest)?;
            let (reduction, rest) = parse_reduced_by_generic_suffix(rest);
            if !continuation_fully_consumed(rest) {
                return None;
            }
            Some(Keyword::Miracle(if reduction == 0 {
                ManaCost::SelfManaCost
            } else {
                ManaCost::SelfManaCostReduced { reduction }
            }))
        }
    }
}

fn try_parse_graveyard_keyword_static_with_continuation(line: &str) -> Option<StaticDefinition> {
    let lower = line.to_lowercase();
    let (prefix, continuation) = split_once_on_lower(line, &lower, ". ")?;
    let prefix_lower = prefix.to_lowercase();
    let (turn_condition, grant_prefix) = nom_on_lower(prefix, &prefix_lower, |input| {
        value(StaticCondition::DuringYourTurn, tag("during your turn, ")).parse(input)
    })
    .map_or((None, prefix), |(condition, rest)| (Some(condition), rest));
    let (affected, kind, _) = try_parse_graveyard_keyword_grant_clause(grant_prefix)?;
    let keyword = parse_graveyard_keyword_continuation(continuation, kind)?;
    if !kind.matches_keyword(&keyword) {
        return None;
    }
    let mut def = StaticDefinition::continuous()
        .affected(affected)
        .modifications(vec![ContinuousModification::AddKeyword { keyword }])
        .description(line.to_string());
    if let Some(condition) = turn_condition {
        def = def.condition(condition);
    }
    Some(def)
}

/// CR 601.2f: whether a self-spell cost modifier printed after an additional
/// cost reads that cost: it counts what was done "this way", or its gate names
/// the cost.
fn reduction_reads_additional_cost(def: &StaticDefinition) -> bool {
    fn names_additional_cost(condition: &StaticCondition) -> bool {
        match condition {
            StaticCondition::AdditionalCostPaid => true,
            StaticCondition::And { conditions } | StaticCondition::Or { conditions } => {
                conditions.iter().any(names_additional_cost)
            }
            _ => false,
        }
    }
    matches!(
        &def.mode,
        StaticMode::ModifyCost {
            dynamic_count: Some(
                QuantityRef::TrackedSetSize | QuantityRef::FilteredTrackedSetSize { .. }
            ),
            ..
        }
    ) || def.condition.as_ref().is_some_and(names_additional_cost)
}

/// Returns every `StaticDefinition` produced by `line`, with the
/// graveyard-keyword-continuation front door checked first (CR 702.99 etc.)
/// and then delegating to `parse_static_line_multi` so compound forms
/// (e.g., cross-mode conjunctions) emit all their constituent statics
/// rather than silently dropping the extras.
///
/// When `raw_line_for_cant_cast_gates` is set (oracle dispatch only), rules-
/// bearing parentheticals stripped by `strip_reminder_text` are recovered for
/// their specific static forms without feeding reminder text through the
/// general static parser.
fn parse_static_line_with_graveyard_keyword_continuation(
    line: &str,
    raw_line_for_cant_cast_gates: Option<&str>,
    card_name_for_cant_cast_gates: Option<&str>,
) -> Vec<StaticDefinition> {
    // CR 205.1a + CR 611.3a: a parenthetical subtype-loss rider belongs to
    // its own conditional type grant, even though reminder stripping removes it
    // from the general dispatch line (Goddric's Celebration).
    let raw_conditional_type_grant = raw_line_for_cant_cast_gates
        .zip(card_name_for_cant_cast_gates)
        .and_then(|(raw_line, card_name)| {
            let normalized_raw = normalize_self_refs_for_static(raw_line, card_name);
            let raw_lower = normalized_raw.to_lowercase();
            crate::parser::oracle_static::parse_inverted_base_pt_type_grant(
                &normalized_raw,
                &raw_lower,
            )
        });
    let mut defs = if let Some(def) = raw_conditional_type_grant {
        vec![def]
    } else if let Some(def) = try_parse_graveyard_keyword_static_with_continuation(line) {
        vec![def]
    } else if let Some(def) = try_parse_graveyard_keyword_grant_static(line) {
        vec![def]
    } else if let Some(def) = crate::parser::oracle_static::try_parse_counts_as_named_static(line) {
        vec![def]
    } else {
        parse_static_line_multi(line)
    };
    if let (Some(raw), Some(card_name)) =
        (raw_line_for_cant_cast_gates, card_name_for_cant_cast_gates)
    {
        defs = crate::parser::oracle_static::apply_raw_parenthetical_cant_cast_gate(
            defs, raw, card_name,
        );
    }
    defs
}

/// CR 614.6 + CR 701.26b: A single `<subject> can't <P1> and can't <P2>`
/// prohibition whose two conjuncts belong to DIFFERENT parser layers — the
/// static layer and/or the replacement layer. Blossombind ("Enchanted creature
/// can't become untapped and can't have counters put on it.") joins an
/// untap-event prevention (CR 701.26b) and an `AddCounter`-prevention
/// replacement (CR 614.6). Because the counter-prohibition substring trips
/// `is_static_pattern`, the whole line would otherwise be claimed by the static
/// parser, silently dropping the second conjunct. Split on the conjunction,
/// re-attach the shared subject to each clause, route each to BOTH layer parsers,
/// and adopt the split only when every conjunct is claimed by at least one layer
/// AND at least one replacement is produced (a pure-static compound keeps its
/// existing single-layer multi-static path). `line` is already
/// self-ref-normalized for static parsing.
fn parse_static_replacement_compound(
    line: &str,
    lower: &str,
    card_name: &str,
) -> Option<(Vec<StaticDefinition>, Vec<ReplacementIr>)> {
    // Re-attach the shared subject to each conjunct so each clause parses
    // independently (Oracle text drops the subject on the second conjunct).
    let (subject, p1, p2) = split_dual_cant_clause(line, lower)?;
    let left = format!("{subject} can't {p1}");
    let right = format!("{subject} can't {p2}");

    let left_statics = parse_static_line_with_graveyard_keyword_continuation(&left, None, None);
    let right_statics = parse_static_line_with_graveyard_keyword_continuation(&right, None, None);
    let left_repl = parse_replacement_line_ir(&left, card_name);
    let right_repl = parse_replacement_line_ir(&right, card_name);

    // Each conjunct must be claimed by at least one layer; otherwise this is not
    // a clean cross-layer compound and the line belongs to the single-layer
    // fallbacks.
    let left_claimed = left_repl.is_some() || !left_statics.is_empty();
    let right_claimed = right_repl.is_some() || !right_statics.is_empty();
    if !left_claimed || !right_claimed {
        return None;
    }

    let mut replacements = Vec::new();
    replacements.extend(left_repl);
    replacements.extend(right_repl);
    // At least one conjunct must be a replacement — pure-static compounds have
    // their own multi-static splitters and must not be diverted here.
    if replacements.is_empty() {
        return None;
    }

    let mut statics = left_statics;
    statics.extend(right_statics);
    Some((statics, replacements))
}

/// CR 614.6: Split `<subject> can't <P1> and can't <P2>` into the shared subject
/// and the two bare predicates (the leading `can't ` already stripped). Operates
/// on the lowercase view for matching but returns ORIGINAL-case slices of `line`.
///
/// Robust against a subject that itself contains "can't" (e.g. "A creature that
/// can't block can't become untapped and can't …"): the conjunction `" and can't
/// "` is the unambiguous structural boundary between the two prohibitions, so we
/// split there FIRST to isolate P2, then take the LAST `" can't "` within the
/// left half as the P1 boundary. `rfind` here is a deliberate structural
/// last-boundary scan, not a parsing-dispatch substring test — the predicate
/// tokens themselves are parsed by the layer parsers the caller invokes.
fn split_dual_cant_clause<'a>(line: &'a str, lower: &str) -> Option<(&'a str, &'a str, &'a str)> {
    const CONJ: [&str; 2] = [" and can't ", " and can\u{2019}t "];
    const CANT: [&str; 2] = [" can't ", " can\u{2019}t "];

    // Trim a single trailing period (on both views, so byte offsets stay aligned).
    // allow-noncombinator: structural trailing-punctuation trim on a whole line, not parsing dispatch.
    let lower = lower.strip_suffix('.').unwrap_or(lower);
    let line = &line[..lower.len()];

    // Conjunction boundary: "<left> and can't <P2>". The conjunction divider is
    // located structurally so the two prohibition predicates can each be handed to
    // the layer parsers; the predicate tokens themselves are parsed there.
    // allow-noncombinator: structural conjunction-boundary scan, not parsing dispatch.
    let (conj_pos, conj_len) = CONJ
        .iter()
        .find_map(|needle| lower.find(needle).map(|pos| (pos, needle.len())))?;
    let left_lower = &lower[..conj_pos];
    let p2 = line[conj_pos + conj_len..].trim();

    // P1 boundary: the LAST " can't " inside the left half, so a subject that
    // itself contains "can't" (e.g. "A creature that can't block …") is not
    // truncated. The subject is everything before it; P1 everything after.
    // allow-noncombinator: structural last-boundary scan, not parsing dispatch.
    let (cant_pos, cant_len) = CANT
        .iter()
        .find_map(|needle| left_lower.rfind(needle).map(|pos| (pos, needle.len())))?;
    let subject = line[..cant_pos].trim();
    let p1 = line[cant_pos + cant_len..conj_pos].trim();

    if subject.is_empty() || p1.is_empty() || p2.is_empty() {
        return None;
    }
    Some((subject, p1, p2))
}

/// CR 701.26b + CR 614.6: Split `<continuous grant or restriction> and can't
/// become untapped` / `and can't be untapped` across parser layers — the
/// first conjunct stays whatever `parse_static_line_multi` recognizes it as
/// (RemoveAllAbilities, a P/T pump, a keyword grant, …) and the trailing
/// prohibition becomes an unconditional `ProposedEvent::Untap` prevention
/// (CR 701.26b, the BROAD untap prohibition — not a `StaticMode::CantUntap`,
/// which is the untap-step-only class per CR 502.3 and is handled by the
/// same-layer sibling `try_split_and_doesnt_untap`).
///
/// Frozen in Ice ("Enchanted creature loses all abilities and can't become
/// untapped.") is the seed card: without this split, `is_static_pattern`
/// claims the whole line and the generic continuous-modification scanner has
/// no `ContinuousModification` representation for "can't become untapped", so
/// it silently vanishes — the enchanted creature loses its abilities but
/// untaps normally next turn, defeating the lock. Mirrors
/// `try_split_and_doesnt_untap` (`oracle_static/evasion.rs`, the CR 502.3
/// narrow form) but crosses into the replacement layer for the broad form,
/// reusing the grant's parsed `affected` filter as the replacement's subject
/// instead of re-deriving it from text.
fn try_split_and_cant_become_untapped(
    text: &str,
) -> Option<(Vec<StaticDefinition>, ReplacementDefinition)> {
    type VE<'a> = OracleError<'a>;
    let lower = text.to_lowercase();

    let (before, _matched, rest) = scan_preceded(&lower, |i: &str| {
        let (i, _) = (
            tag::<_, _, VE>("and can"),
            alt((tag("'t "), tag("\u{2019}t "))),
            alt((tag("become "), tag("be "))),
            tag("untapped"),
        )
            .parse(i)?;
        Ok((i, ()))
    })?;

    // CR 701.26b: only a terminal (period-only) tail is the plain broad
    // prohibition; any other trailing clause is a different shape and the
    // split declines rather than mis-split it — parity with the sibling
    // `try_split_and_doesnt_untap` terminal guard.
    if !rest.trim_start().trim_end_matches('.').trim().is_empty() {
        return None;
    }

    // `before` is a slice of the lowercased copy, so its byte length can
    // diverge from the equivalent prefix of `text` (e.g. Turkish dotted
    // İ lowercases to a two-codepoint "i̇"). Re-anchor via char count on
    // `text` directly rather than reusing the lowercased byte offset, so
    // this never slices `text` on a non-char boundary.
    let cut_char_count = before
        .trim_end_matches(|ch: char| ch == ',' || ch.is_whitespace())
        .chars()
        .count();
    let cut_end = text
        .char_indices()
        .nth(cut_char_count)
        .map_or(text.len(), |(idx, _)| idx);
    let line_a = format!("{}.", text[..cut_end].trim_end_matches('.'));
    let mut defs = parse_static_line_with_graveyard_keyword_continuation(&line_a, None, None);
    if defs.is_empty() {
        return None;
    }
    for def in &mut defs {
        def.description = Some(text.to_string());
    }

    let affected = defs[0].affected.clone()?;
    let replacement = ReplacementDefinition::new(ReplacementEvent::Untap)
        .valid_card(affected)
        .description(text.to_string());
    Some((defs, replacement))
}

// ===========================================================================
// Cross-item document relations (CR 607.2d)
//
// A document relation links two (or more) parsed items — a producer of a fact
// and a consumer that reads it back. These links are recovered at PARSE time by
// pairing items by `OracleItemId`, stored on `OracleDocIr.relations`, and applied
// at the single `lower_oracle_ir` seam by resolving those ids back to their
// lowered definitions. This is the single authority; it replaces five former
// post-passes that rediscovered each pair by rescanning the lowered category
// vectors for a matching shape (a dual authority the parse/lower split removes).
// ===========================================================================

/// The replacement definition an item carries, if it is a replacement.
///
/// `ReplacementIr` already owns the parsed definition relation discovery needs;
/// lowering it is currently an identity conversion. Treat both representations
/// uniformly so document relations are recovered before the lower seam folds
/// the items into category vectors.
fn item_replacement(item: &OracleItemIr) -> Option<&ReplacementDefinition> {
    match &item.node {
        OracleNodeIr::Replacement(replacement_ir) => Some(&replacement_ir.definition),
        _ => None,
    }
}

/// CR 607.2d: the ability side of document-relation discovery.
///
/// Returns `Cow` because the two spell-bearing node shapes own their definition
/// at different times. A pre-lowered item already holds an `AbilityDefinition`
/// and lends it out; an IR-native item holds only an `AbilityIr` decomposition
/// and owns no definition at all until lowering builds one, so it must lower and
/// hand back the result owned. A plain `&AbilityDefinition` cannot express the
/// second case — there is nothing to borrow from — and a plain
/// `AbilityDefinition` would clone the first case at all seven call sites, most
/// of which scan every item on the card.
///
/// `OracleNodeIr::spell_payload()` supplies the spell-side equivalent of
/// `TriggerNodeIr::definition()`: it is exhaustive over `OracleNodeIr` and
/// returns the three spell payload representations. This reader then matches
/// that closed representation without a wildcard, so a fourth spell payload
/// must be handled here and in `lower_spell_node` at compile time.
///
/// `item_trigger` uses the trigger-side equivalent of `item_ability`: an
/// assembled node lends its definition, while a parsed node lowers into an
/// owned `Cow`. Relations therefore observe the same definition document
/// lowering will publish without fabricating a pre-lowered representation.
///
/// Lowering is the same `lower_ability_ir` call `lower_oracle_ir` (the `Spell`
/// arm) will make for the same item, so a relation predicate sees exactly the
/// definition the relation will later be applied to — with one deliberate
/// exception that cannot matter: the CR 707.9a printed slot, which lowering
/// stamps afterwards and no relation predicate reads.
fn item_ability(item: &OracleItemIr) -> Option<Cow<'_, AbilityDefinition>> {
    item.node.spell_payload().map(|payload| match payload {
        SpellPayloadIr::Lowered(def) => Cow::Borrowed(def),
        SpellPayloadIr::Ir(ir) => Cow::Owned(lower_ability_ir(ir)),
        SpellPayloadIr::Residual {
            unsupported,
            min_x_value,
        } => Cow::Owned(lower_unsupported_node(unsupported, min_x_value)),
    })
}

/// CR 607.2d: the trigger side of document-relation discovery.
///
/// Both trigger-bearing node shapes are handled, which is what makes the
/// `_ => None` safe here. Seven readers drive four document relations off this
/// and five of them read `trigger.execute`, so a trigger node this failed to
/// recognize would not fail loudly — it would silently drop the relation, and
/// the regression would surface on a DIFFERENT card from the converted one,
/// where per-card byte-identity cannot catch it.
///
/// The match is exhaustive over `TriggerNodeIr`, so a new trigger
/// representation cannot silently evade relation discovery. Every other
/// `OracleNodeIr` variant is genuinely `None` here.
fn item_trigger(item: &OracleItemIr) -> Option<Cow<'_, TriggerDefinition>> {
    match &item.node {
        OracleNodeIr::Trigger(TriggerNodeIr::Parsed(trigger)) => {
            Some(Cow::Owned(lower_trigger_ir(trigger)))
        }
        OracleNodeIr::Trigger(TriggerNodeIr::Assembled { definition, .. }) => {
            Some(Cow::Borrowed(definition.as_ref()))
        }
        OracleNodeIr::PreLoweredTrigger(def) => Some(Cow::Borrowed(def)),
        _ => None,
    }
}

fn item_static(item: &OracleItemIr) -> Option<&StaticDefinition> {
    match &item.node {
        OracleNodeIr::Static(ir) => Some(&ir.definition),
        _ => None,
    }
}

/// CR 607.2d: Recover every cross-item document relation from the assembled item
/// list, pairing producer/consumer items by `OracleItemId`. Runs at parse time;
/// both the main and Class document-construction paths converge here.
fn finalize_document_relations(mut doc: OracleDocIr, types: &[String]) -> OracleDocIr {
    let mut relations = detect_document_relations(&doc.items, types);
    // CR 607.2d: `detect_linked_choice_linked_color` no longer reads any
    // pre-existing relation (it takes only `items`), so its position here is not
    // ordered against `detect_document_relations`'s own output. What remains
    // load-bearing: this detector must run BEFORE
    // `apply_linked_color_choice_suppression`, which is what stamps its verdict
    // onto the consumers' chains, and its verdict must be in `relations` before
    // `doc.relations.extend(relations)` below.
    //
    // (CR 614.15 self-replacement overrides are still recorded by the dispatch
    // loop itself, not by `detect_document_relations`, so they are on
    // `doc.relations` by the time this runs — but `apply_self_replacement_override`
    // is the consumer of that relation, not this detector.)
    detect_linked_choice_linked_color(&doc.items, &mut relations);
    finalize_relation_syntheses(&mut doc, &relations);
    apply_linked_color_choice_suppression(&mut doc, &relations);
    doc.relations.extend(relations);
    doc
}

// --- CR 607.2d + CR 614.15: linked colour choice → suppressed injection --------

/// CR 607.2d: pair a colour choice made on ONE ability of an object with the
/// `Protection`/`HexproofFrom(ChosenColor)` grants on OTHER abilities of the same
/// object that read it back, so lowering does not inject a second chooser for a
/// value the rules say is already fixed.
///
/// Floating Shield is the shape: "As this Aura enters, choose a color." is a
/// replacement item; "Sacrifice this Aura: Target creature gains protection from
/// the chosen color until end of turn." is a separate ability item whose grant is
/// in `inject_chosen_color_choice_grant`'s domain. Without this relation the
/// activated ability raises its OWN prompt and the Aura ends up carrying two
/// answers for one printed choice.
///
/// The supplier is recognized from the item's PRE-LOWERING representation, which
/// is the only place the printed/injected distinction still exists: injection
/// happens inside `assemble_effect_chain`, strictly after this seam, so a
/// `ChoiceType::Color` chooser visible in the raw IR is necessarily PRINTED. A
/// lowered representation cannot tell the two apart, and keying on the grant's
/// wording is not an option either — `types/keywords.rs::parse_protection_target`
/// maps both "the chosen color" and "the color of your choice" onto
/// `ProtectionTarget::ChosenColor`, and five of the pool's injected grants carry a
/// synthesized description, so a description-keyed rule would be both
/// stringly-typed and wrong.
///
/// That objection is about the LOWERED description and does not reach a
/// PRE-LOWERING `source_text` classifier: `ClauseIr.chosen_color_grant` is
/// derived at `ClauseDraft::push` from the clause's own verbatim printed
/// fragment, before any description is synthesized.
///
/// CR 614.15 + CR 608.2d: a self-replacement override does NOT
/// read its base's choice. `game/ability_utils.rs::apply_instead_swap` assigns
/// `overridden.effect = sub.effect`, so when the override applies, the base's
/// effect — including a chooser injected above it — is discarded before it
/// resolves. CR 608.2d puts the choice on the effect that is APPLIED, so each
/// branch must carry its own chooser. Suppressing the override's chooser here is
/// what left Faith's Shield's fateful-hour branch with no colour at all: counted
/// prompts on the fateful branch are 0 with the arm present and 1 with it
/// removed, and still 1 — not 2 — on the non-fateful branch.
fn detect_linked_choice_linked_color(
    items: &[OracleItemIr],
    relations: &mut Vec<DocumentRelationIr>,
) {
    let Some(supplier) = items.iter().find(|item| item_prints_color_choice(item)) else {
        return;
    };
    let consumers: Vec<OracleItemId> = items
        .iter()
        .filter(|item| item.id != supplier.id)
        .filter(|item| item_is_injectable_chosen_color_grant(item))
        .filter(|item| item_reads_anaphoric_chosen_color(item))
        .map(|item| item.id)
        .collect();
    if consumers.is_empty() {
        return;
    }
    relations.push(DocumentRelationIr::LinkedChoice(
        LinkedChoiceKind::LinkedColorChoice { consumers },
    ));
}

/// CR 607.2d vs CR 608.2d: whether every chosen-colour keyword
/// grant this item prints is an ANAPHORIC reader of a choice made elsewhere on
/// the object.
///
/// A NARROWING conjunct on `item_is_injectable_chosen_color_grant`, never a
/// replacement for it: that predicate is what guarantees detection and
/// application share a domain, and this one only removes items whose own printed
/// text makes a FRESH CR 608.2d choice.
///
/// CALLER CONTRACT: use ONLY in conjunction with
/// `item_is_injectable_chosen_color_grant`. The `else { return false }` below is
/// the OPPOSITE polarity from `ClauseIr.chosen_color_grant`'s "unstamped =>
/// suppress" rule — a non-`Spell` node answers "not an anaphoric reader", which
/// alone would WITHHOLD suppression. Unreachable in the conjunction (a non-`Spell`
/// node is already excluded by the other predicate's
/// `matches!(item.node, OracleNodeIr::Spell(_))`), but a future caller using this
/// predicate alone would get the unsafe direction.
///
/// AGGREGATION RULE (per-clause provenance -> per-item stamp). The suppression is
/// stamped on `ability_ir.body.injected_color_choice`, at ITEM granularity, while
/// the provenance is per CLAUSE. An item is a consumer only if NO clause carries
/// `IncludesIndependentChoice`. CR 608.2d requires the fresh choice to be
/// announced while applying the effect, so one independent clause forfeits the
/// whole item's suppression; the item-granular channel cannot express "suppress
/// clause A but not clause B", and CR 608.2d is the half that must not be lost.
/// Zero cards in the pool reach this disagreement.
fn item_reads_anaphoric_chosen_color(item: &OracleItemIr) -> bool {
    let OracleNodeIr::Spell(ability_ir) = &item.node else {
        return false;
    };
    !ability_ir.body.clauses.iter().any(|clause| {
        matches!(
            clause.chosen_color_grant,
            Some(crate::parser::oracle_nom::filter::ChosenColorGrantReference::IncludesIndependentChoice)
        )
    })
}

/// Whether this item PRINTED a colour choice, read from its pre-lowering IR.
///
/// Deliberately narrow and fail-closed: only the two node shapes whose payload is
/// provably pre-injection are consulted. A replacement is consulted through its
/// `execute_ir` when it has one; when it has only a lowered definition, an
/// injected chooser is excluded by requiring the definition to grant no
/// `ChosenColor` keyword at all (the injector only ever mints a chooser directly
/// above such a grant). Every other node shape answers `false`, which withholds
/// the relation and leaves today's lowering untouched.
fn item_prints_color_choice(item: &OracleItemIr) -> bool {
    match &item.node {
        OracleNodeIr::Replacement(replacement_ir) => match &replacement_ir.execute_ir {
            Some(chain) => chain_ir_has_color_choice(chain),
            None => replacement_ir
                .definition
                .execute
                .as_deref()
                .is_some_and(|def| {
                    ability_chain_has_color_choice(def)
                        && !ability_chain_grants_chosen_color_keyword(def)
                }),
        },
        OracleNodeIr::Spell(ability_ir) => chain_ir_has_color_choice(&ability_ir.body),
        _ => false,
    }
}

/// Whether this item is an ability chain the keyword-grant injector would visit
/// AND whose chain reads back a chosen colour. Detection and application share
/// this predicate so a relation is never emitted for an item the stamp cannot
/// reach.
fn item_is_injectable_chosen_color_grant(item: &OracleItemIr) -> bool {
    matches!(item.node, OracleNodeIr::Spell(_))
        && item_ability(item).is_some_and(|def| ability_chain_grants_chosen_color_keyword(&def))
}

/// Whether any clause of a pre-lowering chain (or a clause's nested sub-ability
/// chain) makes a colour choice.
fn chain_ir_has_color_choice(chain: &EffectChainIr) -> bool {
    chain.clauses.iter().any(|clause| {
        matches!(
            clause.parsed.effect,
            Effect::Choose {
                choice_type: ChoiceType::Color { .. },
                ..
            }
        ) || clause
            .parsed
            .sub_ability
            .as_deref()
            .is_some_and(ability_chain_has_color_choice)
    })
}

/// Whether an assembled ability chain (recursing sub-abilities) makes a colour
/// choice. Mirrors `ability_chain_has_player_choice`.
fn ability_chain_has_color_choice(def: &AbilityDefinition) -> bool {
    matches!(
        def.effect.as_ref(),
        Effect::Choose {
            choice_type: ChoiceType::Color { .. },
            ..
        }
    ) || def
        .sub_ability
        .as_deref()
        .is_some_and(ability_chain_has_color_choice)
}

/// CR 607.2d: stamp the suppression onto each linked consumer's chain BEFORE
/// lowering, so `inject_chosen_color_choice_grant` simply never fires and there
/// is nothing to unwrap afterwards. Mirrors `finalize_relation_syntheses`'s
/// in-place, pre-lowering application — and its fail-closed rule: an id that no
/// longer names a chain-bearing spell node is skipped, never coerced.
fn apply_linked_color_choice_suppression(doc: &mut OracleDocIr, relations: &[DocumentRelationIr]) {
    for relation in relations {
        let DocumentRelationIr::LinkedChoice(LinkedChoiceKind::LinkedColorChoice { consumers }) =
            relation
        else {
            continue;
        };
        for id in consumers {
            let Some(item) = doc.items.iter_mut().find(|item| item.id == *id) else {
                continue;
            };
            if let OracleNodeIr::Spell(ability_ir) = &mut item.node {
                ability_ir.body.injected_color_choice =
                    InjectedColorChoice::SuppressedByLinkedAbility;
            }
        }
    }
}

/// Install relation-derived nodes onto their already-emitted source item. This
/// preserves identity, source provenance, source order, and the builder's
/// historical printed-slot accounting; the builder deliberately cannot emit a
/// relation synthesis as a fresh item.
fn finalize_relation_syntheses(doc: &mut OracleDocIr, relations: &[DocumentRelationIr]) {
    for relation in relations {
        let DocumentRelationIr::LinkedChoice(LinkedChoiceKind::CopyChosenHost {
            chooser,
            copy_static,
            filter,
            description,
        }) = relation
        else {
            continue;
        };
        let Some(item) = doc.items.iter_mut().find(|item| item.id == *chooser) else {
            continue;
        };
        // Fail closed if a relation producer no longer names the unsupported
        // chooser form it proved during discovery. Never overwrite another IR
        // kind just because its id happens to match.
        if !matches!(&item.node, OracleNodeIr::Unsupported { .. }) {
            continue;
        }
        item.node = OracleNodeIr::RelationSynthesis(RelationSynthesisIr {
            filter: filter.clone(),
            description: description.clone(),
            copy_static: *copy_static,
        });
    }
}

fn detect_document_relations(items: &[OracleItemIr], types: &[String]) -> Vec<DocumentRelationIr> {
    let mut relations = Vec::new();
    detect_cross_item_mass_population_anaphors(items, &mut relations);
    detect_linked_choice_etb_counter(items, &mut relations);
    detect_linked_choice_constrained_card_type_static(items, &mut relations);
    detect_linked_choice_type_statics(items, types, &mut relations);
    detect_linked_choice_persisted_player(items, &mut relations);
    detect_linked_choice_persisted_parity(items, &mut relations);
    detect_linked_choice_copy_chosen_host(items, &mut relations);
    detect_etb_exile_ltb_return(items, &mut relations);
    detect_definite_exile_copy(items, &mut relations);
    detect_active_player_punisher(items, &mut relations);
    relations
}

/// CR 608.2c + CR 611.2c: Pair an adjacent mass-population producer with a
/// conditional paragraph whose plural noun phrase names that same population.
/// This is deliberately discovered from source-ordered item ids, not from the
/// final ability vector, because lowering groups items by category and would
/// otherwise lose the printed paragraph boundary.
fn detect_cross_item_mass_population_anaphors(
    items: &[OracleItemIr],
    relations: &mut Vec<DocumentRelationIr>,
) {
    for (consumer_index, consumer) in items.iter().enumerate() {
        if consumer.node.spell_payload().is_none() {
            continue;
        }
        let Some(producer) = items[..consumer_index]
            .iter()
            .rev()
            .find(|candidate| candidate.node.spell_payload().is_some())
        else {
            continue;
        };
        // Source spans are the provenance boundary. Metadata or other
        // non-spell items may be emitted between two printed spell paragraphs,
        // but a same-line item is not a separate cross-line relation.
        if producer.source.span().last_line >= consumer.source.span().first_line {
            continue;
        }
        let Some(producer_def) = item_ability(producer) else {
            continue;
        };
        if producer_population(&producer_def).is_none() {
            continue;
        }
        let Some(consumer_def) = item_ability(consumer) else {
            continue;
        };
        if !ability_is_conditional_mass_population_grant(&consumer_def) {
            continue;
        }
        let Some(fragment) = consumer.source.fragment() else {
            continue;
        };
        if !contains_mass_population_anaphor(&fragment.to_lowercase()) {
            continue;
        }
        relations.push(DocumentRelationIr::CrossItemMassPopulationAnaphor {
            producer: producer.id,
            consumer: consumer.id,
        });
    }
}

/// The consumer-side proof shared by document-relation discovery and
/// application. A condition may be carried on the ability or on the same static
/// grant after normal condition lowering, and the grant may be a nested
/// continuation of a tracked-set-producing effect such as `PutCounterAll`.
fn ability_is_conditional_mass_population_grant(def: &AbilityDefinition) -> bool {
    ability_has_conditional_mass_population_grant(def, false)
}

/// Keep the grant and its guard on one definition path. A condition on an
/// ability definition is inherited by its own continuation and direct effect
/// payloads, but a condition on one sibling branch must not prove a grant in a
/// different sibling branch. This is the scoped counterpart to a tree-wide
/// `any(grant) && any(condition)` test.
fn ability_has_conditional_mass_population_grant(
    def: &AbilityDefinition,
    inherited_condition: bool,
) -> bool {
    let condition_in_scope = inherited_condition || def.condition.is_some();
    if effect_has_conditional_mass_population_grant(&def.effect, condition_in_scope) {
        return true;
    }

    if let Some(child) = def.sub_ability.as_deref() {
        let child_condition = match child.sub_link {
            SubAbilityLink::ContinuationStep => condition_in_scope,
            SubAbilityLink::SequentialSibling => false,
        };
        if ability_has_conditional_mass_population_grant(child, child_condition) {
            return true;
        }
    }
    if let Some(child) = def.else_ability.as_deref() {
        if ability_has_conditional_mass_population_grant(child, false) {
            return true;
        }
    }
    if def
        .mode_abilities
        .iter()
        .any(|child| ability_has_conditional_mass_population_grant(child, condition_in_scope))
    {
        return true;
    }

    let mut found = false;
    visit_direct_effect_ability_payloads(&def.effect, |_, child| {
        found |= ability_has_conditional_mass_population_grant(child, condition_in_scope);
    });
    found
}

fn effect_has_conditional_mass_population_grant(effect: &Effect, condition_in_scope: bool) -> bool {
    let Effect::GenericEffect {
        target,
        static_abilities,
        ..
    } = effect
    else {
        return false;
    };

    target
        .as_ref()
        .is_some_and(|target| condition_in_scope && matches!(target, TargetFilter::ParentTarget))
        || static_abilities.iter().any(|static_def| {
            static_def
                .affected
                .as_ref()
                .is_some_and(|affected| matches!(affected, TargetFilter::ParentTarget))
                && (condition_in_scope || static_def.condition.is_some())
        })
}

/// CR 608.2c + CR 611.2c: The printed producer may establish its population
/// either through a mass effect (`*All`) or through a continuous static grant
/// over a broadcast filter. Keep both forms on the same relation axis so a
/// cross-line rider cannot depend on the producer's effect enum shape.
fn producer_population(def: &AbilityDefinition) -> Option<&TargetFilter> {
    mass_population_filter(&def.effect).or_else(|| continuous_grant_population(&def.effect))
}

/// Position of the lowered definition produced by `id` within its category track.
fn position_of(ids: &[OracleItemId], id: OracleItemId) -> Option<usize> {
    ids.iter().position(|candidate| *candidate == id)
}

// --- CR 614.15: separate ability-word paragraph → self-replacement override ---

/// Fold a self-replacement override paragraph into the preceding ability by its
/// document ids. Both items were lowered and stamped in source order first; this
/// pass removes the override and its parallel id entry together, then restamps
/// the surviving ability slots so the temporary item cannot shift a later
/// CR 707.9a `RetainPrintedAbilityFromSource` reference.
fn apply_self_replacement_override(
    result: &mut ParsedAbilities,
    relations: &[DocumentRelationIr],
    ability_ids: &mut Vec<OracleItemId>,
) {
    for relation in relations {
        let DocumentRelationIr::SelfReplacementOverride {
            base,
            override_item,
            selector,
        } = relation
        else {
            continue;
        };
        let Some(base_pos) = position_of(ability_ids, *base) else {
            continue;
        };
        let Some(override_pos) = position_of(ability_ids, *override_item) else {
            continue;
        };
        if base_pos == override_pos {
            continue;
        }

        let mut override_def = result.abilities.remove(override_pos);
        ability_ids.remove(override_pos);
        let base_pos = if override_pos < base_pos {
            base_pos - 1
        } else {
            base_pos
        };
        // CR 614.6 + CR 608.2c: a body condition the selector already states is
        // the selector; any other stays on the body as its own guard.
        let selector = match selector {
            Some(selector) => {
                if override_def.condition.as_ref().is_some_and(|condition| {
                    merge_ability_condition(Some(selector.clone()), condition.clone()) == *selector
                }) {
                    override_def.condition = None;
                }
                selector.clone()
            }
            None => override_def.condition.take().expect(
                "self-replacement override relations are emitted only for conditioned abilities",
            ),
        };
        let mut override_def = crate::parser::oracle_effect::instead_override_definition(
            override_def,
            AbilityCondition::ConditionInstead {
                inner: Box::new(selector),
            },
        );
        let base = &mut result.abilities[base_pos];
        // CR 614.15 + CR 111.1 + CR 608.2c: The override paragraph was lowered in
        // isolation (its own single-ability `defs` slice), so
        // `oracle_effect::assembly`'s `resolve_those_tokens_anaphors` pass had
        // no antecedent to rewrite "create N of those tokens" against — the
        // base's token creation lives in a SEPARATE document item until this
        // fold stitches them together. Run the same single-authority rewrite
        // now that both effects are in scope (Gather the Townsfolk's "Fateful
        // hour — If you have 5 or less life, create five of those tokens
        // instead.").
        crate::parser::oracle_effect::lower::rewrite_those_tokens_from_antecedent(
            &mut crate::parser::oracle_effect::instead_override_body_mut(&mut override_def).effect,
            &base.effect,
        );
        override_def.else_ability = base.sub_ability.take();
        base.sub_ability = Some(Box::new(override_def));

        for (slot, def) in result.abilities.iter_mut().enumerate() {
            stamp_printed_ability_slot(def, slot);
        }
    }
}

/// CR 608.2c + CR 611.2c: fold a cross-item plural mass-population rider into
/// its producer. The producer filter is copied at parse time, while the engine
/// still locks the actual affected objects when the mass effect resolves.
fn apply_cross_item_mass_population_anaphor(
    result: &mut ParsedAbilities,
    relations: &[DocumentRelationIr],
    ability_ids: &mut Vec<OracleItemId>,
) {
    for relation in relations {
        let DocumentRelationIr::CrossItemMassPopulationAnaphor { producer, consumer } = relation
        else {
            continue;
        };
        let Some(producer_pos) = position_of(ability_ids, *producer) else {
            continue;
        };
        let Some(consumer_pos) = position_of(ability_ids, *consumer) else {
            continue;
        };
        if consumer_pos <= producer_pos {
            continue;
        }
        let Some(population) = producer_population(&result.abilities[producer_pos]).cloned() else {
            continue;
        };
        if !ability_is_conditional_mass_population_grant(&result.abilities[consumer_pos]) {
            continue;
        }

        let mut consumer_def = result.abilities.remove(consumer_pos);
        ability_ids.remove(consumer_pos);
        rewrite_ability_grant_parent_to_tracked_set(&mut consumer_def, &population);
        append_to_deepest_sub_ability(
            &mut result.abilities[producer_pos],
            Some(Box::new(consumer_def)),
        );
        for (slot, def) in result.abilities.iter_mut().enumerate() {
            stamp_printed_ability_slot(def, slot);
        }
    }
}

/// Re-anchor grants in a consumer ability tree. A direct cross-item grant reads
/// the producer's frozen tracked set. Once a consumer definition already reads
/// that set (for example, Unbreakable Formation's counter instruction), its
/// later same-item continuation is kept on the concrete population filter so
/// the engine's existing chain publisher remains the sole antecedent; that
/// continuation is not the cross-item binding itself.
fn rewrite_ability_grant_parent_to_tracked_set(
    def: &mut AbilityDefinition,
    population: &TargetFilter,
) {
    rewrite_ability_grant_parent_to_tracked_set_in_scope(def, false, false, population);
}

fn rewrite_ability_grant_parent_to_tracked_set_in_scope(
    def: &mut AbilityDefinition,
    inherited_condition: bool,
    ancestor_uses_tracked_set: bool,
    population: &TargetFilter,
) {
    let condition_in_scope = inherited_condition || def.condition.is_some();
    let effect_uses_tracked_set = effect_uses_tracked_set(&def.effect);
    if ancestor_uses_tracked_set {
        rewrite_conditional_grant_parent_to_filter(&mut def.effect, population, condition_in_scope);
    } else if !effect_uses_tracked_set {
        rewrite_conditional_grant_parent_to_filter(
            &mut def.effect,
            &TargetFilter::TrackedSet {
                id: crate::types::identifiers::TrackedSetId(0),
            },
            condition_in_scope,
        );
    }
    let descendant_uses_tracked_set = ancestor_uses_tracked_set || effect_uses_tracked_set;

    if let Some(child) = def.sub_ability.as_deref_mut() {
        let child_condition = match child.sub_link {
            SubAbilityLink::ContinuationStep => condition_in_scope,
            SubAbilityLink::SequentialSibling => false,
        };
        rewrite_ability_grant_parent_to_tracked_set_in_scope(
            child,
            child_condition,
            descendant_uses_tracked_set,
            population,
        );
    }
    if let Some(child) = def.else_ability.as_deref_mut() {
        rewrite_ability_grant_parent_to_tracked_set_in_scope(
            child,
            false,
            descendant_uses_tracked_set,
            population,
        );
    }
    for child in &mut def.mode_abilities {
        rewrite_ability_grant_parent_to_tracked_set_in_scope(
            child,
            condition_in_scope,
            descendant_uses_tracked_set,
            population,
        );
    }

    def.effect.for_each_nested_definition_mut(&mut |_, child| {
        rewrite_ability_grant_parent_to_tracked_set_in_scope(
            child,
            condition_in_scope,
            descendant_uses_tracked_set,
            population,
        );
    });

    if let Effect::GenericEffect {
        static_abilities, ..
    } = def.effect.as_mut()
    {
        for static_def in static_abilities {
            for modification in &mut static_def.modifications {
                if let ContinuousModification::GrantAbility { definition } = modification {
                    rewrite_ability_grant_parent_to_tracked_set_in_scope(
                        definition,
                        condition_in_scope,
                        descendant_uses_tracked_set,
                        population,
                    );
                }
            }
        }
    }
}

fn effect_uses_tracked_set(effect: &Effect) -> bool {
    let mut effect = effect.clone();
    let mut uses_tracked_set = false;
    each_target_filter_mut(&mut effect, &mut |filter| {
        uses_tracked_set |= target_filter_uses_tracked_set(filter);
    });
    uses_tracked_set |= mass_population_filter(&effect).is_some_and(target_filter_uses_tracked_set);
    if let Effect::GenericEffect {
        static_abilities, ..
    } = &effect
    {
        uses_tracked_set |= static_abilities.iter().any(|static_def| {
            static_def
                .affected
                .as_ref()
                .is_some_and(target_filter_uses_tracked_set)
        });
    }
    uses_tracked_set
}

fn target_filter_uses_tracked_set(filter: &TargetFilter) -> bool {
    filter_contains(filter, &|filter| {
        matches!(
            filter,
            TargetFilter::TrackedSet { .. } | TargetFilter::TrackedSetFiltered { .. }
        )
    })
}

// --- CR 607.2d + CR 614.1c: enters-choice → chosen-dependent ETB counter ------

/// Pair the "as this enters, choose a creature type/color" replacement (producer)
/// with the self-ETB counter replacement (consumer) whose count reads the chosen
/// value. First-match of each mirrors the former `position()` over the folded
/// replacement vector (replacements fold in item order).
fn detect_linked_choice_etb_counter(
    items: &[OracleItemIr],
    relations: &mut Vec<DocumentRelationIr>,
) {
    let chooser = items.iter().find(|item| {
        item_replacement(item).is_some_and(|replacement| {
            replacement.event == ReplacementEvent::Moved
                && replacement
                    .execute
                    .as_ref()
                    .is_some_and(|def| is_persisted_as_enters_choice(def))
        })
    });
    let counter = items.iter().find(|item| {
        item_replacement(item).is_some_and(|replacement| {
            replacement.event == ReplacementEvent::Moved
                && replacement
                    .execute
                    .as_ref()
                    .is_some_and(|def| is_chosen_dependent_self_etb_counter(def))
        })
    });
    if let (Some(chooser), Some(counter)) = (chooser, counter) {
        if chooser.id != counter.id {
            relations.push(DocumentRelationIr::LinkedChoice(
                LinkedChoiceKind::EtbCounterCount {
                    chooser: chooser.id,
                    counter: counter.id,
                },
            ));
        }
    }
}

/// Fold the counter replacement's execute into the chooser replacement's
/// sub-ability chain and drop the standalone counter replacement. Positions are
/// resolved by id *after* the removal, so no manual index fix-up is needed.
fn apply_linked_choice_etb_counter(
    result: &mut ParsedAbilities,
    relations: &[DocumentRelationIr],
    replacement_ids: &mut Vec<OracleItemId>,
) {
    for relation in relations {
        let DocumentRelationIr::LinkedChoice(LinkedChoiceKind::EtbCounterCount {
            chooser,
            counter,
        }) = relation
        else {
            continue;
        };
        let Some(counter_pos) = position_of(replacement_ids, *counter) else {
            continue;
        };
        let counter_repl = result.replacements.remove(counter_pos);
        replacement_ids.remove(counter_pos);
        let Some(counter_exec) = counter_repl.execute else {
            continue;
        };
        let Some(chooser_pos) = position_of(replacement_ids, *chooser) else {
            continue;
        };
        if let Some(ref mut choose_exec) = result.replacements[chooser_pos].execute {
            append_sub_ability(choose_exec, *counter_exec);
        }
    }
}

fn is_persisted_as_enters_choice(def: &AbilityDefinition) -> bool {
    matches!(&*def.effect, Effect::Choose { persist: true, .. })
}

fn is_chosen_dependent_self_etb_counter(def: &AbilityDefinition) -> bool {
    match &*def.effect {
        Effect::PutCounter {
            target: TargetFilter::SelfRef,
            count,
            ..
        } => quantity_expr_uses_chosen_filter(count),
        _ => false,
    }
}

fn quantity_expr_uses_chosen_filter(expr: &QuantityExpr) -> bool {
    quantity_expr_uses_filter_prop(expr, &|prop| {
        matches!(
            prop,
            FilterProp::IsChosenCreatureType {
                chosen_by: crate::types::ability::ChosenCreatureTypeBy::Source
            } | FilterProp::IsChosenColor {
                chosen_by: crate::types::ability::ChosenColorBy::Source
            }
        )
    })
}

fn quantity_expr_uses_filter_prop(
    expr: &QuantityExpr,
    pred: &impl Fn(&FilterProp) -> bool,
) -> bool {
    match expr {
        QuantityExpr::Ref { qty } => quantity_ref_uses_filter_prop(qty, pred),
        QuantityExpr::DivideRounded { inner, .. }
        | QuantityExpr::Offset { inner, .. }
        | QuantityExpr::ClampMin { inner, .. }
        | QuantityExpr::Multiply { inner, .. } => quantity_expr_uses_filter_prop(inner, pred),
        QuantityExpr::Sum { exprs } | QuantityExpr::Max { exprs } => exprs
            .iter()
            .any(|inner| quantity_expr_uses_filter_prop(inner, pred)),
        QuantityExpr::Fixed { .. } => false,
        QuantityExpr::UpTo { max } => quantity_expr_uses_filter_prop(max, pred),
        QuantityExpr::Power { exponent, .. } => quantity_expr_uses_filter_prop(exponent, pred),
        QuantityExpr::Difference { left, right } => {
            quantity_expr_uses_filter_prop(left, pred)
                || quantity_expr_uses_filter_prop(right, pred)
        }
    }
}

fn quantity_ref_uses_filter_prop(qty: &QuantityRef, pred: &impl Fn(&FilterProp) -> bool) -> bool {
    match qty {
        QuantityRef::ObjectCount { filter }
        | QuantityRef::ObjectCountDistinct { filter, .. }
        | QuantityRef::ObjectCountBySharedQuality { filter, .. }
        | QuantityRef::CountersOnObjects { filter, .. }
        | QuantityRef::ControlledByEachPlayer { filter, .. }
        | QuantityRef::DistinctCounterKindsAmong { filter }
        | QuantityRef::EnteredThisTurn { filter }
        | QuantityRef::SacrificedThisTurn { filter, .. }
        | QuantityRef::ZoneChangeCountThisTurn { filter, .. }
        | QuantityRef::ZoneChangeAggregateThisTurn { filter, .. }
        | QuantityRef::CounterAddedThisTurn { target: filter, .. }
        | QuantityRef::TokensCreatedThisTurn { filter, .. }
        // CR 608.2i: the look-back sibling carries a `TargetFilter` too, and this
        // predicate's question ("does any `TargetFilter` reachable from this
        // quantity use `pred`?") is variant-agnostic — so it must recurse rather
        // than fall to `_ => false`.
        | QuantityRef::BattlefieldEntriesThisTurn { filter, .. } => {
            target_filter_uses_filter_prop(filter, pred)
        }
        QuantityRef::Power { target_slot: crate::types::ability::PowerTargetSlot::Announces(filter), .. }
        | QuantityRef::TargetObjectManaValue { filter }
        | QuantityRef::FilteredTrackedSetSize { filter, .. } => {
            target_filter_uses_filter_prop(filter, pred)
        }
        QuantityRef::ZoneCardCount { filter, .. }
        | QuantityRef::SpellsCast { filter, .. }
        | QuantityRef::SpellsCastBeforeTriggeringSpell { filter, .. }
        | QuantityRef::AttackedThisTurn { filter, .. }
        | QuantityRef::SpellsCastThisGame { filter, .. }
        | QuantityRef::LoyaltyAbilitiesActivatedThisTurn { source: filter, .. } => filter
            .as_ref()
            .is_some_and(|filter| target_filter_uses_filter_prop(filter, pred)),
        // CR 120.4: damage history has independent source and recipient filters;
        // both are reachable from the quantity and must be inspected.
        QuantityRef::DamageDealtThisTurn { source, target, .. } => {
            target_filter_uses_filter_prop(source, pred)
                || target_filter_uses_filter_prop(target, pred)
        }
        QuantityRef::ManaSpentToCast { metric, .. } => match metric {
            CastManaSpentMetric::FromSource { source_filter } => {
                target_filter_uses_filter_prop(source_filter, pred)
            }
            CastManaSpentMetric::Total
            | CastManaSpentMetric::DistinctColors
            | CastManaSpentMetric::OfColor { .. } => false,
        },
        // CR 109.2: the three distinct-characteristic counts embed their filters
        // through the shared population enum; recurse over it so a union member
        // or a journal's narrowing filter is not dropped.
        QuantityRef::DistinctCardTypes { source }
        | QuantityRef::SharedCardTypes { source }
        | QuantityRef::DistinctSubtypes { source, .. }
        | QuantityRef::DistinctColorsAmong { source } => {
            characteristic_source_uses_filter_prop(source, pred)
        }
        QuantityRef::PropertyAggregate(aggregate) => {
            characteristic_source_uses_filter_prop(aggregate.source(), pred)
        }
        QuantityRef::PlayerCount { filter } | QuantityRef::EventContextPlayerCount { filter } => {
            player_filter_uses_filter_prop(filter, pred)
        }
        QuantityRef::HandSize { .. }
        | QuantityRef::LifeTotal { .. }
        | QuantityRef::GraveyardSize { .. }
        | QuantityRef::LifeAboveStarting
        | QuantityRef::StartingLifeTotal { .. }
        | QuantityRef::StartingDeckSize { .. }
        | QuantityRef::TriggeringDiscoverValue
        | QuantityRef::TriggeringScryLookCount
        | QuantityRef::PreventionDamageAmount { basis: _ }
        | QuantityRef::TriggeringScryBottomCount
        | QuantityRef::CountersOn { .. }
        | QuantityRef::PlayerCounter { .. }
        | QuantityRef::SinglePlayerCounter { .. }
        | QuantityRef::Variable { .. }
        | QuantityRef::Power { .. }
        | QuantityRef::BasePower { .. }
        | QuantityRef::Intensity { .. }
        | QuantityRef::Toughness { .. }
        | QuantityRef::ObjectManaValue { .. }
        | QuantityRef::ObjectColorCount { .. }
        | QuantityRef::ObjectNameWordCount { .. }
        | QuantityRef::NameStickerLetterCount { .. }
        | QuantityRef::ObjectTypelineComponentCount { .. }
        | QuantityRef::ManaSymbolsInManaCost { .. }
        | QuantityRef::SelfManaValue
        | QuantityRef::TargetZoneCardCount { .. }
        | QuantityRef::Devotion { .. }
        | QuantityRef::CardsExiledBySource { .. }
        | QuantityRef::DeployedBossCount
        | QuantityRef::ExiledCardPower { .. }
        | QuantityRef::BasicLandTypeCount { .. }
        | QuantityRef::TrackedSetSize
        | QuantityRef::ExiledFromHandThisResolution
        | QuantityRef::InstructionResultAmount { .. }
        | QuantityRef::PreviousEffectAmount { .. }
        | QuantityRef::PreviousEffectCount
        | QuantityRef::LifeLost { .. }
        | QuantityRef::PartySize { .. }
        | QuantityRef::UnspentMana { .. }
        | QuantityRef::Speed { .. }
        | QuantityRef::AttachmentsOnLeavingObject { .. }
        | QuantityRef::EventContextAmount
        | QuantityRef::EventContextSourceCostX
        | QuantityRef::EventContextSourceModesChosen
        | QuantityRef::CrimesCommittedThisTurn
        | QuantityRef::RingTemptCount
        | QuantityRef::EnergyPaidOrLostThisTurn
        | QuantityRef::BendTypesThisTurn
        | QuantityRef::LifeGained { .. }
        | QuantityRef::CardsDrawnThisTurn { .. }
        | QuantityRef::CardsDrawnLastTurn { .. }
        | QuantityRef::OpponentSpellsCastSinceLastTurn { .. }
        | QuantityRef::LandsPlayedThisTurn { .. }
        | QuantityRef::TurnsTaken
        | QuantityRef::ChosenNumber
        | QuantityRef::NotedNumber
        | QuantityRef::PlayerChosenNumber { .. }
        | QuantityRef::DescendedThisTurn
        | QuantityRef::CardsCycled { .. }
        | QuantityRef::CardsDiscardedThisTurn { .. }
        | QuantityRef::PlayerActionsThisTurn { .. }
        | QuantityRef::DungeonsCompleted
        | QuantityRef::CostXPaid
        | QuantityRef::KickerCount
        | QuantityRef::AdditionalCostPaymentCount
        | QuantityRef::AdditionalCostPaymentCountFor { .. }
        | QuantityRef::ConvokedCreatureCount
        | QuantityRef::CrewHistoryCount { .. }
        | QuantityRef::TimesCostPaidThisResolution
        | QuantityRef::ColorsInCommandersColorIdentity
        | QuantityRef::CommanderCastFromCommandZoneCount
        | QuantityRef::CommanderManaValue { .. }
        | QuantityRef::DieResultCount { .. }
        | QuantityRef::CoinFlipCount { .. }
        | QuantityRef::VoteCount { .. } => false,
    }
}

/// CR 109.2: Does any `TargetFilter` reachable through a `CardTypeSetSource`
/// population use `pred`? The fixed-vocabulary zone / linked-exile / tracked-set
/// arms carry none.
fn characteristic_source_uses_filter_prop(
    source: &crate::types::ability::CardTypeSetSource,
    pred: &impl Fn(&FilterProp) -> bool,
) -> bool {
    use crate::types::ability::CardTypeSetSource;
    let mut found = false;
    let complete =
        source.try_for_each_member(crate::types::ability::UNION_DEPTH_BUDGET, &mut |leaf| {
            if found {
                return;
            }
            found = match leaf {
                CardTypeSetSource::Objects { filter } => {
                    target_filter_uses_filter_prop(filter, pred)
                }
                CardTypeSetSource::TurnJournal { filter, .. } => filter
                    .as_ref()
                    .is_some_and(|filter| target_filter_uses_filter_prop(filter, pred)),
                CardTypeSetSource::TrackedSet { filter, .. } => filter
                    .as_ref()
                    .is_some_and(|filter| target_filter_uses_filter_prop(filter, pred)),
                // CR 608.2c + CR 115.1: the prop query runs against the canonical
                // slot filter via the single `targeted_objects_filter`
                // authority — a targeted-objects population matches exactly
                // when its slot filter does, never a hardcoded constant.
                CardTypeSetSource::Zone { .. }
                | CardTypeSetSource::ExiledBySource
                | CardTypeSetSource::AnyOf { .. } => false,
                CardTypeSetSource::TargetedObjects { slot } => target_filter_uses_filter_prop(
                    &crate::types::ability::CardTypeSetSource::targeted_objects_filter(slot),
                    pred,
                ),
            };
        });
    // A truncated walk claims the prop: this feeds parse-time capability
    // reporting, where over-reporting a dependency is the harmless direction.
    found || !complete
}

/// CR 109.4 + CR 608.2c: Player-level quantity filters can cross back into
/// object filters and quantity expressions. Preserve chosen-property
/// dependencies through both arms of a nested player predicate.
fn player_filter_uses_filter_prop(
    filter: &PlayerFilter,
    pred: &impl Fn(&FilterProp) -> bool,
) -> bool {
    match filter {
        PlayerFilter::OpponentDealtDamage { source, .. } => source
            .as_deref()
            .is_some_and(|source| target_filter_uses_filter_prop(source, pred)),
        PlayerFilter::ControlsCount { filter, count, .. } => {
            target_filter_uses_filter_prop(filter, pred)
                || quantity_expr_uses_filter_prop(count, pred)
        }
        PlayerFilter::PlayerAttribute { attr, value, .. } => {
            quantity_ref_uses_filter_prop(attr, pred) || quantity_expr_uses_filter_prop(value, pred)
        }
        PlayerFilter::TrackedSetPossessor { filter, .. } => {
            target_filter_uses_filter_prop(filter, pred)
        }
        PlayerFilter::AllExcept { exclude, .. } => player_filter_uses_filter_prop(exclude, pred),
        PlayerFilter::AnyOf { filters } | PlayerFilter::AllOf { filters } => filters
            .iter()
            .any(|f| player_filter_uses_filter_prop(f, pred)),
        PlayerFilter::Controller
        | PlayerFilter::Opponent
        | PlayerFilter::DefendingPlayer
        | PlayerFilter::OpponentLostLife
        | PlayerFilter::OpponentGainedLife
        | PlayerFilter::HasLostTheGame
        | PlayerFilter::OpponentAttacked { .. }
        | PlayerFilter::OpponentAttackingEnchantedPlayer
        | PlayerFilter::BeingAttacked
        | PlayerFilter::All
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
        | PlayerFilter::ChosenPlayer { .. }
        | PlayerFilter::GrantingObjectCaster
        | PlayerFilter::TargetPlayer
        | PlayerFilter::DeclaredPlayers { .. }
        | PlayerFilter::ParentObjectTargetOwner => false,
    }
}

fn target_filter_uses_filter_prop(
    filter: &TargetFilter,
    pred: &impl Fn(&FilterProp) -> bool,
) -> bool {
    filter_contains_filter_prop(filter, pred)
}

fn append_sub_ability(chain: &mut AbilityDefinition, tail: AbilityDefinition) {
    let mut cursor = chain;
    while let Some(ref mut next) = cursor.sub_ability {
        cursor = next;
    }
    cursor.sub_ability = Some(Box::new(tail));
}

// --- CR 607.2d + CR 614.1c: as-enters card-type choice → static reader -----

/// Return the exact card-type domain only for a persisted labeled chooser whose
/// labels are distinct, parse as core types, and retain source order.
#[inline(never)]
fn persisted_labeled_card_type_options(def: &AbilityDefinition) -> Option<Vec<CoreType>> {
    let Effect::Choose {
        choice_type: ChoiceType::Labeled { options },
        persist: true,
        ..
    } = def.effect.as_ref()
    else {
        return None;
    };
    labeled_card_type_options(options)
}

#[inline(never)]
pub(super) fn labeled_card_type_options(options: &[String]) -> Option<Vec<CoreType>> {
    let options = options
        .iter()
        .map(|label| label.parse::<CoreType>().ok())
        .collect::<Option<Vec<_>>>()?;
    (!options.is_empty()
        && options
            .iter()
            .enumerate()
            .all(|(index, card_type)| !options[..index].contains(card_type)))
    .then_some(options)
}

/// Traverse both continuation and otherwise branches. The count is part of the
/// proof: a replacement with multiple eligible producers fails closed rather
/// than guessing which printed choice its static reads.
fn collect_persisted_labeled_card_type_choices<'a>(
    def: &'a AbilityDefinition,
    choices: &mut Vec<&'a AbilityDefinition>,
) {
    if persisted_labeled_card_type_options(def).is_some() {
        choices.push(def);
    }
    if let Some(sub) = def.sub_ability.as_deref() {
        collect_persisted_labeled_card_type_choices(sub, choices);
    }
    if let Some(otherwise) = def.else_ability.as_deref() {
        collect_persisted_labeled_card_type_choices(otherwise, choices);
    }
}

fn static_reads_chosen_card_type(static_def: &StaticDefinition) -> bool {
    let reads = |filter: &TargetFilter| {
        target_filter_uses_filter_prop(filter, &|prop| matches!(prop, FilterProp::IsChosenCardType))
    };
    static_def.affected.as_ref().is_some_and(reads)
        || matches!(
            &static_def.mode,
            StaticMode::ModifyCost {
                spell_filter: Some(filter),
                ..
            } if reads(filter)
        )
}

/// CR 607.2d: Pair exactly one persisted labeled card-type choice from an
/// as-enters replacement with distinct static reader items. Bare labeled card
/// lists (Turnabout, Storage Matrix) have no such reader and stay labeled;
/// cards whose reader sits in a resolution effect rather than an as-enters
/// replacement (Winding Way) are excluded by the replacement gate instead.
/// Ordinary generic `CardType` choices need no promotion.
fn detect_linked_choice_constrained_card_type_static(
    items: &[OracleItemIr],
    relations: &mut Vec<DocumentRelationIr>,
) {
    let statics = items
        .iter()
        .filter(|item| item_static(item).is_some_and(static_reads_chosen_card_type))
        .map(|item| item.id)
        .collect::<Vec<_>>();
    if statics.is_empty() {
        return;
    }
    for item in items {
        let Some(replacement) = item_replacement(item) else {
            continue;
        };
        if replacement.event != ReplacementEvent::Moved
            || replacement.destination_zone != Some(Zone::Battlefield)
        {
            continue;
        }
        let Some(execute) = replacement.execute.as_deref() else {
            continue;
        };
        let mut choices = Vec::new();
        collect_persisted_labeled_card_type_choices(execute, &mut choices);
        if choices.len() == 1 {
            let options = persisted_labeled_card_type_options(choices[0])
                .expect("collected choices are checked before insertion");
            relations.push(DocumentRelationIr::LinkedChoice(
                LinkedChoiceKind::ConstrainedCardTypeStatic {
                    chooser: item.id,
                    statics: statics.clone(),
                    options,
                },
            ));
        }
    }
}

fn promote_proven_card_type_choice(
    def: &mut AbilityDefinition,
    expected: &[CoreType],
    promoted: &mut usize,
) {
    if persisted_labeled_card_type_options(def).as_deref() == Some(expected) {
        if let Effect::Choose { choice_type, .. } = def.effect.as_mut() {
            *choice_type = ChoiceType::card_type_from(expected.to_vec());
            *promoted += 1;
        }
    }
    if let Some(sub) = def.sub_ability.as_deref_mut() {
        promote_proven_card_type_choice(sub, expected, promoted);
    }
    if let Some(otherwise) = def.else_ability.as_deref_mut() {
        promote_proven_card_type_choice(otherwise, expected, promoted);
    }
}

/// Apply the relation only through the replacement identity track. The static
/// IDs are also checked here, so a changed lower shape cannot promote a chooser
/// after its proven reader disappeared.
fn apply_linked_choice_constrained_card_type_static(
    result: &mut ParsedAbilities,
    relations: &[DocumentRelationIr],
    replacement_ids: &[OracleItemId],
    static_ids: &[OracleItemId],
) {
    for relation in relations {
        let DocumentRelationIr::LinkedChoice(LinkedChoiceKind::ConstrainedCardTypeStatic {
            chooser,
            statics,
            options,
        }) = relation
        else {
            continue;
        };
        if statics
            .iter()
            .any(|static_id| position_of(static_ids, *static_id).is_none())
        {
            continue;
        }
        let Some(position) = position_of(replacement_ids, *chooser) else {
            continue;
        };
        let Some(execute) = result.replacements[position].execute.as_deref_mut() else {
            continue;
        };
        let mut promoted = 0;
        promote_proven_card_type_choice(execute, options, &mut promoted);
        debug_assert_eq!(promoted, 1, "relation detection proved one chooser");
    }
}

// --- CR 607.2d + CR 205.3: chosen-subtype source → self-chosen-type surfaces ---

/// Detect a chosen-subtype relation. The chosen kind comes from a persisted
/// creature/land-type choice or, when the card's type line fixes it, its printed
/// types (CR 205.3 — a Creature is its chosen creature type). Two consumer sets
/// are gathered by id:
///   * `retarget` — statics' `ModifyCost` spell filters and abilities'/triggers'
///     `Dig` filters whose `IsChosenCardType` discriminator must become
///     `IsChosenCreatureType`; gathered ONLY for a creature-type chooser, since a
///     card-type chooser (Umori) legitimately keeps `IsChosenCardType`.
///   * `set_subtype` — "~ is the chosen type" statics whose `AddChosenSubtype`
///     kind is set to the resolved subtype.
fn detect_linked_choice_type_statics(
    items: &[OracleItemIr],
    types: &[String],
    relations: &mut Vec<DocumentRelationIr>,
) {
    let persisted_kind = chosen_subtype_kind_from_persisted_choice_items(items);

    let mut retarget = Vec::new();
    if matches!(persisted_kind, Some(ChosenSubtypeKind::CreatureType)) {
        for item in items {
            let is_cost_reducer = item_static(item).is_some_and(|s| {
                matches!(
                    &s.mode,
                    crate::types::statics::StaticMode::ModifyCost {
                        spell_filter: Some(filter),
                        ..
                    } if target_filter_uses_filter_prop(
                        filter,
                        &|prop| matches!(prop, FilterProp::IsChosenCardType),
                    )
                )
            });
            let is_dig = item_ability(item)
                .is_some_and(|def| ability_chain_reads_chosen_card_type_in_dig(&def))
                || item_trigger(item).is_some_and(|trigger| {
                    trigger
                        .execute
                        .as_deref()
                        .is_some_and(ability_chain_reads_chosen_card_type_in_dig)
                });
            let is_spell_cast_valid_card = item_trigger(item).is_some_and(|trigger| {
                trigger.mode == TriggerMode::SpellCast
                    && trigger.valid_card.as_ref().is_some_and(|filter| {
                        target_filter_uses_filter_prop(filter, &|prop| {
                            matches!(prop, FilterProp::IsChosenCardType)
                        })
                    })
            });
            if is_cost_reducer || is_dig || is_spell_cast_valid_card {
                retarget.push(item.id);
            }
        }
    }

    let Some(chosen) = persisted_kind.or_else(|| chosen_kind_from_card_types(types)) else {
        return;
    };

    let mut set_subtype = Vec::new();
    for item in items {
        if item_static(item).is_some_and(static_is_self_chosen_type_with_add_subtype) {
            set_subtype.push(item.id);
        }
    }

    if !retarget.is_empty() || !set_subtype.is_empty() {
        relations.push(DocumentRelationIr::LinkedChoice(
            LinkedChoiceKind::ChosenTypeStatic {
                chosen,
                retarget,
                set_subtype,
            },
        ));
    }
}

/// CR 607.2d + CR 205.3: A cost reducer / dig filter that refers to "the chosen
/// type" (Morophon, For the Ancestors) is LINKED to the same card's "choose a
/// [value]" clause and must match whatever it picks; the bare-"spells"/"cards"
/// base defaults to `IsChosenCardType`, so a creature-type chooser needs its
/// discriminator realigned. Self-"~ is the chosen type" statics get their
/// `AddChosenSubtype` kind set. Applied by id — the parallel track the id lands
/// in selects the surface, so no lowered shape is rescanned to find it.
fn apply_linked_choice_type_statics(
    result: &mut ParsedAbilities,
    relations: &[DocumentRelationIr],
    ability_ids: &[OracleItemId],
    trigger_ids: &[OracleItemId],
    static_ids: &[OracleItemId],
) {
    for relation in relations {
        let DocumentRelationIr::LinkedChoice(LinkedChoiceKind::ChosenTypeStatic {
            chosen,
            retarget,
            set_subtype,
        }) = relation
        else {
            continue;
        };
        for id in retarget {
            if let Some(pos) = position_of(static_ids, *id) {
                if let crate::types::statics::StaticMode::ModifyCost {
                    spell_filter: Some(filter),
                    ..
                } = &mut result.statics[pos].mode
                {
                    if !retarget_chosen_card_type_to_creature_type(filter) {
                        continue;
                    }
                }
            }
            if let Some(pos) = position_of(ability_ids, *id) {
                if !retarget_creature_type_choice_dig_filters_in_ability(&mut result.abilities[pos])
                {
                    continue;
                }
            }
            if let Some(pos) = position_of(trigger_ids, *id) {
                if !retarget_creature_type_choice_trigger_filters(&mut result.triggers[pos]) {
                    continue;
                }
            }
        }
        for id in set_subtype {
            if let Some(pos) = position_of(static_ids, *id) {
                for modification in &mut result.statics[pos].modifications {
                    if let ContinuousModification::AddChosenSubtype { kind } = modification {
                        *kind = chosen.clone();
                    }
                }
            }
        }
    }
}

/// Whether an ability's effect chain contains a `Dig` filter that reads a
/// chosen card type. The reader is kept exact so the relation binds only an
/// actual consumer, not every unrelated Dig on a creature-type chooser.
fn ability_chain_reads_chosen_card_type_in_dig(def: &AbilityDefinition) -> bool {
    matches!(
        &*def.effect,
        Effect::Dig { filter, .. }
            if target_filter_uses_filter_prop(
                filter,
                &|prop| matches!(prop, FilterProp::IsChosenCardType),
            )
    ) || def
        .sub_ability
        .as_deref()
        .is_some_and(ability_chain_reads_chosen_card_type_in_dig)
}

/// Whether a static is a self-"~ is the chosen type" `AddChosenSubtype` surface.
fn static_is_self_chosen_type_with_add_subtype(def: &StaticDefinition) -> bool {
    def.affected == Some(TargetFilter::SelfRef)
        && def
            .description
            .as_deref()
            .is_some_and(is_self_chosen_type_description)
        && def
            .modifications
            .iter()
            .any(|m| matches!(m, ContinuousModification::AddChosenSubtype { .. }))
}

/// The persisted creature/land-type choice on the card, if any. Priority mirrors
/// the former result-vector scan exactly: replacements' executes first, then
/// abilities, then triggers' executes.
fn chosen_subtype_kind_from_persisted_choice_items(
    items: &[OracleItemIr],
) -> Option<ChosenSubtypeKind> {
    items
        .iter()
        .filter_map(|item| item_replacement(item)?.execute.as_deref())
        .find_map(chosen_subtype_kind_from_ability)
        .or_else(|| {
            items
                .iter()
                .filter_map(item_ability)
                .find_map(|def| chosen_subtype_kind_from_ability(&def))
        })
        .or_else(|| {
            items
                .iter()
                .filter_map(|item| item_trigger(item).and_then(|trigger| trigger.execute.clone()))
                .find_map(|ability| chosen_subtype_kind_from_ability(&ability))
        })
}

/// CR 608.2c: Dig/reveal continuations after "Choose a creature type" refer to
/// creature subtypes ("cards of the chosen type", For the Ancestors). The bare
/// "cards" base defaults to `IsChosenCardType`; realign a dig filter once the
/// persisted choice is known to be creature-type. Applied per resolved consumer
/// item by `apply_linked_choice_type_statics`.
fn retarget_creature_type_choice_dig_filters_in_ability(def: &mut AbilityDefinition) -> bool {
    let mut rewritten = def.clone();
    let mut complete = true;
    retarget_creature_type_choice_dig_filters_in_ability_in_place(&mut rewritten, &mut complete);
    if complete {
        *def = rewritten;
    }
    complete
}

/// In-place half of the ability-chain rewrite. The owning wrapper commits the
/// cloned chain only when this traversal and every nested filter walk complete.
fn retarget_creature_type_choice_dig_filters_in_ability_in_place(
    def: &mut AbilityDefinition,
    complete: &mut bool,
) {
    if let Effect::Dig { filter, .. } = &mut *def.effect {
        *complete &= retarget_chosen_card_type_to_creature_type(filter);
    }
    if let Some(sub) = def.sub_ability.as_mut() {
        retarget_creature_type_choice_dig_filters_in_ability_in_place(sub, complete);
    }
}

// --- CR 116.2a + CR 611.2c: deliver a coordinated graveyard play/cast grant ---

/// CR 116.2a + CR 601.2a + CR 611.2c: "Until end of turn, you may play lands
/// **and** cast spells from your graveyard" (Yawgmoth's Will, Gaea's Will, Magus
/// of the Will) is ONE permission naming two actions.
///
/// **The parse gap.** `"cast "` starts a bare-`and` clause, so the sequence
/// splitter separates the halves. The CAST half keeps the zone clause and lowers
/// to `Effect::CastFromZone`; the LAND half is left as the bare fragment
/// `"play lands"`, which the cast-effect guard refuses -- correctly, in
/// isolation, because a zone-less "play lands" is not a grant.
///
/// **The delivery gap, which is the bigger one.** `Effect::CastFromZone` is not a
/// channel any land-permission consumer reads. MEASURED: resolving the real
/// Oracle text left `casting::graveyard_lands_playable_by_permission` returning
/// `[]`, because `cast_from_zone::resolve` derives its batch from
/// `ability.live_object_targets()` and `build_resolved_from_def` supplies
/// `Vec::new()`. The channel the runtime actually consults is
/// `StaticMode::GraveyardCastPermission`, read by
/// `casting::graveyard_permission_sources`.
///
/// So this pass replaces BOTH halves with one `Effect::GenericEffect` that
/// installs that permission for the stated window.
///
/// **Why one grant for both halves, bound to the player.** CR 611.2c: a
/// resolution-created continuous effect that does not modify characteristics
/// "modifies the rules of the game, so it can affect objects that weren't
/// affected when that continuous effect began." Playing a land is a special
/// action (CR 116.2a), not a characteristic, so this is that kind -- and it MUST
/// be, for this card: the second sentence of Yawgmoth's Will ("If a card would be
/// put into your graveyard from anywhere this turn, exile that card instead")
/// only makes sense if the permission covers cards that arrive in the graveyard
/// AFTER it resolved. A per-object stamp would miss every card milled, discarded
/// or cast later in the turn.
///
/// The `affected` filter therefore stays class-wide and is re-evaluated live by
/// the consumer, and the grant is bound to the GRANTEE rather than the source --
/// Magus of the Will exiles itself as an activation cost, so a
/// source-presence-bound grant would never exist.
/// CR 116.2a: the bare land-play fragment the cast-effect guard leaves behind when
/// the sequence splitter separates a coordinated "play lands and cast spells from
/// `<zone>`" sentence.
///
/// Composed from nom axes rather than matched as a literal sentence, so the
/// recognizer covers the PHRASE CLASS and not one spelling: an optional
/// permission head ("you may "), the verb, and the land noun in either number.
/// `all_consuming` keeps it boundary-safe — a longer sentence that merely STARTS
/// with these words is not this fragment and must stay refused, which is what
/// preserves strict failure for forms outside the implemented class.
fn parse_refused_land_play_fragment(input: &str) -> OracleResult<'_, ()> {
    all_consuming(value(
        (),
        (
            opt(tag("you may ")),
            tag("play "),
            alt((tag("lands"), tag("land"))),
        ),
    ))
    .parse(input)
}

fn deliver_coordinated_graveyard_permission_in_ability(def: &mut AbilityDefinition) {
    // The land half is what the cast-effect guard refused, so it arrives as an
    // `Unimplemented` carrying the bare land-play phrase.
    let head_is_refused_land_play = matches!(
        &*def.effect,
        Effect::Unimplemented { description, .. }
            if description
                .as_deref()
                .is_some_and(|d| {
                    // The fragment's case is not guaranteed, and the combinator
                    // matches lowercase tags: normalize once here rather than
                    // spelling every arm twice.
                    nom_parse_lower(&d.to_lowercase(), parse_refused_land_play_fragment)
                        .is_some()
                })
    );

    if head_is_refused_land_play {
        // CR 601.3 + CR 611.2a: rebuild the grant only when the printed sentence
        // ENDS at its graveyard anchor. A trailing gate the lowering dropped
        // ("… from your graveyard as long as you control a Zombie") would
        // otherwise become an ungated grant. Keep the refused fragment (an
        // honest Unimplemented) instead.
        let sentence_is_fully_modelled = def
            .description
            .as_deref()
            .is_some_and(coordinated_permission_sentence_ends_at_anchor);
        let recovered = def
            .sub_ability
            .as_deref()
            .filter(|_| sentence_is_fully_modelled)
            .and_then(|sub| match &*sub.effect {
                // CR 601.3 + CR 611.2c: "cast spells from your graveyard" now
                // lowers on its own to the graveyard permission
                // (`oracle_effect::try_parse_class_wide_graveyard_cast_grant`);
                // widen that grant to the land half as well. Only a plain grant
                // is widened: a rider already folded into it would be lost.
                effect @ Effect::GenericEffect {
                    duration: Some(window),
                    ..
                } => plain_own_graveyard_cast_grant_filter(effect).and_then(|target| {
                    coordinated_graveyard_permission(target)
                        .map(|permission| (window.clone(), permission))
                }),
                Effect::CastFromZone {
                    target, duration, ..
                } => duration
                    .as_ref()
                    // CR 611.2a: "If no duration is stated, it lasts until the end
                    // of the game." A sibling that lowered WITHOUT a window did not
                    // capture whatever the card printed, so copying that absence
                    // would synthesize a PERMANENT permission -- strictly worse
                    // than leaving the fragment refused. MEASURED: Shaman's Trance
                    // prints "this turn" but its cast sibling carries
                    // `duration: None`, and its filter is independently unfaithful
                    // (`controller: You` against "other players' graveyards"), so
                    // it declines here.
                    .and_then(|window| {
                        coordinated_graveyard_permission(target)
                            .map(|permission| (window.clone(), permission))
                    }),
                _ => None,
            })
            // CR 611.2a: one stated window scopes both halves.
            .map(|(window, permission)| {
                crate::parser::oracle_effect::graveyard_permission_grant(permission, Some(window))
            });

        if let Some(effect) = recovered {
            // Both halves are now carried by the single permission, so the cast
            // sibling must not ALSO lower to its own `CastFromZone` -- that would
            // leave two grants for one printed sentence.
            //
            // SPLICE, do not truncate. The cast node is removed and its OWN tail is
            // reattached, because that tail can carry an INDEPENDENT printed clause.
            //
            // MEASURED on Magus of the Will, whose activated ability puts the whole
            // card on one line: its cast sibling owns the following sentence's
            // lowered replacement ("If a card would be put into your graveyard from
            // anywhere this turn, exile that card instead") as its own
            // `sub_ability`. Dropping the chain wholesale discarded that clause and
            // raised two `swallowed-clause` warnings, while Yawgmoth's Will — which
            // prints the same sentence on a SEPARATE line, so it lowers to a second
            // top-level ability — was unaffected. The one-line arrival shape is the
            // one that loses text, which is exactly the case a chain-truncating
            // rewrite hides.
            *def.effect = effect;
            def.sub_ability = def
                .sub_ability
                .take()
                .and_then(|cast_node| cast_node.sub_ability);
            // CR 608.2d + CR 116.2a: the printed "you MAY play lands" is the
            // permission being granted, NOT a choice the resolving spell offers.
            //
            // CR 608.2d scopes resolution-time optionality to choices a player
            // "announces while applying the effect". This sorcery offers none: it
            // unconditionally creates a continuous effect, and the "may" is
            // exercised LATER, each time the player chooses to take the special
            // action of playing a land (CR 116.2a) or to cast from the graveyard
            // (CR 601.2a) while the window is open.
            //
            // The flag arrives here from the refused `"play lands"` head, whose
            // upstream "you may ..." parse legitimately set it for a one-shot
            // reading. Carrying it onto the recovered grant would make the engine
            // prompt "do you want to do this?" as the spell resolves and, on a
            // decline, install NO permission at all.
            //
            // MEASURED, and this is exactly how the whole delivery looked broken:
            // `upfront_optional_gate` (`effects/mod.rs`) fired on `optional`,
            // installed `WaitingFor::OptionalEffectChoice`, and returned BEFORE the
            // effect dispatch — so the spell resolved to the graveyard with zero
            // transient effects and `graveyard_lands_playable_by_permission`
            // returned `[]`, while no error surfaced anywhere.
            //
            // All four CR 608.2d optionality fields are cleared together: leaving
            // `optional_player` / `optional_for` set would re-route the same prompt
            // to a different player rather than removing it.
            def.optional = false;
            def.optional_player = None;
            def.optional_for = None;
            def.optional_targeting = false;
        } else {
            deliver_coordinated_exile_play_permission(def);
        }
    }

    if let Some(sub) = def.sub_ability.as_mut() {
        deliver_coordinated_graveyard_permission_in_ability(sub);
    }
}

/// CR 701.18b + CR 305.1 + CR 608.2g: the exile-batch sibling of the graveyard
/// delivery above — "you may play lands **and** cast spells from among cards
/// exiled this way …" (Gix, Yawgmoth Praetor; Magus of the Mind) and "… from
/// among the exiled cards for as long as they remain exiled" (Elder Brain).
///
/// The splitter leaves the same refused `"play lands"` head followed by the cast
/// half, which here lowers to a grant over the resolution's exiled batch. Playing
/// a card is casting it or playing it as a land (CR 701.18b), so the printed pair
/// is exactly the cast grant in `Play` mode: the head is dropped and the cast
/// node takes its place with `mode: Play`. Decided on the cast node's EFFECT
/// SHAPE ([`coordinated_exile_play_effect`]), never on its text; any other shape
/// keeps the refused head (the card stays honestly unsupported).
///
/// The head's `may` is the permission itself (the window's decline, or the
/// standing grant), not a CR 608.2d resolution choice — the same reasoning as the
/// graveyard arm — so the adopted node keeps the cast node's own (non-optional)
/// flags. The cast node is adopted only when the head carries nothing the cast
/// node lacks, so no head-level field is silently dropped.
fn deliver_coordinated_exile_play_permission(def: &mut AbilityDefinition) {
    let Some(cast_node) = def.sub_ability.as_deref() else {
        return;
    };
    let Some(play_effect) = coordinated_exile_play_effect(&cast_node.effect) else {
        return;
    };
    if !head_adds_nothing_to_cast_node(def, cast_node) {
        return;
    }
    let sub_link = def.sub_link;
    let Some(cast_node) = def.sub_ability.take() else {
        return;
    };
    *def = *cast_node;
    *def.effect = play_effect;
    def.sub_link = sub_link;
}

/// True when the refused land-play `head` and the `cast` node it precedes agree
/// on every field except the ones the splice deliberately replaces: the effect
/// and chain links, the head's CR 608.2d optionality (see
/// [`deliver_coordinated_exile_play_permission`]), its provenance strings, and the
/// cast node's resolution-time target timing. A head duration must be absent or
/// equal to the cast node's (a leading "Until end of turn, " is stamped on both).
fn head_adds_nothing_to_cast_node(head: &AbilityDefinition, cast: &AbilityDefinition) -> bool {
    if head.duration.is_some() && head.duration != cast.duration {
        return false;
    }
    let normalize = |def: &AbilityDefinition| {
        let mut def = def.clone();
        def.effect = Box::new(Effect::unimplemented("coordinated_play_probe", ""));
        def.sub_ability = None;
        def.sub_link = Default::default();
        def.optional = false;
        def.optional_player = None;
        def.optional_for = None;
        def.optional_targeting = false;
        def.description = None;
        def.target_prompt = None;
        def.target_choice_timing = cast.target_choice_timing;
        def.duration = cast.duration.clone();
        def
    };
    normalize(head) == normalize(cast)
}

/// CR 701.18b + CR 305.1: the `Play`-mode form of a cast grant over an exiled
/// batch, or `None` for any shape whose `Play` reading would not be exactly the
/// printed "play lands and cast spells":
///
/// - a type-gated spell half (target other than the bare `ExiledBySource`, or a
///   `card_filter`) — `Play` over the gate would exclude the lands;
/// - a printed cap or budget (`ResolutionWindow` bounds, `single_use`);
/// - a lingering cast half with NO stated duration — CR 611.2a would make the
///   grant last until the end of the game;
/// - any alternative / additional cost, cost modifier, constraint, or
///   transformed cast.
fn coordinated_exile_play_effect(effect: &Effect) -> Option<Effect> {
    match effect {
        Effect::CastFromZone {
            target: TargetFilter::ExiledBySource,
            without_paying_mana_cost,
            mode: CardPlayMode::Cast,
            cast_transformed: false,
            alt_ability_cost: None,
            constraint: None,
            duration,
            driver,
            mana_spend_permission: None,
            additional_cost: None,
            cast_cost_modifier: None,
        } => {
            let faithful = match driver {
                // CR 608.2g: Gix — played and cast as the ability resolves.
                CastFromZoneDriver::ResolutionWindow { bounds } => {
                    *without_paying_mana_cost
                        && duration.is_none()
                        && *bounds == ResolutionCastWindow::UNBOUNDED
                }
                // CR 611.2a: Magus of the Mind — "Until end of turn".
                CastFromZoneDriver::LingeringPermission {
                    budget: LingeringCastBudget::PerObject,
                } => duration.is_some(),
                // CR 608.2c: a grant-scoped cap of one cannot be folded into a
                // "play lands and cast spells" conjunct, which has no budget channel.
                // Exhaustiveness guard: the typed linked-exile pile does not reach this fold.
                CastFromZoneDriver::LingeringPermission {
                    budget: LingeringCastBudget::SharedSingleCast,
                } => false,
                CastFromZoneDriver::DuringResolution => false,
            };
            faithful.then(|| {
                let mut effect = effect.clone();
                if let Effect::CastFromZone { mode, .. } = &mut effect {
                    *mode = CardPlayMode::Play;
                }
                effect
            })
        }
        Effect::GrantCastingPermission {
            permission:
                CastingPermission::PlayFromExile {
                    mode: CardPlayMode::Cast,
                    frequency: CastFrequency::Unlimited,
                    card_filter: None,
                    single_use: false,
                    single_use_group: None,
                    alt_ability_cost: None,
                    without_paying_mana_cost: false,
                    graveyard_replacement: _,
                    cast_cost_modifier: None,
                    // CR 611.2a: the grant's own window carries over unchanged;
                    // `granted_to` is the parse-time placeholder
                    // `grant_permission::resolve` rewrites.
                    duration: _,
                    granted_to: _,
                    source_id: None,
                    source_name: None,
                    exiled_by_ability_controller: None,
                    // CR 609.4b: a spend permission scopes only how a spell
                    // cast this way is paid (Elder Brain); a land play pays
                    // nothing, so `Play` leaves it exactly as printed.
                    mana_spend_permission: _,
                    land_enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                    invalidation: None,
                    // No printed card pairs a play window with the "play lands
                    // and cast spells" merge; a windowed grant is not merged.
                    play_window: None,
                    provenance: crate::types::ability::PlayFromExileProvenance::Impulse,
                },
            target: TargetFilter::TrackedSet { .. },
            grantee,
        } if *grantee == PermissionGrantee::default() => {
            let mut effect = effect.clone();
            if let Effect::GrantCastingPermission {
                permission: CastingPermission::PlayFromExile { mode, .. },
                ..
            } = &mut effect
            {
                *mode = CardPlayMode::Play;
            }
            Some(effect)
        }
        _ => None,
    }
}

/// CR 601.3 + CR 611.2a: true when the sentence carrying the coordinated
/// permission's graveyard anchor ends there, i.e. the text between
/// " from your graveyard" and the next sentence boundary is empty. Any gate
/// after the anchor ("as long as …", "if …", "unless …") was not lowered into
/// the recovered grant, so a remainder means the grant must not be synthesized.
/// A missing anchor fails closed too.
fn coordinated_permission_sentence_ends_at_anchor(description: &str) -> bool {
    let lower = description.to_lowercase();
    parse_graveyard_anchor_sentence_tail(&lower).is_ok_and(|(_, tail)| tail.trim().is_empty())
}

/// The text after the first " from your graveyard" up to the next `.`.
fn parse_graveyard_anchor_sentence_tail(input: &str) -> OracleResult<'_, &str> {
    let (rest, _) = take_until(" from your graveyard").parse(input)?;
    let (rest, _) = tag(" from your graveyard").parse(rest)?;
    take_till(|c: char| c == '.').parse(rest)
}

/// CR 601.3: the card filter of a plain "cast <class> spells from your
/// graveyard" permission grant — unlimited, cast-only, own graveyard, no rider —
/// or `None` for any other effect.
fn plain_own_graveyard_cast_grant_filter(effect: &Effect) -> Option<&TargetFilter> {
    if !crate::parser::oracle_ir::ast::is_graveyard_permission_grant(effect) {
        return None;
    }
    let Effect::GenericEffect {
        static_abilities, ..
    } = effect
    else {
        return None;
    };
    let [ContinuousModification::GrantStaticAbility { definition }] =
        static_abilities.first()?.modifications.as_slice()
    else {
        return None;
    };
    match &definition.mode {
        StaticMode::GraveyardCastPermission {
            frequency: CastFrequency::Unlimited,
            play_mode: CardPlayMode::Cast,
            graveyard_destination_replacement: None,
            extra_cost: None,
            enters_with_counter: None,
            enter_tapped: crate::types::zones::EtbTapState::Unspecified,
            required_cast_keyword: None,
            pool: GraveyardPermissionPool::OwnGraveyard,
            cast_limit: PermissionCastLimit::Unlimited,
            mana_spend_permission: None,
            enters_modifications,
        } if enters_modifications.is_empty() => definition.affected.as_ref(),
        _ => None,
    }
}

/// CR 116.2a + CR 601.2a: build the two-part permission from the cast half of the
/// sentence -- the land axis and the card axis under ONE grant, because the
/// printed sentence is one permission naming two actions.
///
/// Returns `None` for any shape this pass does not model, so an unrecognized cast
/// sibling leaves the refused fragment refused rather than inventing a grant.
fn coordinated_graveyard_permission(cast_target: &TargetFilter) -> Option<StaticDefinition> {
    let TargetFilter::Typed(typed) = cast_target else {
        return None;
    };
    // A class-wide "cast spells from <zone>" lowers to the bare `Card` type axis.
    // Anything narrower is a specific grant, not the sibling of a "play lands":
    // permitting creature cards licenses nothing about playing LANDS from that
    // zone (CR 115.1 -- a targeted permission names objects chosen on
    // announcement and is not class-wide).
    if typed.type_filters != vec![TypeFilter::Card] {
        return None;
    }
    // CR 116.2a: the recovered half is a permission to PLAY A LAND, which without
    // a zone anchor reads as "play lands from anywhere". Require the sibling to
    // name the zone rather than copying an empty property list.
    //
    // FAILS CLOSED on any zone but the graveyard: this grant is delivered through
    // `casting::graveyard_permission_sources`, which is graveyard-only. A
    // Hand-anchored sibling (Sen Triplets, "that player's hand") has no consumer
    // here, and its filter lowers with `controller: None` so it cannot express
    // whose hand is meant even in principle -- emitting it would trade an honest
    // unsupported gap for a grant the runtime ignores.
    let graveyard_anchored = typed.properties.iter().any(|p| {
        matches!(
            p,
            FilterProp::InZone {
                zone: Zone::Graveyard,
                ..
            }
        )
    });
    if !graveyard_anchored {
        return None;
    }

    let mut land = typed.clone();
    land.type_filters = vec![TypeFilter::Land];

    Some(
        StaticDefinition::new(StaticMode::GraveyardCastPermission {
            frequency: CastFrequency::Unlimited,
            // CR 116.2a + CR 601.2a: `Play` is the WIDER mode --
            // `graveyard_permission_play_mode_matches` admits a `Play` grant for a
            // `Cast` query but not the reverse -- so one grant serves the land
            // half (a special action) and the spell half (casting), which is what
            // the single printed permission says.
            play_mode: CardPlayMode::Play,
            graveyard_destination_replacement: None,
            extra_cost: None,
            enters_with_counter: None,
            enter_tapped: crate::types::zones::EtbTapState::Unspecified,
            required_cast_keyword: None,
            pool: GraveyardPermissionPool::OwnGraveyard,
            cast_limit: PermissionCastLimit::Unlimited,
            mana_spend_permission: None,
            enters_modifications: Default::default(),
        })
        // CR 611.2c: class-wide and re-evaluated live, so cards that reach the
        // graveyard later this turn are covered.
        .affected(TargetFilter::Or {
            filters: vec![
                TargetFilter::Typed(land),
                TargetFilter::Typed(typed.clone()),
            ],
        })
        // CR 113.6: the grant is consulted while its source sits in the graveyard
        // (a resolved sorcery), so an empty `active_zones` -- which defaults to
        // battlefield-only -- would make it invisible.
        .active_zones(vec![Zone::Graveyard]),
    )
}

/// CR 116.2a + CR 611.2c: entry point for
/// [`deliver_coordinated_graveyard_permission_in_ability`].
fn deliver_coordinated_graveyard_permission(result: &mut ParsedAbilities) {
    for ability in &mut result.abilities {
        deliver_coordinated_graveyard_permission_in_ability(ability);
    }
    for trigger in &mut result.triggers {
        if let Some(execute) = trigger.execute.as_mut() {
            deliver_coordinated_graveyard_permission_in_ability(execute);
        }
    }
}

/// Retarget both filters on a spell-cast trigger atomically. An incomplete
/// union walk rejects the relation application instead of retaining a partially
/// rewritten trigger.
fn retarget_creature_type_choice_trigger_filters(trigger: &mut TriggerDefinition) -> bool {
    let mut rewritten = trigger.clone();
    let mut complete = true;
    if let Some(valid_card) = rewritten.valid_card.as_mut() {
        complete &= retarget_chosen_card_type_to_creature_type(valid_card);
    }
    if let Some(execute) = rewritten.execute.as_mut() {
        complete &= retarget_creature_type_choice_dig_filters_in_ability(execute);
    }
    if complete {
        *trigger = rewritten;
    }
    complete
}

/// CR 702.26a + CR 603.7c: Upgrade bare one-shot `PhaseOut` ETB effects that
/// carry a host-bound re-entry rider ("Tap that creature as it phases in this
/// way", Oubliette) into PhaseOut + CantPhaseIn + delayed PhaseIn/Tap.
fn reconcile_host_bound_phase_outs(result: &mut ParsedAbilities) {
    for ability in &mut result.abilities {
        reconcile_host_bound_phase_outs_in_ability(ability);
    }
    for trigger in &mut result.triggers {
        if let Some(execute) = trigger.execute.as_mut() {
            reconcile_host_bound_phase_outs_in_ability(execute);
        }
    }
}

fn reconcile_host_bound_phase_outs_in_ability(def: &mut AbilityDefinition) {
    let should_upgrade = matches!(*def.effect, Effect::PhaseOut { .. })
        && def
            .sub_ability
            .as_ref()
            .is_some_and(|sub| chain_contains_host_bound_tap_rider(sub.as_ref()));
    if should_upgrade {
        upgrade_host_bound_phase_out_at_head(def);
        return;
    }
    if let Some(sub) = def.sub_ability.as_mut() {
        reconcile_host_bound_phase_outs_in_ability(sub);
    }
}

// --- CR 607.2d + CR 613.1: player choice → durable SourceChosenPlayer reader ---

/// CR 613.1 + CR 608.2c: A `choose a player` / `choose an opponent` instruction
/// whose chosen player is later read by a CONTINUOUS ability must persist that
/// choice durably on the source; otherwise the resolution-scoped choice vanishes
/// when the trigger finishes resolving and the static reads nothing. Triarch
/// Stalker / Beckoning Will-o'-Wisp pair a combat trigger (`choose an opponent`)
/// with a separate static (`Creatures attacking the last chosen player ...`) that
/// reads the choice via `ControllerRef::SourceChosenPlayer`.
///
/// The relation is emitted ONLY when the card carries a durable
/// `SourceChosenPlayer` reader — living in a static, an activated ability, or a
/// triggered ability — so a resolution-scoped choice with no durable reader stays
/// non-persisted. `choosers` names every ability/trigger item whose effect chain
/// makes a player/opponent choice; each is persisted at lowering.
fn detect_linked_choice_persisted_player(
    items: &[OracleItemIr],
    relations: &mut Vec<DocumentRelationIr>,
) {
    let has_durable_reader = items.iter().any(|item| {
        item_static(item).is_some_and(static_references_source_chosen_player)
            || item_ability(item).is_some_and(|def| ability_references_source_chosen_player(&def))
            || item_trigger(item)
                .is_some_and(|trigger| trigger_references_source_chosen_player(&trigger))
    });
    if !has_durable_reader {
        return;
    }
    let choosers: Vec<OracleItemId> = items
        .iter()
        .filter(|item| {
            item_ability(item).is_some_and(|def| ability_chain_has_player_choice(&def))
                || item_trigger(item).is_some_and(|trigger| {
                    trigger
                        .execute
                        .as_deref()
                        .is_some_and(ability_chain_has_player_choice)
                })
        })
        .map(|item| item.id)
        .collect();
    if !choosers.is_empty() {
        relations.push(DocumentRelationIr::LinkedChoice(
            LinkedChoiceKind::PersistedPlayer { choosers },
        ));
    }
}

/// Flip `persist: true` on every player/opponent choice made by the linked
/// chooser items, resolved by id.
fn apply_linked_choice_persisted_player(
    result: &mut ParsedAbilities,
    relations: &[DocumentRelationIr],
    ability_ids: &[OracleItemId],
    trigger_ids: &[OracleItemId],
) {
    for relation in relations {
        let DocumentRelationIr::LinkedChoice(LinkedChoiceKind::PersistedPlayer { choosers }) =
            relation
        else {
            continue;
        };
        for id in choosers {
            if let Some(pos) = position_of(ability_ids, *id) {
                persist_player_choice_in_ability(&mut result.abilities[pos]);
            } else if let Some(pos) = position_of(trigger_ids, *id) {
                if let Some(execute) = result.triggers[pos].execute.as_mut() {
                    persist_player_choice_in_ability(execute);
                }
            }
        }
    }
}

// --- CR 607.2d: persisted odd/even choice → source-bound parity readers ---

/// CR 607.2d: A permanent that persists an "As ~ enters, choose odd or even"
/// choice links its statics, replacements and triggers that read "the chosen
/// quality" to that choice (Ashling's Prerogative; Gollum, Riddle Master). Without the link those readers would
/// consult the last odd/even choice any resolution named, which a static ability
/// or replacement has no resolution of its own to supply.
fn detect_linked_choice_persisted_parity(
    items: &[OracleItemIr],
    relations: &mut Vec<DocumentRelationIr>,
) {
    let has_persisted_chooser = items.iter().any(|item| {
        item_replacement(item)
            .and_then(|replacement| replacement.execute.as_deref())
            .is_some_and(|execute| {
                matches!(
                    &*execute.effect,
                    Effect::Choose {
                        choice_type: ChoiceType::OddOrEven,
                        persist: true,
                        ..
                    }
                )
            })
    });
    if !has_persisted_chooser {
        return;
    }
    let reads_named_parity = |filter: &TargetFilter| {
        target_filter_uses_filter_prop(filter, &|prop| {
            matches!(
                prop,
                FilterProp::ManaValueParity {
                    parity: ParitySource::LastNamedChoice
                }
            )
        })
    };
    let readers: Vec<OracleItemId> = items
        .iter()
        .filter(|item| {
            item_static(item)
                .and_then(|def| def.affected.as_ref())
                .is_some_and(reads_named_parity)
                || item_replacement(item)
                    .and_then(|def| def.valid_card.as_ref())
                    .is_some_and(reads_named_parity)
                || item_trigger(item)
                    .is_some_and(|def| def.valid_card.as_ref().is_some_and(reads_named_parity))
        })
        .map(|item| item.id)
        .collect();
    if !readers.is_empty() {
        relations.push(DocumentRelationIr::LinkedChoice(
            LinkedChoiceKind::PersistedParity { readers },
        ));
    }
}

/// Rebind each linked reader's parity to the source's persisted choice, by id.
fn apply_linked_choice_persisted_parity(
    result: &mut ParsedAbilities,
    relations: &[DocumentRelationIr],
    static_ids: &[OracleItemId],
    replacement_ids: &[OracleItemId],
    trigger_ids: &[OracleItemId],
) {
    for relation in relations {
        let DocumentRelationIr::LinkedChoice(LinkedChoiceKind::PersistedParity { readers }) =
            relation
        else {
            continue;
        };
        for id in readers {
            if let Some(filter) =
                position_of(static_ids, *id).and_then(|pos| result.statics[pos].affected.as_mut())
            {
                rebind_chosen_parity_to_source(filter);
            } else if let Some(filter) = position_of(replacement_ids, *id)
                .and_then(|pos| result.replacements[pos].valid_card.as_mut())
            {
                rebind_chosen_parity_to_source(filter);
            } else if let Some(filter) = position_of(trigger_ids, *id)
                .and_then(|pos| result.triggers[pos].valid_card.as_mut())
            {
                rebind_chosen_parity_to_source(filter);
            }
        }
    }
}

// --- CR 607.2d + CR 707.2c: as-enters permanent choice → CopyChosen host copy --

/// Pair an as-enters permanent-object choice gap (Unimplemented ability) with a
/// `ContinuousModification::CopyChosen` consumer. First-match of each mirrors
/// the other linked-choice detectors. The chooser is deliberately NOT claimed
/// as a Moved replacement at line-local parse — only this relation injects
/// `ChoosePermanent`, so non-CopyChosen cards keep their prior unsupported shape.
fn detect_linked_choice_copy_chosen_host(
    items: &[OracleItemIr],
    relations: &mut Vec<DocumentRelationIr>,
) {
    let chooser = items.iter().find_map(as_enters_choose_permanent_gap_item);
    let copy_static = items.iter().find(|item| {
        item_static(item).is_some_and(|s| {
            s.modifications
                .contains(&ContinuousModification::CopyChosen)
        })
    });
    if let (Some((chooser, filter, description)), Some(copy_static)) = (chooser, copy_static) {
        if chooser != copy_static.id {
            relations.push(DocumentRelationIr::LinkedChoice(
                LinkedChoiceKind::CopyChosenHost {
                    chooser,
                    copy_static: copy_static.id,
                    filter,
                    description,
                },
            ));
        }
    }
}

/// Typed facts from a proven unsupported chooser source. The legacy post-fold
/// path read `Effect::Unimplemented`'s description, which
/// `lower_unsupported_node` derives from this residual's fragment (not its
/// display description), so relation synthesis preserves that exact contract.
fn as_enters_choose_permanent_gap_item(
    item: &OracleItemIr,
) -> Option<(OracleItemId, TargetFilter, String)> {
    let OracleNodeIr::Unsupported { unsupported, .. } = &item.node else {
        return None;
    };
    let filter = filter_from_as_enters_choose_permanent_text(&unsupported.fragment)?;
    Some((item.id, filter, unsupported.fragment.clone()))
}

fn filter_from_as_enters_choose_permanent_text(description: &str) -> Option<TargetFilter> {
    let lower = description.to_lowercase();
    let has_as =
        scan_at_word_boundaries(&lower, |i| tag::<_, _, OracleError<'_>>("as ").parse(i)).is_some();
    let has_enters =
        scan_at_word_boundaries(&lower, |i| tag::<_, _, OracleError<'_>>("enters").parse(i))
            .is_some();
    if !has_as || !has_enters {
        return None;
    }
    let (_, _, choose_suffix) =
        scan_preceded(&lower, |i| tag::<_, _, OracleError<'_>>("choose ").parse(i))?;
    super::oracle_replacement::as_enters_choose_permanent_filter(choose_suffix)
}

/// Whether an ability's effect chain (recursing sub-abilities) makes a
/// player/opponent choice.
fn ability_chain_has_player_choice(def: &AbilityDefinition) -> bool {
    matches!(
        def.effect.as_ref(),
        Effect::Choose {
            choice_type: ChoiceType::Player { .. } | ChoiceType::Opponent { .. },
            ..
        }
    ) || def
        .sub_ability
        .as_deref()
        .is_some_and(ability_chain_has_player_choice)
}

/// Whether a static definition's `affected` filter reads the source's persisted
/// chosen player (`ControllerRef::SourceChosenPlayer`).
fn static_references_source_chosen_player(def: &StaticDefinition) -> bool {
    def.affected
        .as_ref()
        .is_some_and(filter_references_source_chosen_player)
}

/// Whether a triggered ability reads the source's persisted chosen player —
/// either via its own `valid_target` (a phase trigger scoped to "the chosen
/// player's" step) or anywhere in its executed effect chain.
fn trigger_references_source_chosen_player(trigger: &TriggerDefinition) -> bool {
    trigger
        .valid_target
        .as_ref()
        .is_some_and(filter_references_source_chosen_player)
        || trigger
            .execute
            .as_deref()
            .is_some_and(ability_references_source_chosen_player)
}

/// Whether an ability's effect targets the source's persisted chosen player, so
/// a "choose a player" earlier in the same card must persist it. Recurses the
/// sub-ability chain.
fn ability_references_source_chosen_player(def: &AbilityDefinition) -> bool {
    effect_targets_source_chosen_player(&def.effect)
        || def
            .sub_ability
            .as_deref()
            .is_some_and(ability_references_source_chosen_player)
}

/// Whether any target filter carried by `effect` reads the source's persisted
/// chosen player. Uses the generic `Effect::target_filter` accessor so every
/// player-targeting effect variant is covered (damage, life loss/gain, draw,
/// discard, mill, ...), not a single hand-enumerated case.
fn effect_targets_source_chosen_player(effect: &Effect) -> bool {
    effect
        .target_filter()
        .is_some_and(filter_references_source_chosen_player)
}

/// Tree-walks a `TargetFilter` for a durable `SourceChosenPlayer` reference —
/// the bare player-target filter, a `TypedFilter` whose controller or attacking
/// defender is the chosen player, or any of those nested under And/Or/Not.
fn filter_references_source_chosen_player(filter: &TargetFilter) -> bool {
    match filter {
        TargetFilter::SourceChosenPlayer => true,
        TargetFilter::Typed(TypedFilter {
            controller,
            properties,
            ..
        }) => {
            *controller == Some(ControllerRef::SourceChosenPlayer)
                || properties.iter().any(|prop| {
                    matches!(
                        prop,
                        FilterProp::Attacking {
                            defender: Some(ControllerRef::SourceChosenPlayer),
                            ..
                        }
                    )
                })
        }
        TargetFilter::And { filters } | TargetFilter::Or { filters } => {
            filters.iter().any(filter_references_source_chosen_player)
        }
        TargetFilter::Not { filter } => filter_references_source_chosen_player(filter),
        _ => false,
    }
}

/// Flips a `choose a player` / `choose an opponent` effect (and any in its
/// sub-ability chain) to `persist: true` so its choice is stored durably.
fn persist_player_choice_in_ability(def: &mut AbilityDefinition) {
    if let Effect::Choose {
        choice_type: ChoiceType::Player { .. } | ChoiceType::Opponent { .. },
        persist,
        ..
    } = def.effect.as_mut()
    {
        *persist = true;
    }
    if let Some(sub) = def.sub_ability.as_mut() {
        persist_player_choice_in_ability(sub);
    }
}

fn chain_contains_host_bound_tap_rider(def: &AbilityDefinition) -> bool {
    if is_host_bound_phase_in_tap_rider_node(def) {
        return true;
    }
    def.sub_ability
        .as_ref()
        .is_some_and(|sub| chain_contains_host_bound_tap_rider(sub.as_ref()))
}

fn upgrade_host_bound_phase_out_at_head(def: &mut AbilityDefinition) {
    let Effect::PhaseOut { target, scope } = *def.effect.clone() else {
        return;
    };

    let (tail, removed_rider) = remove_host_bound_tap_rider_from_chain(def.sub_ability.take());
    if !removed_rider {
        def.sub_ability = tail;
        return;
    }

    let cant_phase_in = Effect::GenericEffect {
        static_abilities: vec![StaticDefinition::new(StaticMode::CantPhaseIn)
            .affected(TargetFilter::ParentTarget)
            .modifications(vec![ContinuousModification::AddStaticMode {
                mode: StaticMode::CantPhaseIn,
            }])],
        duration: Some(Duration::UntilHostLeavesPlay),
        target: Some(TargetFilter::ParentTarget),
        end_cost: None,
    };

    let mut return_ability = AbilityDefinition::new(
        AbilityKind::Spell,
        // CR 702.26c + CR 115.1: this host-bound delayed rider phases the one
        // parent-target permanent back in.
        Effect::PhaseIn {
            target: TargetFilter::ParentTarget,
            scope: EffectScope::Single,
        },
    );
    return_ability.sub_ability = Some(Box::new(AbilityDefinition::new(
        AbilityKind::Spell,
        Effect::SetTapState {
            target: TargetFilter::ParentTarget,
            scope: EffectScope::Single,
            state: TapStateChange::Tap,
        },
    )));

    let mut delayed = AbilityDefinition::new(
        AbilityKind::Spell,
        Effect::create_delayed_trigger(
            DelayedTriggerCondition::WhenLeavesPlayFiltered {
                filter: TargetFilter::SelfRef,
                // CR 603.7b: "until this enchantment leaves the battlefield"
                // states no duration.
                lifetime: DelayedTriggerLifetime::Persistent,
            },
            return_ability,
            None,
        ),
    );
    delayed.sub_ability = tail;

    let mut lock = AbilityDefinition::new(AbilityKind::Spell, cant_phase_in);
    lock.sub_ability = Some(Box::new(delayed));

    // CR 702.26a + CR 115.10a: preserve the original PhaseOut's typed scope.
    *def.effect = Effect::PhaseOut { target, scope };
    def.sub_ability = Some(Box::new(lock));
}

/// Remove only the host-bound tap rider node, preserving any intervening siblings.
fn remove_host_bound_tap_rider_from_chain(
    chain: Option<Box<AbilityDefinition>>,
) -> (Option<Box<AbilityDefinition>>, bool) {
    let Some(mut node) = chain else {
        return (None, false);
    };

    if is_host_bound_phase_in_tap_rider_node(&node) {
        return (node.sub_ability.take(), true);
    }

    if let Some(sub) = node.sub_ability.take() {
        let (new_sub, found) = remove_host_bound_tap_rider_from_chain(Some(sub));
        node.sub_ability = new_sub;
        if found {
            return (Some(node), true);
        }
    }

    (Some(node), false)
}

fn is_host_bound_phase_in_tap_rider_node(def: &AbilityDefinition) -> bool {
    if !matches!(
        def.effect.as_ref(),
        Effect::SetTapState {
            state: TapStateChange::Tap,
            target: TargetFilter::ParentTarget,
            ..
        }
    ) {
        return false;
    }
    def.description
        .as_deref()
        .is_some_and(host_bound_phase_in_tap_phrase)
}

fn host_bound_phase_in_tap_phrase(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    scan_contains(&lower, "as it phases in this way")
        || scan_contains(&lower, "as that creature phases in this way")
        || scan_contains(&lower, "as that permanent phases in this way")
}

fn chosen_kind_from_card_types(types: &[String]) -> Option<ChosenSubtypeKind> {
    if types.iter().any(|card_type| card_type == "Creature") {
        Some(ChosenSubtypeKind::CreatureType)
    } else if types.iter().any(|card_type| card_type == "Land") {
        Some(ChosenSubtypeKind::BasicLandType)
    } else {
        None
    }
}

fn chosen_subtype_kind_from_ability(def: &AbilityDefinition) -> Option<ChosenSubtypeKind> {
    match def.effect.as_ref() {
        Effect::Choose {
            choice_type: ChoiceType::CreatureType { .. },
            persist: true,
            ..
        } => Some(ChosenSubtypeKind::CreatureType),
        Effect::Choose {
            choice_type: ChoiceType::BasicLandType,
            persist: true,
            ..
        } => Some(ChosenSubtypeKind::BasicLandType),
        _ => def
            .sub_ability
            .as_deref()
            .and_then(chosen_subtype_kind_from_ability),
    }
}

fn is_self_chosen_type_description(description: &str) -> bool {
    let lower = description.to_lowercase();
    let parsed = alt((
        tag::<_, _, OracleError<'_>>("~ is"),
        tag("this creature is"),
        tag("this land is"),
        tag("this permanent is"),
    ))
    .parse(lower.as_str())
    .and_then(|(rest, _)| tag(" the chosen type").parse(rest));
    parsed.is_ok()
}

/// CR 611.3a + CR 702: Distribute a "The same is true for <keyword list>"
/// continuation across a graveyard-keyword-gated static grant (Cairn Wanderer).
///
/// The modeled sentence "As long as a creature card with <kw> is in a graveyard,
/// this creature has <kw>" parses to ONE gated `StaticDefinition` (grant
/// `AddKeyword { kw }` gated on `IsPresent(<kw>-card in a graveyard)`). Each
/// keyword in the trailing list clones that template, swapping BOTH the granted
/// keyword and the gate condition's `WithKeyword`, so each keyword is granted
/// independently — only while a creature card WITH that keyword is in a graveyard
/// (CR 611.3a per-keyword conditional continuous static). This is the plain-
/// `StaticDefinition` analogue of `attach_same_is_true_keywords` (which operates
/// on the trigger path's `GenericEffect`), reusing the same keyword-list parser
/// (`try_parse_same_is_true_continuation`) and keyword-rewrite building block
/// (`rewrite_condition_keyword`) so it covers the whole class, not one card.
///
/// Returns `false` (leaving the line for the generic dispatch) when the modeled
/// sentence, the keyword list, or the gated template cannot be recovered. Any
/// continuation keyword that resolves to `Keyword::Unknown` (unqualified
/// `protection` / `landwalk`) is emitted as an explicit `Unimplemented` residual
/// rather than an inert `AddKeyword(Unknown)` static, so it stays a loud
/// unsupported gap in coverage instead of silently reading as supported.
fn push_graveyard_keyword_same_is_true_tail(
    emitter: &mut DocEmitter<'_>,
    item_line: usize,
    line: &str,
    lower: &str,
) -> bool {
    let Some((modeled_sentence, tail)) =
        split_same_is_true_static_tail(line, lower, parse_graveyard_keyword_grant_sentence)
    else {
        return false;
    };
    // No cant-cast gate applies to a graveyard-keyword grant, so the raw-line /
    // card-name gate params are None (matching the other non-cant-cast callers).
    let mut statics =
        parse_static_line_with_graveyard_keyword_continuation(modeled_sentence, None, None);
    // The modeled sentence must yield exactly the gated keyword grant to clone.
    let Some(template) = statics.first().cloned() else {
        return false;
    };
    // CR 611.3a: only distribute a genuinely gated grant. If the modeled sentence
    // ever parsed without its graveyard-presence condition, fall through to the
    // generic path rather than cloning an UNGATED grant per keyword — that would
    // reintroduce the unconditional over-grant this distribution exists to remove.
    if template.condition.is_none() {
        return false;
    }
    let Some(keywords) = try_parse_same_is_true_continuation(tail) else {
        return false;
    };
    // CR 611.3a coverage-honesty: a continuation keyword that resolves to
    // `Keyword::Unknown` (an unqualified `protection` / `landwalk` — those keyword
    // abilities require a quality/subtype that a bare continuation clause does not
    // supply) is NOT semantically modeled. Cloning it into an
    // `AddKeyword(Keyword::Unknown(_))` static would still read as Continuous-mode
    // "supported" in `game/coverage.rs` (which checks static mode + child
    // grant-abilities/triggers, not the granted keyword's identity), letting the
    // card become coverage-supported while that clause does nothing. Keep those as
    // an explicit `Unimplemented` residual so they remain a loud unsupported gap.
    let mut unqualified: Vec<String> = Vec::new();
    for keyword in &keywords {
        if let Keyword::Unknown(name) = keyword {
            unqualified.push(name.clone());
            continue;
        }
        let mut new_def = template.clone();
        for modification in &mut new_def.modifications {
            if let ContinuousModification::AddKeyword { keyword: kw } = modification {
                *kw = keyword.clone();
            }
        }
        if let Some(condition) = &mut new_def.condition {
            rewrite_condition_keyword(condition, keyword);
        }
        statics.push(new_def);
    }
    for __item in statics {
        emitter.static_ir_at(
            item_line,
            StaticIr::from_definition(modeled_sentence, __item),
        );
    }
    if !unqualified.is_empty() {
        // Plan 05b U0-02. The residual text is unchanged, so the coverage key
        // (`name: "unknown"` / `description` = this string) is unchanged; only
        // WHEN the definition is built moves, from here to `lower_oracle_ir`.
        emitter.unsupported_at(
            item_line,
            format!("the same is true for {}", unqualified.join(", ")),
        );
    }
    true
}

use crate::parser::oracle_ir::ast::ActivatedConstraintAst;

/// CR 614.1a / CR 614.15: Pre-strip an "instead" replacement clause from effect text.
/// The "instead" keyword signals a cross-line self-replacement pattern (CR 614.15 —
/// "the text can be a separate ability, particularly when preceded by an ability
/// word").
///
/// Three word orders are recognised:
/// 1. "if [condition], instead [effect]" — condition FIRST (Arrow Storm, Lightning Surge)
/// 2. "[effect] instead if [condition]" — mid-line "instead", condition AFTER
/// 3. "[effect] instead" — trailing "instead"
///
/// Any extracted "if [condition]" clause is lowered through
/// `conditions::lower_instead_condition` — the SINGLE AUTHORITY shared with the
/// intra-chain override path (`build_instead_def`) — and composed with any
/// ability-word condition at the caller. This path previously ran only the nom
/// `StaticCondition` grammar, a strictly narrower vocabulary that cannot express
/// a target-relative predicate; conditions the chain path lowers fine ("its
/// controller has three or more poison counters") were silently dropped here, and
/// the override was then published as an UNCONDITIONAL sibling ability.
fn strip_instead_clause(
    text: &str,
    ctx: &mut ParseContext,
) -> (String, Option<AbilityCondition>, bool) {
    let lower = text.to_lowercase();
    let tp = TextPair::new(text, &lower);

    // Pattern: "if [condition], instead [effect]" — leading-conditional word order.
    // Ordered FIRST: more specific (requires a leading "if " before a ", instead "
    // split). The `", instead "` needle (with surrounding spaces) cannot match the
    // "instead of" compound, so no extra compound guard is needed here.
    if let Some((before, after)) = tp.split_around(", instead ") {
        if let Ok((cond_text, ())) =
            value::<_, _, OracleError<'_>, _>((), tag("if ")).parse(before.lower.trim_start())
        {
            if let Some(condition) =
                crate::parser::oracle_effect::conditions::lower_instead_condition(
                    cond_text.trim(),
                    ctx,
                )
            {
                return (after.original.trim().to_string(), Some(condition), true);
            }
        }
    }

    // Pattern: " instead if [condition]" — mid-line "instead" followed by condition
    if let Some((before, after)) = tp.rsplit_around(" instead if ") {
        let condition_text = after.lower.trim().trim_end_matches('.');
        // CR 608.2c + CR 601.2b: An inverted additional-cost / gift "instead if"
        // is folded to the dedicated `AdditionalCostPaidInstead` by the chain's
        // `strip_additional_cost_conditional`. Defer the whole line so the chain
        // builds the conditional else_ability (Cinder Strike) rather than the
        // line-level path dropping the unrecognized condition here.
        if parse_additional_cost_instead_condition_fragment(condition_text).is_some() {
            return (text.to_string(), None, false);
        }
        // CR 614.1a + CR 608.2c: an inverted "instead if <cond>" followed by a further
        // printed instruction (Throw from the Saddle: "… instead if it's a Mount. Then it
        // deals damage …") is an INTRA-CHAIN override, not a whole-line replacement. The
        // condition region then carries an internal sentence boundary; defer the whole line
        // to the chain parser (mirrors the pattern-3 intra-chain guard at the `" instead"`
        // branch below) so the trailing independent clause is not swallowed. Operates on the
        // post-keyword-exclusion joined `effect_line`, so trailing keyword lines (Flashback)
        // never reach here.
        if condition_text.contains('.') {
            // allow-noncombinator: structural sentence-boundary split (mirrors the
            // pattern-3 `before_trim.contains('.')` guard below), not parsing dispatch
            return (text.to_string(), None, false);
        }
        // CR 608.2c + CR 614.1a: A multi-sentence effect line
        // ("[prior sentence]. [effect] instead if <cond>", e.g. Steer Clear) is an
        // INTRA-CHAIN override — the "instead" replaces only the trailing sentence's
        // effect, not the whole line, and its condition ("you controlled a Mount as
        // you cast this spell") is owned by the chain-level `parse_condition_text`
        // recognizers, not the line-level `parse_inner_condition`. Defer the whole
        // line to the chain parser (mirrors the pattern-3 `before_trim.contains('.')`
        // guard below) so `try_parse_generic_instead_clause` builds the conditional
        // sub-ability and the prior sentence is preserved.
        if before.original.trim().trim_end_matches('.').contains('.') {
            // allow-noncombinator: structural sentence-boundary split, not parsing dispatch
            return (text.to_string(), None, false);
        }
        let condition =
            crate::parser::oracle_effect::conditions::lower_instead_condition(condition_text, ctx);
        return (before.original.trim().to_string(), condition, true);
    }

    // Pattern: "[effect] instead" — trailing "instead" (with optional period)
    if let Some((before, after)) = tp.rsplit_around(" instead") {
        // Guard: "instead" must be at end of text (not "instead of" compound)
        let remainder = after.lower.trim().trim_end_matches('.');
        if remainder.is_empty() {
            // CR 608.2c guard: Only treat as a cross-line "instead" replacement when
            // the "instead" clause covers the whole effect line (i.e., the remaining
            // text is a single conditional sentence). When there is a prior sentence
            // in the same line (Rite of Replication, Saproling Migration: "Create X.
            // If kicked, create Y instead."), the "instead" is an intra-chain override
            // and must be handled by `strip_additional_cost_conditional` inside the
            // chain parser to produce `AdditionalCostPaidInstead` on the sub-ability.
            let before_trim = before.original.trim().trim_end_matches('.');
            if !before_trim.contains('.') {
                // CR 614.6 + CR 608.2c: a leading "if [condition], " is the selector,
                // kept off any guard the body prints.
                if let Some((cond_text, body)) =
                    crate::parser::oracle_effect::conditions::split_leading_conditional(
                        before.original.trim(),
                    )
                {
                    let cond_lower = cond_text.to_lowercase();
                    let cond_rest = value::<_, _, OracleError<'_>, _>((), tag("if "))
                        .parse(cond_lower.as_str())
                        .ok()
                        .map(|(rest, ())| rest.trim().to_string());
                    if let Some(condition) = cond_rest.and_then(|rest| {
                        crate::parser::oracle_effect::conditions::lower_instead_condition(
                            &rest, ctx,
                        )
                    }) {
                        return (body, Some(condition), true);
                    }
                }
                return (before.original.trim().to_string(), None, true);
            }
        }
    }

    (text.to_string(), None, false)
}

#[derive(Debug, Clone)]
struct SpellResolutionLine {
    line: String,
    effect_text: String,
    ability_word_condition: Option<StaticCondition>,
    has_ability_word_prefix: bool,
    min_x_value: u32,
}

fn prepare_spell_resolution_line(raw_line: &str) -> Option<SpellResolutionLine> {
    let raw_line = raw_line.trim();
    if raw_line.is_empty() {
        return None;
    }

    let reminder_body_owned = extract_ability_word_reminder_body(raw_line);
    let raw_line = reminder_body_owned.as_deref().unwrap_or(raw_line);
    let line_with_reminder_stripped = strip_reminder_text(raw_line);
    let min_x_value = x_annotation_min_value(&line_with_reminder_stripped);
    let line = strip_x_cant_be_zero_suffix(&line_with_reminder_stripped);
    let line = if let Some((remaining, _)) = extract_spend_only_on_x_prefix(&line) {
        remaining.to_string()
    } else {
        line
    };
    if line.is_empty() {
        return None;
    }

    let (ability_word_condition, effect_text, has_ability_word_prefix) =
        if let Some((aw_name, effect_text)) = strip_ability_word_with_name(&line) {
            (ability_word_to_condition(&aw_name), effect_text, true)
        } else {
            (None, line.clone(), false)
        };

    Some(SpellResolutionLine {
        line,
        effect_text,
        ability_word_condition,
        has_ability_word_prefix,
        min_x_value,
    })
}

fn is_self_exile_cleanup_line(line: &str, card_name: &str) -> bool {
    let normalized = normalize_card_name_refs(line, card_name);
    let normalized_lower = normalized.to_lowercase();

    nom_on_lower(&normalized, &normalized_lower, |i| {
        value(
            (),
            (
                tag::<_, _, OracleError<'_>>("exile "),
                tag::<_, _, OracleError<'_>>("~"),
                opt(tag::<_, _, OracleError<'_>>(".")),
            ),
        )
        .parse(i)
    })
    .is_some()
}

fn starts_with_until_duration(line: &str) -> bool {
    let lower = line.to_lowercase();
    nom_on_lower(line, &lower, |i| {
        value(
            (),
            alt((
                tag("until your next turn, "),
                tag("until the end of your next turn, "),
                tag("until end of turn, "),
            )),
        )
        .parse(i)
    })
    .is_some()
}

fn ends_with_quoted_activated_ability(line: &str) -> bool {
    let trimmed = line.trim_end();
    if !matches!(trimmed.chars().next_back(), Some('"')) {
        return false;
    }

    let mut quote_positions = trimmed
        .char_indices()
        .filter_map(|(idx, ch)| (ch == '"').then_some(idx))
        .rev();
    let Some(close_quote) = quote_positions.next() else {
        return false;
    };
    let Some(open_quote) = quote_positions.next() else {
        return false;
    };
    find_activated_colon(&trimmed[open_quote + 1..close_quote]).is_some()
}

fn is_standalone_spell_keyword_action_line(line: &str) -> bool {
    let lower = line.to_lowercase();
    let parsed = all_consuming(value(
        (),
        (
            tag::<_, _, OracleError<'_>>("time travel"),
            opt(tag::<_, _, OracleError<'_>>(".")),
        ),
    ))
    .parse(lower.as_str())
    .is_ok();
    parsed
}

/// A classifier MAY probe with the STRICT parser; it may NOT probe with a helper
/// that discards the remainder. This one gates a routing decision (priority 0 and
/// the spell-resolution guard), so a permissive probe would report "this whole line
/// is keywords" about a line carrying an unparsed semantic clause — and the router
/// would then consume it.
fn is_semicolon_keyword_line(line: &str, mtgjson_keyword_names: &[String]) -> bool {
    let mut saw_multiple_parts = false;
    let mut parts = line
        .split(';')
        .map(str::trim)
        .filter(|part| !part.is_empty());
    let Some(first) = parts.next() else {
        return false;
    };

    if parse_router_keyword_list(first, mtgjson_keyword_names).is_none() {
        return false;
    }

    for part in parts {
        saw_multiple_parts = true;
        if parse_router_keyword_list(part, mtgjson_keyword_names).is_none() {
            return false;
        }
    }

    saw_multiple_parts
}

fn is_spell_resolution_instruction_line(
    prepared: &SpellResolutionLine,
    card_name: &str,
    mtgjson_keyword_names: &[String],
    parsed_so_far: &ParsedAbilities,
    ctx: &mut ParseContext,
) -> bool {
    let line = &prepared.line;
    let lower = line.to_lowercase();

    if is_splice_declaration(line) || is_semicolon_keyword_line(line, mtgjson_keyword_names) {
        return false;
    }

    if lower == "start your engines!" || lower == "start your engines" {
        return false;
    }

    if is_speed_unlock_sentence(&lower) {
        return false;
    }

    if lower_starts_with(&lower, "equip")
        && !lower_starts_with(&lower, "equipped")
        && try_parse_equip(line).is_some()
    {
        return false;
    }

    // Strict probe: a line is only "not a spell resolution instruction, it's a
    // keyword line" when it parses COMPLETELY as keywords. A permissive probe here
    // reports true for "Cycling {2} if you control an artifact" and the conditional
    // tail is never parsed by anything.
    if !is_ability_activate_cost_static(&lower)
        && parse_router_keyword_list(line, mtgjson_keyword_names).is_some()
    {
        return false;
    }

    if lower_starts_with(&lower, "enchant ") && !lower_starts_with(&lower, "enchanted ") {
        return false;
    }

    let loyalty_snap = ctx.diagnostics.len();
    let is_loyalty = try_parse_loyalty_line(line, ctx).is_some();
    ctx.diagnostics.truncate(loyalty_snap);
    if is_commander_permission_sentence(line)
        || is_deck_construction_copy_limit_sentence(line)
        || is_deck_construction_size_sentence(line, card_name)
        || is_draft_matters_sentence(line)
        || is_loyalty
    {
        return false;
    }

    if is_granted_static_line(&lower) {
        return false;
    }

    if nom_on_lower(line, &lower, |i| {
        value((), alt((tag("to solve \u{2014} "), tag("to solve -- ")))).parse(i)
    })
    .is_some()
    {
        return false;
    }

    if nom_on_lower(line, &lower, |i| {
        value((), alt((tag("solved \u{2014} "), tag("solved -- ")))).parse(i)
    })
    .is_some()
    {
        return false;
    }

    if nom_on_lower(line, &lower, |i| {
        value((), alt((tag("channel \u{2014} "), tag("channel -- ")))).parse(i)
    })
    .is_some()
    {
        return false;
    }

    // CR 702.142: Boast is a keyword ability with "Boast — Cost: Effect" structure.
    if nom_on_lower(line, &lower, |i| {
        value((), alt((tag("boast \u{2014} "), tag("boast -- ")))).parse(i)
    })
    .is_some()
    {
        return false;
    }

    if find_activated_colon(line).is_some() {
        return false;
    }

    let effect_lower = prepared.effect_text.to_lowercase();
    if has_trigger_prefix(&effect_lower) {
        return false;
    }

    // CR 111.3 + CR 111.4: mask double-quoted spans (a created token/permanent's
    // defined inline ability text) before spell-line static classification, so a
    // token's quoted "can't block" etc. doesn't mark this resolution line static.
    // This function is already spell-scoped (caller is inside `if is_spell {`).
    // The adjacent is_replacement_pattern check below stays on the UNMASKED text.
    //
    // Gate the mask on a token/permanent-creation verb being present: only then is
    // a quoted span an inline ability *of the created object* ("create ... with
    // \"…\""). On a line with no creation verb the quote is instead a granted-
    // ability payload ("…perpetually gain \"This spell costs {1} less\""), whose
    // inner static shape is load-bearing for routing — masking it there misroutes
    // the grant (coverage regression: Circadian Struggle, Absorb Energy).
    let static_view = if scan_contains(&effect_lower, "create") {
        crate::parser::oracle_nom::primitives::strip_double_quoted_spans(&effect_lower)
    } else {
        std::borrow::Cow::Borrowed(effect_lower.as_str())
    };
    // CR 608.2c: head-scope this gate for the same reason `is_replacement_pattern`
    // is head-scoped. `is_static_compound_pattern` classifies on
    // `"enters with " && !"counter"` — tokens a reflexive "… this way" rider's
    // CONSEQUENT supplies just as readily as the replacement tokens did, and this
    // predicate short-circuits the spell path one branch EARLIER than the
    // replacement one. Heroic Return survives today only because its rider happens
    // to contain the word "counter"; a rider with a non-counter consequent ("… it
    // enters with your choice of …", "… it enters with flying") would otherwise
    // drop the head reanimation instruction. `None` (text unit is only riders) is
    // not a static.
    let static_head = strip_entry_this_way_riders(&static_view);
    if static_head.as_deref().is_some_and(is_static_pattern)
        && !should_defer_spell_to_effect(&effect_lower)
    {
        return false;
    }

    // The question this gate asks is "does this line stand on its own as a
    // replacement?", and CR 611.2a gives that answer two shapes: a printed
    // static hosted on the card, or a windowed definition INSTALLED at
    // resolution. Both must be named here — reading only the printed-static
    // route lets a windowed clause be swallowed into the preceding spell body
    // (Yawgmoth's Will and Gaea's Will, whose line 2 states "this turn").
    if is_replacement_pattern(&effect_lower)
        && !(scan_contains(&effect_lower, "prevent") && scan_contains(&effect_lower, "damage"))
        && (parse_replacement_line(line, card_name).is_some()
            || parse_windowed_replacement_install_ir(line).is_some())
    {
        return false;
    }

    // CR 207.2d: one recognizer with the 8b gate, so a labeled additional-cost line ends a spell
    // body exactly as an unlabeled one does.
    if is_opening_hand_begin_game(&lower) || additional_cost_line_text(line).is_some() {
        return false;
    }

    if parsed_so_far.strive_cost.is_some() {
        if let Some(effect_text) = strip_ability_word(line) {
            let effect_lower = effect_text.to_lowercase();
            if lower_starts_with(&effect_lower, "this spell costs ")
                && scan_contains(
                    &effect_lower,
                    "more to cast for each target beyond the first",
                )
            {
                return false;
            }
        }
    }

    // CR 601.3: a "Cast this spell only …" line is a casting restriction even when its
    // condition is unrecognized; it ends the spell body and is recorded on its own.
    if parse_casting_restriction_line(line).is_some()
        || parse_spell_casting_option_line(line, card_name).is_some()
        || is_cast_this_spell_only_line(line)
    {
        return false;
    }

    if is_saga_chapter(line)
        || is_flashback_equal_mana_cost(&lower)
        || lower_starts_with(&lower, "commander ninjutsu ")
        || lower_starts_with(&lower, "escape")
        || lower_starts_with(&lower, "cumulative upkeep")
        || is_keyword_cost_line(&lower)
        || is_vehicle_tier_line(&lower)
        || lower_starts_with(&lower, "activate ")
        || lower_starts_with(&lower, "suspend ")
        || lower_starts_with(&lower, "harmonize ")
        || lower_starts_with(&lower, "mayhem ")
        || lower_starts_with(&lower, "flashback")
        || lower_starts_with(&lower, "buyback")
        || lower_starts_with(&lower, "this spell costs ")
        || alt((
            tag::<_, _, OracleError<'_>>("kicker"),
            tag("multikicker"),
            tag("replicate"),
            tag("mayhem"),
        ))
        .parse(lower.as_str())
        .is_ok()
    {
        return false;
    }

    // A classification probe, not an ability-body producer. Keep the nested
    // default: the line may continue a spell with earlier target declarations.
    let snapshot = ctx.diagnostics.len();
    let parsed = parse_effect_chain_with_context_and_provenance(
        &prepared.effect_text,
        AbilityKind::Spell,
        ctx,
    )
    .value;
    ctx.diagnostics.truncate(snapshot);
    !has_unimplemented(&parsed)
}

/// CR 702.169c: gate a Case's "Solved — " triggered ability on the solved
/// designation. The restriction is on triggering ("triggers only if"), not an
/// intervening "if" (CR 603.4), hence `EventTime`. A condition the ability text
/// already states is conjoined, never replaced.
fn gate_trigger_on_solved(trigger: &mut TriggerIr) {
    let solved = TriggerCondition::EventTime {
        condition: Box::new(TriggerCondition::SourceIsSolved),
    };
    trigger.partial_def.condition = Some(match trigger.partial_def.condition.take() {
        Some(existing) => TriggerCondition::And {
            conditions: vec![solved, existing],
        },
        None => solved,
    });
}

/// CR 702.169b: what the static ability printed behind a Case's "Solved — "
/// lowers to, already gated on the solved designation.
enum SolvedStaticBody {
    Statics(Vec<StaticDefinition>),
    Replacements(Vec<ReplacementIr>),
    /// Neither the static nor the replacement authority reads the body.
    Unread,
}

/// CR 702.169a + CR 702.169b: read the body of a Solved line that is neither an
/// activated nor a triggered ability. Such a body is a static ability, so
/// "Solved — [Ability text]" means "As long as this Case is solved, [ability
/// text]": every definition it yields is gated on `SourceIsSolved`.
///
/// The body is read by the authorities that own an unlabelled permanent line,
/// in the router's order for one (Priority 7 static, Priority 8 replacement,
/// then the unconditional static attempt). CR 604.2: a static ability may
/// create a replacement effect (Case of the Pilfered Proof). The effect parser
/// is never asked: a one-shot reading of a static ability is wrong by rule.
fn parse_solved_static_body(
    line: &str,
    body: &str,
    body_lower: &str,
    card_name: &str,
) -> SolvedStaticBody {
    let body_static = normalize_self_refs_for_static(body, card_name);
    let read_statics = || -> Option<SolvedStaticBody> {
        let defs = parse_static_line_with_graveyard_keyword_continuation(&body_static, None, None);
        (!defs.is_empty()).then(|| {
            SolvedStaticBody::Statics(
                defs.into_iter()
                    .map(|mut def| {
                        // CR 702.169b: conjoin, never replace, a condition the
                        // ability text already states.
                        def.condition = Some(match def.condition.take() {
                            Some(existing) => StaticCondition::And {
                                conditions: vec![StaticCondition::SourceIsSolved, existing],
                            },
                            None => StaticCondition::SourceIsSolved,
                        });
                        def.description = Some(line.to_string());
                        def
                    })
                    .collect(),
            )
        })
    };

    let classified_static = is_static_pattern(body_lower);
    if classified_static {
        if let Some(statics) = read_statics() {
            return statics;
        }
    }
    if is_replacement_pattern(body_lower) {
        let irs = match parse_replacement_sentence_sequence_ir(body, card_name) {
            Ok(Some(irs)) => irs,
            Ok(None) => parse_replacement_line_ir(body, card_name)
                .into_iter()
                .collect(),
            // A sentence that fails closed fails the whole line closed.
            Err(_) => return SolvedStaticBody::Unread,
        };
        if !irs.is_empty() {
            return irs
                .into_iter()
                .map(|ir| {
                    let mut ir = super::oracle_replacement::gate_replacement_on_static_condition(
                        ir,
                        StaticCondition::SourceIsSolved,
                    )?;
                    ir.definition.description = Some(line.to_string());
                    Some(ir)
                })
                .collect::<Option<Vec<_>>>()
                .map_or(SolvedStaticBody::Unread, SolvedStaticBody::Replacements);
        }
    }
    if !classified_static {
        if let Some(statics) = read_statics() {
            return statics;
        }
    }
    SolvedStaticBody::Unread
}

/// Map a known ability word name to a typed `StaticCondition`.
/// Returns `None` for unrecognized ability words (Landfall, Constellation, etc.
/// don't have implicit conditions — their trigger text encodes the condition).
///
/// Covers:
/// - Threshold: 7+ cards in graveyard
/// - Metalcraft: 3+ artifacts you control
/// - Delirium: 4+ card types in graveyard
/// - Spell mastery: 2+ instant/sorcery in graveyard
/// - Revolt: a permanent you controlled left the battlefield this turn
/// - Ferocious: you control a creature with power 4 or greater
fn ability_word_to_condition(word: &str) -> Option<crate::types::ability::StaticCondition> {
    use crate::types::ability::{
        CardTypeSetSource, Comparator, ControllerRef, CountScope, FilterProp, PlayerScope, PtStat,
        PtValueScope, QuantityExpr, QuantityRef, StaticCondition, TargetFilter, TypeFilter,
        TypedFilter, ZoneRef,
    };

    match word {
        // CR 702.186a/b: "∞ — [Ability]" is the Infinity static ability; the
        // ∞ keyword maps to the harnessed gate ("as long as this permanent is
        // harnessed, it has [Ability]"). `strip_ability_word_with_name` already
        // splits the `∞ — ` prefix generically, so this only needs the mapping.
        // allow-noncombinator: semantic mapping after ability-word parser has classified the word
        "∞" => Some(StaticCondition::SourceIsHarnessed),
        "threshold" => Some(StaticCondition::QuantityComparison {
            lhs: QuantityExpr::Ref {
                qty: QuantityRef::GraveyardSize {
                    player: PlayerScope::Controller,
                },
            },
            comparator: Comparator::GE,
            rhs: QuantityExpr::Fixed { value: 7 },
        }),
        "metalcraft" => Some(StaticCondition::QuantityComparison {
            lhs: QuantityExpr::Ref {
                qty: QuantityRef::ObjectCount {
                    filter: TargetFilter::Typed(
                        TypedFilter::new(TypeFilter::Artifact).controller(ControllerRef::You),
                    ),
                },
            },
            comparator: Comparator::GE,
            rhs: QuantityExpr::Fixed { value: 3 },
        }),
        "delirium" => Some(StaticCondition::QuantityComparison {
            lhs: QuantityExpr::Ref {
                qty: QuantityRef::DistinctCardTypes {
                    source: CardTypeSetSource::Zone {
                        zone: ZoneRef::Graveyard,
                        scope: CountScope::Controller,
                    },
                },
            },
            comparator: Comparator::GE,
            rhs: QuantityExpr::Fixed { value: 4 },
        }),
        "spell mastery" => Some(StaticCondition::QuantityComparison {
            lhs: QuantityExpr::Ref {
                qty: QuantityRef::ZoneCardCount {
                    zone: ZoneRef::Graveyard,
                    card_types: vec![TypeFilter::Instant, TypeFilter::Sorcery],
                    scope: CountScope::Controller,
                    filter: None,
                },
            },
            comparator: Comparator::GE,
            rhs: QuantityExpr::Fixed { value: 2 },
        }),
        "revolt" => {
            // Revolt: "a permanent you controlled left the battlefield this turn"
            // Uses the per-turn zone-change tracking on GameState.
            // Mapped to a QuantityComparison checking permanents_left_battlefield > 0.
            // The tracking field already exists as part of the general zone-change tracking.
            Some(StaticCondition::QuantityComparison {
                lhs: QuantityExpr::Ref {
                    qty: QuantityRef::ZoneChangeCountThisTurn {
                        from: Some(Zone::Battlefield),
                        to: None,
                        filter: TargetFilter::Typed(
                            TypedFilter::permanent().controller(ControllerRef::You),
                        ),
                    },
                },
                comparator: Comparator::GE,
                rhs: QuantityExpr::Fixed { value: 1 },
            })
        }
        // allow-noncombinator: semantic mapping after ability-word parser has classified the word
        // CR 702.x: Ferocious — "you control a creature with power 4 or greater".
        // The `InZone { Battlefield }` property is emitted explicitly so this
        // ability-word condition is structurally identical to the literal
        // "you control a creature with power 4 or greater" clause parsed by
        // `parse_inner_condition`, letting `merge_ability_condition` dedup the
        // two when a card prints both (e.g. Feed the Clan's "Ferocious — …
        // instead if you control a creature with power 4 or greater").
        "ferocious" => Some(StaticCondition::QuantityComparison {
            lhs: QuantityExpr::Ref {
                qty: QuantityRef::ObjectCount {
                    filter: TargetFilter::Typed(
                        TypedFilter::creature()
                            .controller(ControllerRef::You)
                            .properties(vec![
                                FilterProp::PtComparison {
                                    stat: PtStat::Power,
                                    scope: PtValueScope::Current,
                                    comparator: Comparator::GE,
                                    value: QuantityExpr::Fixed { value: 4 },
                                },
                                FilterProp::InZone {
                                    zone: Zone::Battlefield,
                                },
                            ]),
                    ),
                },
            },
            comparator: Comparator::GE,
            rhs: QuantityExpr::Fixed { value: 1 },
        }),
        "max speed" => Some(StaticCondition::HasMaxSpeed),
        _ => None,
    }
}

/// CR 207.2c vs. CR 702: which em-dash prefix on an ACTIVATED ability gates it.
///
/// Both kinds of prefix reach `ability_word_to_condition` through the same
/// `strip_ability_word_with_name` path, but they mean opposite things:
///
/// - An **ability word** (CR 207.2c — threshold, metalcraft, delirium, spell
///   mastery, revolt, ferocious) "has no rules meaning". The condition it names
///   is printed in the ability's own text ("Activate only as long as you control
///   three or more artifacts" — Mox Opal), where `strip_activated_constraints`
///   already lowers it. Adding a second gate from the label would apply the
///   printed one twice, and on the cards whose label gates only the EFFECT it
///   would refuse an activation the card allows. So: `None`.
/// - A **keyword ability** prefix carries the whole gate and the text prints no
///   other one. CR 702.186b: ∞ — "As long as this permanent is harnessed, it has
///   [ability]". CR 702.178a: Max speed — "As long as your speed is 4, this
///   object has '[Ability]'." In both, the ability is ABSENT while the gate is
///   unmet, which is an activation restriction (CR 602.5) and NOT an
///   intervening-if `condition` (CR 608.2c + the Shelldock Isle ruling, which the
///   engine deliberately does not use for activation legality).
///
/// The `_ => None` arm is the CR 207.2c class: `ability_word_to_condition`'s
/// remaining entries are ability words, every one of which lowers to a
/// `QuantityComparison` its own ability text also states.
fn keyword_prefix_activation_restriction(
    condition: Option<&StaticCondition>,
) -> Option<ActivationRestriction> {
    match condition? {
        StaticCondition::SourceIsHarnessed => Some(ActivationRestriction::SourceIsHarnessed),
        // CR 702.178a's glossary line names whose speed: "that permanent's
        // controller (or that card's owner, if it isn't on the battlefield)".
        // `ParsedCondition::HasMaxSpeed` resolves that from the SOURCE rather
        // than from the activating player, who CR 602.2 allows to be a
        // different person: "Only an object's controller ... can activate its
        // activated ability unless the object specifically says otherwise"
        // ("Any player may activate this ability" is that otherwise).
        StaticCondition::HasMaxSpeed => Some(ActivationRestriction::RequiresCondition {
            condition: Some(ParsedCondition::HasMaxSpeed),
        }),
        _ => None,
    }
}

/// Convert an ability-word `StaticCondition` to an `AbilityCondition` for spell effects.
/// CR 608.2c: Bridge an ability-word / "instead if" `StaticCondition` to its
/// effect-resolution `AbilityCondition` form. Delegates to the single
/// authoritative bridge (`static_condition_to_ability_condition`) so every
/// `StaticCondition` variant — including compound `Or`/`And`, `WasStartingPlayer`,
/// and `SpellCastWithVariantThisTurn` — is handled uniformly rather than via a
/// narrow per-call duplicate.
fn ability_word_to_ability_condition(
    cond: &Option<crate::types::ability::StaticCondition>,
    ctx: &mut ParseContext,
) -> Option<crate::types::ability::AbilityCondition> {
    crate::parser::oracle_effect::conditions::static_condition_to_ability_condition(
        cond.as_ref()?,
        ctx,
    )
}

/// CR 614.6 + CR 614.15: Preserve an unbindable self-replacement on the
/// `instead_override` honest-failure floor without eagerly lowering it.
///
/// A separate override cannot be emitted as an independent effect: if the
/// replacement applied, its original event never happens. Until the document
/// relation can bind this particular shape, the unsupported root is the only
/// rules-honest representation.
fn apply_instead_override_residual_floor(
    ability_ir: &mut AbilityIr,
    effect_line: &str,
    condition_policy: ResidualConditionPolicy,
) {
    ability_ir
        .root_transforms
        .push(AbilityRootTransform::InsteadOverrideResidual {
            fragment: effect_line.to_string(),
            condition_policy,
        });
}

/// Single-authority merge for composing a freshly-parsed `AbilityCondition` onto an
/// existing one on an `AbilityDefinition`.
///
/// CR 608.2c: Compound condition — a spell's resolution gate is the conjunction of
/// every condition that applies. Two independent parser paths can emit the same
/// condition (e.g. the "Delirium —" ability-word prefix and the literal
/// "If there are four or more card types..." phrase both yield the same
/// `QuantityCheck`). Structural dedup keeps the AST flat and prevents
/// `And(X, X)` wrappers that would be semantically identical but waste work.
///
/// Invariants:
/// - Structural equality (`==`) is the dedup criterion.
/// - Results never nest: `And` children are always leaves, never `And`.
/// - Empty-conjunction not produced — at least one operand is always retained.
pub(crate) fn merge_ability_condition(
    existing: Option<crate::types::ability::AbilityCondition>,
    incoming: crate::types::ability::AbilityCondition,
) -> crate::types::ability::AbilityCondition {
    use crate::types::ability::AbilityCondition;
    match existing {
        None => incoming,
        Some(existing) if existing == incoming => existing,
        Some(AbilityCondition::And { mut conditions }) => {
            // Flatten: if incoming is itself an And, absorb its children.
            let new_children: Vec<AbilityCondition> = match incoming {
                AbilityCondition::And { conditions: inner } => inner,
                other => vec![other],
            };
            for child in new_children {
                if !conditions.contains(&child) {
                    conditions.push(child);
                }
            }
            // If dedup collapsed everything to a single child, unwrap.
            if conditions.len() == 1 {
                conditions.into_iter().next().unwrap()
            } else {
                AbilityCondition::And { conditions }
            }
        }
        Some(existing) => match incoming {
            AbilityCondition::And { mut conditions } => {
                // Existing is a leaf; prepend it to the incoming And (deduped).
                if !conditions.contains(&existing) {
                    conditions.insert(0, existing);
                }
                if conditions.len() == 1 {
                    conditions.into_iter().next().unwrap()
                } else {
                    AbilityCondition::And { conditions }
                }
            }
            other => AbilityCondition::And {
                conditions: vec![existing, other],
            },
        },
    }
}

/// Convert an ability-word condition to a `TriggerCondition`.
/// All known ability words use `StaticCondition::QuantityComparison`, which maps
/// directly to `TriggerCondition::QuantityComparison`.
fn ability_word_to_trigger_condition(
    word: &str,
) -> Option<crate::types::ability::TriggerCondition> {
    use crate::types::ability::{StaticCondition, TriggerCondition};
    match ability_word_to_condition(word)? {
        StaticCondition::QuantityComparison {
            lhs,
            comparator,
            rhs,
        } => Some(TriggerCondition::QuantityComparison {
            lhs,
            comparator,
            rhs,
        }),
        StaticCondition::HasMaxSpeed => Some(TriggerCondition::HasMaxSpeed),
        // CR 702.186b: the ∞ ability word gates its triggered ability on the
        // harnessed designation.
        StaticCondition::SourceIsHarnessed => Some(TriggerCondition::SourceIsHarnessed),
        _ => None,
    }
}

fn parse_flash_cleanup_sacrifice_casting_option(
    line: &str,
) -> Option<(SpellCastingOption, TriggerDefinition)> {
    let lower = line.trim().to_ascii_lowercase();
    let (rest, _) =
        tag::<_, _, OracleError<'_>>("you may cast this spell as though it had flash. ")
            .parse(lower.as_str())
            .ok()?;
    let (rest, _) =
        tag::<_, _, OracleError<'_>>("if you cast it any time a sorcery couldn't have been cast, ")
            .parse(rest)
            .ok()?;
    all_consuming(tag::<_, _, OracleError<'_>>(
        "the controller of the permanent it becomes sacrifices it at the beginning of the next cleanup step.",
    ))
    .parse(rest)
    .ok()?;

    let sacrifice = AbilityDefinition::new(
        AbilityKind::Spell,
        Effect::Sacrifice {
            target: TargetFilter::SelfRef,
            count: QuantityExpr::Fixed { value: 1 }.into(),
            min_count: 0,
        },
    );
    let delayed = AbilityDefinition::new(
        AbilityKind::Spell,
        Effect::create_delayed_trigger(
            DelayedTriggerCondition::AtNextPhase {
                phase: Phase::Cleanup,
            },
            sacrifice,
            None,
        ),
    );
    let trigger = TriggerDefinition::new(TriggerMode::ChangesZone)
        .destination(Zone::Battlefield)
        .valid_card(TargetFilter::SelfRef)
        .condition(TriggerCondition::CastTimingPermission {
            permission: CastTimingPermission::AsThoughHadFlash,
        })
        .execute(delayed)
        .description(line.to_string());

    Some((SpellCastingOption::as_though_had_flash(), trigger))
}

/// Lower an `OracleDocIr` into the final `ParsedAbilities` via exhaustive match
/// on each item's `OracleNodeIr` payload.
///
/// Core IR variants are lowered through their dedicated lowering functions.
/// Pre-lowered variants are identity-lowered (cloned straight into the result).
/// Either way the spell and trigger arms then stamp the item's CR 707.9a printed
/// slot, which is why neither is a bare push.
///
/// `ParsedAbilities` stays category-grouped because it is the runtime-facing
/// type; only *within*-category order and explicit cross-item relations are
/// semantic after lowering.
///
/// Takes `ir` by `&mut` so the swallow audit — whose input is the assembled
/// result, and which therefore cannot run before the fold — can still emit into
/// `OracleDocIr.diagnostics`. That keeps the doc IR the single warning channel
/// (`OracleDocIr.diagnostics` → `ParsedAbilities.parse_warnings`) rather than
/// letting the audit direct-append to `parse_warnings` behind the doc's back.
pub(crate) fn lower_oracle_ir(ir: &mut OracleDocIr) -> ParsedAbilities {
    let mut result = ParsedAbilities {
        abilities: Vec::new(),
        triggers: Vec::new(),
        statics: Vec::new(),
        replacements: Vec::new(),
        extracted_keywords: Vec::new(),
        modal: None,
        additional_cost: None,
        casting_restrictions: Vec::new(),
        casting_options: Vec::new(),
        solve_condition: None,
        strive_cost: None,
        parse_warnings: Vec::new(),
    };
    // CR 607.2d: Parallel `OracleItemId` tracks per category, so cross-item
    // relations (recovered at parse time, `ir.relations`) can be applied by
    // resolving a producer/consumer id back to its lowered definition's position
    // — never by rescanning a category vector for a matching lowered shape.
    // `_ids[k]` is the id of the item that lowered into `result.<category>[k]`.
    let mut ability_ids: Vec<OracleItemId> = Vec::new();
    let mut trigger_ids: Vec<OracleItemId> = Vec::new();
    let mut static_ids: Vec<OracleItemId> = Vec::new();
    let mut replacement_ids: Vec<OracleItemId> = Vec::new();
    // An already-emitted unsupported chooser can become a relation-synthesized
    // replacement without entering `result.abilities`.
    // Its historical printed slot still exists, so this source-order counter is
    // deliberately independent of the published ability vector length.
    let mut printed_ability_slot = 0usize;
    // CR 707.9a printed slots are resolved in this loop, not in
    // `OracleDocBuilder::finish` where they used to be. The stamp rewrites the
    // `placeholder()` (= 0) the dispatch loop baked into each
    // `RetainPrinted{Trigger,Ability}FromSource` with the enclosing item's
    // per-category printed slot (CR 603.1 / CR 602.1) — and that needs a
    // definition to write into, which an IR-native `Spell` item does not have
    // until `lower_ability_ir` builds one right here. See `finish()`'s doc block
    // for why the two walks are order-equivalent: both iterate the same
    // source-ordered `BTreeMap` and count each category separately, so the k-th
    // spell item is at ability slot k either way.
    //
    // The slot counter advances for every source spell item, including a
    // `RelationSynthesis` that publishes only a replacement. Stamped BEFORE the
    // relation passes below, matching the pre-relation state the
    // `finish()` walk saw — several of those passes insert into, remove from, and
    // move ids between the category tracks.
    //
    // The match stays EXHAUSTIVE over `OracleNodeIr` (no `_` arm): it is now the
    // single place a new node variant must declare whether it consumes a printed
    // slot, an obligation `finish()` used to carry.
    // CR 115.10a + CR 303.4b + CR 301.5f: candidates for an "enchanted/
    // equipped X" instruction that names its host without targeting it, alone
    // or followed only by instructions on that host ("it", "that land's
    // controller"). Only the card's own spell/activated items and parsed
    // effect-chain triggers are candidates; each records its printed-clause
    // evidence here, and the conversion itself runs after every document
    // relation has composed the final abilities
    // (`convert_terminal_attachment_host_references` below), so a candidate
    // that composition gives any other follower, or folds into another
    // ability, keeps its target.
    //
    // CR 700.2: conservatively, a document that carries a modal choice
    // contributes no spell candidates at all — its `Spell` items are that
    // choice's modes (the item does not record its route), so none is treated as
    // a whole ability.
    let owns_modal_modes = ir
        .items
        .iter()
        .any(|item| matches!(item.node, OracleNodeIr::Modal(_)));
    let mut history_provenance = Vec::new();
    let mut printed_candidates = Vec::new();
    let mut host_reference_candidates = HostReferenceCandidates::default();
    for item in &ir.items {
        match &item.node {
            OracleNodeIr::Spell(ability_ir) => {
                let lowered =
                    crate::parser::oracle_effect::lower_ability_ir_with_provenance(ability_ir);
                let mut def = lowered.value;
                history_provenance.extend(lowered.history.into_iter().map(|record| {
                    crate::parser::oracle_ir::history_provenance::DocumentHistory {
                        item: item.id,
                        root: crate::parser::oracle_ir::history_provenance::HistoryRoot::Ability,
                        record,
                    }
                }));
                if !owns_modal_modes {
                    if def.kind == AbilityKind::Spell {
                        printed_candidates.extend(printed_clause::Candidate::capture(
                            ir,
                            item,
                            PrintedProducer::Spell(printed_ability_slot),
                            &ability_ir.body.clauses,
                            &def,
                            None,
                        ));
                    }
                    host_reference_candidates.abilities.push((
                        item.id,
                        crate::parser::oracle_effect::PrintedTargetWord::from_clauses(
                            &ability_ir.body.clauses,
                        ),
                    ));
                }
                stamp_printed_ability_slot(&mut def, printed_ability_slot);
                result.abilities.push(def);
                ability_ids.push(item.id);
                printed_ability_slot += 1;
            }
            // Same three steps as the two arms around it: lower, stamp the
            // CR 707.9a printed ability slot, push. The residual is stamped like
            // any other ability because a "…except it has this ability" clause
            // counts printed slots, not supported ones.
            OracleNodeIr::Unsupported {
                unsupported,
                min_x_value,
            } => {
                let mut def = lower_unsupported_node(unsupported, *min_x_value);
                stamp_printed_ability_slot(&mut def, printed_ability_slot);
                result.abilities.push(def);
                ability_ids.push(item.id);
                printed_ability_slot += 1;
            }
            OracleNodeIr::RelationSynthesis(synthesis) => {
                let execute = AbilityDefinition::new(
                    AbilityKind::Spell,
                    Effect::ChoosePermanent {
                        filter: synthesis.filter.clone(),
                    },
                );
                result.replacements.push(
                    ReplacementDefinition::new(ReplacementEvent::Moved)
                        .execute(execute)
                        .valid_card(TargetFilter::SelfRef)
                        // CR 614.1c: battlefield-entry-scoped.
                        .destination_zone(Zone::Battlefield)
                        .description(synthesis.description.clone()),
                );
                replacement_ids.push(item.id);
                printed_ability_slot += 1;
            }
            OracleNodeIr::Trigger(trigger_node) => {
                let lowered = match trigger_node {
                    TriggerNodeIr::Parsed(trigger) => {
                        crate::parser::oracle_trigger::lower_trigger_ir_with_provenance(trigger)
                    }
                    TriggerNodeIr::Assembled { history, .. } => {
                        crate::parser::oracle_ir::history_provenance::Lowered {
                            value: lower_trigger_node_ir(trigger_node),
                            history: history.clone(),
                        }
                    }
                };
                let mut def = lowered.value;
                history_provenance.extend(lowered.history.into_iter().map(|record| {
                    crate::parser::oracle_ir::history_provenance::DocumentHistory {
                        item: item.id,
                        root: crate::parser::oracle_ir::history_provenance::HistoryRoot::TriggerExecute,
                        record,
                    }
                }));
                // The card's own parsed effect-chain trigger is a candidate.
                // Recorded here, not in `lower_trigger_ir`, which also lowers
                // triggers quoted inside a grant ("… has 'When …'"); those keep
                // their targets.
                if let TriggerNodeIr::Parsed(trigger_ir) = trigger_node {
                    if let Some(TriggerBody::EffectChain(chain_ir)) = &trigger_ir.body {
                        if let Some(root) = def.execute.as_deref() {
                            printed_candidates.extend(printed_clause::Candidate::capture(
                                ir,
                                item,
                                PrintedProducer::Trigger(result.triggers.len()),
                                &chain_ir.clauses,
                                root,
                                Some(&def),
                            ));
                        }
                        host_reference_candidates.triggers.push((
                            item.id,
                            crate::parser::oracle_effect::PrintedTargetWord::from_clauses(
                                &chain_ir.clauses,
                            ),
                        ));
                    }
                }
                stamp_printed_trigger_slot(&mut def, result.triggers.len());
                result.triggers.push(def);
                trigger_ids.push(item.id);
            }
            OracleNodeIr::Static(static_ir) => {
                result.statics.push(lower_static_ir(static_ir));
                static_ids.push(item.id);
            }
            OracleNodeIr::Replacement(replacement_ir) => {
                history_provenance.extend(replacement_ir.history.iter().cloned().map(|record| {
                    crate::parser::oracle_ir::history_provenance::DocumentHistory {
                        item: item.id,
                        root: crate::parser::oracle_ir::history_provenance::HistoryRoot::ReplacementExecute,
                        record,
                    }
                }));
                result
                    .replacements
                    .push(lower_replacement_ir(replacement_ir));
                replacement_ids.push(item.id);
            }
            OracleNodeIr::Keyword(kw) => {
                result.extracted_keywords.push(kw.clone());
            }
            OracleNodeIr::Modal(modal) => {
                result.modal = Some(modal.clone());
            }
            OracleNodeIr::AdditionalCost(cost) => {
                result.additional_cost = Some(cost.clone());
            }
            OracleNodeIr::CastingRestriction(restriction) => {
                result.casting_restrictions.push(restriction.clone());
            }
            OracleNodeIr::CastingOption(option) => {
                result.casting_options.push(option.clone());
            }
            OracleNodeIr::SolveCondition(condition) => {
                result.solve_condition = Some(condition.clone());
            }
            OracleNodeIr::StriveCost(cost) => {
                result.strive_cost = Some(cost.clone());
            }
            OracleNodeIr::PreLoweredTrigger(def) => {
                let mut def = def.clone();
                stamp_printed_trigger_slot(&mut def, result.triggers.len());
                result.triggers.push(def);
                trigger_ids.push(item.id);
            }
            OracleNodeIr::PreLoweredSpell(def) => {
                history_provenance.extend(item.ability_history.iter().cloned().map(|record| {
                    crate::parser::oracle_ir::history_provenance::DocumentHistory {
                        item: item.id,
                        root: crate::parser::oracle_ir::history_provenance::HistoryRoot::Ability,
                        record,
                    }
                }));
                let mut def = def.clone();
                stamp_printed_ability_slot(&mut def, printed_ability_slot);
                result.abilities.push(def);
                ability_ids.push(item.id);
                printed_ability_slot += 1;
            }
        }
    }

    // ---- Cross-item document relation application (CR 607.2d) -----------------
    // `ir.relations` were recovered at parse time by pairing producer/consumer
    // items by `OracleItemId` (see `oracle_ir::relation` + `detect_document_
    // relations`). They are applied HERE, post-fold, by resolving each id back to
    // its lowered definition through the parallel `_ids` tracks — the single
    // authority, replacing the former five lowered-shape post-passes.
    //
    // PLACEMENT PIN: first fold a CR 614.15 self-replacement override back into
    // its base ability, recreating the pre-lowering single-item shape and
    // restamping printed ability slots. The swallow audit omits that consumed
    // override item but retains it in IR snapshots. Then the two enters-choice
    // relations run, followed by the within-item `reconcile_host_bound_phase_outs`
    // chain repair (NOT a document relation — it belongs to unit 7), then the
    // persisted-player relation, then the swallow audit, then the two enters/attack relations —
    // reproducing the exact order the five standalone passes ran in
    // (choose-counter → self-chosen type → host-bound → persisted-player → swallow
    // → etb-exile → punisher). Order is behavior-load-bearing: the swallow audit
    // reads `result` between the player-persist and the etb-exile/punisher
    // applications.
    let history_transports = crate::parser::oracle_ir::feature::capture_document_history(
        &history_provenance,
        &result,
        &ItemIdTracks {
            abilities: &ability_ids,
            triggers: &trigger_ids,
            statics: &static_ids,
            replacements: &replacement_ids,
        },
    );
    apply_self_replacement_override(&mut result, &ir.relations, &mut ability_ids);
    apply_cross_item_mass_population_anaphor(&mut result, &ir.relations, &mut ability_ids);
    apply_linked_choice_etb_counter(&mut result, &ir.relations, &mut replacement_ids);
    apply_linked_choice_constrained_card_type_static(
        &mut result,
        &ir.relations,
        &replacement_ids,
        &static_ids,
    );
    apply_linked_choice_type_statics(
        &mut result,
        &ir.relations,
        &ability_ids,
        &trigger_ids,
        &static_ids,
    );
    reconcile_host_bound_phase_outs(&mut result);
    // CR 116.2a + CR 611.2c: deliver the coordinated "play lands and cast spells
    // from your graveyard" grant through the permission channel the runtime
    // actually reads.
    deliver_coordinated_graveyard_permission(&mut result);
    apply_linked_choice_persisted_player(&mut result, &ir.relations, &ability_ids, &trigger_ids);
    apply_linked_choice_persisted_parity(
        &mut result,
        &ir.relations,
        &static_ids,
        &replacement_ids,
        &trigger_ids,
    );

    // Architectural rule: the parser must never silently discard Oracle text. Run
    // the swallow audit against the parsed result so any unrepresented clause
    // surfaces as a parse_warning. The audit's INPUT is the assembled `result`, so
    // it cannot run before the fold; its OUTPUT nonetheless belongs in the doc's
    // one warning channel, so it emits into `ir.diagnostics` (the reason this
    // function borrows `ir` mutably). `parse_warnings` is then assigned ONCE, from
    // that channel, at the end — no direct-append behind the doc's back.
    //
    // The audit is now PER ITEM: each item's own source fragment supplies the
    // expectation and its own lowered definitions — resolved through the id tracks
    // below — supply the evidence. It therefore takes the items and the tracks
    // rather than the whole card's text. The draft-matters (CR 905) filter that used
    // to strip lines from the whole-card text moves inside as a per-item skip.
    //
    // The tracks are sound to zip here: of the relation passes above,
    // `apply_linked_choice_etb_counter` removes from `result.replacements` and
    // `replacement_ids` at the same index. Relation synthesis already populated
    // the replacement track during the source-order fold, which is why the audit
    // stays HERE: a pre-lowering audit is blind to that semantic output.
    //
    // Emitted into a local vec and appended, rather than passing `&mut
    // ir.diagnostics` directly: the audit reads `ir.items` and writes the
    // diagnostics channel, and those are two borrows of the same `ir`. Appending
    // preserves the ordering the channel guarantees (parse-time diagnostics first,
    // then swallow findings).
    let audit_items = ir
        .items
        .iter()
        .filter(|item| {
            !ir.relations.iter().any(|relation| match relation {
                DocumentRelationIr::SelfReplacementOverride { override_item, .. } => {
                    *override_item == item.id
                }
                DocumentRelationIr::CrossItemMassPopulationAnaphor { consumer, .. } => {
                    *consumer == item.id
                }
                DocumentRelationIr::LinkedExile { .. }
                | DocumentRelationIr::ActivePlayerPunisher { .. }
                | DocumentRelationIr::LinkedChoice(_) => false,
            })
        })
        .cloned()
        .collect::<Vec<_>>();
    let tracks = ItemIdTracks {
        abilities: &ability_ids,
        triggers: &trigger_ids,
        statics: &static_ids,
        replacements: &replacement_ids,
    };
    crate::parser::oracle_ir::feature::finish_document_history(
        &mut history_provenance,
        history_transports,
        &result,
        &tracks,
    );
    crate::parser::oracle_effect::reject_unbound_life_loss_difference(&mut result);
    let mut swallow_diagnostics = Vec::new();
    super::swallow_check::check_swallowed_clauses(
        &audit_items,
        &ir.source_text,
        &ir.card_name,
        &result,
        &tracks,
        &history_provenance,
        &mut swallow_diagnostics,
    );
    ir.diagnostics.append(&mut swallow_diagnostics);
    // ---------------------------------------------------------------------------

    // CR 607.1 + CR 607.2a: apply the printed exile/return and exile/copy pairs.
    // CR 102.1 + CR 608.2c: active-player punisher continuity fold (Siren's
    // Call — see `DocumentRelationIr::ActivePlayerPunisher`). Applied here, after
    // the swallow audit, to preserve the pre-relocation order in which the two
    // former `synthesize`/`bind` passes ran (the audit reads `result` first).
    apply_linked_exile(&mut result, ir, &trigger_ids, &ability_ids);
    apply_active_player_punisher(&mut result, &ir.relations, &ability_ids);

    // PLACEMENT PIN: after every document relation has composed the final
    // abilities and triggers, so the converter judges the composed tree; and
    // before `demote_refused_granter_names`, the first pass that moves
    // definitions between categories without their id tracks (a demoted
    // definition is a residual, so its timing is moot).
    convert_terminal_attachment_host_references(
        &mut result,
        &host_reference_candidates,
        &ability_ids,
        &trigger_ids,
    );
    for candidate in printed_candidates {
        candidate.publish(&mut result, &ability_ids, &trigger_ids);
    }
    demote_refused_granter_names(&mut result, ir, &tracks);

    // The doc IR's diagnostics channel is the single source of parse warnings.
    // Assigned once, here, so it carries BOTH the parse-time diagnostics sealed by
    // `finish()` and the swallow-audit diagnostics emitted above, in that order.
    // None of the relation passes touch `parse_warnings`, so this placement is
    // equivalent to assigning before them.
    result.parse_warnings = ir.diagnostics.clone();
    result
}

// --- CR 115.10a + CR 303.4b: lone host instruction → resolution-bound host ---

/// The card's own abilities and triggers that may be a lone host instruction,
/// by document item, with each one's printed-clause evidence.
#[derive(Default)]
struct HostReferenceCandidates {
    abilities: Vec<(
        OracleItemId,
        crate::parser::oracle_effect::PrintedTargetWord,
    )>,
    triggers: Vec<(
        OracleItemId,
        crate::parser::oracle_effect::PrintedTargetWord,
    )>,
}

/// CR 115.10a + CR 303.4b + CR 301.5f: convert each candidate that is still a
/// whole ability of the card after document composition. A candidate is
/// resolved through its own category's id track only: one that a relation
/// folded into another ability (a CR 614.15 self-replacement override) or moved
/// elsewhere is no longer there and keeps its target, and one that composition
/// gave a follower other than a host anaphor is refused by the converter.
fn convert_terminal_attachment_host_references(
    result: &mut ParsedAbilities,
    candidates: &HostReferenceCandidates,
    ability_ids: &[OracleItemId],
    trigger_ids: &[OracleItemId],
) {
    use crate::parser::oracle_effect::convert_terminal_attachment_host_reference;
    debug_assert_eq!(
        ability_ids.len(),
        result.abilities.len(),
        "ability id track"
    );
    debug_assert_eq!(trigger_ids.len(), result.triggers.len(), "trigger id track");
    for (id, printed) in &candidates.abilities {
        if let Some(def) =
            position_of(ability_ids, *id).and_then(|pos| result.abilities.get_mut(pos))
        {
            convert_terminal_attachment_host_reference(def, *printed);
        }
    }
    for (id, printed) in &candidates.triggers {
        if let Some(execute) = position_of(trigger_ids, *id)
            .and_then(|pos| result.triggers.get_mut(pos))
            .and_then(|trigger| trigger.execute.as_deref_mut())
        {
            convert_terminal_attachment_host_reference(execute, *printed);
        }
    }
}

// --- CR 102.1 + CR 608.2c: active-player coerce → delayed punisher --

/// CR 102.1 + CR 608.2c: the player whose creatures a mass-`MustAttack` coerce
/// clause names ("Creatures the active player controls attack this turn if
/// able"): the antecedent of a later paragraph's "that player". The relation
/// detector and the delayed-trigger antecedent writer read this one predicate.
fn coerce_subject_controller(def: &AbilityDefinition) -> Option<ControllerRef> {
    let Effect::GenericEffect {
        static_abilities, ..
    } = def.effect.as_ref()
    else {
        return None;
    };
    static_abilities
        .iter()
        .filter(|st| matches!(st.mode, StaticMode::MustAttack))
        .find_map(|st| st.affected.as_ref().and_then(target_filter_controller_ref))
}

/// Whether an ability is the mass-`MustAttack` coerce clause over an
/// `ActivePlayer` subject (Siren's Call, first line).
fn ability_is_active_player_coerce(def: &AbilityDefinition) -> bool {
    coerce_subject_controller(def) == Some(ControllerRef::ActivePlayer)
}

/// Whether an ability is the sibling delayed `DestroyAll` punisher whose
/// "that player controls" anaphor is bound to `ActivePlayer` by the coerce
/// clause's document antecedent (Siren's Call, second line).
fn ability_is_active_player_punisher(def: &AbilityDefinition) -> bool {
    let Effect::CreateDelayedTrigger { effect, .. } = def.effect.as_ref() else {
        return false;
    };
    let Effect::DestroyAll { target, .. } = effect.effect.as_ref() else {
        return false;
    };
    target_filter_has_not_attacked_this_turn(target)
        && target_filter_controller_ref(target) == Some(ControllerRef::ActivePlayer)
}

/// CR 102.1 + CR 608.2c: Pair the mass-attack coerce clause
/// (`coerce`) with each sibling delayed punisher (`punisher`) on the same card.
fn detect_active_player_punisher(items: &[OracleItemIr], relations: &mut Vec<DocumentRelationIr>) {
    let Some(coerce) = items
        .iter()
        .find(|item| item_ability(item).is_some_and(|def| ability_is_active_player_coerce(&def)))
    else {
        return;
    };
    for item in items {
        if item_ability(item).is_some_and(|def| ability_is_active_player_punisher(&def)) {
            relations.push(DocumentRelationIr::ActivePlayerPunisher {
                coerce: coerce.id,
                punisher: item.id,
            });
        }
    }
}

/// Fold the CR 302.6 / CR 508.1a continuous-control exemption sibling into the
/// punisher's destroyed-set predicate. The set's controller is already
/// `ActivePlayer`, bound by the document antecedent at parse time. Applied to
/// the punisher ability resolved by id.
fn apply_active_player_punisher(
    result: &mut ParsedAbilities,
    relations: &[DocumentRelationIr],
    ability_ids: &[OracleItemId],
) {
    for relation in relations {
        let DocumentRelationIr::ActivePlayerPunisher { punisher, .. } = relation else {
            continue;
        };
        let Some(pos) = position_of(ability_ids, *punisher) else {
            continue;
        };
        let Effect::CreateDelayedTrigger { effect, .. } = result.abilities[pos].effect.as_mut()
        else {
            continue;
        };
        let inner = effect.as_mut();
        let Effect::DestroyAll { target, .. } = inner.effect.as_mut() else {
            continue;
        };
        // CR 302.6 + CR 508.1a: Siren's Call exemption — "Ignore this effect for
        // each creature the player didn't control continuously since the
        // beginning of the turn." Attach the continuity predicate to the
        // destroyed set and CONSUME the redundant `Unimplemented{"ignore"}`
        // sibling, so the destroyed set = non-Wall ∧ ActivePlayer ∧
        // Not(AttackedThisTurn) ∧ ControlledContinuouslySinceTurnBegan.
        if sub_ability_is_continuity_exemption(inner.sub_ability.as_deref()) {
            add_filter_prop_to_typed(target, FilterProp::ControlledContinuouslySinceTurnBegan);
            inner.sub_ability = None;
        }
    }
}

/// CR 302.6 + CR 508.1a: Recognize Siren's Call's continuous-control exemption
/// sibling — an `Unimplemented` node whose text is "ignore this effect for each
/// creature [the player] didn't control continuously since the beginning of the
/// turn." Decomposed with nom combinators (prefix + optional subject + tail),
/// not a verbatim string match, so it covers the phrasing class.
fn sub_ability_is_continuity_exemption(sub: Option<&AbilityDefinition>) -> bool {
    let Some(sub) = sub else {
        return false;
    };
    let Effect::Unimplemented { name, description } = sub.effect.as_ref() else {
        return false;
    };
    // The full clause lives in `description` ("Ignore this effect for each
    // creature …"); `name` is only the leading verb token ("ignore"). Match the
    // description, falling back to `name` if no description is present.
    let text = description.as_deref().unwrap_or(name).to_lowercase();
    parse_continuity_exemption_clause(text.trim()).is_ok_and(|(rest, ())| rest.trim().is_empty())
}

// CR 302.6 + CR 508.1a: this recognizer covers only Siren's Call's "ignore this
// effect for each creature ... didn't control continuously since the beginning
// of the turn" phrasing, reached via `apply_active_player_punisher` (the only
// caller of `sub_ability_is_continuity_exemption` above). Total War carries the
// SAME continuity exemption but through a DIFFERENT shape — a triggered ability
// ("Whenever a player attacks with one or more creatures ...") whose exemption
// is phrased "except for creatures the player hasn't controlled continuously
// ..." trailing the target population. That form is now handled at the target
// filter parse path by `oracle_target::parse_except_continuity_exemption_suffix`
// (attaching the same `FilterProp::ControlledContinuouslySinceTurnBegan`), so
// this `ignore this effect ...` recognizer stays deliberately narrow to Siren's
// Call's ActivePlayerPunisher shape.
fn parse_continuity_exemption_clause(i: &str) -> OracleResult<'_, ()> {
    let (i, _) = tag::<_, _, OracleError<'_>>("ignore this effect for each creature").parse(i)?;
    // Optional subject anaphor: " the player" / " that player" / "".
    let (i, _) = opt(alt((tag(" the player"), tag(" that player")))).parse(i)?;
    let (i, _) = alt((tag(" didn't control"), tag(" doesn't control"))).parse(i)?;
    let (i, _) = tag(" continuously since the beginning of the turn").parse(i)?;
    Ok((i, ()))
}

/// Append `prop` to every `Typed` node reachable through `And`/`Or`/`Not`.
fn add_filter_prop_to_typed(filter: &mut TargetFilter, prop: FilterProp) {
    match filter {
        TargetFilter::Typed(tf) => tf.properties.push(prop),
        TargetFilter::Or { filters } | TargetFilter::And { filters } => {
            for inner in filters.iter_mut() {
                add_filter_prop_to_typed(inner, prop.clone());
            }
        }
        TargetFilter::Not { filter } => add_filter_prop_to_typed(filter, prop),
        _ => {}
    }
}

/// Whether a target filter carries `FilterProp::Not(AttackedThisTurn)` on any
/// `Typed` node reachable through `And`/`Or`/`Not` — the punisher's
/// "that didn't attack this turn" clause.
fn target_filter_has_not_attacked_this_turn(filter: &TargetFilter) -> bool {
    match filter {
        TargetFilter::Typed(tf) => tf.properties.iter().any(|p| {
            matches!(
                p,
                FilterProp::Not { prop }
                    if matches!(prop.as_ref(), FilterProp::AttackedThisTurn { defender: None })
            )
        }),
        TargetFilter::Or { filters } | TargetFilter::And { filters } => {
            filters.iter().any(target_filter_has_not_attacked_this_turn)
        }
        TargetFilter::Not { filter } => target_filter_has_not_attacked_this_turn(filter),
        _ => false,
    }
}

// --- CR 607.1 + CR 607.2a: ETB exile → LTB return two-trigger pair -------------

/// Only an unmodified return is rewritten.
fn change_zone_return_has_no_entry_modifiers(effect: &Effect) -> bool {
    match effect {
        Effect::ChangeZone {
            owner_library: false,
            enter_transformed: false,
            enters_under: None,
            enter_tapped: crate::types::zones::EtbTapState::Unspecified,
            enters_attacking: false,
            enter_with_counters,
            conditional_enter_with_counters,
            face_down_profile: None,
            enters_modified_if: None,
            ..
        } => enter_with_counters.is_empty() && conditional_enter_with_counters.is_empty(),
        _ => false,
    }
}

/// The LTB "return the exiled card(s) to the battlefield" trigger *shape*, with
/// no entry-modifier gate: mode `LeavesBattlefield` whose execute is a
/// `ChangeZone` of a `TrackedSet` back to the battlefield. This is the raw
/// pairing signal; whether the emitted linked return can carry the printed
/// return is decided by `change_zone_return_has_no_entry_modifiers`
/// (see `trigger_is_ltb_return` / `trigger_is_ltb_return_with_entry_modifier`).
fn trigger_is_ltb_return_shape(def: &TriggerDefinition) -> bool {
    def.mode == TriggerMode::LeavesBattlefield
        && def.execute.as_deref().is_some_and(|ex| {
            matches!(
                ex.effect.as_ref(),
                Effect::ChangeZone {
                    destination: Zone::Battlefield,
                    target: TargetFilter::TrackedSet { .. },
                    ..
                }
            )
        })
}

/// Whether a trigger is the LTB "return the exiled card to the battlefield" side
/// that the emitted `ExiledBySource` return can carry — the shape matches and
/// the return has no entry modifiers. Journey to Nowhere, Oblivion Ring, and
/// Worldgorger Dragon all pass here.
fn trigger_is_ltb_return(def: &TriggerDefinition) -> bool {
    trigger_is_ltb_return_shape(def)
        && def
            .execute
            .as_deref()
            .is_some_and(|ex| change_zone_return_has_no_entry_modifiers(&ex.effect))
}

/// CR 607.2a: Whether a trigger is the LTB return side whose shape matches but
/// whose return carries an entry modifier the emitted return can't carry
/// (Realm Razer's "return the exiled cards to the battlefield tapped"). This is
/// exactly the class that shape-matched yet the modifier check rejected — the
/// surviving signal that distinguishes "shape matched, modifier rejected it"
/// from "no LTB-return shape at all", so coverage can flag the unsupported
/// return instead of the card silently showing as fully supported.
fn trigger_is_ltb_return_with_entry_modifier(def: &TriggerDefinition) -> bool {
    trigger_is_ltb_return_shape(def)
        && def
            .execute
            .as_deref()
            .is_some_and(|ex| !change_zone_return_has_no_entry_modifiers(&ex.effect))
}

/// CR 607.2a: Whether a trigger is the ETB "exile ..." side of the linked pair:
/// a single-target exile (`Effect::ChangeZone`, Journey to Nowhere / Oblivion
/// Ring) or a mass exile (`Effect::ChangeZoneAll`, "exile all other permanents
/// you control" — Worldgorger Dragon). An exile with a printed duration
/// ("until ...") is not this class.
fn trigger_is_etb_linked_exile(def: &TriggerDefinition) -> bool {
    def.mode == TriggerMode::ChangesZone
        && def.destination == Some(Zone::Battlefield)
        && def.execute.as_deref().is_some_and(|ex| {
            ex.duration.is_none()
                && matches!(
                    ex.effect.as_ref(),
                    Effect::ChangeZone {
                        destination: Zone::Exile,
                        ..
                    } | Effect::ChangeZoneAll {
                        destination: Zone::Exile,
                        ..
                    }
                )
        })
}

/// CR 607.1 + CR 607.2a + CR 406.6: Pair each ETB "exile ..." trigger with the
/// LTB "return the exiled card(s)" trigger. Covers both the single-target class
/// (Journey to Nowhere, Oblivion Ring) and the mass-exile class ("exile all
/// other permanents you control" — Worldgorger Dragon). When an unmodified
/// LTB-return side exists, emit `ReturnsExiledBySource` relations. Otherwise,
/// if a shape-matching LTB return carries an entry modifier the emitted return
/// can't carry (Realm Razer), emit `ModifierUnsupported` relations so the
/// unsupported return is marked visible to coverage. When neither side exists,
/// no relation is emitted and ordinary cards are untouched. The diagnostic
/// fragment is captured here, while `items` is in scope, because the relation
/// applier has no access to the item list afterward.
fn detect_etb_exile_ltb_return(items: &[OracleItemIr], relations: &mut Vec<DocumentRelationIr>) {
    let ltb_return = items
        .iter()
        .find(|item| item_trigger(item).is_some_and(|trigger| trigger_is_ltb_return(&trigger)));

    let (ltb, outcome) = match ltb_return {
        Some(ltb) => (ltb, LinkedExileOutcome::ReturnsExiledBySource),
        None => {
            let Some(ltb) = items.iter().find(|item| {
                item_trigger(item)
                    .is_some_and(|trigger| trigger_is_ltb_return_with_entry_modifier(&trigger))
            }) else {
                return;
            };
            // A low-precision span tier may report no fragment; fall
            // back to a static description of the unsupported return so the
            // coverage diagnostic is never handed an empty clause.
            let fragment = ltb.source.fragment().map(str::to_owned).unwrap_or_else(|| {
                "return the exiled cards to the battlefield with an entry modifier".to_string()
            });
            (ltb, LinkedExileOutcome::ModifierUnsupported { fragment })
        }
    };

    for item in items {
        if item_trigger(item).is_some_and(|trigger| trigger_is_etb_linked_exile(&trigger)) {
            relations.push(DocumentRelationIr::LinkedExile {
                supplier: Some(item.id),
                consumer: ltb.id,
                outcome: outcome.clone(),
            });
        }
    }
}

/// CR 607.2a: record the activated reader even if its definite operand cannot
/// be bound. Only a single direct exile instruction in a printed self-ETB can
/// supply it. Other exile instructions on the face make the pairing ambiguous.
fn detect_definite_exile_copy(items: &[OracleItemIr], relations: &mut Vec<DocumentRelationIr>) {
    use super::oracle_effect::token::parse_direct_exiled_card_copy;
    use super::oracle_nom::primitives::split_sentence_units;
    use crate::types::ability::{
        AggregateFunction, CardTypeSetSource, CostCategory, ObjectProperty, PropertyAggregate,
    };

    for item in items {
        if item.node.spell_payload().is_none() {
            continue;
        }
        let Some(fragment) = item.source.fragment() else {
            continue;
        };
        let lower = fragment.to_ascii_lowercase();
        let Some((_, body)) = nom_on_lower(fragment, &lower, |i| {
            value((), (take_until(":"), tag(":"), multispace0)).parse(i)
        }) else {
            continue;
        };
        let sentences = split_sentence_units(body);
        let Some((copy, tail)) = sentences.split_first() else {
            continue;
        };
        if nom_on_lower(
            copy,
            &copy.to_ascii_lowercase(),
            parse_direct_exiled_card_copy,
        )
        .is_none()
        {
            continue;
        }
        let Some(reader) = item_ability(item) else {
            continue;
        };
        if reader.kind != AbilityKind::Activated
            || !matches!(
                reader.effect.as_ref(),
                Effect::CopyTokenOf {
                    target: TargetFilter::CostPaidObject,
                    source_filter: None,
                    ..
                }
            )
            || !reader.cost.as_ref().is_some_and(|cost| {
                cost.component_categories().iter().all(|component| {
                    !component.is_empty()
                        && component.iter().all(|category| {
                            matches!(
                                category,
                                CostCategory::ManaOnly
                                    | CostCategory::TapsSelf
                                    | CostCategory::UntapsSelf
                                    | CostCategory::PaysLife
                                    | CostCategory::PaysEnergy
                                    | CostCategory::PaysLoyalty
                                    | CostCategory::PaysSpeed
                            )
                        })
                })
            })
        {
            continue;
        }
        // CR 607.3: a defined X sums the answers from this particular linked ability.
        let (supplier, defined_x) = match tail {
            [] => (unique_hand_exile_supplier(items), None),
            [sentence]
                if nom_on_lower(sentence, &sentence.to_ascii_lowercase(), |i| {
                    all_consuming(preceded(
                        tag("x is "),
                        terminated(
                            super::oracle_effect::lower::parse_mana_value_of_that_card,
                            opt(tag(".")),
                        ),
                    ))
                    .parse(i)
                })
                .is_some() =>
            {
                let aggregate = PropertyAggregate::new(
                    AggregateFunction::Sum,
                    ObjectProperty::ManaValue,
                    CardTypeSetSource::Objects {
                        filter: TargetFilter::ExiledBySource,
                    },
                )
                .expect("statically valid linked mana value aggregate");
                (
                    unique_hand_exile_supplier(items),
                    Some(Box::new(QuantityExpr::Ref {
                        qty: QuantityRef::PropertyAggregate(aggregate),
                    })),
                )
            }
            _ => (None, None),
        };
        relations.push(DocumentRelationIr::LinkedExile {
            supplier,
            consumer: item.id,
            outcome: LinkedExileOutcome::DefiniteCopy { defined_x },
        });
    }
}

fn unique_hand_exile_supplier(items: &[OracleItemIr]) -> Option<OracleItemId> {
    use crate::types::ability::TargetChoiceTiming;

    let publishes_exile = |def: &AbilityDefinition| {
        visit_ability_def_scoped(def, ResolutionScope::OwnResolutionOnly, &mut |effect| {
            if super::oracle_effect::chain_clause_is_exile_producer(effect) {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        })
        .is_break()
    };
    let mut selected = None;
    for item in items {
        let Some(trigger) = item_trigger(item) else {
            if item_ability(item)
                .is_some_and(|def| def.kind == AbilityKind::Activated && publishes_exile(&def))
            {
                return None;
            }
            continue;
        };
        let Some(ex) = trigger.execute.as_deref().filter(|ex| publishes_exile(ex)) else {
            continue;
        };
        if selected.is_some()
            || trigger.valid_card != Some(TargetFilter::SelfRef)
            || !trigger_is_etb_linked_exile(&trigger)
            || trigger.constraint.is_some()
            || trigger.condition.is_some()
            || ex.condition.is_some()
            || ex.optional_player.is_some()
            || ex.optional_for.is_some()
            || ex.target_chooser.is_some()
            || ex.sub_ability.is_some()
            || ex.else_ability.is_some()
            || ex.multi_target.is_some()
            || ex.target_choice_timing != TargetChoiceTiming::Resolution
            || !matches!(ex.effect.as_ref(), Effect::ChangeZone {
                origin: Some(Zone::Hand), destination: Zone::Exile,
                target: TargetFilter::Typed(filter), ..
            } if filter.controller == Some(ControllerRef::You))
        {
            return None;
        }
        selected = Some(item.id);
    }
    selected
}

/// CR 607.2a + CR 607.3: Apply the selected supplier/consumer pair.
/// `ReturnsExiledBySource` rewrites the LTB into a return of every card exiled
/// by this source and leaves the ETB unchanged. `ModifierUnsupported` instead
/// marks the LTB return trigger unsupported so the modifier-bearing return is
/// visible to coverage rather than silently dropped.
fn apply_linked_exile(
    result: &mut ParsedAbilities,
    ir: &OracleDocIr,
    trigger_ids: &[OracleItemId],
    ability_ids: &[OracleItemId],
) {
    for relation in &ir.relations {
        let DocumentRelationIr::LinkedExile {
            supplier,
            consumer,
            outcome,
        } = relation
        else {
            continue;
        };
        match outcome {
            LinkedExileOutcome::DefiniteCopy { defined_x } => {
                use crate::types::ability::{LinkedExileRole, PrintedTriggerLocator};
                let Some(pos) = position_of(ability_ids, *consumer) else {
                    continue;
                };
                let reader = &mut result.abilities[pos];
                let Some(index) = supplier.and_then(|id| position_of(trigger_ids, id)) else {
                    *reader.effect =
                        Effect::unimplemented("unbound_exiled_copy_source", "the exiled card");
                    continue;
                };
                let Effect::CopyTokenOf { target, .. } = reader.effect.as_mut() else {
                    continue;
                };
                if let Some(quantity) = defined_x {
                    // The two parsed sentences must be the copy and its single terminal
                    // price marker. Never consume a sibling from a different instruction.
                    if reader.sub_ability.as_deref().is_some_and(|price| {
                        price.sub_link == SubAbilityLink::SequentialSibling
                            && matches!(*price.effect, Effect::Unimplemented { .. })
                            && price.sub_ability.is_none()
                            && price.else_ability.is_none()
                            && price.multi_target.is_none()
                    }) && reader
                        .cost
                        .as_mut()
                        .is_some_and(|cost| bind_printed_x_cost(cost, quantity))
                    {
                        reader.sub_ability = None;
                    }
                }
                let producer = result.triggers[index]
                    .execute
                    .as_deref_mut()
                    .expect("direct exile instruction");
                producer.linked_exile_role = Some(LinkedExileRole::Supplier);
                *target = TargetFilter::ExiledBySource;
                reader.linked_exile_role = Some(LinkedExileRole::Reader {
                    supplier: PrintedTriggerLocator {
                        face_name: ir.card_name.clone(),
                        printed_index: index,
                    },
                });
            }
            LinkedExileOutcome::ReturnsExiledBySource => {
                let Some(pos) = position_of(trigger_ids, *consumer) else {
                    continue;
                };
                let Some(execute) = result.triggers[pos].execute.as_deref_mut() else {
                    continue;
                };
                // Several ETB items can pair with one LTB; rewrite it only once.
                if let Some(promoted) = ltb_return_of_exiled_by_source(&execute.effect) {
                    *execute.effect = promoted;
                }
            }
            LinkedExileOutcome::ModifierUnsupported { fragment } => {
                let Some(pos) = position_of(trigger_ids, *consumer) else {
                    continue;
                };
                if let Some(execute) = result.triggers[pos].execute.as_deref_mut() {
                    attach_modifier_unsupported_marker(execute, fragment);
                }
            }
        }
    }
}

/// CR 107.3c: preserve every printed shard so substituting X can retain colored
/// requirements and charge for each occurrence of X.
fn bind_printed_x_cost(cost: &mut AbilityCost, quantity: &QuantityExpr) -> bool {
    match cost {
        AbilityCost::Mana { cost: printed } if printed.has_x() => {
            *cost = AbilityCost::ManaDynamic {
                printed: Some(printed.clone()),
                quantity: quantity.clone(),
            };
            true
        }
        AbilityCost::Composite { costs } => {
            let mut bound = false;
            for component in costs {
                bound |= bind_printed_x_cost(component, quantity);
            }
            bound
        }
        AbilityCost::Mana { .. } => false,
        AbilityCost::OneOf { .. }
        | AbilityCost::PerCounter { .. }
        | AbilityCost::ManaDynamic { .. }
        | AbilityCost::Tap
        | AbilityCost::Untap
        | AbilityCost::SayPhrase { .. }
        | AbilityCost::Loyalty { .. }
        | AbilityCost::Sacrifice(_)
        | AbilityCost::PayLife { .. }
        | AbilityCost::Discard { .. }
        | AbilityCost::Exile { .. }
        | AbilityCost::ExileMaterials { .. }
        | AbilityCost::CollectEvidence { .. }
        | AbilityCost::ExileWithAggregate { .. }
        | AbilityCost::TapCreatures { .. }
        | AbilityCost::RemoveCounter { .. }
        | AbilityCost::PayEnergy { .. }
        | AbilityCost::PaySpeed { .. }
        | AbilityCost::ReturnToHand { .. }
        | AbilityCost::Unattach
        | AbilityCost::UnattachFrom { .. }
        | AbilityCost::Mill { .. }
        | AbilityCost::Exert
        | AbilityCost::Blight { .. }
        | AbilityCost::Reveal { .. }
        | AbilityCost::Behold { .. }
        | AbilityCost::Waterbend { .. }
        | AbilityCost::NinjutsuFamily { .. }
        | AbilityCost::EffectCost { .. }
        | AbilityCost::KeywordCostOfCastSpell { .. }
        | AbilityCost::GetPlayerCounters { .. }
        | AbilityCost::Unimplemented { .. } => false,
    }
}

/// CR 607.2a + CR 607.3: the LTB return of a linked ETB exile ("return the
/// exiled card to the battlefield") returns every card in exile that this
/// object's linked exile put there. `None` for anything but the unpromoted
/// tracked-set return, so a second pairing leaves the promoted move alone.
fn ltb_return_of_exiled_by_source(effect: &Effect) -> Option<Effect> {
    let Effect::ChangeZone {
        actor,
        destination: Zone::Battlefield,
        target: TargetFilter::TrackedSet { .. },
        ..
    } = effect
    else {
        return None;
    };
    Some(Effect::ChangeZoneAll {
        // CR 608.2c: the return's performer survives the promotion.
        actor: actor.clone(),
        origin: Some(Zone::Exile),
        destination: Zone::Battlefield,
        target: TargetFilter::ExiledBySource,
        // CR 110.2a: the printed "under its/their owner's control" overrides the
        // instructing-player default; enters_under: None resolves to the owner.
        enters_under: None,
        enter_tapped: crate::types::zones::EtbTapState::Unspecified,
        enters_attacking: false,
        enter_with_counters: Vec::new(),
        conditional_enter_with_counters: Vec::new(),
        face_down_profile: None,
        library_position: None,
        library_shuffle: Default::default(),
        random_order: false,
        host_restriction: None,
    })
}

/// CR 607.2a: Append an `Effect::unimplemented` gap marker to the tail of a
/// trigger execute's sub-ability chain, marking a modifier-bearing linked LTB
/// return unsupported so coverage reports the gap. Appends to the chain tail
/// rather than overwriting any existing sub-ability (defensive — for this card
/// class the chain is currently always empty).
fn attach_modifier_unsupported_marker(execute: &mut AbilityDefinition, fragment: &str) {
    let mut cursor: &mut AbilityDefinition = execute;
    while cursor.sub_ability.is_some() {
        cursor = cursor
            .sub_ability
            .as_deref_mut()
            .expect("sub_ability checked present");
    }
    cursor.sub_ability = Some(Box::new(AbilityDefinition::new(
        AbilityKind::Spell,
        Effect::unimplemented("modifier_bearing_linked_return", fragment),
    )));
}

/// CR 207.2c + CR 601.2f: Extract the per-target cost-increase clause,
/// "[Strive — ]This spell costs {N} more to cast for each target beyond
/// the first." Two surface forms exist for the identical CR 601.2f cost
/// increase.
///
/// Labeled (~17 cards since Strive was introduced in 2014, e.g. Aerial
/// Formation, Ajani's Presence, Twinflame): "Strive — This spell costs…".
///
/// Bare, no ability-word label (Fireball, Alpha 1993 — predates Strive by
/// 21 years; Officious Interrogation, MKM 2024 — WotC printed this nine
/// years after Strive existed and chose not to apply the label): "This
/// spell costs…" with no em-dash prefix at all.
///
/// Try the labeled form first (unchanged behavior for existing Strive
/// cards); on `None`, fall back to the same cost-pattern pipeline run
/// directly on the un-stripped line. If a DIFFERENT ability word labels the
/// line, the labeled branch's `ability_word != "strive"` guard still
/// correctly returns `None` without ever reaching the bare fallback.
pub fn parse_strive_cost_line(line: &str) -> Option<ManaCost> {
    let stripped = strip_reminder_text(line.trim());

    if let Some((ability_word, effect_text)) = strip_ability_word_with_name(&stripped) {
        if ability_word != "strive" {
            return None;
        }
        return parse_strive_cost_body(&effect_text);
    }

    parse_strive_cost_body(&stripped)
}

/// Shared nom pipeline for the cost-increase clause body, used by both the
/// labeled and bare entry points in `parse_strive_cost_line` so the two
/// surface forms parse identically.
fn parse_strive_cost_body(effect_text: &str) -> Option<ManaCost> {
    let effect_lower = effect_text.to_lowercase();
    let ((), rest_original) = nom_on_lower(effect_text, &effect_lower, |i| {
        value((), tag("this spell costs ")).parse(i)
    })?;
    let (cost, rest_original) = parse_mana_symbols(rest_original)?;
    let rest_lower = rest_original.to_lowercase();
    nom_on_lower(rest_original, &rest_lower, |i| {
        value(
            (),
            all_consuming((
                tag(" more to cast for each target beyond the first"),
                opt(tag(".")),
                multispace0,
            )),
        )
        .parse(i)
    })?;
    Some(cost)
}

/// One retained diagnostic region; its end is the next start or final length.
#[derive(Clone, Copy)]
struct DiagnosticRun {
    start: usize,
    line: usize,
}

/// Single-authority source-order emission surface for the unit-4 cutover.
///
/// Owns the `OracleDocBuilder` and the parse-local line→byte geometry so EVERY
/// emission in `parse_oracle_ir` — the per-line dispatch loop, the preprocessors,
/// and the post-loop singletons — routes through ONE place that (a) computes the
/// item's exact source span, (b) draws its `ordinal_within_span` from the
/// builder's single `next_ordinal_for_line` authority, and (c) calls
/// `begin_item` + `emit`. Every typed method is trivial and uniform — it does
/// EXACTLY `begin_item(exact_span, Some(fragment)) + emit(node)` and nothing else
/// (no reordering, no per-method divergence): the method bodies are the fidelity
/// surface, so the source-order guarantee is a property of this one type rather
/// than of 90 hand-written call sites.
///
/// This is the single emission authority for EVERY path — the dispatch loop and
/// every preprocessor, Class included. The category-ordered
/// `parsed_abilities_to_doc_ir` façade it replaced is gone, and with it the last
/// producer of whole-document spans.
struct DocEmitter<'a> {
    builder: OracleDocBuilder,
    lines: &'a [&'a str],
    /// Byte offset of the start of each line in the normalized Oracle text:
    /// `line_start[i] = Σ_{j<i} (lines[j].len() + 1)` (one `'\n'` per prior line).
    /// Byte values only order items — they are parser-internal and never reach
    /// `card-data.json` (spans are not serialized into the lowered output).
    line_start: Vec<usize>,
    /// Last-emitted TRIGGER / STATIC, for the ONE mid-loop reader that inspects
    /// `result.{triggers,statics}.last()` (`parsed_result_recently_granted_flashback`).
    /// INSERTION recency: overwritten on each emit of that category. Safe as a
    /// clone-on-emit slot because NO `triggers.pop()`/`statics.pop()` exists in the
    /// parser (doc.rs verifies this) — nothing can revert them. The ability peek is
    /// deliberately NOT here: it must be pop-aware, so `last_ability_node()` reads
    /// the builder's `spells_emitted` stack via `peek_last_spell_node` instead.
    ///
    /// If a trigger/static pop is ever introduced, make these
    /// `*_emitted: Vec<OracleItemId>` stacks (like `spells_emitted`) first.
    last_trigger: Option<TriggerDefinition>,
    last_static: Option<StaticDefinition>,
    observer: Option<&'a mut ParseObserver>,
    /// Deferred attribution leaves equality-based diagnostic deduplication intact.
    /// Empty documents allocate no diagnostic-run storage.
    diagnostic_runs: Vec<DiagnosticRun>,
    active_diagnostic_run: DiagnosticRun,
}

impl<'a> DocEmitter<'a> {
    fn new(lines: &'a [&'a str], observer: Option<&'a mut ParseObserver>) -> Self {
        let mut line_start = Vec::with_capacity(lines.len());
        let mut acc = 0usize;
        for line in lines {
            line_start.push(acc);
            acc += line.len() + 1; // +1 for the '\n' separator split() removed.
        }
        Self {
            builder: OracleDocBuilder::new(),
            lines,
            line_start,
            last_trigger: None,
            last_static: None,
            observer,
            diagnostic_runs: Vec::new(),
            active_diagnostic_run: DiagnosticRun { start: 0, line: 0 },
        }
    }

    fn close_diagnostic_run(&mut self, end: usize) {
        debug_assert!(end >= self.active_diagnostic_run.start);
        if end > self.active_diagnostic_run.start {
            self.diagnostic_runs.push(self.active_diagnostic_run);
        }
    }

    /// Bind retained diagnostics to the dispatch/header line of this parse unit.
    /// Level reparses use their returned physical line; joined bodies and modal
    /// blocks (including as-enters anchors) use their initiating dispatch line;
    /// known divergence: a modal bullet's or as-enters anchor mode's parse-time warnings
    /// carry the header line while its items and swallow findings carry the mode's own line.
    fn begin_diagnostic_unit(&mut self, line: usize, diagnostic_count: usize) {
        self.close_diagnostic_run(diagnostic_count);
        self.active_diagnostic_run = DiagnosticRun {
            start: diagnostic_count,
            line,
        };
    }

    /// Preserve the origins of a copied prefix, including copies of copies.
    /// The parser's whole-vector extension, duplicates and diagnostic losses
    /// remain unchanged; only the emitter's transient origin runs are extended.
    fn record_inherited_diagnostics(
        &mut self,
        destination: std::ops::Range<usize>,
        diagnostic_count: usize,
    ) {
        debug_assert!(destination.start <= destination.end);
        debug_assert!(destination.end <= diagnostic_count);
        debug_assert!(destination.len() <= destination.start);
        self.close_diagnostic_run(destination.start);
        let source_run_count = self.diagnostic_runs.len();
        for index in 0..source_run_count {
            let source = self.diagnostic_runs[index];
            if source.start >= destination.len() {
                break;
            }
            self.diagnostic_runs.push(DiagnosticRun {
                start: destination.start + source.start,
                line: source.line,
            });
        }
        self.active_diagnostic_run.start = destination.end;
    }

    /// Exact byte range `[start, end)` of `line` in the normalized text.
    fn byte_range(&self, line: usize) -> (usize, usize) {
        let start = self.line_start[line];
        (start, start + self.lines[line].len())
    }

    /// An Exact span for `line`, drawing a fresh ordinal from the single per-line
    /// authority so no two items on one line can collide on the map key.
    fn exact_span(&mut self, line: usize) -> OracleSourceSpan {
        let ordinal = self.builder.next_ordinal_for_line(line);
        let (start, end) = self.byte_range(line);
        OracleSourceSpan::exact(line, line, start, end, ordinal)
    }

    /// The one emit primitive; every typed method funnels here. The `expect` is
    /// sound: `emit` only rejects a duplicate `(first_line, start_byte, ordinal)`
    /// key or an overlapping same-ordinal sibling, and the single-authority
    /// ordinal makes every same-line item's key distinct.
    fn emit_at(&mut self, line: usize, node: OracleNodeIr, route: OuterRoute) -> OracleItemId {
        let span = self.exact_span(line);
        let visibility = visibility_for_node(&node);
        let fragment = self.lines[line];
        let slot = self.builder.begin_item(span.clone(), Some(fragment));
        let id = self.builder.emit(slot, node).expect(
            "single-authority ordinals keep same-line item keys distinct, so emit cannot reject",
        );
        if let Some(observer) = self.observer.as_deref_mut() {
            observer.record(id, span, route, visibility);
        }
        id
    }

    /// Emit an item spanning `first_line..=last_line` (a multi-line unit, e.g. a
    /// leveler block-summary static whose span ends at the last
    /// modification-contributing line). Ordinal is drawn on `first_line`.
    fn emit_span(
        &mut self,
        first_line: usize,
        last_line: usize,
        node: OracleNodeIr,
        route: OuterRoute,
    ) -> OracleItemId {
        let ordinal = self.builder.next_ordinal_for_line(first_line);
        let (start, _) = self.byte_range(first_line);
        let (_, end) = self.byte_range(last_line);
        let span = OracleSourceSpan::exact(first_line, last_line, start, end, ordinal);
        // Fragment must be the verbatim covered slice for an Exact span; the
        // caller passes contiguous lines, so the byte range is honest.
        let visibility = visibility_for_node(&node);
        let slot = self
            .builder
            .begin_item(span.clone(), Some(self.lines[first_line]));
        let id = self
            .builder
            .emit(slot, node)
            .expect("single-authority ordinals keep multi-line item keys distinct");
        if let Some(observer) = self.observer.as_deref_mut() {
            observer.record(id, span, route, visibility);
        }
        id
    }

    fn ability_at(&mut self, line: usize, def: AbilityDefinition) -> OracleItemId {
        self.ability_at_route(line, def, OuterRoute::ImperativeEffect)
    }

    fn ability_at_route(
        &mut self,
        line: usize,
        def: AbilityDefinition,
        route: OuterRoute,
    ) -> OracleItemId {
        // No ability clone: the ability peek is pop-aware, read from the builder's
        // `spells_emitted` stack (see `last_ability_node`).
        self.emit_at(line, OracleNodeIr::PreLoweredSpell(def), route)
    }

    fn ability_with_provenance_at_route(
        &mut self,
        line: usize,
        lowered: crate::parser::oracle_ir::history_provenance::Lowered<AbilityDefinition>,
        route: OuterRoute,
    ) -> OracleItemId {
        let id = self.ability_at_route(line, lowered.value, route);
        self.builder.set_ability_history(id, lowered.history);
        id
    }

    /// The IR seam for spell/activated bodies — Plan 05b Unit 3b, **phase B**.
    ///
    /// Every producer that reaches this method is IR-native: the `AbilityIr`
    /// survives into the document and is lowered once, at the single
    /// `lower_oracle_ir` seam, instead of being lowered eagerly here and carried
    /// as an already-assembled `AbilityDefinition`.
    ///
    /// **This one line is what phase A bought.** Phase A (T8) routed all nine
    /// producers through this method while its body still delegated to
    /// `ability_at(line, lower_ability_ir(&ir))` — byte-identical by
    /// construction, zero snapshot churn, one readable diff per tranche. Phase B
    /// then converts all nine at once by changing only which node is emitted, so
    /// no producer had to be re-reviewed for the payload swap.
    ///
    /// # CR 707.9a
    ///
    /// An IR-native body has no `AbilityDefinition` to stamp a printed slot
    /// into until lowering builds one, so the stamp cannot live upstream of this
    /// seam. It lives at `lower_oracle_ir`'s bucketing loop, which lowers the
    /// body and stamps the result in the same step — see `OracleDocBuilder::
    /// finish`'s doc block for why moving it there is order-equivalent to the
    /// `finish()`-time walk it replaced.
    fn ability_ir_at(&mut self, line: usize, ir: AbilityIr) -> OracleItemId {
        self.ability_ir_at_route(line, ir, OuterRoute::ImperativeEffect)
    }

    fn ability_ir_at_route(
        &mut self,
        line: usize,
        ir: AbilityIr,
        route: OuterRoute,
    ) -> OracleItemId {
        self.emit_at(line, OracleNodeIr::Spell(ir), route)
    }
    /// Emit the honest-failure residual for a line the parser could not model.
    ///
    /// Mirrors `ability_at`, which is what it replaces: no peek mirror to
    /// maintain (the ability peek is pop-aware, read from the builder's
    /// `spells_emitted` stack), and the node lands in the same slot-accounting
    /// arm, so the residual still consumes its CR 707.9a printed ability slot.
    ///
    /// Takes the lossless residual payload, not a definition: the whole point of
    /// the node is that the definition is built once, at the lowering seam, by
    /// `lower_unsupported_node`. `min_x_value` is seeded at the `0` its
    /// definition-shaped predecessor carried; a standalone "X can't be 0."
    /// annotation paragraph still raises it through `raise_last_spell_min_x`.
    fn unsupported_at(&mut self, line: usize, text: String) {
        self.unsupported_ir_at(line, UnsupportedAbilityIr::unknown(text), 0);
    }

    fn unsupported_ir_at(
        &mut self,
        line: usize,
        unsupported: UnsupportedAbilityIr,
        min_x_value: u32,
    ) {
        self.emit_at(
            line,
            OracleNodeIr::Unsupported {
                unsupported,
                min_x_value,
            },
            OuterRoute::Unsupported,
        );
    }
    /// Mirrors `static_ir_at`: the peek mirror stores the LOWERED definition, so
    /// the peek reader is unchanged and no `source_text` is invented for a slot
    /// nothing reads it from. Lowering here is a clone (`lower_trigger_node_ir`
    /// passes an assembled definition through), exactly what `trigger_at` paid.
    fn trigger_ir_at(&mut self, line: usize, ir: TriggerNodeIr) {
        self.trigger_ir_at_route(line, ir, OuterRoute::Trigger);
    }
    fn trigger_ir_at_route(&mut self, line: usize, ir: TriggerNodeIr, route: OuterRoute) {
        self.last_trigger = Some(lower_trigger_node_ir(&ir));
        self.emit_at(line, OracleNodeIr::Trigger(ir), route);
    }
    fn static_ir_at(&mut self, line: usize, ir: StaticIr) {
        self.static_ir_at_route(line, ir, OuterRoute::Static);
    }
    fn static_ir_at_route(&mut self, line: usize, ir: StaticIr, route: OuterRoute) {
        self.last_static = Some(lower_static_ir(&ir));
        self.emit_at(line, OracleNodeIr::Static(ir), route);
    }
    fn replacement_ir_at(&mut self, line: usize, ir: ReplacementIr) {
        self.replacement_ir_at_route(line, ir, OuterRoute::Replacement);
    }
    fn replacement_ir_at_route(&mut self, line: usize, ir: ReplacementIr, route: OuterRoute) {
        self.emit_at(line, OracleNodeIr::Replacement(ir), route);
    }

    /// Last-emitted node per category — the read-only peeks for
    /// `parsed_result_recently_granted_flashback` (the one mid-loop reader of
    /// `result.{abilities,triggers,statics}.last()`). All three are insertion
    /// recency; `last_ability_node` is pop-aware (via `spells_emitted`), the other
    /// two are clone-on-emit slots (no pop exists to revert them).
    fn last_ability_node(&self) -> Option<&OracleNodeIr> {
        self.builder.peek_last_spell_node()
    }
    fn last_ability_id(&self) -> Option<OracleItemId> {
        self.builder.peek_last_spell_id()
    }
    fn last_ability_definition(&self) -> Option<AbilityDefinition> {
        self.last_ability_node().and_then(lower_spell_node)
    }
    fn last_trigger(&self) -> Option<&TriggerDefinition> {
        self.last_trigger.as_ref()
    }
    fn last_static(&self) -> Option<&StaticDefinition> {
        self.last_static.as_ref()
    }

    /// Emit a heterogeneous IR node sequence at one line, in the order the
    /// recognizer produced it. The IR-native counterpart of
    /// `drain_result_vectors`: a recognizer that yields more than one CATEGORY
    /// of node (Plan 05b U0-40 yields statics + a replacement) returns them as
    /// one ordered `Vec<OracleNodeIr>` instead of pushing into a scratch
    /// `ParsedAbilities` whose drain order is fixed by category rather than by
    /// the recognizer.
    ///
    /// Nodes are dispatched through the typed `*_ir_at` helpers rather than
    /// straight to `emit_at`, so the per-category `last_*` peek mirrors stay
    /// maintained — `parsed_result_recently_granted_flashback` reads
    /// `last_static()` mid-loop, and `drain_result_vectors` (via `static_at`)
    /// maintains it today. Emitting these nodes raw would silently stop
    /// updating it.
    fn emit_ir_nodes_at(&mut self, item_line: usize, nodes: Vec<OracleNodeIr>, route: OuterRoute) {
        for node in nodes {
            match node {
                OracleNodeIr::Static(ir) => self.static_ir_at_route(item_line, ir, route),
                OracleNodeIr::Trigger(ir) => self.trigger_ir_at_route(item_line, ir, route),
                OracleNodeIr::RelationSynthesis(_) => {
                    panic!(
                        "relation synthesis is finalization-only and cannot be forwarded by DocEmitter"
                    );
                }
                other => {
                    self.emit_at(item_line, other, route);
                }
            }
        }
    }

    fn keyword_at(&mut self, line: usize, kw: Keyword) {
        self.keyword_at_route(line, kw, OuterRoute::Keyword);
    }
    fn keyword_at_route(&mut self, line: usize, kw: Keyword, route: OuterRoute) {
        self.emit_at(line, OracleNodeIr::Keyword(kw), route);
    }
    fn casting_restriction_at(&mut self, line: usize, r: CastingRestriction) {
        self.emit_at(
            line,
            OracleNodeIr::CastingRestriction(r),
            OuterRoute::CastingRestriction,
        );
    }
    fn casting_option_at(&mut self, line: usize, o: SpellCastingOption) {
        self.emit_at(
            line,
            OracleNodeIr::CastingOption(o),
            OuterRoute::CastingOption,
        );
    }
    fn additional_cost_at(&mut self, line: usize, c: AdditionalCost) {
        self.emit_at(
            line,
            OracleNodeIr::AdditionalCost(c),
            OuterRoute::AdditionalCost,
        );
    }
    fn solve_condition_at(&mut self, line: usize, c: SolveCondition) {
        self.emit_at(line, OracleNodeIr::SolveCondition(c), OuterRoute::Solve);
    }
    fn strive_cost_at(&mut self, line: usize, c: ManaCost) {
        self.emit_at(
            line,
            OracleNodeIr::StriveCost(c),
            OuterRoute::StriveSingleton,
        );
    }
    fn modal_at(&mut self, line: usize, m: ModalChoice) {
        self.emit_at(line, OracleNodeIr::Modal(m), OuterRoute::Modal);
    }

    /// Re-emit a node at a template item's ORIGINAL span — same `first_line`,
    /// bytes, AND `ordinal_within_span`, the key `take_last_spell` just freed.
    ///
    /// m2-shell correction: reuse the original ordinal, never fresh-allocate. The
    /// key was freed by the take, so re-emit cannot collide; and a fresh (higher)
    /// ordinal would REORDER the spell past any co-located sibling that shares its
    /// `(first_line, start_byte)` (e.g. a `push_same_is_true_*` static + ability
    /// from one line). Original-ordinal re-emit is position- and slot-preserving.
    ///
    /// Takes an `OracleNodeIr`, not an `AbilityDefinition`: the sole remaining
    /// caller, `raise_last_spell_min_x`, changes one field in place and must
    /// return the shape it took — lowering an IR-native node just to reach a root
    /// field would quietly convert the item back to pre-lowered.
    ///
    /// It had a second caller until Plan 05b T10f: the cross-line "instead" fold
    /// popped the base spell, nested it under a new definition, and re-emitted
    /// pre-lowered at the base's span. That fold is now
    /// `DocumentRelationIr::SelfReplacementOverride` (CR 614.15) — both paragraphs
    /// stay emitted and lowering binds them by id — so nothing pops-and-rebuilds
    /// here any more. `pop_last_spell`, the wrapper that served only that fold,
    /// went with it; `take_last_spell` itself is still live beneath this method.
    fn reemit_node(
        &mut self,
        source: &OracleUnitSource,
        node: OracleNodeIr,
        history: Vec<crate::parser::oracle_ir::history_provenance::HistoryProvenance>,
    ) {
        let old_id = source.id().item;
        let span = source.span().clone();
        let fragment = source.fragment();
        let slot = self.builder.begin_item(span, fragment);
        let new_id = self
            .builder
            .emit(slot, node)
            .expect("re-emitting at the just-freed original key cannot collide");
        self.builder.set_ability_history(new_id, history);
        if let Some(observer) = self.observer.as_deref_mut() {
            if let Some(event) = observer
                .events
                .iter_mut()
                .find(|event| event.item_id == old_id)
            {
                event.item_id = new_id;
            }
        }
    }

    /// CR 601.2b: raise the floor on the last emitted spell's announced X, for a
    /// standalone "X can't be 0." annotation paragraph.
    ///
    /// The typed replacement for a general `mutate_last_spell(f)` closure
    /// mutator. Both of that mutator's callers did exactly this one thing, and
    /// its `impl FnOnce(&mut AbilityDefinition)` signature could only be honored
    /// by lowering the node — so it could not preserve an IR-native spell, and
    /// its cousin's single-shape `let .. else { unreachable!() }` destructure of
    /// the pre-lowered variant would have panicked outright the moment a
    /// converted producer emitted before a mutating line. A named operation over
    /// `OracleNodeIr::spell_min_x_mut` cannot express either failure.
    ///
    /// A no-op when no spell has been emitted (mirrors `abilities.last_mut()`
    /// returning `None`). `take_last_spell` pops the emission-ordered spell
    /// stack, which equals `abilities.last_mut()` regardless of
    /// triggers/statics emitted in between.
    fn raise_last_spell_min_x(&mut self, min_x_value: u32) {
        let Some(item) = self.builder.take_last_spell() else {
            return;
        };
        let OracleItemIr {
            source,
            mut node,
            ability_history,
            ..
        } = item;
        let floor = node.spell_min_x_mut().expect(
            "`spells_emitted` holds only spell nodes, and all three spell shapes carry an X floor",
        );
        *floor = (*floor).max(min_x_value);
        self.reemit_node(&source, node, ability_history);
    }

    /// Seal parse-time provenance after all retention/deduplication decisions.
    /// Cross-line dedup keeps the surviving earlier origin. Post-seal swallow
    /// findings still receive line/span/item provenance via `stamp_provenance`.
    fn finish(
        mut self,
        oracle_text: &str,
        card_name: &str,
        mut diagnostics: Vec<OracleDiagnostic>,
    ) -> OracleDocIr {
        self.close_diagnostic_run(diagnostics.len());
        debug_assert!(
            diagnostics.is_empty()
                || self
                    .diagnostic_runs
                    .first()
                    .is_some_and(|run| run.start == 0)
        );
        for (index, run) in self.diagnostic_runs.iter().enumerate() {
            let end = self
                .diagnostic_runs
                .get(index + 1)
                .map_or(diagnostics.len(), |next| next.start);
            debug_assert!(run.start < end && end <= diagnostics.len());
            let start = run.start.min(diagnostics.len());
            let end = end.min(diagnostics.len()).max(start);
            for diagnostic in &mut diagnostics[start..end] {
                diagnostic.stamp_line(run.line);
            }
        }
        self.builder.finish(oracle_text, card_name, diagnostics)
    }
}

fn visibility_for_node(node: &OracleNodeIr) -> PayloadVisibility {
    match node {
        OracleNodeIr::Unsupported { .. } => PayloadVisibility::Unsupported,
        OracleNodeIr::PreLoweredTrigger(_) | OracleNodeIr::PreLoweredSpell(_) => {
            PayloadVisibility::AssembledOrPrelowered
        }
        OracleNodeIr::Trigger(TriggerNodeIr::Assembled { .. }) => {
            PayloadVisibility::AssembledOrPrelowered
        }
        OracleNodeIr::Spell(_)
        | OracleNodeIr::Trigger(TriggerNodeIr::Parsed(_))
        | OracleNodeIr::Static(_)
        | OracleNodeIr::Replacement(_)
        | OracleNodeIr::Keyword(_)
        | OracleNodeIr::Modal(_)
        | OracleNodeIr::AdditionalCost(_)
        | OracleNodeIr::CastingRestriction(_)
        | OracleNodeIr::CastingOption(_)
        | OracleNodeIr::SolveCondition(_)
        | OracleNodeIr::StriveCost(_)
        | OracleNodeIr::RelationSynthesis(_) => PayloadVisibility::NativeIr,
    }
}

/// Attaches a following die-result table to every terminal die-roll trigger
/// produced from one printed line. Compound triggers share that line's table.
///
/// CR 706.3b: A die result table belongs to the die roll it follows. Leave the
/// scanner at `start_line` when no trigger owns a terminal die roll so ordinary
/// dispatch can retain the following lines.
fn attach_trigger_die_result_branches(
    triggers: &mut [TriggerIr],
    lines: &[&str],
    start_line: usize,
) -> usize {
    let Some(roll_chain) = triggers.iter().find_map(TriggerIr::terminal_roll_die_chain) else {
        return start_line;
    };
    let pending_tracked_set = pending_tracked_set_before_roll(&roll_chain.clauses, true);

    // CR 608.2c + CR 608.2k + CR 706.3b: a trigger-owned results table is part
    // of the triggered ability, so its rows keep both the event-source anaphor
    // binding and any pre-roll pending tracked-set provenance.
    let (branches, next_line) = parse_die_result_branches_ir(
        lines,
        start_line,
        AbilityKind::Spell,
        SpellAnaphorBinding::EventSource,
        pending_tracked_set,
    );
    for trigger in triggers
        .iter_mut()
        .filter(|trigger| trigger.has_terminal_roll_die())
    {
        trigger.die_results = branches.clone();
    }
    next_line
}

/// Attaches an immediately following die-result table to the die roll of one
/// ability, whatever kind of ability it is (an activated ability, a loyalty
/// ability or a spell paragraph), and returns the line the scanner resumes at.
///
/// CR 706.3b: The die roll, any later instructions that depend on its result and
/// the results table are all part of one ability, even when further instructions
/// remain in that ability's chain. When the ability has no roll awaiting a table,
/// or the next line is not a row, nothing is consumed and `start_line` is
/// returned, so ordinary dispatch keeps the following lines (a roll with no table
/// is CR 706.4's own case). The collector is the one every table site shares.
fn attach_following_die_result_table(
    ir: &mut AbilityIr,
    lines: &[&str],
    start_line: usize,
) -> usize {
    if !ir.has_result_table_roll_die() {
        return start_line;
    }

    let pending_tracked_set = pending_tracked_set_before_roll(&ir.body.clauses, false);
    let (branches, next_line) = parse_die_result_branches_ir(
        lines,
        start_line,
        AbilityKind::Spell,
        SpellAnaphorBinding::ParentTarget,
        pending_tracked_set,
    );
    if branches.is_empty() {
        return start_line;
    }
    ir.die_results = branches;
    next_line
}

/// Produce an `OracleDocIr` from Oracle text — the IR-production half of the
/// parse/lower split (Phase 49, Plan 03).
///
/// Contains all pre-processing (saga, class, leveler, modal, spacecraft, strive)
/// and the full per-line dispatch loop. Parsed items are wrapped in `OracleItemIr`
/// variants. Pre-processors and complex dispatch paths use `PreLowered*` variants
/// carrying already-assembled engine types; future phases will incrementally
/// migrate these to proper IR types.
#[cfg_attr(not(test), allow(dead_code))] // Test-facing two-layer IR facade; production uses the shared pipeline below.
pub(crate) fn parse_oracle_ir(
    oracle_text: &str,
    card_name: &str,
    mtgjson_keyword_names: &[String],
    types: &[String],
    subtypes: &[String],
) -> OracleDocIr {
    let (normalized, refusals) = normalize_card_name_refs_reporting(oracle_text, card_name);
    let mut ir = parse_normalized_oracle_ir(
        oracle_text,
        &normalized,
        card_name,
        mtgjson_keyword_names,
        types,
        subtypes,
        None,
    );
    ir.granter_name_refusals = refusals;
    ir
}

/// The generic replacement priority cannot reconstruct the target ownership of
/// these one-shot spell forms. Every other one-shot effect must fall through to
/// that priority, which preserves its established chains and replacement
/// lowering.
///
/// A resolution-time chosen-source one-shot line (Harm's Way: "the next N
/// damage that a source of your choice would deal … instead") contains "would
/// deal … instead", which Priority 8's generic `DamageDone` stub would claim;
/// the stub carries neither the CR 609.7a source choice nor the declared
/// redirect slot.
fn oneshot_damage_replacement_requires_direct_spell_route(effect: &Effect) -> bool {
    match effect {
        Effect::CreateDamageReplacement {
            redirect_to: Some(DamageRedirectTarget::DamageSourceController),
            ..
        } => true,
        Effect::CreateDamageReplacement {
            source_filter: Some(TargetFilter::ChosenDamageSource { .. }),
            ..
        } => true,
        Effect::PreventDamage {
            damage_source_filter: Some(filter),
            ..
        } => crate::types::ability::is_oneshot_target_source_prevent_shape(filter),
        _ => false,
    }
}

/// Parse one spell line as a spell ability, handing its chain parse the
/// resolved-root proof `root` ([`ResolvedChainRoot`]). The proof is cleared
/// afterwards even when the parse never reached a chain body, because the
/// pipeline reuses `ctx` for later lines.
fn parse_spell_line_ir(text: &str, ctx: &mut ParseContext, root: ResolvedChainRoot) -> AbilityIr {
    ctx.resolved_chain_root = root;
    let ir = parse_ability_ir_with_context(text, AbilityKind::Spell, ctx);
    ctx.resolved_chain_root = ResolvedChainRoot::Unproven;
    ir
}

fn parse_normalized_oracle_ir(
    original_oracle_text: &str,
    normalized_oracle_text: &str,
    card_name: &str,
    mtgjson_keyword_names: &[String],
    types: &[String],
    subtypes: &[String],
    observer: Option<&mut ParseObserver>,
) -> OracleDocIr {
    let is_spell = types.iter().any(|t| t == "Instant" || t == "Sorcery");

    let mut result = ParsedAbilities {
        abilities: Vec::new(),
        triggers: Vec::new(),
        statics: Vec::new(),
        replacements: Vec::new(),
        extracted_keywords: Vec::new(),
        modal: None,
        additional_cost: None,
        casting_restrictions: Vec::new(),
        casting_options: Vec::new(),
        solve_condition: None,
        strive_cost: None,
        parse_warnings: Vec::new(),
    };

    let mut ctx = ParseContext {
        card_name: Some(card_name.to_string()),
        // CR 109.1 + CR 205.2: publish the card's printed core types once, here,
        // so a keyword action whose CR expansion is conditioned on them
        // (`support N`, CR 701.41a) can read the answer instead of inferring it.
        source_core_types: types
            .iter()
            .filter_map(|t| t.parse::<crate::types::card_type::CoreType>().ok())
            .collect(),
        ..Default::default()
    };

    // CR 303.4 + CR 702.103: When the card being parsed is an Aura or has the
    // Bestow keyword, it can be attached to a permanent. A "that creature"
    // anaphor inside such a card's ability body (e.g. Springheart Nantuko's
    // landfall "create a token that's a copy of that creature") refers to the
    // enchanted host, not a chosen target. Expose the typed host self-reference
    // so the token-copy parser can remap a generic-parser `ParentTarget` to
    // `TargetFilter::AttachedTo`. Left `None` for non-Aura cards so
    // `ParentTarget` keeps its chosen-target meaning (Twinflame Strike).
    if subtypes.iter().any(|s| s.eq_ignore_ascii_case("Aura"))
        || mtgjson_keyword_names
            .iter()
            .any(|k| k.eq_ignore_ascii_case("bestow"))
    {
        ctx.host_self_reference = Some(crate::types::ability::TargetFilter::AttachedTo);
    }
    // CR 608.2c: a card's spell line is proven to be its spell's resolved root,
    // with its printed targets and nothing the cast adds below it, only when
    // the card's spell is not rewritten at cast:
    // - fuse (CR 702.102d): the right half follows the left half;
    // - splice (CR 702.47a): the card's text is added to another spell;
    // - gift on an instant or sorcery card (CR 702.174j: the gift effect happens
    //   first): the engine wraps the card's first ability, a spell or an
    //   activated ability (triggers are kept apart in `face.triggers`), under a
    //   `GiftDelivery` root (`synthesize_gift`, an engine behaviour rather than
    //   a rule). A card with a permanent card type gets a separate entry trigger
    //   instead (CR 702.174b), so its spell line is not rewritten by the gift.
    //   The engine keys on the router-typed gift keyword; this read stays
    //   conservative and also counts an untyped printed gift line ("Gift an
    //   Octopus", "Gift a Rhystic Study") as a gift card from its MTGJSON name,
    //   so a gift card is read from either source;
    // - overload (CR 702.96b): the overloaded spell requires no targets;
    // - awaken (CR 702.113a): the awaken spell ability is appended below it;
    // - an Arcane spell (CR 702.47b): the spliced text is appended below it.
    //   The engine splices only onto a spell sharing the splice card's subtype
    //   (`eligible_splice_cards`), and Arcane is the only subtype a printed
    //   splice names; the "instant or sorcery" and "Anything" qualities are not
    //   subtypes, so the engine offers them no host. Supporting them would make
    //   every instant and sorcery a host;
    // - any second non-keyword line: a second spell paragraph is appended
    //   below the first by the engine (`combined_spell_ability_def`), with any
    //   condition of its own; a static or triggered line is declined with it,
    //   conservatively, because the parser does not classify it here.
    // The keywords are read from the card's own printed keyword lines, typed by
    // the strict keyword router: a split card's halves reach this parser without
    // their MTGJSON keyword names, but each half prints its "Fuse" line.
    let printed_keyword_lines: Vec<Option<Keyword>> = normalized_oracle_text
        .split('\n')
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            let lower = strip_reminder_text(line).trim().to_lowercase();
            super::oracle_keyword::parse_router_keyword_fragment(&lower)
        })
        .collect();
    let gift_card = mtgjson_keyword_names
        .iter()
        .any(|name| name.eq_ignore_ascii_case("gift"))
        || printed_keyword_lines
            .iter()
            .flatten()
            .any(|keyword| matches!(keyword, Keyword::Gift(_)));
    let rewritten_at_cast = gift_card
        || printed_keyword_lines.iter().flatten().any(|keyword| {
            matches!(
                keyword,
                Keyword::Fuse
                    | Keyword::Splice { .. }
                    | Keyword::Overload(_)
                    | Keyword::Awaken { .. }
            )
        });
    let splice_host = subtypes.iter().any(|s| s.eq_ignore_ascii_case("Arcane"));
    let other_lines = printed_keyword_lines
        .iter()
        .filter(|line| line.is_none())
        .count()
        > 1;
    let card_spell_root = if rewritten_at_cast || splice_host || other_lines {
        ResolvedChainRoot::Unproven
    } else {
        ResolvedChainRoot::Proven
    };
    // For instants/sorceries with gift, the engine wraps the first spell ability
    // under a `GiftDelivery` root (`synthesize_gift`; CR 702.174j), so the spell
    // ability is not a resolved root. For permanents with gift, the engine creates
    // an ETB trigger for the gift (CR 702.174b), so the permanent's activated
    // abilities (like Equip) remain resolved roots. The `activated_chain_root`
    // is only Unproven for instants/sorceries with gift.
    ctx.activated_chain_root = if gift_card && ctx.source_is_instant_or_sorcery() {
        ResolvedChainRoot::Unproven
    } else {
        ResolvedChainRoot::Proven
    };

    // CR 201.4b: A card's Oracle text uses its name to refer to itself.
    // Normalize self-references to `~` once, at the single parser entry point,
    // so every downstream block parser (saga, class, leveler, modal, trigger,
    // static, effect, replacement, spacecraft) receives already-normalized
    // text. The `pub fn` wrappers retained for test-facing API re-invoke
    // `normalize_card_name_refs` on this pre-normalized text; strategies 1-4
    // find nothing to replace and strategy 5 is short-circuited by its
    // `!result.contains('~')` guard, making re-entry an idempotent no-op.
    // allow-noncombinator: structural physical-line framing for source anchors, not Oracle phrase dispatch.
    let source_lines: Vec<&str> = normalized_oracle_text.split('\n').collect();
    let document_view = mask_multiline_reminder_text(normalized_oracle_text);
    // allow-noncombinator: structural physical-line framing of the byte-preserving parser view.
    let lines: Vec<&str> = document_view.split('\n').collect();

    // u4-c2 source-order emission: the document builder, wrapped in the emitter
    // that owns the single per-line ordinal authority. Every non-Class emission —
    // preprocessors and the dispatch loop — routes through it, in printed source
    // order. `result` is retained ONLY as the holder for the four order-agnostic
    // SINGLETON fields (additional_cost / solve_condition / strive_cost / modal),
    // which need mid-loop read-back/merge/dedup; its VECTOR fields stay empty and
    // are emitted through the builder instead. The singletons are emitted post-loop
    // at their captured source line.
    let mut emitter = DocEmitter::new(&source_lines, observer);
    let mut document_relations = Vec::new();
    let mut additional_cost_line: Option<usize> = None;
    let mut solve_condition_line: Option<usize> = None;
    let mut strive_cost_line: Option<usize> = None;
    let mut modal_line: Option<usize> = None;

    // CR 717: Class cards are a preprocessor like any other — they emit through
    // `DocEmitter` at their printed source line. HOISTED above the
    // saga/attraction/level/spacecraft pre-loop blocks so the early return can
    // never drop a pre-emitted builder item: the emitter is provably empty here.
    //
    // `parse_class_oracle_text` returns items already in printed source order, so
    // no sort is needed — the builder keys them by span anyway. Emission is via the
    // `emit_at` primitive rather than the typed `*_at` helpers because this branch
    // returns immediately: the `last_trigger`/`last_static` mirrors those helpers
    // maintain exist solely for the dispatch loop's mid-loop readers, and no
    // dispatch loop runs on a Class card.
    if subtypes.iter().any(|s| s == "Class") {
        for (line, node) in parse_class_oracle_text(&lines, card_name, mtgjson_keyword_names) {
            emitter.emit_at(line, node, OuterRoute::Class);
        }
        // `oracle_text` (the ORIGINAL, un-normalized text), not `oracle_text_owned`
        // — matching the main path's `finish` below. `OracleDocIr.source_text` is
        // the swallow audit's input, so normalizing it here would change which
        // clauses the audit sees.
        let doc = emitter.finish(
            original_oracle_text,
            card_name,
            std::mem::take(&mut ctx.diagnostics),
        );
        return finalize_document_relations(doc, types);
    }

    // CR 715 / CR 718: Pre-parse Saga chapters and Attraction visit lines, emitting
    // each at its printed source line (multi-numeral chapters share a line and get
    // ascending ordinals from the single authority in numeral order — CR 715.2c).
    let mut preparsed_consumed = if subtypes.iter().any(|s| s == "Saga") {
        let (chapter_triggers, (etb_line, etb_replacement), consumed) =
            parse_saga_chapters(&lines, card_name);
        for (line, trigger) in chapter_triggers {
            // `lines[line]` is the printed chapter line the preprocessor
            // consumed — provenance only. A multi-numeral line (CR 715.2c)
            // yields several triggers that legitimately share it.
            //
            // The identity path is what preserves the CR 715 `description`:
            // the preprocessor stamps `"Chapter {n}"`, NOT the printed line,
            // and `lower_trigger_node_ir` never runs the `lower_trigger_ir`
            // overwrite that would replace it with `source_text`.
            emitter.trigger_ir_at_route(
                line,
                TriggerNodeIr::from_definition_with_history(
                    source_lines[line],
                    trigger.value,
                    trigger.history,
                ),
                OuterRoute::Saga,
            );
        }
        emitter.replacement_ir_at_route(etb_line, etb_replacement, OuterRoute::Saga);
        consumed
    } else {
        std::collections::HashSet::new()
    };
    if subtypes
        .iter()
        .any(|s| s.eq_ignore_ascii_case("Attraction"))
    {
        let (visit_triggers, consumed) = parse_attraction_visit_triggers(&lines, card_name);
        for (line, trigger) in visit_triggers {
            // Mirror of the Saga emission above, and the reason both are
            // identity-lowered: the CR 718 visit trigger leaves `description`
            // at `None`, the exact opposite of Saga's `"Chapter {n}"` stamp.
            // Routing either through `lower_trigger_ir` would overwrite one and
            // invent the other from `source_text`.
            emitter.trigger_ir_at_route(
                line,
                TriggerNodeIr::from_definition_with_history(
                    lines[line],
                    trigger.value,
                    trigger.history,
                ),
                OuterRoute::Attraction,
            );
        }
        preparsed_consumed.extend(consumed);
    }

    // CR 711: Pre-parse leveler LEVEL blocks into counter-gated static abilities,
    // each emitted at its own source span (block-summary statics span
    // header..=max(mod_lines) via `emit_span`).
    let (level_statics, level_consumed, level_ability_lines) =
        parse_level_blocks(&lines, card_name);
    // Keeps `emit_span` rather than routing through `static_ir_at`: the
    // `first..=last` range is load-bearing, and `static_ir_at` would also write
    // the `last_static` peek mirror, which the leveler deliberately does not.
    for (ir, first_line, last_line) in level_statics {
        emitter.emit_span(
            first_line,
            last_line,
            OracleNodeIr::Static(ir),
            OuterRoute::Leveler,
        );
    }
    // CR 711.2a + CR 711.2b: Re-parse ability lines found within LEVEL blocks through
    // the normal trigger/activated/static pipeline, then attach the level counter condition.
    for (ability_text, level_condition, level_line) in &level_ability_lines {
        emitter.begin_diagnostic_unit(*level_line, ctx.diagnostics.len());
        let (minimum, maximum) = match level_condition {
            StaticCondition::HasCounters {
                minimum, maximum, ..
            } => (*minimum, *maximum),
            _ => continue,
        };

        // CR 711.2a + CR 711.2b: Activated abilities within LEVEL blocks get a LevelCounterRange restriction.
        if let Some(colon_pos) = find_activated_colon(ability_text) {
            let cost_text = ability_text[..colon_pos].trim();
            let effect_text = ability_text[colon_pos + 1..].trim();
            let (effect_text, constraints) = strip_activated_constraints(effect_text);
            let normalized_cost_text = normalize_self_refs_for_static(cost_text, card_name);
            let cost = parse_activation_cost(&normalized_cost_text);

            ctx.subject = None;
            ctx.actor = None;
            // The self-ref-normalized retry, and the one place in this tranche
            // where the *decision* is made on a LOWERED definition while the
            // *retained artifact* must stay an IR.
            //
            // It cannot be expressed by lowering, mutating and re-wrapping:
            // `AbilityIr` has no `from_definition` and an `AbilityDefinition`
            // cannot be un-lowered into an `EffectChainIr`. So both candidates
            // are parsed as IR and each is lowered purely to *ask* the question,
            // while whichever IR won is what gets emitted.
            //
            // The root and nested entries share lowering machinery, with one
            // intentional damage-target permission difference:
            //
            // 1. `parse_effect_chain_with_context` withholds parent-target
            //    population permission, while `parse_ability_ir_with_context`
            //    enters an ability root that can authorize it. Converting a
            //    caller can change that binding; the entries otherwise share
            //    the WithContext recognizers and `lower_ability_ir` pipeline.
            // 2. The `ctx` sequencing is preserved exactly. The retry's parse
            //    receives the SAME, already-mutated `ctx` as the first parse —
            //    not a fresh one — and interposing the lowering between the two
            //    parses cannot perturb that, because `lower_ability_ir` takes no
            //    `ParseContext` and nothing under `oracle_effect/` carries
            //    interior mutability.
            // 3. The predicate is invariant under the envelope: `has_unimplemented`
            //    reads `effect`, `sub_ability`, `else_ability`, and the nested
            //    definitions carried inside the wrapper effects it enumerates
            //    (`CreateDelayedTrigger`, `RollDie` results, the coin-flip
            //    branches) — every one of them a CR 608.2 resolution-tree field.
            //    The shell stamps NONE of them: it writes cost, cost_reduction,
            //    activation restrictions and the other CR 602.1 envelope fields
            //    only. Once that envelope is complete, the linked-paid-cast
            //    mana-composition fence can additionally refuse unsupported
            //    inline work; the pre-shell trial has no activation cost and
            //    deliberately does not classify that composition yet.
            //
            // Cost: one extra lowering per LEVEL-block activated line (two or
            // three rather than one or two). It is intrinsic, not laziness — the
            // predicate's lowered value is *pre*-shell and the emitted one is
            // *post*-shell, so they are different values and neither can be
            // reused as the other. The path runs only on LEVEL blocks.
            let mut ir =
                parse_ability_ir_with_context(&effect_text, AbilityKind::Activated, &mut ctx);
            if has_unimplemented(&lower_ability_ir(&ir)) {
                let normalized_effect = normalize_self_refs_for_static(&effect_text, card_name);
                if normalized_effect != effect_text {
                    let alt = parse_ability_ir_with_context(
                        &normalized_effect,
                        AbilityKind::Activated,
                        &mut ctx,
                    );
                    if !has_unimplemented(&lower_ability_ir(&alt)) {
                        ir = alt;
                    }
                }
            }
            // CR 602.1a: the activation cost, everything before the colon. The
            // self-ref normalization it is parsed from happens before the colon
            // split and stays there.
            ir.shell.cost = Some(cost);
            // The full printed ability line, not the post-colon effect text.
            ir.shell.description = Some(ability_text.to_string());
            // CR 602.1b: the activation instructions, composed in this site's own
            // order — the parsed constraints LEAD and the implicit level gate
            // trails. The original wrote `=` rather than `extend`, and the two
            // agree here: `rg activation_restrictions
            // crates/phase-parser/src/parser/oracle_effect/` hits only
            // `apply_ability_shell_envelope` itself, so nothing reachable from
            // `lower_ability_ir` writes the root's restrictions and the field is
            // empty when the shell runs.
            let mut activation_restrictions = constraints.restrictions;
            // CR 711.2a + CR 711.2b: the abilities printed in a level striation
            // function only while the creature's level counters are in that
            // striation's range.
            activation_restrictions
                .push(ActivationRestriction::LevelCounterRange { minimum, maximum });
            ir.shell.activation_restrictions = activation_restrictions;
            // CR 601.2f then CR 106.6 + CR 603.3, in this order — see `ShellStage`.
            ir.shell.stages = vec![
                ShellStage::ExtractCostReduction,
                ShellStage::ExtractManaSpendTrigger,
            ];
            emitter.ability_ir_at_route(*level_line, ir, OuterRoute::Leveler);
            continue;
        }

        // CR 711.2a + CR 711.2b: Triggered abilities within LEVEL blocks get a HasCounters condition.
        // (Static abilities are now parsed directly in oracle_level.rs with the level condition attached.)
        let trigger_condition = TriggerCondition::HasCounters {
            counters: crate::types::counter::CounterMatch::OfType(
                crate::types::counter::CounterType::Generic("level".to_string()),
            ),
            minimum,
            maximum,
        };
        // CR 707.9a: Thread the running trigger count as the base index so
        // any "and it has this ability" except clause inside a leveler trigger
        // body resolves to the correct printed-trigger slot.
        let mut triggers = parse_trigger_lines_at_index(
            ability_text,
            card_name,
            Some(PrintedTriggerIndex::placeholder()),
            &mut ctx,
        );
        for trigger in &mut triggers {
            trigger.condition = Some(match trigger.condition.take() {
                // CR 711.2a + CR 711.2b + CR 603.4: a level-gated trigger's
                // level-counter range is an additional gate; it must compose
                // with any printed intervening-if condition instead of
                // replacing it.
                Some(existing) => TriggerCondition::And {
                    conditions: vec![existing, trigger_condition.clone()],
                },
                None => trigger_condition.clone(),
            });
        }
        for trigger in triggers {
            // The CR 711.2a/711.2b level graft above stays exactly where it is,
            // operating on the LOWERED definition. That is deliberate: moving it
            // pre-lowering would compose `And[gate, ..]` against an already-
            // composed intervening-if and yield `And[And[gate, x], y]` where the
            // post-lowering graft yields the flat `And[gate, x, y]`, and
            // `trigger_condition_source_zones` would additionally start deriving
            // `trigger_zones` from the level gate. Identity lowering keeps both.
            emitter.trigger_ir_at_route(
                *level_line,
                TriggerNodeIr::from_definition(ability_text, trigger),
                OuterRoute::Leveler,
            );
        }
    }

    // CR 702.184b + CR 722.2a: Pre-parse a station card's "N+ | body" threshold
    // lines into charge-counter-gated statics / triggers / activated abilities.
    // A station card is one with the Station keyword, whatever its subtype
    // (Spacecraft or Planet); the `N+ |` notation alone is not enough, since d20
    // result tables print it too. The creature-shift at the highest symbol
    // (CR 722.2b) is synthesized post-parse in `database::synthesis::synthesize_station`
    // where `face.power` / `face.toughness` are available for the base P/T.
    let station_card = mtgjson_keyword_names
        .iter()
        .any(|name| name.eq_ignore_ascii_case("station"))
        || printed_keyword_lines
            .iter()
            .flatten()
            .any(|keyword| matches!(keyword, Keyword::Station));
    let spacecraft_consumed = if station_card {
        // CR 707.9a: Pass the running trigger count so any "has this ability"
        // retain modification inside a station threshold trigger body
        // resolves to the correct printed-trigger slot.
        let (sc_statics, sc_triggers, sc_abilities, consumed) =
            parse_spacecraft_threshold_lines(&lines, card_name, PrintedTriggerIndex::placeholder());
        for (line, ir) in sc_statics {
            emitter.static_ir_at_route(line, ir, OuterRoute::Spacecraft);
        }
        for (line, trigger) in sc_triggers {
            // CR 702.184b + CR 722.2a station gate, same shape as the leveler
            // graft above: the condition is stamped inside the preprocessor on
            // the lowered definition, so identity lowering is what keeps it.
            emitter.trigger_ir_at_route(
                line,
                TriggerNodeIr::from_definition(lines[line], trigger),
                OuterRoute::Spacecraft,
            );
        }
        for (line, mut lowered) in sc_abilities {
            let transport =
                crate::parser::oracle_ir::history_provenance::HistoryTransport::from_lowered(
                    &lowered.value,
                    lowered.history,
                );
            extract_cost_reduction_from_chain(&mut lowered.value);
            extract_mana_spend_trigger_from_chain(&mut lowered.value);
            emitter.ability_with_provenance_at_route(
                line,
                transport.finish(lowered.value),
                OuterRoute::Spacecraft,
            );
        }
        consumed
            .into_iter()
            .collect::<std::collections::HashSet<_>>()
    } else {
        std::collections::HashSet::new()
    };

    // CR 207.2c + CR 601.2f: Pre-parse Strive ability word cost before main loop.
    // Strive lines have the form: "Strive — This spell costs {X} more to cast for each
    // target beyond the first." — extract the per-target surcharge cost. Captured as
    // a loop-local singleton (emitted post-loop at its source line).
    for (idx, raw) in lines.iter().enumerate() {
        if let Some(cost) = parse_strive_cost_line(raw) {
            result.strive_cost = Some(cost);
            strive_cost_line = Some(idx);
            break;
        }
    }

    let mut i = 0;

    while i < lines.len() {
        emitter.begin_diagnostic_unit(i, ctx.diagnostics.len());
        // CR 711: Skip lines already consumed by the leveler pre-parser.
        if level_consumed.contains(&i) {
            i += 1;
            continue;
        }
        // CR 715 / CR 718: Skip lines consumed by saga/attraction pre-parsers.
        if preparsed_consumed.contains(&i) {
            i += 1;
            continue;
        }
        // CR 702.184a + CR 722: Skip Spacecraft threshold lines already consumed.
        if spacecraft_consumed.contains(&i) {
            i += 1;
            continue;
        }

        // u4-c2: the source line where THIS iteration's dispatch begins. Every item
        // emitted this iteration anchors here — not at `i`, which some multi-line
        // consumers advance mid-iteration (a 2-line ability's printed line is its
        // first line, the dispatch-start line, regardless of how many `i` consumes).
        let item_line = i;

        let raw_line = source_lines[i].trim();
        if raw_line.is_empty() {
            i += 1;
            continue;
        }

        // CR 207.2c: Ability words have no rules meaning. For the Increment-class
        // pattern (`<ability-word> (<body>)`) where the printed reminder text IS
        // the rules body — e.g., SOS Increment / Opus / Repartee / Converge —
        // extract the parenthesized body and dispatch it as if it were the line
        // itself. Without this, `strip_reminder_text` (next line) would erase
        // the entire body and leave only the bare ability-word name, producing
        // zero parsed abilities for these cards.
        let reminder_body_owned = extract_ability_word_reminder_body(raw_line);
        let raw_line: &str = reminder_body_owned.as_deref().unwrap_or(raw_line);
        let activation_timing_parenthetical_owned =
            preserve_activation_timing_parenthetical(raw_line);
        let raw_line: &str = activation_timing_parenthetical_owned
            .as_deref()
            .unwrap_or(raw_line);

        let dispatch_line =
            if reminder_body_owned.is_some() || activation_timing_parenthetical_owned.is_some() {
                raw_line
            } else {
                lines[i].trim()
            };
        // CR 601.3 + CR 113.6f: "(Cast only from your graveyard. Then exile it.)"
        // (Dark Tutor) is a face's only statement of its own cast-zone rule — its
        // spell type has no Comprehensive Rules entry — so it is read before
        // `strip_reminder_text` erases it. It lowers like Haakon's exclusive
        // permission below: the face's own permission plus its zone restriction.
        if let Some((permission, restriction)) =
            try_parse_parenthesized_own_cast_zone_rule(dispatch_line)
        {
            emitter.static_ir_at(
                item_line,
                StaticIr::from_definition(dispatch_line, permission),
            );
            emitter.casting_restriction_at(item_line, restriction);
            i += 1;
            continue;
        }
        let line = strip_reminder_text(dispatch_line);
        // CR 702.47a: A splice payment belongs to casting the host spell.
        // Preserve an unread declaration as one gap before parsing spell effects.
        if is_splice_declaration(&line) && parse_router_keyword_line(&line).is_none() {
            emitter.unsupported_at(item_line, line);
            i += 1;
            continue;
        }
        let ability_cant_be_copied = x_annotation_marks_ability_uncopyable(&line);
        let min_x_value = x_annotation_min_value(&line);
        // Strip "X can't be 0." casting constraint suffix — annotation only, not an ability.
        let line = strip_x_cant_be_zero_suffix(&line);
        let line = if let Some((remaining, restriction)) = extract_spend_only_on_x_prefix(&line) {
            emitter.casting_restriction_at(item_line, restriction);
            remaining.to_string()
        } else {
            line
        };
        if line.is_empty() {
            if min_x_value > 0 {
                emitter.raise_last_spell_min_x(min_x_value);
            }
            // Priority 14: entirely parenthesized reminder text or standalone restriction line
            i += 1;
            continue;
        }

        let lower = line.to_lowercase();

        // Un-card Gotcha (no CR entry): `Gotcha — If an opponent <behavior>, you may
        // say "Gotcha!" When you do, <effect>.` is one printed trigger — recognized
        // before the generic classifiers so the quoted "Gotcha!" is never read as
        // a clause of its own.
        if let Some((condition, effect_text)) = super::oracle_un::split_gotcha_line(&line, &lower) {
            ctx.subject = None;
            ctx.actor = None;
            let lowered = parse_effect_chain_with_context_and_provenance(
                effect_text.trim(),
                AbilityKind::Spell,
                &mut ctx,
            );
            let trigger = super::oracle_un::gotcha_trigger(condition, lowered.value, &line);
            emitter.trigger_ir_at(
                item_line,
                TriggerNodeIr::from_definition_with_history(&line, trigger, lowered.history),
            );
            i += 1;
            continue;
        }

        // Priority 8b (early): "As an additional cost to cast this spell" — must
        // precede static-pattern classifiers (Priority 7) that match embedded
        // "This spell costs {N} less..." tails on combined lines (Rottenmouth
        // Viper class). Defiler cycle lines share the prefix but route at
        // Priority 6c-defiler instead.
        //
        // CR 207.2c + CR 207.2d: a leading ability word or flavor word
        // ("Fallen Warrior —") has no rules meaning; `additional_cost_line_text`
        // reads the cost after it, and the Defiler exclusion applies to that text.
        if let Some((cost_text, cost_text_lower)) = additional_cost_line_text(&line)
            .map(|text| (text, text.to_lowercase()))
            .filter(|(_, text_lower)| !is_defiler_cost_pattern(text_lower))
        {
            let (cost_line, trailing_reduction) =
                split_additional_cost_trailing_spell_reduction(cost_text, &cost_text_lower);
            let (cost_line, trailing_trigger) =
                split_additional_cost_when_you_do(cost_line, &cost_line.to_lowercase());
            let cost_lower = cost_line.to_lowercase();
            result.additional_cost = parse_additional_cost_line(&cost_lower, cost_line);
            ctx.printed_optional_behold_filter = match &mut result.additional_cost {
                Some(AdditionalCost::Optional {
                    cost:
                        AbilityCost::Behold {
                            filter,
                            action: crate::types::ability::BeholdCostAction::ChooseOrReveal,
                            ..
                        },
                    printed_additional_cost_ordinal,
                    ..
                }) => {
                    // The spell face exports one printed additional-cost slot.
                    *printed_additional_cost_ordinal = Some(0);
                    Some(filter.clone())
                }
                Some(AdditionalCost::Optional { .. })
                | Some(AdditionalCost::Kicker { .. })
                | Some(AdditionalCost::Choice(_))
                | Some(AdditionalCost::Required(_))
                | None => None,
            };
            if let Some(tail) = trailing_trigger {
                let trigger = match &mut result.additional_cost {
                    Some(AdditionalCost::Optional {
                        cost: AbilityCost::Sacrifice(cost),
                        printed_additional_cost_ordinal,
                        ..
                    }) => {
                        // A spell face currently exports one printed additional-cost slot.
                        let ordinal = 0;
                        parse_additional_cost_copy_trigger(tail, cost, ordinal).inspect(|_| {
                            *printed_additional_cost_ordinal = Some(ordinal);
                        })
                    }
                    Some(AdditionalCost::Optional { .. })
                    | Some(AdditionalCost::Kicker { .. })
                    | Some(AdditionalCost::Choice(_))
                    | Some(AdditionalCost::Required(_))
                    | None => None,
                };
                if let Some(trigger) = trigger {
                    emitter.trigger_ir_at(item_line, TriggerNodeIr::from_definition(tail, trigger));
                } else {
                    // CR 601.2h + CR 601.2i: report the post-payment trigger
                    // separately from the spell's resolving instructions.
                    ctx.diagnostics.push(OracleDiagnostic::swallowed_clause(
                        "AdditionalCostFollowUp",
                        tail,
                        None,
                    ));
                }
            }

            if result.additional_cost.is_some() {
                additional_cost_line.get_or_insert(item_line);
            }
            if let Some(reduction_text) = trailing_reduction {
                let defs = parse_static_line_multi(reduction_text);
                // CR 601.2f + CR 608.2c: a reduction linked to this spell's additional cost
                // counts what that cost did "this way". `PreviousEffectAmount` is the
                // look-back at the preceding instruction of a resolving ability; while the
                // spell is being cast no instruction has been followed, so it cannot be the
                // count of counters removed to pay the cost (Hierophant Bio-Titan). Surface
                // the reduction instead of lowering a static that reads the wrong authority.
                if defs.is_empty()
                    || defs.iter().any(|def| {
                        matches!(
                            &def.mode,
                            StaticMode::ModifyCost {
                                dynamic_count: Some(QuantityRef::PreviousEffectAmount { .. }),
                                ..
                            }
                        )
                    })
                {
                    emitter.unsupported_ir_at(
                        item_line,
                        UnsupportedAbilityIr::new(
                            UnsupportedAbilityCategory::StaticStructure,
                            reduction_text,
                            reduction_text,
                        ),
                        min_x_value,
                    );
                } else {
                    for mut def in defs {
                        // CR 601.2b + CR 601.2f: a reduction that reads the optional
                        // additional cost applies only when that cost is declared. One that
                        // doesn't (Dargo's "sacrificed this turn" half) applies either way.
                        if reduction_reads_additional_cost(&def) {
                            def.condition = Some(match def.condition {
                                // CR 701.59c + CR 702.166a: the reduction's own gate already
                                // names the linked optional additional cost ("if evidence was
                                // collected"); wrapping it again would only duplicate the
                                // same conjunct.
                                None | Some(StaticCondition::AdditionalCostPaid) => {
                                    StaticCondition::AdditionalCostPaid
                                }
                                Some(existing) => StaticCondition::And {
                                    conditions: vec![existing, StaticCondition::AdditionalCostPaid],
                                },
                            });
                        }
                        emitter.static_ir_at(
                            item_line,
                            StaticIr::from_definition(reduction_text, def),
                        );
                    }
                }
            }
            i += 1;
            continue;
        }

        // Priority 0: Modal block (standard "Choose one —" + modes, or Spree + modes).
        // Must run before keyword extraction so "Spree" header + follow-on `+` lines
        // are consumed as a modal block, not swallowed as a keyword-only line.
        if let Some((block, next_i)) = parse_oracle_block(&lines, i) {
            let mut next_i = next_i;
            match lower_oracle_block_ir(block, card_name, ctx.host_self_reference.clone(), &mut ctx)
            {
                OracleBlockIr::Activated(ability) => {
                    emitter.ability_ir_at_route(item_line, ability, OuterRoute::Modal);
                }
                OracleBlockIr::Modal { choice, modes } => {
                    for mode in modes {
                        emitter.ability_ir_at_route(
                            mode.source_line
                                .expect("collected modal bullets have source lines"),
                            *mode.ability,
                            OuterRoute::Modal,
                        );
                    }
                    emitter.modal_at(item_line, choice);
                }
                OracleBlockIr::Triggered {
                    mut triggers,
                    inherited_diagnostics,
                } => {
                    emitter
                        .record_inherited_diagnostics(inherited_diagnostics, ctx.diagnostics.len());
                    // CR 706.3b: a triggered modal consumes its bullet modes
                    // before this boundary, so table rows follow `next_i`, not
                    // the trigger header. Retain them on the trigger IR until
                    // lowering can attach them to the chain that owns the roll.
                    next_i = attach_trigger_die_result_branches(&mut triggers, &lines, next_i);
                    for trigger in triggers {
                        emitter.trigger_ir_at_route(
                            item_line,
                            TriggerNodeIr::Parsed(Box::new(trigger)),
                            OuterRoute::Modal,
                        );
                    }
                }
                OracleBlockIr::AsEnters {
                    replacement,
                    children,
                } => {
                    emitter.replacement_ir_at_route(item_line, replacement, OuterRoute::Modal);
                    for (line, children) in children {
                        for child in children {
                            match child {
                                AnchorModeIr::Trigger(trigger) => emitter.trigger_ir_at_route(
                                    line,
                                    TriggerNodeIr::Parsed(trigger),
                                    OuterRoute::Modal,
                                ),
                                AnchorModeIr::Static(static_ir) => {
                                    emitter.static_ir_at_route(line, *static_ir, OuterRoute::Modal)
                                }
                                AnchorModeIr::Unsupported(ability) => {
                                    emitter.ability_ir_at_route(line, *ability, OuterRoute::Modal);
                                }
                            }
                        }
                    }
                }
            }
            i = next_i;
            continue;
        }

        // Priority 1: Semicolon-separated keyword lines (e.g., "Defender; reach").
        // Oracle text uses semicolons exclusively to separate keywords on a single line.
        // The colon guard prevents splitting activated ability lines like "{T}: Draw a card".
        if line.contains(';') && !line.contains(':') {
            let parts: Vec<&str> = line
                .split(';')
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .collect();
            // Consume-on-success: EVERY part must parse completely as keywords. The
            // permissive form accepted a part carrying a semantic clause ("cycling
            // {2} if you control an artifact"), consumed the whole line, and dropped
            // that clause with no keyword and no diagnostic.
            if parts.len() > 1 {
                let routed: Option<Vec<Vec<Keyword>>> = parts
                    .iter()
                    .map(|part| parse_router_keyword_list(part, mtgjson_keyword_names))
                    .collect();
                if let Some(routed) = routed {
                    for keyword in routed.into_iter().flatten() {
                        emitter.keyword_at_route(item_line, keyword, OuterRoute::SplitKeyword);
                    }
                    i += 1;
                    continue;
                }
            }
        }

        // Pre-keyword activated ability: "Equip {cost}" / "Equip — {cost}"
        // (but not "Equipped ...").
        // This must run before keyword-only extraction because MTGJSON keyword
        // names can match exact printed equip costs, but equip is an activated
        // ability and still needs the synthesized activation body.
        if lower_starts_with(&lower, "equip") && !lower_starts_with(&lower, "equipped") {
            if let Some(ability) = try_parse_equip(&line) {
                emitter.ability_ir_at_route(item_line, ability, OuterRoute::Activated);
                i += 1;
                continue;
            }
        }

        // CR 702.122 + CR 602.5b: Crew with a trailing "Activate only once each
        // turn." cadence sentence. Must run before the generic keyword-only
        // extraction below: that path would emit a bare `Crew N` and leave the cadence
        // sentence to be re-parsed as its own unit. This intercept models both in one
        // keyword. (Both surfaces are strict about the tail — `parse_crew_keyword` ends
        // in `all_consuming`, and priority 1b now routes through the strict list.)
        if lower_starts_with(&lower, "crew ") {
            if let Some(crew_kw) = parse_crew_keyword(&lower) {
                emitter.keyword_at(item_line, crew_kw);
                i += 1;
                continue;
            }
        }

        // Priority 1b: keyword-only line — extract any keywords for the union set
        // Guard: "{Keyword} abilities you activate cost {N} less" is a static ability,
        // not a keyword line. Don't let keyword extraction consume it.
        // Consume-on-success. This slot runs LONG before the strict routers at
        // priority 9 / 13, so whenever MTGJSON names the keyword — the common case —
        // it is THIS slot, not those, that decides the line. On the permissive
        // surface it consumed "Cycling {2} if you control an artifact" as a bare
        // Cycling and dropped the condition, which made the strict wiring downstream
        // unreachable for exactly the cards MTGJSON knows about. Only a completely
        // parsed keyword list may consume the line now; anything else falls through
        // and becomes an honest, exact-unit `Effect::Unimplemented`.
        let is_ability_cost_static = is_ability_activate_cost_static(&lower);
        if !is_ability_cost_static {
            if let Some(extracted) = parse_router_keyword_list(&line, mtgjson_keyword_names) {
                if let Some(cost) = parse_kicker_additional_cost_line(&line, &lower) {
                    merge_kicker_additional_cost(&mut result.additional_cost, cost);
                    additional_cost_line.get_or_insert(item_line);
                    emit_kicker_x_floor(&mut emitter, item_line, min_x_value);
                }
                for __item in extracted {
                    emitter.keyword_at(item_line, raise_suspend_x_floor(__item, min_x_value));
                }
                i += 1;
                continue;
            }
        }

        if let Some(gift) = super::oracle_keyword::parse_untyped_gift_declaration(&line) {
            emitter.keyword_at(item_line, gift);
            i += 1;
            continue;
        }

        // Normalize card self-references for static parsing (replace card name with ~).
        let static_line = normalize_self_refs_for_static(&line, card_name);
        let static_line_lower = static_line.to_lowercase();
        // CR 611.3a + CR 702: "As long as a creature card with <kw> is in a
        // graveyard, this creature has <kw>. The same is true for <keyword list>."
        // (Cairn Wanderer) — distribute the gated grant per keyword before the
        // chosen/every-type same-is-true arms (which gap the tail) or the generic
        // static path (which mis-tokenizes the keyword list) can claim the line.
        if push_graveyard_keyword_same_is_true_tail(
            &mut emitter,
            item_line,
            &static_line,
            &static_line_lower,
        ) {
            i += 1;
            continue;
        }
        if let Some(next_raw_line) = lines.get(i + 1).map(|next| next.trim()) {
            if !next_raw_line.is_empty() {
                let next_line = strip_x_cant_be_zero_suffix(&strip_reminder_text(next_raw_line));
                if !next_line.is_empty() {
                    let next_static_line = normalize_self_refs_for_static(&next_line, card_name);
                    let combined_static_line = format!("{static_line} {next_static_line}");
                    if let Some(static_def) =
                        try_parse_graveyard_keyword_static_with_continuation(&combined_static_line)
                    {
                        emitter.static_ir_at(
                            item_line,
                            StaticIr::from_definition(&combined_static_line, static_def),
                        );
                        i += 2;
                        continue;
                    }
                }
            }
        }

        // CR 604.3 + CR 604.3a + CR 105.2c: Some instants/sorceries carry
        // self color-defining characteristic-defining abilities (e.g.,
        // "~ is colorless.") that define the source's own color in all zones.
        // Intercept only this narrow class before spell-effect lowering.
        //
        // Intercept only that narrow class so we do not steal ordinary spell
        // instruction lines that happen to have static-like phrasing.
        if is_spell {
            let defs = parse_static_line_with_graveyard_keyword_continuation(
                &static_line,
                Some(raw_line),
                Some(card_name),
            );
            let is_self_color_cda = defs.len() == 1
                && defs[0].characteristic_defining
                && defs[0].affected == Some(TargetFilter::SelfRef)
                && defs[0].modifications.len() == 1
                && matches!(
                    defs[0].modifications[0],
                    ContinuousModification::SetColor { .. }
                );
            if is_self_color_cda {
                for __item in defs {
                    emitter
                        .static_ir_at(item_line, StaticIr::from_definition(&static_line, __item));
                }
                i += 1;
                continue;
            }
        }

        if lower == "start your engines!" || lower == "start your engines" {
            emitter.keyword_at(item_line, Keyword::StartYourEngines);
            i += 1;
            continue;
        }

        if is_speed_unlock_sentence(&lower) {
            let defs = parse_static_line_with_graveyard_keyword_continuation(
                &static_line,
                Some(raw_line),
                Some(card_name),
            );
            if !defs.is_empty() {
                for __item in defs {
                    emitter
                        .static_ir_at(item_line, StaticIr::from_definition(&static_line, __item));
                }
                i += 1;
                continue;
            }
        }

        // Priority 2: "Enchant {filter}" — skip (handled externally)
        if lower_starts_with(&lower, "enchant ") && !lower_starts_with(&lower, "enchanted ") {
            i += 1;
            continue;
        }

        if is_commander_permission_sentence(&line) {
            i += 1;
            continue;
        }

        if is_deck_construction_copy_limit_sentence(&line)
            || is_deck_construction_size_sentence(&line, card_name)
        {
            i += 1;
            continue;
        }

        if is_draft_matters_sentence(&line) {
            i += 1;
            continue;
        }

        // CR 702.6: Named equip variant — "<Flavor Name> — Equip {cost}"
        let tp = TextPair::new(&line, &lower);
        if let Some(idx) = tp.find(" \u{2014} equip").or_else(|| tp.find(" - equip")) {
            let equip_part = tp
                .split_at(idx)
                .1
                .original
                .trim_start_matches(" \u{2014} ")
                .trim_start_matches(" - ");
            if let Some(ability) = try_parse_equip(equip_part) {
                emitter.ability_ir_at_route(item_line, ability, OuterRoute::Activated);
                i += 1;
                continue;
            }
        }
        // Priority 11: Planeswalker loyalty abilities: +N:, −N:, 0:, [+N]:, [−N]:, [0]:
        if let Some(mut ability) = try_parse_loyalty_line(&line, &mut ctx) {
            i += 1;
            // CR 706.3b: a loyalty ability that rolls a die owns the results table
            // that follows it, exactly as any other activated ability does
            // (Comet, Stellar Pup's "[0]: Roll a six-sided die.").
            i = attach_following_die_result_table(&mut ability, &lines, i);
            emitter.ability_ir_at_route(item_line, ability, OuterRoute::Activated);
            continue;
        }

        if is_granted_static_line(&lower) {
            // B20: Handle compound "can't win/lose" lines by splitting
            if is_cant_win_lose_compound(&lower) {
                for clause in static_line.split(" and ") {
                    let trimmed = clause.trim().trim_end_matches('.');
                    if !trimmed.is_empty() {
                        let clause_dot = format!("{trimmed}.");
                        for __item in parse_static_line_with_graveyard_keyword_continuation(
                            &clause_dot,
                            None,
                            None,
                        ) {
                            emitter.static_ir_at(
                                item_line,
                                StaticIr::from_definition(&clause_dot, __item),
                            );
                        }
                    }
                }
                i += 1;
                continue;
            }
            // Compound detection (CR 602.5 can't-be-activated, cross-mode conjunctions,
            // life-total locks, etc.) is already owned by `parse_static_line_multi`,
            // which the wrapper below delegates to.
            let defs = parse_static_line_with_graveyard_keyword_continuation(
                &static_line,
                Some(raw_line),
                Some(card_name),
            );
            if !defs.is_empty() {
                for __item in defs {
                    emitter
                        .static_ir_at(item_line, StaticIr::from_definition(&static_line, __item));
                }
                i += 1;
                continue;
            }
        }

        // Priority 3b: Case "To solve — {condition}" line (CR 720.3a)
        if let Some(((), rest_original)) = nom_on_lower(&line, &lower, |i| {
            value((), alt((tag("to solve \u{2014} "), tag("to solve -- ")))).parse(i)
        }) {
            let rest_lower = rest_original.to_lowercase();
            result.solve_condition = Some(parse_solve_condition(&rest_lower));
            solve_condition_line.get_or_insert(item_line);
            i += 1;
            continue;
        }

        // CR 702.169 + CR 720.3c: Case "Solved — [ability text]". The activated
        // (CR 702.169d), triggered (CR 702.169c) and static (CR 702.169b) forms
        // are all settled here.
        if let Some(((), rest)) = nom_on_lower(&line, &lower, |i| {
            value((), alt((tag("solved \u{2014} "), tag("solved -- ")))).parse(i)
        }) {
            if let Some(colon_pos) = find_activated_colon(rest) {
                let cost_text = rest[..colon_pos].trim();
                let effect_text = rest[colon_pos + 1..].trim();
                let (effect_text, constraints) = strip_activated_constraints(effect_text);
                let cost = parse_activation_cost(cost_text);

                // The `ParseContext` reset is a parser side effect, not part of
                // the CR 602.1 envelope: it must keep firing here, before the
                // parse, and so stays at the call site rather than moving into
                // the shell.
                ctx.subject = None;
                ctx.actor = None;
                let mut ir =
                    parse_ability_ir_with_context(&effect_text, AbilityKind::Activated, &mut ctx);
                // CR 602.1a: the activation cost, everything before the colon.
                ir.shell.cost = Some(cost);
                ir.shell.description = Some(line.to_string());
                // CR 602.1b: the activation instructions, composed in the order
                // this recognizer applies them — the implicit restriction LEADS
                // and the parsed ones follow. The shell applies the vec verbatim,
                // so this order is preserved rather than normalized against the
                // Power-up recognizer below, which is deliberately the reverse.
                //
                // CR 702.169d: "Activate only if this Case is solved."
                let mut activation_restrictions = vec![ActivationRestriction::IsSolved];
                // CR 602.5d: `constraints.restrictions` already contains
                // `AsSorcery` when the source text said "Activate only as a
                // sorcery"; extending preserves it so the legality gate fires.
                activation_restrictions.extend(constraints.restrictions);
                ir.shell.activation_restrictions = activation_restrictions;
                emitter.ability_ir_at_route(item_line, ir, OuterRoute::Activated);
                i += 1;
                continue;
            }
            let body_lower = rest.to_lowercase();
            // CR 702.169c: "[Ability text]. This ability triggers only if this
            // Case is solved." (CR 603.1 templating identifies the body.)
            if has_trigger_prefix(&body_lower) {
                // CR 707.9a: thread the running trigger count as the base index.
                let mut triggers = parse_trigger_lines_at_index_ir(
                    rest,
                    card_name,
                    Some(PrintedTriggerIndex::placeholder()),
                    &mut ctx,
                );
                for trigger in &mut triggers {
                    gate_trigger_on_solved(trigger);
                }
                i += 1;
                // CR 706.3b: a following results table belongs to this trigger.
                i = attach_trigger_die_result_branches(&mut triggers, &lines, i);
                for trigger in triggers {
                    emitter.trigger_ir_at(item_line, TriggerNodeIr::Parsed(Box::new(trigger)));
                }
                continue;
            }
            // CR 702.169a + CR 702.169b: any other body is a static ability,
            // which applies only as long as this Case is solved. The line is
            // settled here, before any route that reads past a label.
            match parse_solved_static_body(&line, rest, &body_lower, card_name) {
                SolvedStaticBody::Statics(defs) => {
                    for def in defs {
                        emitter.static_ir_at(item_line, StaticIr::from_definition(&line, def));
                    }
                }
                SolvedStaticBody::Replacements(irs) => {
                    for ir in irs {
                        emitter.replacement_ir_at(item_line, ir);
                    }
                }
                // Fail closed: an ungated or one-shot reading would be a
                // different card (CR 702.169b).
                SolvedStaticBody::Unread => emitter.unsupported_ir_at(
                    item_line,
                    UnsupportedAbilityIr::new(
                        UnsupportedAbilityCategory::StaticStructure,
                        line.clone(),
                        line.clone(),
                    ),
                    min_x_value,
                ),
            }
            i += 1;
            continue;
        }

        // Priority 3c: Channel — "Channel — {cost}, Discard this card: {effect}" (CR 207.2c + CR 602.1)
        if let Some(((), rest_original)) = nom_on_lower(&line, &lower, |i| {
            value((), alt((tag("channel \u{2014} "), tag("channel -- ")))).parse(i)
        }) {
            if let Some(colon_pos) = find_activated_colon(rest_original) {
                let cost_text = rest_original[..colon_pos].trim();
                let effect_text = rest_original[colon_pos + 1..].trim();
                let (effect_text, constraints) = strip_activated_constraints(effect_text);
                let cost = parse_activation_cost(cost_text);
                ctx.subject = None;
                ctx.actor = None;
                let mut ir =
                    parse_ability_ir_with_context(&effect_text, AbilityKind::Activated, &mut ctx);
                // CR 602.1a: the activation cost, everything before the colon.
                ir.shell.cost = Some(cost);
                // CR 207.2c: Channel is an ability word; the underlying ability activates from hand.
                ir.shell.activation_zone = Some(Zone::Hand);
                ir.shell.description = Some(line.to_string());
                // CR 602.1b: the activation instructions. This site is the one in
                // the family whose original wrote `=` (guarded by an is-empty
                // check) rather than `extend`, and the two are equivalent here:
                // nothing reachable from `lower_ability_ir` writes the root's
                // `activation_restrictions` (`rg activation_restrictions
                // crates/phase-parser/src/parser/oracle_effect/` hits only the shell
                // applier itself), so the field is empty when the shell runs and
                // `extend` onto empty reproduces the assignment exactly. The
                // guard was therefore already redundant: assigning an empty vec
                // and skipping the assignment are the same state.
                ir.shell.activation_restrictions = constraints.restrictions;
                // CR 601.2f: fold a self-referential cost reduction out of the
                // terminal `sub_ability` in the chain (it may be several levels
                // deep), then CR 106.6 + CR 603.3 fold a trailing "when you spend
                // this mana" sub-ability into the mana effect. Both are chain
                // *structure* folds that run after the field stamps, in this
                // order — see `ShellStage`.
                ir.shell.stages = vec![
                    ShellStage::ExtractCostReduction,
                    ShellStage::ExtractManaSpendTrigger,
                ];
                emitter.ability_ir_at_route(item_line, ir, OuterRoute::Activated);
                i += 1;
                continue;
            }
        }

        // Priority 3d: Boast — "Boast — {cost}: {effect}" (CR 702.142a)
        // Boast is a keyword ability (not an ability word per CR 207.2c) that grants
        // an activated ability with implicit restrictions: "Activate only if this
        // creature attacked this turn and only once each turn."
        if let Some(((), rest_original)) = nom_on_lower(&line, &lower, |i| {
            value((), alt((tag("boast \u{2014} "), tag("boast -- ")))).parse(i)
        }) {
            if let Some(colon_pos) = find_activated_colon(rest_original) {
                let cost_text = rest_original[..colon_pos].trim();
                let effect_text = rest_original[colon_pos + 1..].trim();
                let (effect_text, constraints) = strip_activated_constraints(effect_text);
                let cost = parse_activation_cost(cost_text);
                ctx.subject = None;
                ctx.actor = None;
                let mut ir =
                    parse_ability_ir_with_context(&effect_text, AbilityKind::Activated, &mut ctx);
                // CR 602.1a: the activation cost, everything before the colon.
                ir.shell.cost = Some(cost);
                ir.shell.description = Some(line.to_string());
                // CR 602.1b: the activation instructions, composed in this
                // recognizer's own order — the parsed constraints LEAD and the
                // two implicit restrictions trail. The relative order of the two
                // implicit ones is preserved as printed here as well; it is the
                // reverse of the order CR 702.142a states them in, which is a
                // pre-existing property of this site and not something the
                // conversion may quietly normalize.
                let mut activation_restrictions = constraints.restrictions;
                // CR 702.142a: "Activate only if this creature attacked this turn
                // and only once each turn."
                activation_restrictions.push(ActivationRestriction::OnlyOnceEachTurn);
                activation_restrictions.push(ActivationRestriction::RequiresCondition {
                    condition: Some(ParsedCondition::SourceAttackedThisTurn),
                });
                ir.shell.activation_restrictions = activation_restrictions;
                // CR 702.142b: Tag this ability as originating from Boast so
                // effects can reference "boast abilities" as a class.
                ir.shell.ability_tag = Some(AbilityTag::Boast);
                // CR 601.2f then CR 106.6 + CR 603.3, in this order — see `ShellStage`.
                ir.shell.stages = vec![
                    ShellStage::ExtractCostReduction,
                    ShellStage::ExtractManaSpendTrigger,
                ];
                emitter.ability_ir_at_route(item_line, ir, OuterRoute::Activated);
                i += 1;
                continue;
            }
        }

        // Priority 3e: Exhaust — "Exhaust — {cost}: {effect}" (CR 702.177a)
        // Exhaust is a keyword ability that grants an activated ability with
        // the implicit activation restriction "Activate only once."
        if let Some(((), rest_original)) = nom_on_lower(&line, &lower, |i| {
            value((), alt((tag("exhaust \u{2014} "), tag("exhaust -- ")))).parse(i)
        }) {
            if let Some(colon_pos) = find_activated_colon(rest_original) {
                let cost_text = rest_original[..colon_pos].trim();
                let effect_text = rest_original[colon_pos + 1..].trim();
                let (effect_text, constraints) = strip_activated_constraints(effect_text);
                let cost = parse_activation_cost(cost_text);
                ctx.subject = None;
                ctx.actor = None;
                let mut ir =
                    parse_ability_ir_with_context(&effect_text, AbilityKind::Activated, &mut ctx);
                // CR 602.1a: the activation cost, everything before the colon.
                ir.shell.cost = Some(cost);
                ir.shell.description = Some(line.to_string());
                // CR 602.1b: parsed constraints LEAD, the implicit restriction trails.
                let mut activation_restrictions = constraints.restrictions;
                // CR 702.177a: "Activate only once."
                activation_restrictions.push(ActivationRestriction::OnlyOnce);
                ir.shell.activation_restrictions = activation_restrictions;
                ir.shell.ability_tag = Some(AbilityTag::Exhaust);
                // CR 601.2f then CR 106.6 + CR 603.3, in this order — see `ShellStage`.
                ir.shell.stages = vec![
                    ShellStage::ExtractCostReduction,
                    ShellStage::ExtractManaSpendTrigger,
                ];
                emitter.ability_ir_at_route(item_line, ir, OuterRoute::Activated);
                i += 1;
                continue;
            }
        }

        // Priority 3e2: Power-up — "Power-up — {cost}: {effect}" (CR 702.193a, CR 602.5b).
        // Power-up is a keyword-labeled activated ability (like Exhaust): it can
        // be activated only once per game, and its cost is reduced by the source's
        // mana value if it entered the battlefield this turn. The cost reduction is
        // set from the keyword definition (not parsed from reminder text, which
        // `strip_reminder_text` removes).
        if let Some(((), rest_original)) = nom_on_lower(&line, &lower, |i| {
            value((), alt((tag("power-up \u{2014} "), tag("power-up -- ")))).parse(i)
        }) {
            if let Some(colon_pos) = find_activated_colon(rest_original) {
                let cost_text = rest_original[..colon_pos].trim();
                let effect_text = rest_original[colon_pos + 1..].trim();
                let (effect_text, constraints) = strip_activated_constraints(effect_text);
                let cost = parse_activation_cost(cost_text);
                ctx.subject = None;
                ctx.actor = None;
                let mut ir =
                    parse_ability_ir_with_context(&effect_text, AbilityKind::Activated, &mut ctx);
                // CR 602.1a: the activation cost, everything before the colon.
                ir.shell.cost = Some(cost);
                ir.shell.description = Some(line.to_string());
                // CR 602.1b: the activation instructions, composed in this
                // recognizer's own order — the parsed constraints LEAD and the
                // implicit restriction trails, the reverse of the Solved
                // recognizer above. The shell applies the vec verbatim, so the
                // two orders are preserved rather than unified.
                //
                // CR 702.193a: power-up may be activated only once.
                let mut activation_restrictions = constraints.restrictions;
                activation_restrictions.push(ActivationRestriction::OnlyOnce);
                ir.shell.activation_restrictions = activation_restrictions;
                ir.shell.ability_tag = Some(AbilityTag::PowerUp);
                // CR 702.193b + CR 602.2b + CR 601.2f + CR 302.6: the activation cost's
                // generic mana is reduced by the source's mana value if it entered this turn.
                //
                // Stamped explicitly from the keyword definition, which is why
                // `shell.stages` stays EMPTY here: this is the one site in the
                // family that does not derive the reduction from the chain, and
                // `ShellStage::ExtractCostReduction` would both overwrite this
                // value and strip a node out of the `sub_ability` chain.
                ir.shell.cost_reduction = Some(CostReduction {
                    mode: crate::types::statics::CostModifyMode::Reduce,
                    amount_per: 1,
                    count: QuantityExpr::Ref {
                        qty: QuantityRef::SelfManaValue,
                    },
                    condition: Some(ParsedCondition::SourceEnteredThisTurn),
                });
                emitter.ability_ir_at_route(item_line, ir, OuterRoute::Activated);
                i += 1;
                continue;
            }
        }

        // Priority 3f: Forecast — "Forecast — {cost}: {effect}" (CR 702.57).
        // A forecast ability is an activated ability with three implicit
        // restrictions (CR 702.57a-b): it can be activated only from the card's
        // owner's hand, only during that player's upkeep, and only once each
        // turn. Must run before `is_keyword_cost_line` (which lists "forecast"):
        // there is no `Keyword::Forecast` synthesizer, so without this branch the
        // line is skipped and the ability is silently dropped. Mirrors the
        // Boast/Channel/Exhaust em-dash activated-ability handlers above.
        if let Some(((), rest_original)) = nom_on_lower(&line, &lower, |i| {
            value((), alt((tag("forecast \u{2014} "), tag("forecast -- ")))).parse(i)
        }) {
            if let Some(colon_pos) = find_activated_colon(rest_original) {
                let cost_text = rest_original[..colon_pos].trim();
                let effect_text = rest_original[colon_pos + 1..].trim();
                let (effect_text, constraints) = strip_activated_constraints(effect_text);
                let cost = parse_activation_cost(cost_text);
                ctx.subject = None;
                ctx.actor = None;
                let mut ir =
                    parse_ability_ir_with_context(&effect_text, AbilityKind::Activated, &mut ctx);
                // CR 602.1a: the activation cost, everything before the colon.
                ir.shell.cost = Some(cost);
                ir.shell.description = Some(line.to_string());
                // CR 702.57a: a forecast ability is activated only from hand.
                ir.shell.activation_zone = Some(Zone::Hand);
                // CR 602.1b: parsed constraints LEAD, the two implicit
                // restrictions trail in the order CR 702.57b states them.
                let mut activation_restrictions = constraints.restrictions;
                // CR 702.57b: only during the owner's upkeep, only once each turn.
                activation_restrictions.push(ActivationRestriction::DuringYourUpkeep);
                activation_restrictions.push(ActivationRestriction::OnlyOnceEachTurn);
                ir.shell.activation_restrictions = activation_restrictions;
                // CR 601.2f then CR 106.6 + CR 603.3, in this order — see `ShellStage`.
                ir.shell.stages = vec![
                    ShellStage::ExtractCostReduction,
                    ShellStage::ExtractManaSpendTrigger,
                ];
                emitter.ability_ir_at_route(item_line, ir, OuterRoute::Activated);
                i += 1;
                continue;
            }
        }

        // Priority 4: Activated ability — contains ":" with cost-like prefix
        if let Some(colon_pos) = find_activated_colon(&line) {
            let cost_text = line[..colon_pos].trim();
            let effect_text = line[colon_pos + 1..].trim();
            // CR 207.2c (shared label-prefix mechanism, used by ability words
            // like Threshold) + CR 702.186a: the ∞ keyword (NOT an ability word —
            // it is absent from the CR 207.2c list) is likewise followed by
            // ability text after an em-dash and can prefix an activation cost
            // ("∞ — {T}: ..."). `find_activated_colon` strips the label only to
            // locate the colon; the prefix is still in `cost_text` here, so
            // recover the typed gate condition (shared `strip_ability_word_with_name`
            // path serves both forms) to gate this ability.
            let aw_condition = strip_ability_word_with_name(cost_text)
                .and_then(|(aw_name, _)| ability_word_to_condition(&aw_name));
            let (mut ir, _effect_text) = parse_activated_ability_ir(
                cost_text,
                effect_text,
                &line,
                card_name,
                Some(PrintedAbilityIndex::placeholder()),
                &mut ctx,
            );
            // A KEYWORD prefix ("as long as [gate], this object has [ability]")
            // gates the ability's very presence, so it lowers to an activation
            // restriction. Applied AFTER the call because
            // `parse_activated_ability_ir` captures the cost-text constraints in
            // the activation shell before this outer router stamp is applied.
            if let Some(restriction) = keyword_prefix_activation_restriction(aw_condition.as_ref())
            {
                ir.shell.activation_restrictions.push(restriction);
            }
            if ability_cant_be_copied {
                ir.shell.cant_be_copied = true;
            }
            ir.shell.min_x_value = ir.shell.min_x_value.max(min_x_value);
            i += 1;
            // CR 706.3b: An immediately following valid results table belongs to
            // this ability's die roll, even when later instructions remain in
            // the same activated-ability chain.
            i = attach_following_die_result_table(&mut ir, &lines, i);
            emitter.ability_ir_at_route(item_line, ir, OuterRoute::Activated);
            continue;
        }

        // Priority 5-pre: claim typed/counted "… enters with" frames before
        // generic trigger dispatch. Cast-framed forms are CR 603.1 triggers
        // whose resolution installs a CR 614.1c entry replacement; they must
        // never be lowered as object-hosted static replacements.
        //
        // CR 603.2 exclusion: an ETB-with-counter TRIGGER ("… enters with a
        // counter on it, <consequence>") watches for ANY (untyped) counter and
        // is a real triggered ability (Murderous Redcap Avatar class). The
        // typed/counted enters-with forms ("a +1/+1 counter", "X +1/+1
        // counters", "an additional loyalty counter") are CR 614.1c
        // replacements. `is_enters_with_counter_trigger` recognizes the untyped
        // trigger and excludes it from this replacement interceptor.
        // CR 608.2c: "If a [type] enters this way, it enters with …" is a reflexive
        // conditional rider on a non-ETB trigger (Winter Soldier, Reborn Avenger),
        // not a CR 614.1c enters-with replacement head. The "enters with" token must
        // therefore be sought in the HEAD instruction only, through the same
        // `strip_entry_this_way_riders` authority the classifier uses. A literal
        // `"enters this way,"` scan modelled just ONE grammatical voice of the rider
        // class (present-tense, comma-terminated), so it still handed a passive-voice
        // ("… is put onto the battlefield this way, …") or comma-less rider to the
        // replacement interceptor and lost the head instruction. `None` (the line is
        // only riders) has no head to intercept either.
        // Digital-only Alchemy (no CR entry): a one-time-boon grant line is
        // never this interceptor's shape even when the QUOTED ability inside
        // contains "enters with" — without the exclusion the interceptor
        // would claim e.g. Benalish Knight-Counselor's whole trigger line as
        // an object-hosted replacement, destroying the printed trigger and
        // publishing a prose counter type (issue #7495).
        if has_trigger_prefix(&lower)
            && !is_enters_with_counter_trigger(&lower)
            && !is_one_time_boon_grant_line(&lower)
            && strip_entry_this_way_riders(&lower)
                .is_some_and(|head| scan_contains(&head, "enters with"))
        {
            // CR 603.1 + CR 603.3 + CR 614.1c/614.12: "Whenever you cast [spell],
            // that [subject] enters with … counter(s) on it[, where X is …]"
            // (Wildgrowth Archaic and cousin cards — Runadi, Communal Brewing, Torgal;
            // Boreal Outrider is NOT recognized here; Dark Intimations composes a
            // mandatory self-exile before the installer) is a TRIGGERED
            // ability (CR 603.1),
            // not an object-hosted static replacement — the entering-with-counters
            // effect must survive the source leaving the battlefield after the
            // trigger resolves but before the cast spell does (issue #6492
            // review). Try this shape's dedicated trigger recognizer FIRST so it
            // never falls through to the generic object-hosted replacement path.
            match parse_whenever_you_cast_enters_with_outcome(&line, card_name) {
                CastEntersWithOutcome::Parsed(trigger) => {
                    emitter
                        .trigger_ir_at(item_line, TriggerNodeIr::from_definition(&line, *trigger));
                    i += 1;
                    continue;
                }
                // CR 603.1 + CR 603.3: the line IS this recognizer's shape, but
                // part of its clause is unsupported. Falling through would let
                // the generic route below re-parse a cast TRIGGER as an
                // object-hosted replacement — publishing a partial ability AND
                // giving it the wrong lifetime, since the effect must outlive the
                // source leaving the battlefield. Fail the line closed instead,
                // so the unsupported clause is reported honestly. A self-exile
                // prelude and its rider are published together or not at all.
                CastEntersWithOutcome::ShapeUnsupported => {
                    emitter.unsupported_at(item_line, line.clone());
                    i += 1;
                    continue;
                }
                CastEntersWithOutcome::NotThisShape => {}
            }
            // Every other "… enters with …" shape here (kicker-conditional
            // "if ~ was kicked, it enters with …", external "[type] enters
            // with …", etc.) is tried as a CR 614.1c object-hosted replacement
            // candidate; the gate in `enters_with_counters_outcome` decides
            // which are claimed.
            if let Some(replacement_ir) = parse_replacement_line_ir(&line, card_name) {
                emitter.emit_at(
                    item_line,
                    OracleNodeIr::Replacement(replacement_ir),
                    OuterRoute::Replacement,
                );
                i += 1;
                continue;
            }
            // CR 614.1c + CR 608.2c: a source enters-with sentence beside the
            // trigger's own instructions ("When you cast this spell, … . This
            // creature enters with …") is one line-owned gap, not a trigger
            // whose body silently carries the replacement's sentence.
            if emit_enters_with_clause_gap(&mut emitter, item_line, &line, card_name) {
                i += 1;
                continue;
            }
        }

        // CR 603.7a-b: Instant/sorcery text like "Whenever [event] this turn, ..."
        // or "At the beginning of your next upkeep, ..." creates a delayed
        // triggered ability during resolution. It is not a permanent's printed
        // triggered ability, so spell cards must get one chance to route
        // trigger-shaped temporal text through the effect parser before generic
        // trigger dispatch.
        if is_spell && has_trigger_prefix(&lower) {
            // CR 113.3a + CR 608.2c: every paragraph of an instant or sorcery is
            // one spell ability, so a later paragraph's "that player" names the
            // player an earlier paragraph's coerce clause made its subject
            // (Siren's Call). The antecedent is the immediately preceding spell
            // item's coerce subject, carried on the context rung the body's
            // chunk ladder inherits.
            let document_antecedents = ParseContext {
                relative_player_scope: emitter
                    .last_ability_definition()
                    .as_ref()
                    .and_then(coerce_subject_controller),
                ..ParseContext::default()
            };
            if let Some(ability) = try_parse_temporal_delayed_trigger_ability(
                &line,
                AbilityKind::Spell,
                &document_antecedents,
            ) {
                emitter.ability_ir_at(item_line, ability);
                i += 1;
                continue;
            }
        }

        // Priority 5-6: Triggered abilities — starts with When/Whenever/At
        // CR 603.2: Compound triggers ("When X and when Y, effect") produce
        // multiple TriggerDefinitions sharing the same execute effect.
        if has_trigger_prefix(&lower) {
            // CR 707.9a: Pass the running trigger count as the base index so
            // any "and it has this ability" except clause in this trigger's
            // body resolves to the correct printed-trigger slot.
            let mut triggers = parse_trigger_lines_at_index_ir(
                &line,
                card_name,
                Some(PrintedTriggerIndex::placeholder()),
                &mut ctx,
            );
            i += 1;
            // CR 706.3b: Preserve table rows as trigger IR until body lowering
            // attaches them before finalization.
            i = attach_trigger_die_result_branches(&mut triggers, &lines, i);
            for __item in triggers {
                emitter.trigger_ir_at(item_line, TriggerNodeIr::Parsed(Box::new(__item)));
            }
            continue;
        }

        // Priority 6b: Ability-word-prefixed activated abilities/triggers (e.g.,
        // "Threshold — {T}: ...", "Heroic — Whenever ..."). Must intercept BEFORE
        // is_static_pattern and is_replacement_pattern checks, which would otherwise
        // match on keywords like "gets" or "prevent" in the effect text and misroute
        // the line. Uses the wider flavor-word cap (CR 207.2c) so Universes-Beyond
        // 5-6 word flavor names ("Woman Who Walked the Earth", "Deal with the Black
        // Guardian") strip; the activated branch stays gated on ability-word
        // recognition and the trigger branch re-validates via has_trigger_prefix.
        if let Some((aw_name, effect_text)) = strip_flavor_word_with_name(&line) {
            let effect_lower = effect_text.to_lowercase();
            let aw_condition = ability_word_to_condition(&aw_name);
            if aw_condition.is_some() {
                if let Some(colon_pos) = find_activated_colon(&effect_text) {
                    let cost_text = effect_text[..colon_pos].trim();
                    let activated_effect_text = effect_text[colon_pos + 1..].trim();
                    let (ir, _) = parse_activated_ability_ir(
                        cost_text,
                        activated_effect_text,
                        &line,
                        card_name,
                        Some(PrintedAbilityIndex::placeholder()),
                        &mut ctx,
                    );
                    emitter.ability_ir_at_route(item_line, ir, OuterRoute::Activated);
                    i += 1;
                    continue;
                }
            }
            if has_trigger_prefix(&effect_lower) {
                // CR 707.9a: Thread the running trigger count as the base index.
                let mut triggers = parse_trigger_lines_at_index_ir(
                    &effect_text,
                    card_name,
                    Some(PrintedTriggerIndex::placeholder()),
                    &mut ctx,
                );
                // B7: Attach ability-word condition as fallback when extract_if_condition
                // doesn't recognize the intervening-if pattern.
                //
                // CR 207.2c + CR 608.2c: the fallback is a POSITIVE trigger gate. An
                // "unless" in the text spells the ability word's condition as a
                // NEGATIVE gate on its own instruction (Shoreline Looter: "draw a
                // card. Then discard a card unless there are seven or more cards in
                // your graveyard"), so the positive fallback would invert the card.
                let printed_unless_gate = scan_at_word_boundaries(&effect_lower, |i| {
                    tag::<_, _, OracleError<'_>>("unless ").parse(i)
                })
                .is_some();
                for trigger in &mut triggers {
                    if trigger.partial_def.condition.is_none()
                        && trigger.modifiers.intervening_if.is_none()
                        && !printed_unless_gate
                    {
                        trigger.partial_def.condition = ability_word_to_trigger_condition(&aw_name);
                    }
                }
                i += 1;
                if has_roll_die_pattern(&effect_lower) {
                    i = attach_trigger_die_result_branches(&mut triggers, &lines, i);
                }
                for __item in triggers {
                    emitter.trigger_ir_at(item_line, TriggerNodeIr::Parsed(Box::new(__item)));
                }
                continue;
            }
        }

        // CR 701.43d + CR 607.2h: Keep the optional attack cost and its
        // linked payoff together, intercepting before static P/T dispatch.
        // CR 603.4: A leading condition gates payment, not trigger resolution.
        if let Some((attack_cost_condition, rest_original)) =
            nom_on_lower(&line, &lower, parse_attack_exert_header)
        {
            let mut history = Vec::new();
            let mut trigger = TriggerDefinition::new(TriggerMode::Exerted)
                .valid_card(TargetFilter::SelfRef)
                .trigger_zones(vec![Zone::Battlefield])
                .description(line.to_string());
            let rest_lower = rest_original.to_lowercase();
            if let Some(((), effect_rest)) = nom_on_lower(rest_original, &rest_lower, |input| {
                value((), tag(". when you do, ")).parse(input)
            }) {
                ctx.subject = None;
                ctx.actor = None;
                // CR 701.43d + CR 607.2h: the linked exert-payoff trigger has its own
                // ability body, separate from the optional attack cost.
                let lowered = crate::parser::oracle_effect::lower_ability_ir_with_provenance(
                    &parse_ability_ir_with_context(
                        effect_rest.trim(),
                        AbilityKind::Spell,
                        &mut ctx,
                    ),
                );
                history = lowered.history;
                trigger = trigger.execute(lowered.value);
            } else if all_consuming(opt(tag::<_, _, OracleError<'_>>(".")))
                .parse(rest_lower.trim())
                .is_err()
            {
                emitter.ability_at(
                    item_line,
                    AbilityDefinition::new(
                        AbilityKind::Spell,
                        Effect::unimplemented("attack_exert_rider", &line),
                    ),
                );
                i += 1;
                continue;
            }
            if let Some(condition) = attack_cost_condition {
                trigger = trigger.attack_cost_condition(condition);
            }
            emitter.trigger_ir_at(
                item_line,
                TriggerNodeIr::from_definition_with_history(&line, trigger, history),
            );
            i += 1;
            continue;
        }
        // A syntactically attack-exert paragraph with an unknown leading gate
        // must remain unsupported rather than silently losing its restriction.
        if nom_on_lower(&line, &lower, parse_unknown_conditioned_attack_exert_header).is_some() {
            emitter.ability_at(
                item_line,
                AbilityDefinition::new(
                    AbilityKind::Spell,
                    Effect::unimplemented("attack_exert_condition", &line),
                ),
            );
            i += 1;
            continue;
        }

        // Priority 6c-defiler: "As an additional cost to cast [color] permanent spells,
        // you may pay N life. Those spells cost {C} less to cast if you paid life this way."
        // This is a static ability on the permanent, not a self-cost for this spell.
        if is_defiler_cost_pattern(&lower) {
            if let Some((static_def, consumes_next_line)) =
                parse_defiler_cost_reduction(&lower, i + 1 < lines.len(), || {
                    lines.get(i + 1).map(|l| l.to_lowercase())
                })
            {
                emitter.static_ir_at(item_line, StaticIr::from_definition(&line, static_def));
                i += if consumes_next_line { 2 } else { 1 };
                continue;
            }
        }

        // Priority 6c-altcost: CR 118.9 — "You may pay X rather than pay the mana
        // cost for [filter] spells you cast." Alternative-cost-grant static
        // (Rooftop Storm, Fist of Suns, Jodah). Must run before Priority 7
        // because `is_static_pattern` does not classify this shape, so the line
        // would otherwise fall through to the imperative parser as
        // Effect::PayCost.
        if is_spells_alternative_cost_pattern(&lower) {
            if let Some(static_def) = parse_spells_alternative_cost(&line) {
                emitter.static_ir_at(item_line, StaticIr::from_definition(&line, static_def));
                i += 1;
                continue;
            }
        }

        // Priority 6c-altcost-b: CR 118.9 — "You may cast [filter] by paying {X}
        // rather than paying their mana costs." (Primal Prayers). May also carry a
        // flash rider on the same line.
        if is_cast_spells_alternative_cost_pattern(&lower) {
            let defs = parse_cast_spells_alternative_cost_multi(&line);
            if !defs.is_empty() {
                for __item in defs {
                    emitter.static_ir_at(item_line, StaticIr::from_definition(&line, __item));
                }
                i += 1;
                continue;
            }
        }

        // Priority 6c-altcost-c: CR 118.9 + CR 701.59a — "You may collect evidence N
        // rather than pay the mana cost for [filter] spells you cast."
        // Conspiracy Unraveler class. Must run before Priority 7 because
        // `is_spells_alternative_cost_pattern` requires "you may pay " prefix
        // and would miss this verb form.
        if is_collect_evidence_alt_cost_pattern(&lower) {
            if let Some(static_def) = parse_collect_evidence_alt_cost(&line) {
                emitter.static_ir_at(item_line, StaticIr::from_definition(&line, static_def));
                i += 1;
                continue;
            }
        }

        // Priority 6c-altcost-d: CR 107.4f — "For each {C} in a cost, you may pay
        // 2 life rather than pay that mana." K'rrik class. Must run before Priority 7
        // because is_static_pattern does not classify this shape.
        if is_pay_life_as_colored_mana_pattern(&lower) {
            let defs = parse_static_line_with_graveyard_keyword_continuation(
                &static_line,
                Some(raw_line),
                Some(card_name),
            );
            if !defs.is_empty() {
                for __item in defs {
                    emitter
                        .static_ir_at(item_line, StaticIr::from_definition(&static_line, __item));
                }
                i += 1;
                continue;
            }
        }

        // Priority 6c-altcost-e: CR 118.9 + CR 702.29a + CR 702.122a —
        // "You may [cost] rather than pay [keyword] cost[s]."
        // New Perspectives (cycling) / Heart of Kiran (crew) / Gavi class.
        if is_alternative_keyword_cost_pattern(&lower) {
            if let Some(static_def) = parse_alternative_keyword_cost(&line) {
                emitter.static_ir_at(item_line, StaticIr::from_definition(&line, static_def));
                i += 1;
                continue;
            }
        }

        // Priority 6d: Compound "[~] enters tapped and doesn't untap during your
        // untap step." carries TWO independent rules in one sentence — an
        // ETB-tapped replacement (CR 614.1c) and a CantUntap static (CR 502.3).
        // The "doesn't untap" substring makes Priority 7's `is_static_pattern`
        // fire and consume the line, dropping the ETB-tapped half. Decompose so
        // both parsers run.
        // Corpus: Traxos, Scourge of Kroog; Grimgrin, Corpse-Born; Leviathan.
        if is_enters_tapped_cant_untap_compound(&lower) {
            let mut consumed = false;
            if let Some(replacement_ir) = parse_replacement_line_ir(&line, card_name) {
                emitter.emit_at(
                    item_line,
                    OracleNodeIr::Replacement(replacement_ir),
                    OuterRoute::Replacement,
                );
                consumed = true;
            }
            let defs = parse_static_line_with_graveyard_keyword_continuation(
                &static_line,
                Some(raw_line),
                Some(card_name),
            );
            if !defs.is_empty() {
                for __item in defs {
                    emitter
                        .static_ir_at(item_line, StaticIr::from_definition(&static_line, __item));
                }
                consumed = true;
            }
            if consumed {
                i += 1;
                continue;
            }
        }

        if let Some((option, trigger)) = parse_flash_cleanup_sacrifice_casting_option(&line) {
            emitter.casting_option_at(item_line, option);
            // The one trigger in this tranche whose `execute` is FULLY
            // synthesized — `CreateDelayedTrigger{AtNextPhase(Cleanup)} ->
            // Sacrifice{SelfRef}`, hand-assembled from three `tag()`s with no
            // parsed source text. `&line` is therefore pure provenance: it is
            // the sentence that licensed the synthesis, not its input.
            emitter.trigger_ir_at(item_line, TriggerNodeIr::from_definition(&line, trigger));
            i += 1;
            continue;
        }

        // Priority 6e: Compound `<subject> can't <P1> and can't <P2>` prohibition
        // whose conjuncts cross parser layers (static and/or replacement).
        // CR 701.26b + CR 614.6: Blossombind class — "Enchanted creature can't
        // become untapped and can't have counters put on it" is two replacement
        // effects (an Untap prevention and an AddCounter prevention). The "can't
        // have counters put on" substring makes Priority 7's `is_static_pattern`
        // fire and consume the whole line, dropping a conjunct. Split on the
        // " and can't " conjunction so each clause reaches BOTH layer parsers and
        // every conjunct is claimed.
        if let Some((statics, replacements)) =
            parse_static_replacement_compound(&static_line, &static_line_lower, card_name)
        {
            for __item in statics {
                emitter.static_ir_at(item_line, StaticIr::from_definition(&static_line, __item));
            }
            for replacement_ir in replacements {
                emitter.emit_at(
                    item_line,
                    OracleNodeIr::Replacement(replacement_ir),
                    OuterRoute::Replacement,
                );
            }
            i += 1;
            continue;
        }

        // Priority 6f: Compound `<continuous grant or restriction> and can't
        // become untapped` prohibition (Frozen in Ice class). CR 701.26b +
        // CR 614.6: the leading grant/restriction clause ("loses all
        // abilities", a P/T pump, a keyword grant, …) stays a static
        // modification, and the trailing "can't become untapped"/"can't be
        // untapped" clause becomes a broad Untap-prevention replacement. The
        // leading clause makes Priority 7's `is_static_pattern` fire and
        // consume the whole line via the generic continuous-modification
        // scanner, which has no representation for the untap prohibition and
        // silently drops it. Split so both layers see their conjunct.
        if let Some((statics, replacement)) = try_split_and_cant_become_untapped(&static_line) {
            for __item in statics {
                emitter.static_ir_at(item_line, StaticIr::from_definition(&static_line, __item));
            }
            emitter.replacement_ir_at(
                item_line,
                ReplacementIr::from_definition(&static_line, replacement),
            );
            i += 1;
            continue;
        }

        // CR 207.2c + CR 401.5 + CR 601.1a + CR 603.12: an (optionally
        // ability-word-prefixed) top-of-library play/cast permission carrying a
        // reflexive "When you do, <effect>" rider (The Fourth Doctor). Emits
        // the permission static so play-from-library works, and marks the rider
        // as an honest unsupported gap (TriggerMode::Unknown) — the reflexive
        // trigger cannot be correctly scoped until the casting/land-play
        // pipeline records which permission authorized each play (CR 603.12
        // provenance limitation: a global PlayCard trigger cannot distinguish
        // WHICH permission authorized a given play). Must precede Priority 7
        // (the static-only path would silently drop the rider, hiding the gap).
        {
            let permission_line = strip_ability_word(&line).unwrap_or_else(|| line.clone());
            let permission_lower = permission_line.to_lowercase();
            if let Some((perm_text, _)) =
                split_once_on_lower(&permission_line, &permission_lower, ". when you do, ")
            {
                let perm_lower = perm_text.to_lowercase();
                if let Some(static_def) =
                    try_parse_top_of_library_cast_permission(perm_text, &perm_lower)
                {
                    // CR 603.12 (deferred): emit TriggerMode::Unknown so the
                    // rider gap is visible in coverage instead of approximating
                    // incorrect provenance with a rules-incorrect PlayCard
                    // trigger. No context mutation: we do not parse the rider
                    // body here (avoids ctx.subject/actor leakage into
                    // subsequent lines).
                    let rider_gap =
                        TriggerDefinition::new(TriggerMode::Unknown("when you do".to_string()))
                            .description(line.to_string());
                    emitter.static_ir_at(
                        item_line,
                        StaticIr::from_definition(&line, static_def.description(line.to_string())),
                    );
                    // Same `&line` the sibling static above passes: both halves
                    // of this sentence were recognized from the whole printed
                    // line, before the `". when you do, "` split.
                    emitter
                        .trigger_ir_at(item_line, TriggerNodeIr::from_definition(&line, rider_gap));
                    i += 1;
                    continue;
                }
            }
        }

        // CR 702.34a: Flashback em-dash / compound self-spell cost-reduction lines.
        // Must run before Priority 7 static patterns: "This spell costs {X} less
        // to cast this way" matches `is_static_pattern` and would swallow the
        // flashback keyword on Visions of Ruin class cards.
        if lower_starts_with(&lower, "flashback") {
            if line.contains('\u{2014}') {
                let lower_clean = lower.trim_end_matches('.').trim();
                if let Some(kw) = parse_router_keyword_fragment(lower_clean) {
                    emitter.keyword_at(item_line, kw);
                    i += 1;
                    continue;
                }
            } else if let Some((flashback_part, reduction_part)) =
                split_flashback_trailing_self_spell_cost_reduction(&line, &lower)
            {
                // ATOMIC + consume-on-success. The split PROMISES two semantic halves.
                // The previous form advanced `i` unconditionally, so a line whose
                // keyword half parsed but whose cost-reduction half did not (or vice
                // versa) was consumed with the other half silently dropped. Both must
                // parse, or the line falls through and stays honestly red.
                let flashback_lower = flashback_part.to_lowercase();
                if let (Some(kw), Some(def)) = (
                    parse_router_keyword_fragment(&flashback_lower),
                    parse_flashback_trailing_self_spell_cost_reduction(reduction_part),
                ) {
                    emitter.keyword_at(item_line, kw);
                    emitter.static_ir_at(item_line, StaticIr::from_definition(reduction_part, def));
                    i += 1;
                    continue;
                }
            }
        }

        // CR 601.3 + CR 113.6f: "You may cast this card from <zones>, but not from
        // anywhere else." (Haakon, Stromgald Scourge) — the card's own cast permission
        // plus a restriction confining every cast of it to those zones. Both halves
        // come from one sentence, so both are emitted for this line. This arm must
        // run ahead of the Priority 7 static parser, whose permission rule refuses
        // the residual rider; whenever this split declines, the line stays an honest
        // `static_structure` gap.
        if let Some((permission, restriction)) =
            try_parse_exclusive_own_cast_permission(&line, &lower)
        {
            emitter.static_ir_at(item_line, StaticIr::from_definition(&line, permission));
            emitter.casting_restriction_at(item_line, restriction);
            i += 1;
            continue;
        }

        if let Some(option) = parse_conditional_self_payment(&line) {
            emitter.casting_option_at(item_line, option);
            i += 1;
            continue;
        }

        // Priority 7: Static/continuous patterns
        // CR 611.2a + CR 611.3a: On permanents, "creatures you control get +1/+1"
        // is a static ability (CR 611.3a). On instants/sorceries, lines with an
        // explicit duration ("until end of turn", "this turn") are one-shot
        // continuous effects from spell resolution (CR 611.2a) and must reach the
        // effect parser at Priority 9. Damage-verb lines are also deferred because
        // parse_effect_chain handles embedded statics via split_clause_sequence.
        //
        // CR 111.3 + CR 111.4: a double-quoted span is an inline granted ability of
        // a created token/permanent (the token's defined "text"), not the host
        // line's own static clause; mask it before spell-line static classification
        // so e.g. a token's "This token can't block." doesn't route the whole
        // sorcery to the static parser. Spell-scoped only — the masked view feeds
        // the gate predicate exclusively; every replacement gate below and the
        // static_line passed to parse_static_line* stay on the UNMASKED text.
        //
        // Gate on a creation verb: only "create ... with \"…\"" makes the quote an
        // inline ability of the created object. Without one, the quote is a granted-
        // ability payload ("…perpetually gain \"This spell costs {1} less\"") whose
        // inner static shape is load-bearing for routing — masking it there
        // misroutes the grant (coverage regression: Circadian Struggle, Absorb
        // Energy). Non-creation lines therefore keep the UNMASKED baseline view.
        let static_classify_view = if is_spell && scan_contains(&lower, "create") {
            crate::parser::oracle_nom::primitives::strip_double_quoted_spans(&lower)
        } else {
            std::borrow::Cow::Borrowed(lower.as_str())
        };
        if is_static_pattern(&static_classify_view) {
            if result.strive_cost.is_some() && parse_strive_cost_line(&line).is_some() {
                i += 1;
                continue;
            }
            // CR 614.1c / CR 707.9: Lines that are both static-shaped (e.g.
            // trailing "doesn't untap during…" from a reflexive "When you do"
            // clause) and a copy-replacement ("enter as a copy of") must route
            // to the replacement parser first — Wall of Stolen Identity class.
            // The copy-verb gate keeps static / prevent lines (Anthem of Rakdos,
            // Pollen Lullaby, Subdue, Mikey & Don Party Planners) out of the
            // replacement parsers; the legacy `as long as` precondition still
            // routes the duration-gated replacement fallback.
            if find_copy_verb_present(&lower) {
                match parse_replacement_sentence_sequence_ir(&line, card_name) {
                    Ok(Some(replacement_irs)) => {
                        for replacement_ir in replacement_irs {
                            emitter.emit_at(
                                item_line,
                                OracleNodeIr::Replacement(replacement_ir),
                                OuterRoute::Replacement,
                            );
                        }
                        i += 1;
                        continue;
                    }
                    Err(gap) => {
                        emitter.ability_at(item_line, gap.gap_ability(&line));
                        i += 1;
                        continue;
                    }
                    Ok(None) => {}
                }
                if let Some(replacement_ir) = parse_replacement_line_ir(&line, card_name) {
                    emitter.emit_at(
                        item_line,
                        OracleNodeIr::Replacement(replacement_ir),
                        OuterRoute::Replacement,
                    );
                    i += 1;
                    continue;
                }
            } else if lower_starts_with(&lower, "as long as ") && is_replacement_pattern(&lower) {
                if let Some(replacement_ir) = parse_replacement_line_ir(&line, card_name) {
                    emitter.emit_at(
                        item_line,
                        OracleNodeIr::Replacement(replacement_ir),
                        OuterRoute::Replacement,
                    );
                    i += 1;
                    continue;
                }
                // CR 604.2 + CR 611.3a: the replacement parser declined and the printed gate is
                // one the typed surface cannot carry. Falling through would let the static chain's
                // terminal "as long as" fallback claim the line as a modification-less static with
                // the body dropped (fail-open). Land it honestly instead.
                if as_long_as_gate_is_unparsed(&line, card_name) {
                    emitter.ability_at(
                        item_line,
                        AbilityDefinition::new(
                            AbilityKind::Spell,
                            Effect::unimplemented("as_long_as_gate", &line),
                        )
                        .description(line.clone()),
                    );
                    i += 1;
                    continue;
                }
                // CR 615.1a: the gate parsed, but the prevention shield it gates prints a
                // part the shield cannot carry (an unreadable "by <subject>" source scope,
                // a coordinated "and it <verb> …" clause). Same fail-open hazard; land it.
                if let Some(reason) = damage_prevention_fails_closed(&line, card_name) {
                    emitter.ability_at(
                        item_line,
                        AbilityDefinition::new(
                            AbilityKind::Spell,
                            Effect::unimplemented(reason.gap_name(), &line),
                        )
                        .description(line.clone()),
                    );
                    i += 1;
                    continue;
                }
                // Digital-only Alchemy (no CR entry): a one-time-boon grant line
                // is excluded even when the QUOTED ability inside reads as an
                // enters-with-counters replacement — routing it here feeds the
                // wrapper to the counter grammar and publishes a prose counter
                // type (issue #7495). Falls through to the Priority-9 spell
                // catch-all, which parses the grant via
                // `try_parse_boon_creation`.
            } else if is_enters_with_counter_replacement_line(&lower)
                && !is_one_time_boon_grant_line(&lower)
            {
                // CR 614.1c + CR 614.12: distributive "[Other/each] [type] you
                // control enter(s) with [an additional] [counter] on them [for
                // each …]" lines (Gev, Scaled Scorch) are ETB-with-counter
                // replacement effects, but their leading "[type] you control …"
                // subject also matches `is_static_pattern`. Route them to the
                // replacement parser first; a line that is not actually an
                // enters-with-counter replacement returns `None` and falls
                // through to the static parser below.
                if let Some(replacement_ir) = parse_replacement_line_ir(&line, card_name) {
                    emitter.emit_at(
                        item_line,
                        OracleNodeIr::Replacement(replacement_ir),
                        OuterRoute::Replacement,
                    );
                    i += 1;
                    continue;
                }
                // CR 614.1c + CR 608.2c: a for-each enters-with clause the
                // parser owns but cannot carry stays one line-owned gap instead
                // of falling to the static parser.
                if emit_enters_with_clause_gap(&mut emitter, item_line, &line, card_name) {
                    i += 1;
                    continue;
                }
            } else if is_as_self_enters_frame(&lower) {
                // CR 614.1c + CR 603.6d: "As ~ enters, <one-shot>" is a
                // replacement effect. Static-shaped frame lines — Tibalt's quoted
                // "you may spend mana as though" — would otherwise be claimed by
                // the static parser. This site runs before Priority 8, so it also
                // sees static-shaped frame lines that a Priority-8 arm claims
                // (Thief of Blood, Arsenal Thresher). The gate declines those, and
                // on `None` the line falls through to the static parser and then
                // to Priority 8, exactly as before.
                if emit_as_enters_one_shot(&mut emitter, item_line, &line, card_name) {
                    i += 1;
                    continue;
                }
            }
            // Guard: ability-word-prefixed trigger lines (e.g., "Flurry — Whenever...")
            // handled above at Priority 6b. The check below is kept as a defensive
            // guard for any edge cases that reach Priority 7.
            let is_ability_word_trigger = strip_ability_word(&line).is_some_and(|stripped| {
                let sl = stripped.to_lowercase();
                has_trigger_prefix(&sl)
            });
            let defer_to_effect_parser =
                is_ability_word_trigger || (is_spell && should_defer_spell_to_effect(&lower));
            if !defer_to_effect_parser {
                // B7: Ability-word-prefixed static lines — strip prefix and attach condition.
                // Must happen here (Priority 7) because Priority 9 (spell catch-all) would
                // otherwise consume the line before Priority 14 for instants/sorceries.
                if let Some((aw_name, effect_text)) = strip_ability_word_with_name(&line) {
                    let effect_static = normalize_self_refs_for_static(&effect_text, card_name);
                    let mut defs = parse_static_line_with_graveyard_keyword_continuation(
                        &effect_static,
                        Some(raw_line),
                        Some(card_name),
                    );
                    if !defs.is_empty() {
                        if let Some(cond) = ability_word_to_condition(&aw_name) {
                            for def in &mut defs {
                                if def.condition.is_none() {
                                    def.condition = Some(cond.clone());
                                }
                            }
                        }
                        for def in &mut defs {
                            def.description = Some(line.to_string());
                        }
                        for __item in defs {
                            emitter.static_ir_at(
                                item_line,
                                StaticIr::from_definition(&effect_static, __item),
                            );
                        }
                        i += 1;
                        continue;
                    }
                }
                // B20: Handle compound "can't win/lose" lines by splitting
                // at " and " so both CantWinTheGame and CantLoseTheGame emit.
                // CR 104.3a / CR 104.3b: Both restrictions must be independent statics.
                if is_cant_win_lose_compound(&lower) {
                    for clause in static_line.split(" and ") {
                        let trimmed = clause.trim().trim_end_matches('.');
                        if !trimmed.is_empty() {
                            let clause_dot = format!("{trimmed}.");
                            for __item in parse_static_line_with_graveyard_keyword_continuation(
                                &clause_dot,
                                None,
                                None,
                            ) {
                                emitter.static_ir_at(
                                    item_line,
                                    StaticIr::from_definition(&clause_dot, __item),
                                );
                            }
                        }
                    }
                    i += 1;
                    continue;
                }
                // Compound clause: casting time restriction + per-turn limit joined by " and "
                // E.g., Fires of Invention: "You can cast spells only during your turn and
                // you can cast no more than two spells each turn."
                // CR 117.1a + CR 604.1: Both restrictions are independent statics.
                if is_compound_turn_limit(&lower) {
                    for clause in static_line.split(" and ") {
                        let trimmed = clause.trim().trim_end_matches('.');
                        if !trimmed.is_empty() {
                            let clause_dot = format!("{trimmed}.");
                            for __item in parse_static_line_with_graveyard_keyword_continuation(
                                &clause_dot,
                                None,
                                None,
                            ) {
                                emitter.static_ir_at(
                                    item_line,
                                    StaticIr::from_definition(&clause_dot, __item),
                                );
                            }
                        }
                    }
                    i += 1;
                    continue;
                }
                // Compound detection (CR 602.5 can't-be-activated, cross-mode conjunctions,
                // "attacks or blocks each combat if able" → MustAttack + MustBlock, life-total
                // locks, etc.) is already owned by `parse_static_line_multi`, which the wrapper
                // delegates to.
                let defs = parse_static_line_with_graveyard_keyword_continuation(
                    &static_line,
                    Some(raw_line),
                    Some(card_name),
                );
                if !defs.is_empty() {
                    for __item in defs {
                        emitter.static_ir_at(
                            item_line,
                            StaticIr::from_definition(&static_line, __item),
                        );
                    }
                    // CR 606.2 + CR 607.5: a refused by-reference loyalty sentence
                    // composed with an adopted static sibling (the whole-line fallback
                    // keeps the sibling and drops the leaf). Carry the refusal as the
                    // same typed `static_structure` residual 14a would have emitted —
                    // Matt review 5564241267 MED. Exactly-once: 14a owns empty-defs
                    // lines, so this arm and 14a are mutually exclusive.
                    if let Some(refused) = find_refused_loyalty_grant_sentence(&static_line) {
                        emitter.unsupported_ir_at(
                            item_line,
                            UnsupportedAbilityIr::new(
                                UnsupportedAbilityCategory::StaticStructure,
                                format!(
                                    "Static fallback adopted statics but dropped a refused loyalty-grant sentence: {refused}"
                                ),
                                line,
                            ),
                            min_x_value,
                        );
                    }
                    i += 1;
                    continue;
                }
            }
            // CR 601.2a + CR 113.6b: a line headed by a recognized cast permission
            // (graveyard, or the card's own exile tail) whose permission parser declined
            // is a STRICT gap. Falling through to the replacement/effect fallbacks
            // reclaims it as a partial parse (e.g. the "exile it instead" sentence
            // becomes a Moved replacement) and silently drops the permission's unmodeled
            // prefix, so emit the same typed `static_structure` residual the generic
            // unsupported dispatch would.
            if is_graveyard_cast_permission_lead(&lower) {
                emitter.unsupported_ir_at(
                    item_line,
                    UnsupportedAbilityIr::new(
                        UnsupportedAbilityCategory::StaticStructure,
                        format!("Static pattern matched but line failed static parser: {line}"),
                        line,
                    ),
                    min_x_value,
                );
                i += 1;
                continue;
            }
        }

        // CR 615 + CR 105.1: "Prevent all damage that sources of the color of your choice
        // would deal this turn." → Choose(Color) → PreventDamage chain.
        // Must run before Priority 8 (replacement) to avoid being caught as a passive shield.
        if is_spell
            && scan_contains(&lower, "prevent")
            && scan_contains(&lower, "damage")
            && scan_contains(&lower, "color of your choice")
        {
            use crate::types::ability::{
                ChoiceType, FilterProp, PreventionAmount, PreventionScope,
            };
            // CR 615 + CR 105.1: Build a source filter using IsChosenColor —
            // at resolution time the resolver reads ChosenAttribute::Color from
            // the source object and converts to a concrete HasColor filter.
            let mut source_filter = TypedFilter::default();
            source_filter.properties.push(FilterProp::CHOSEN_COLOR);
            let def = AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::Choose {
                    chooser: crate::types::ability::ControllerRef::You,
                    choice_type: ChoiceType::color(),
                    persist: true,
                    selection: crate::types::ability::TargetSelectionMode::Chosen,
                },
            )
            .sub_ability(AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::PreventDamage {
                    amount: PreventionAmount::All,
                    amount_dynamic: None,
                    target: TargetFilter::Any,
                    recipient_scope: EffectScope::Single,
                    scope: PreventionScope::AllDamage,
                    damage_source_filter: Some(TargetFilter::Typed(source_filter)),
                    prevention_duration: None,
                    lifetime: crate::types::ability::RedirectionLifetime::Continuous,
                },
            ))
            .description(line.to_string());
            emitter.ability_at(item_line, def);
            i += 1;
            continue;
        }

        // Instant/sorcery prevention text creates a resolving spell effect,
        // not a standing replacement definition. Let the effect-chain parser
        // preserve any preceding clauses ("You gain 1 life for each ...")
        // before the replacement classifier sees the prevention marker.
        //
        // CR 614.15: Exclude ability-word self-replacement lines whose body is
        // "if <cond>, instead <effect> ... the damage can't be prevented."
        // (Arrow Storm, Lightning Surge). For these, the prevention clause is a
        // sub-effect of the conditional override, not the line's primary effect —
        // routing the whole line through `parse_effect_chain_with_context` here
        // would swallow the leading conditional and drop the `instead` composition.
        // They must reach Priority 9, where `strip_instead_clause` extracts the
        // condition and the existing block composes a `ConditionInstead` sub-ability.
        let prevention_effect_text = strip_ability_word_with_name(&line)
            .map(|(_, effect)| effect)
            .unwrap_or_else(|| line.clone());
        let oneshot_damage_replacement = is_spell
            .then(|| parse_oneshot_damage_replacement(&lower, &ctx))
            .flatten();
        if is_spell
            && scan_contains(&lower, "prevent")
            && scan_contains(&lower, "damage")
            && !is_instead_replacement_line(&prevention_effect_text)
            && oneshot_damage_replacement.is_none()
        {
            ctx.subject = None;
            ctx.actor = None;
            // Routed through `parse_ability_ir_with_context` + `ability_ir_at`,
            // hence `lower_ability_ir`. The nested `parse_effect_chain_with_context`
            // entry shares this lowering and recognizer set, but withholds the
            // damage-target population permission that an ability root may grant.
            // Converting between the entries changes that permission default.
            // #6123 converted this site to the raw pair
            // `parse_effect_chain_ir` + `lower_effect_chain_ir` while hoisting the
            // Class-H replacement producers, which silently dropped three things the
            // entry point had been supplying: `finalize_effect_chain`, the
            // owner-library reveal anchor, and the `WithContext` whole-body
            // recognizer set. That made this the only spell path in the parser
            // lowering a whole ability body without them. Restored here.
            //
            // The guard runs on `lower_ability_ir(&ir)` for the same reason the
            // effect fallback below does: whether to emit at all is control flow,
            // and `has_unimplemented` reads a lowered root, so the predicate must
            // see the definition this site will actually emit. `lower_ability_ir`
            // is a pure `&AbilityIr -> AbilityDefinition`, so lowering here and
            // again in `ability_ir_at` repeats one computation rather than
            // performing two different ones.
            //
            // CR 207.2c: an ability word has no rules meaning, so the body is
            // read without it; its printed "if" is then read as the condition.
            let ir = parse_spell_line_ir(&prevention_effect_text, &mut ctx, card_spell_root);
            let lowered = lower_ability_ir(&ir);
            // A prevention with a target role or a dynamic quantity this route
            // cannot bind faithfully stays here as its gap: falling through would
            // let Priority 8 read it as a blanket, card-wide prevention
            // replacement (with an unconsumed X read as 0).
            let is_held_prevent_gap = any_unimplemented(&lowered, &|name| {
                name == PREVENT_DEALT_BY_TARGET_GAP
                    || name == PREVENT_RECIPIENT_TARGET_ROLE_GAP
                    || name == PREVENT_UNCONSUMED_QUANTITY_GAP
            });
            if !has_unimplemented(&lowered) || is_held_prevent_gap {
                emitter.ability_ir_at(item_line, ir);
                i += 1;
                continue;
            }
        }

        // The generic replacement priority below can lower the ordinary
        // one-shot forms (such as Carom). Keep this direct spell route limited
        // to the forms whose target hosting it cannot reconstruct.
        if let Some(effect) = oneshot_damage_replacement
            .filter(oneshot_damage_replacement_requires_direct_spell_route)
        {
            emitter.ability_at(
                item_line,
                AbilityDefinition::new(AbilityKind::Spell, effect).description(line.clone()),
            );
            i += 1;
            continue;
        }

        // Priority 8: Replacement patterns. Digital-only Alchemy (no CR
        // entry): a one-time-boon grant line is excluded even when the QUOTED
        // ability inside carries replacement tokens ("enters", "counter") —
        // routing it here feeds the wrapper to the counter grammar and
        // publishes a prose counter type (issue #7495). The spell catch-all
        // below parses the grant via `try_parse_boon_creation` instead.
        //
        // CR 608.2c + CR 611.2a: an instant/sorcery line that LEADS with an
        // instruction and carries its replacement wording only in a later
        // sentence ("~ deals 4 damage to target player or planeswalker. … If that
        // player … would gain life this turn, that player gains no life
        // instead." — Flames of the Blood Hand) is one spell ability: the rider is
        // a continuous effect with a stated duration created by the resolution,
        // read together with the instruction it follows. It skips the card-hosted
        // replacement routes here, which would claim the whole line as a single
        // replacement and drop the instruction, and reaches the spell chain at
        // Priority 9. Lines whose head sentence is itself the replacement — a
        // standalone replacement line (Nexus of Fate), a windowed installer
        // (Yawgmoth's Will), a durational lead (Plagiarize) — keep every route
        // below.
        let is_spell_instruction_with_replacement_rider =
            is_spell && is_instruction_led_replacement_rider(&lower);
        if !is_spell_instruction_with_replacement_rider
            && is_replacement_pattern(&lower)
            && !is_one_time_boon_grant_line(&lower)
        {
            // The replacement classifier correctly recognizes this prevention
            // wording, but the engine cannot yet model its continuous,
            // repeatable damage-event watcher. Preserve the precise `prevent`
            // gap rather than degrading it to the generic replacement-structure
            // fallback below.
            if has_each_time_event_relative_prevention(&lower) {
                emitter.ability_at(
                    item_line,
                    AbilityDefinition::new(
                        AbilityKind::Spell,
                        Effect::unimplemented("prevent", &line),
                    )
                    .description(line.clone()),
                );
                i += 1;
                continue;
            }
            // CR 208.2b + CR 614.1c + CR 614.12a: modal "As ~ enters, it becomes
            // your choice of [P/T profiles]" as-enters replacement (Primal Plasma,
            // Primal Clay, Corrupted Shapeshifter, Aquamorph Entity). This is a
            // single-sentence replacement line with NO bullet block, so the
            // Priority-1 `OracleBlockAst::AsEntersAnchorWordModal` block parser
            // never fires — it must be lowered here. [G2] It MUST run BEFORE the
            // generic `parse_replacement_sentence_sequence` / `parse_replacement_line`
            // parsers so those don't claim the "becomes your choice of" line as a
            // plain choice/animate and drop the per-mode gated statics.
            //
            // Plan 05b U0-40: the recognizer returns typed IR nodes instead of
            // pushing into the shared scratch. Emission order reproduces
            // `drain_result_vectors`' CATEGORY order exactly — the face-up
            // residual (an ability) first, then the per-mode statics, then the
            // choice replacement — because `emit_at` stamps
            // `ordinal_within_span` in emission order. Emitting directly rather
            // than draining the scratch is safe for the same reason the
            // `lower_as_enters_or_face_up_counters` site below gives: every
            // other `&mut result` handoff in this loop is drain-followed, so the
            // vectors are provably empty here. `result.modal` is a SINGLETON,
            // which `drain_result_vectors` never touched either, so the check
            // below is unchanged.
            if is_as_enters_becomes_choice_pattern(&lower) {
                if let Some(modal_ir) = lower_as_enters_becomes_choice_modal(&line) {
                    if let Some(residual) = modal_ir.face_up_residual {
                        emitter.ability_at(item_line, residual);
                    }
                    emitter.emit_ir_nodes_at(item_line, modal_ir.nodes, OuterRoute::Modal);
                    if result.modal.is_some() {
                        modal_line.get_or_insert(item_line);
                    }
                    i += 1;
                    continue;
                }
            }
            // CR 614.1c + CR 708.11: dual "As ~ enters[ or is turned face up],
            // put X +1/+1 counters on it, where X is …" (Crowd-Control Warden).
            // A single sentence that never splits on `.`, so it needs a
            // multi-emit-into-`result` path (one `Moved`/Battlefield + one
            // `TurnFaceUp` replacement sharing the PutCounter execute). Runs BEFORE
            // the generic sequence/line parsers, whose per-arm parsers each return
            // one definition and cannot emit the dual pair. The tight
            // PutCounter-SelfRef guard makes it fall through on any non-counter
            // as-enters line, so the choose/becomes/enters-with siblings are safe.
            // Emits directly rather than draining the shared scratch: this is
            // the only vector this recognizer ever wrote, and every other
            // `&mut result` handoff in the loop is drain-followed, so the
            // scratch is provably empty here.
            if let Some(replacement_irs) = lower_as_enters_or_face_up_counters(&line) {
                for replacement_ir in replacement_irs {
                    emitter.replacement_ir_at(item_line, replacement_ir);
                }
                i += 1;
                continue;
            }
            // CR 614.1a + CR 616.1: "Prevent all [combat] damage that would
            // be dealt to and dealt by <subject>" is an English ellipsis that
            // needs TWO independent `ReplacementDefinition`s (recipient half +
            // source half) from one physical sentence — the same "one line ->
            // Vec<ReplacementIr>" multi-emit shape `lower_as_enters_or_face_up_counters`
            // uses above, so it runs at the same tier, right after it. Must
            // also run BEFORE `parse_replacement_sentence_sequence_ir` below,
            // not just before the generic single-definition
            // `parse_replacement_line_ir`: if a future card ever puts this
            // ellipsis sentence on the same physical line as a second
            // period-terminated replacement sentence, the sequence parser
            // would otherwise treat the ellipsis sentence as one more ordinary
            // sentence and hand it to `parse_replacement_line_ir` per-sentence
            // (via its own internal loop), which can only ever populate one of
            // the two scoping fields — silently reintroducing this PR's bug
            // for that shape. No card in the current corpus combines the two,
            // so this was a latent gap (review-impl finding on PR #7615), not
            // an active misparse.
            if let Some(definitions) = parse_bidirectional_damage_prevention(&lower, &line) {
                for definition in definitions {
                    emitter.replacement_ir_at(
                        item_line,
                        ReplacementIr::from_definition(&line, definition),
                    );
                }
                i += 1;
                continue;
            }
            // CR 614.1c: Effects that read "[This permanent] enters with ...",
            // "As [this permanent] enters ...", or "[This permanent] enters as ..."
            // are replacement effects.
            // CR 614.12: Some replacement effects modify how a permanent enters the battlefield.
            // A single Oracle paragraph can contain multiple independent ETB
            // replacement sentences. Parse each replacement sentence instead of
            // letting the first successful parser drop sibling modifiers.
            match parse_replacement_sentence_sequence_ir(&line, card_name) {
                Ok(Some(replacement_irs)) => {
                    for replacement_ir in replacement_irs {
                        emitter.emit_at(
                            item_line,
                            OracleNodeIr::Replacement(replacement_ir),
                            OuterRoute::Replacement,
                        );
                    }
                    i += 1;
                    continue;
                }
                Err(gap) => {
                    emitter.ability_at(item_line, gap.gap_ability(&line));
                    i += 1;
                    continue;
                }
                Ok(None) => {}
            }
            if let Some(replacement_ir) = parse_replacement_line_ir(&line, card_name) {
                emitter.emit_at(
                    item_line,
                    OracleNodeIr::Replacement(replacement_ir),
                    OuterRoute::Replacement,
                );
                i += 1;
                continue;
            }
            // CR 207.2c: An ability word (e.g. "Venom Blast —") is an italicized
            // flavor marker with no rules meaning — its replacement body must
            // parse through the ordinary replacement machinery. Strip the
            // prefix and retry so named static-replacement ability words
            // (Spider-Woman's "Venom Blast — Artifacts and creatures your
            // opponents control enter tapped.") reach the external-entry parser
            // exactly as the unprefixed Blind Obedience / Authority of the
            // Consuls lines do.
            if let Some(effect_text) = strip_ability_word(&line) {
                match parse_replacement_sentence_sequence_ir(&effect_text, card_name) {
                    Ok(Some(replacement_irs)) => {
                        for replacement_ir in replacement_irs {
                            emitter.emit_at(
                                item_line,
                                OracleNodeIr::Replacement(replacement_ir),
                                OuterRoute::Replacement,
                            );
                        }
                        i += 1;
                        continue;
                    }
                    Err(gap) => {
                        emitter.ability_at(item_line, gap.gap_ability(&line));
                        i += 1;
                        continue;
                    }
                    Ok(None) => {}
                }
                if let Some(replacement_ir) = parse_replacement_line_ir(&effect_text, card_name) {
                    emitter.emit_at(
                        item_line,
                        OracleNodeIr::Replacement(replacement_ir),
                        OuterRoute::Replacement,
                    );
                    i += 1;
                    continue;
                }
            }
            // CR 604.2 + CR 611.2a: last resort inside the replacement tier.
            // Every route above builds a CARD-HOSTED definition, and the printed-
            // static front door declines any definition that states its own
            // window ("… from anywhere this turn, …") — a printed static states
            // none, so such a definition was created by a resolving spell or
            // ability and belongs in the floating store instead. This line has no
            // imperative lead, so it never reaches the effect-chain route above
            // either; without the lift the clause would be recorded as a gap the
            // parser can in fact represent.
            if let Some(ir) = parse_windowed_replacement_install_ir(&line) {
                emitter.ability_ir_at(item_line, ir);
                i += 1;
                continue;
            }
            // CR 614.1c + CR 122.6: record the parser-owned gate or Clause
            // decline when the preceding replacement attempts did not claim
            // this line. Earlier successful parses are unchanged.
            if let Some(gap) = enters_with_fails_closed(&line, card_name) {
                emitter.ability_at(item_line, gap.gap_ability(&line));
                i += 1;
                continue;
            }
            // CR 615.1a: a prevention shield whose printed source scope or coordinated
            // clause cannot be carried is recorded as an `Effect::unimplemented` gap rather
            // than left for a later route (the effect-first `dispatch_line_nom`) to claim.
            if let Some(reason) = damage_prevention_fails_closed(&line, card_name) {
                emitter.ability_at(
                    item_line,
                    AbilityDefinition::new(
                        AbilityKind::Spell,
                        Effect::unimplemented(reason.gap_name(), &line),
                    )
                    .description(line.clone()),
                );
                i += 1;
                continue;
            }
        }

        // CR 614.1c: replacement-tier last resort for "As ~ enters, <one-shot>"
        // frame lines no earlier route claimed; runs after Priority 8 so every
        // specific as-enters arm keeps its lines.
        if is_as_self_enters_frame(&lower)
            && emit_as_enters_one_shot(&mut emitter, item_line, &line, card_name)
        {
            i += 1;
            continue;
        }

        if let Some(def) = try_parse_opening_hand_reveal_delayed_trigger(&line, &lower) {
            emitter.ability_with_provenance_at_route(item_line, def, OuterRoute::ImperativeEffect);
            i += 1;
            continue;
        }

        // CR 103.5b: "Any time you could mulligan and ~ is in your hand, you may ..."
        // (Serum Powder, No-Regrets Egret). Mulligan-time abilities never resolve
        // through the stack — see `AbilityKind::Mulligan` and the guard in
        // `effects/mod.rs`. Runtime dispatch lives in `mulligan.rs`.
        if let Some(ir) = try_parse_mulligan_time_ability(&line, &lower) {
            emitter.ability_ir_at(item_line, ir);
            i += 1;
            continue;
        }

        // Priority 8c: "If this card is in your opening hand, you may begin the game with it on the battlefield"
        // CR 103.6: The Leyline rule — opt-in at game start, never compelled.
        // `parse_begin_game_clause` is the sole detector — the parser IS the
        // detector; there is no string pre-filter. It also captures the
        // optional "with [counters] on it" clause and the optional "If you do,
        // [effect]" dependent sub-ability.
        if let Some(def) = parse_begin_game_clause(&line, &lower) {
            emitter.ability_with_provenance_at_route(item_line, def, OuterRoute::ImperativeEffect);
            i += 1;
            continue;
        }

        // Priority 8c-strive: Skip strive lines (cost already extracted in pre-parse above).
        // Must run before Priority 9 (spell imperative catch-all) which would otherwise
        // consume the entire "Strive — This spell costs..." line as an unimplemented ability.
        if result.strive_cost.is_some() && parse_strive_cost_line(&line).is_some() {
            i += 1;
            continue;
        }

        // CR 601.3: "Cast this spell only [condition]" — applies to any card type, not just instants/sorceries.
        if let Some(restrictions) = parse_casting_restriction_line(&line) {
            for __item in restrictions {
                emitter.casting_restriction_at(item_line, __item);
            }
            i += 1;
            continue;
        }

        if let Some(option) = parse_spell_casting_option_line(&line, card_name) {
            emitter.casting_option_at(item_line, option);
            i += 1;
            continue;
        }

        // CR 601.3: a "Cast this spell only …" line whose restriction could not be
        // represented is still a casting restriction, not a spell instruction. Record it as
        // an `Effect::unimplemented` gap rather than let the spell-imperative route read it
        // as a conditional self-recast (`CastFromZone`) that drops the restriction.
        if is_cast_this_spell_only_line(&line) {
            emitter.ability_at(
                item_line,
                AbilityDefinition::new(
                    AbilityKind::Spell,
                    Effect::unimplemented("casting_restriction", &line),
                )
                .description(line.clone()),
            );
            i += 1;
            continue;
        }

        // CR 706: Die roll table — "Roll a dN" followed by "min—max | effect" lines.
        // Consumes the header + all table lines and produces a single RollDie ability.
        if let Some((def, next_i)) = try_parse_die_roll_table(
            &lines,
            i,
            &line,
            if is_spell {
                AbilityKind::Spell
            } else {
                AbilityKind::Activated
            },
        ) {
            emitter.ability_at(item_line, def);
            i = next_i;
            continue;
        }

        // CR 702.62a: Suspend N—{cost} — parse count and cost from Oracle text.
        // Must run before the spell imperative catch-all (priority 9) so the line
        // is intercepted as a keyword, not parsed as an Unimplemented ability.
        // Spells (instants/sorceries) with Suspend would otherwise be caught by
        // the is_spell branch and produce an Unimplemented effect.
        if lower_starts_with(&lower, "suspend ") {
            if let Some(kw) = parse_router_keyword_fragment(&lower) {
                emitter.keyword_at(item_line, raise_suspend_x_floor(kw, min_x_value));
                i += 1;
                continue;
            }
        }

        // Digital-only Specialize: "specialize {cost}" — MTGJSON may omit the keyword
        // when it appears as a standalone rules line; intercept before dispatch fallback.
        if lower_starts_with(&lower, "specialize ") {
            if let Some(kw) = parse_router_keyword_fragment(&lower) {
                emitter.keyword_at(item_line, kw);
                i += 1;
                continue;
            }
        }

        // Harmonize {cost} — parse mana cost from Oracle text.
        // Must run before the spell imperative catch-all (priority 9) so the line
        // is intercepted as a keyword, not parsed as an effect.
        // MTGJSON keywords array only says "Harmonize" (no cost), so we extract cost here.
        // Format: "Harmonize {cost} (reminder text)" — space-separated.
        // Note: When MTGJSON provides "Harmonize" in keywords, the strict keyword list at
        // priority 1b already handles this. This is a fallback for test/edge cases.
        if lower_starts_with(&lower, "harmonize ") {
            if let Some(harmonize_kw) = parse_harmonize_keyword(&line) {
                emitter.keyword_at(item_line, harmonize_kw);
                i += 1;
                continue;
            }
        }

        // CR 702.187b: Mayhem {cost} — parse mana cost from Oracle text, same as
        // Harmonize. MTGJSON's keywords array carries only the bare "Mayhem"
        // name, so the cost is extracted here. Must run before the spell
        // imperative catch-all so the line is a keyword, not an effect.
        if lower_starts_with(&lower, "mayhem ") {
            if let Some(mayhem_kw) = parse_mayhem_keyword(&line) {
                emitter.keyword_at(item_line, mayhem_kw);
                i += 1;
                continue;
            }
        }

        // Priority 8f: CR 702.33 Kicker / CR 702.33c Multikicker / CR 702.56 Replicate /
        // CR 702.187 Mayhem cost lines — must run BEFORE Priority 9 (spell catch-all) so
        // these keyword declarations on spell cards don't become Unimplemented.
        // We cannot use is_keyword_cost_line here because it would also catch "flashback"
        // etc. whose specific em-dash parsers run between Priority 9 and Priority 13.
        // Note: "mayhem" IS in is_keyword_cost_line and is handled at Priority 1b via MTGJSON
        // keywords when present; this guard catches it when keywords[] is empty.
        //
        // Two defects fixed here (task #123), both of which made this the worst site:
        //  (a) CLASS-A SILENT SWALLOW. `i += 1; continue;` used to sit OUTSIDE both
        //      `if let Some` blocks, so a candidate line that NEITHER parser could
        //      parse was consumed with no keyword, no additional cost, and no
        //      diagnostic — it vanished and the card rendered as fully supported.
        //      The line is now consumed only if something was actually recorded.
        //  (b) NO WORD BOUNDARY. The dispatch was a bare `alt((tag("kicker"), …))`,
        //      so it matched any line merely STARTING with those letters —
        //      "Kickerfoo {2}" was accepted and then vanished via (a).
        //      `is_kicker_family_line` shares `is_keyword_cost_line`'s boundary rule.
        if is_kicker_family_line(&lower) {
            let mut recorded = false;
            if let Some(cost) = parse_kicker_additional_cost_line(&line, &lower) {
                merge_kicker_additional_cost(&mut result.additional_cost, cost);
                additional_cost_line.get_or_insert(item_line);
                emit_kicker_x_floor(&mut emitter, item_line, min_x_value);
                recorded = true;
            }
            if let Some(kw) = parse_router_keyword_fragment(&lower) {
                emitter.keyword_at(item_line, kw);
                recorded = true;
            }
            if recorded {
                i += 1;
                continue;
            }
            // Nothing parsed: fall through to the spell catch-all / priority 15 so the
            // line becomes an honest, exact-unit `Effect::Unimplemented`.
        }

        // CR 702.27a: Buyback em-dash form — "Buyback—Sacrifice a land." (Constant
        // Mists) etc. MTGJSON omits the Buyback keyword when the cost is non-mana,
        // so the priority-1b keyword list bails and the line would otherwise fall through
        // to the spell-effect catch-all and produce `Unimplemented`. Intercept here
        // before the spell catch-all, mirroring the Flashback em-dash intercept above.
        // structural: not dispatch — em-dash char presence gates the cost sub-parser,
        // which uses nom combinators in `parse_buyback_cost` / `parse_oracle_cost`.
        if lower_starts_with(&lower, "buyback") && line.contains('\u{2014}') {
            let lower_clean = lower.trim_end_matches('.').trim();
            if let Some(kw) = parse_router_keyword_fragment(lower_clean) {
                emitter.keyword_at(item_line, kw);
                i += 1;
                continue;
            }
        }

        // CR 702.120a: Escalate is a keyword additional-cost declaration on
        // modal spells. Intercept before the instant/sorcery effect catch-all
        // so "Escalate—Tap an untapped creature you control." is extracted as
        // keyword data instead of an Unimplemented spell ability.
        if tag::<_, _, OracleError<'_>>("escalate")
            .parse(lower.as_str())
            .is_ok()
        {
            let lower_clean = lower.trim_end_matches('.').trim();
            if let Some(kw) = parse_router_keyword_fragment(lower_clean) {
                emitter.keyword_at(item_line, kw);
                i += 1;
                continue;
            }
        }

        // Priority 9: Imperative verb for instants/sorceries
        if is_spell {
            // CR 702.29a/e + CR 702.27a: Keyword-cost lines (cycling, flashback,
            // suspend, …) are not spell resolution instructions. Without this
            // guard, a sorcery whose Oracle text prints a spell effect followed
            // by a cycling line (Fractured Sanity, Decree of Justice) routes
            // "Cycling {cost}" through the spell catch-all and produces an
            // `Unimplemented` spell ability instead of extracting the keyword
            // for `synthesize_cycling`. Continuation-line protection already
            // lives in `is_spell_resolution_instruction_line`; this covers the
            // case where the keyword-cost line is its own main-loop iteration.
            // Consume-on-success: the candidate recognizer is a filter, not
            // evidence. Only a complete strict parse (keyword + permitted P/R/M
            // tail) licenses advancing past the line. A candidate we cannot
            // strictly parse — "Cycling {2} if you control an artifact" — falls
            // through to spell-effect parsing and becomes an honest, exact-unit
            // `Effect::Unimplemented` rather than vanishing.
            if let Some(routed) = parse_router_keyword_line(&line) {
                if let Some(keyword) = routed.keyword {
                    emitter.keyword_at(item_line, keyword);
                }
                i += 1;
                continue;
            }

            // B7: Strip ability-word prefix and attach condition for spell effects.
            let mut spell_body_lines = Vec::new();
            let mut spell_description_lines = Vec::new();
            let Some(prepared_line) = prepare_spell_resolution_line(&line) else {
                i += 1;
                continue;
            };
            let aw_condition = prepared_line.ability_word_condition.clone();
            let mut spell_min_x_value = min_x_value.max(prepared_line.min_x_value);
            spell_body_lines.push(prepared_line.effect_text.clone());
            spell_description_lines.push(prepared_line.line);

            let mut next_i = i + 1;
            while next_i < lines.len() {
                if level_consumed.contains(&next_i)
                    || preparsed_consumed.contains(&next_i)
                    || spacecraft_consumed.contains(&next_i)
                    // CR 706.3b: a results-table row belongs to its paragraph's
                    // die roll, never to the spell-resolution continuation. Stop
                    // the loop AT the first row so the attach pass below starts
                    // on row 1 and collects the whole table in one call; a loop
                    // that swallows row 1 leaves the collector's cursor past it
                    // and silently drops that row from the table.
                    //
                    // The parser IS the detector: this calls the SAME
                    // `all_consuming` row grammar function
                    // `parse_die_result_branches_ir` calls, so the loop and the
                    // collector cannot disagree about what a ROW is.
                    //
                    // Bound of that claim, stated exactly: the collector applies
                    // `strip_reminder_text` to the line before parsing it and
                    // this guard does not, so the two can still disagree about a
                    // row whose prefix is preceded by reminder text. No printed
                    // card has one. What is shared is the row grammar itself, not
                    // the whole pre-processing pipeline.
                    //
                    // The RAW line is passed, not a prepared one — the grammar
                    // does its own `trim()`, and preparing a table row would
                    // rewrite the very text being classified.
                    || crate::parser::oracle_effect::imperative::try_parse_die_result_line(
                        lines[next_i],
                    )
                    .is_some()
                    || parse_oracle_block(&lines, next_i).is_some()
                {
                    break;
                }

                let Some(next_prepared) = prepare_spell_resolution_line(lines[next_i]) else {
                    let next_line = strip_reminder_text(lines[next_i].trim());
                    let next_min_x_value = x_annotation_min_value(&next_line);
                    let next_stripped = strip_x_cant_be_zero_suffix(&next_line);
                    let next_stripped = if let Some((remaining, _)) =
                        extract_spend_only_on_x_prefix(&next_stripped)
                    {
                        remaining
                    } else {
                        &next_stripped
                    };
                    if next_stripped.is_empty() {
                        if next_min_x_value > 0 {
                            spell_min_x_value = spell_min_x_value.max(next_min_x_value);
                        }
                        next_i += 1;
                    }
                    break;
                };

                if next_prepared.has_ability_word_prefix
                    || starts_with_until_duration(&next_prepared.effect_text)
                    || ends_with_quoted_activated_ability(&prepared_line.effect_text)
                    || is_self_exile_cleanup_line(&next_prepared.effect_text, card_name)
                    || is_standalone_spell_keyword_action_line(&prepared_line.effect_text)
                    || lower_starts_with(&next_prepared.effect_text.to_lowercase(), "flashback")
                    || !is_spell_resolution_instruction_line(
                        &next_prepared,
                        card_name,
                        mtgjson_keyword_names,
                        &result,
                        &mut ctx,
                    )
                {
                    break;
                }

                spell_body_lines.push(next_prepared.effect_text);
                spell_min_x_value = spell_min_x_value.max(next_prepared.min_x_value);
                spell_description_lines.push(next_prepared.line);
                next_i += 1;
            }

            let effect_line = spell_body_lines.join(" ");
            let description = spell_description_lines.join("\n");
            // CR 608.2c: Pre-strip "instead if [condition]" or trailing "instead"
            // from the effect text before chain parsing. This allows
            // strip_mana_value_conditional inside the chain parser to handle
            // mid-position MV conditions (e.g., "if it has mana value 4 or less")
            // that precede "instead if [ability word condition]".
            let (effect_line_clean, instead_condition, is_instead) =
                strip_instead_clause(&effect_line, &mut ctx);
            let parse_line = if is_instead {
                effect_line_clean.as_str()
            } else {
                effect_line.as_str()
            };
            ctx.subject = None;
            ctx.actor = None;
            // CR 701.38 (Council's-dilemma vote) + CR 101.4 (APNAP for
            // Battlebond friend-or-foe — no dedicated CR section). Both
            // shapes produce a single Vote effect with per-choice sub-effects. The
            // dispatcher in `parse_vote_block` recognises the entire opener +
            // per-class clauses and returns a synthesised AbilityDefinition;
            // when it matches we use that directly rather than chunk-splitting
            // the text through `parse_effect_chain_with_context`, which would
            // mis-parse `"For each player, choose friend or foe."` as an
            // Unimplemented chunk and leave the per-class clauses to chain as
            // ordinary sequential effects.
            // CR 700.3: Pile-separation primitive (Make an Example and the
            // Liliana −6 / Fact-or-Fiction family). The dispatcher consumes
            // the entire three-sentence block as a single effect — chain
            // parsing would mis-parse "Each opponent separates ..." as
            // Unimplemented{separate} followed by a stray Sacrifice
            // sub-ability with a `repeat_for` rider.
            let mut ability_ir = if let Some((pile, tail)) =
                crate::parser::oracle_separate_piles::parse_separate_into_piles_ir(
                    parse_line,
                    AbilityKind::Spell,
                    &ctx,
                ) {
                AbilityIr {
                    source_text: parse_line.to_string(),
                    body: if tail.is_empty() {
                        pile.effect_chain(AbilityKind::Spell)
                    } else {
                        crate::parser::oracle_effect::parse_effect_chain_ir_ability_root(
                            parse_line,
                            AbilityKind::Spell,
                            &mut ctx,
                        )
                    },
                    shell: AbilityShellIr::default(),
                    die_results: vec![],
                    root_transforms: vec![],
                    modal: None,
                }
            } else if let Some(vote) = crate::parser::oracle_vote::parse_vote_block_ir(
                parse_line,
                AbilityKind::Spell,
                &ctx,
            ) {
                AbilityIr {
                    source_text: parse_line.to_string(),
                    body: vote.effect_chain(AbilityKind::Spell),
                    shell: AbilityShellIr::default(),
                    die_results: vec![],
                    root_transforms: vec![],
                    modal: None,
                }
            } else {
                parse_spell_line_ir(parse_line, &mut ctx, card_spell_root)
            };

            // CR 614.15 + CR 608.2c: a PARTIAL cross-line self-replacement whose
            // antecedent is a `Dig` ("Reveal the top five cards of your library. You
            // may put a creature card from among them into your hand. Put the rest
            // into your graveyard." / "Spell mastery — If <cond>, put up to TWO
            // creature cards from among the revealed cards into your hand INSTEAD OF
            // ONE.").
            //
            // The override's body cannot stand on its own: parsed in isolation it
            // lowers to a bare `ChangeZone`, dropping the reveal, the library source
            // and the rest-to-graveyard rider that the printed Dig carries. Binding
            // THAT as the replacement would trade the double-execution for an effect
            // LOSS. `try_parse_dig_instead_alternative` is the existing
            // antecedent-parameterized handler for exactly this: it rebuilds the
            // alternative as a full `Dig` that reuses the preceding Dig's source and
            // reveal-mode and swaps only what the override actually changes
            // (keep_count / up_to / filter / destination). It is reached intra-chain
            // via the chunk ladder; here we hand it the previous LINE's def as the
            // antecedent, which is the same relationship across a line boundary.
            //
            // The resulting alternative carries its own condition, so it flows into
            // the ability-word merge and the cross-line binder below exactly like any
            // other override — the binder wraps it in `ConditionInstead` and parks the
            // printed Dig as the `else_ability` fallback.
            //
            // A search antecedent has the same problem and the same answer: "search
            // your library for up to three basic Forest cards instead of two" (Nissa's
            // Pilgrimage) and "put that card onto the battlefield instead of putting it
            // into your hand" (Caravan Vigil) name one part of the printed search.
            // `try_parse_search_instead_alternative` rebuilds the whole ability with
            // that part changed.
            let previous_spell = emitter.last_ability_definition();
            let override_alternative = previous_spell.as_ref().and_then(|previous| {
                crate::parser::oracle_effect::conditions::try_parse_dig_instead_alternative(
                    &effect_line,
                    Some(previous),
                    AbilityKind::Spell,
                    &mut ctx,
                )
                .or_else(|| {
                    crate::parser::oracle_effect::conditions::try_parse_search_instead_alternative(
                        &effect_line,
                        Some(previous),
                        AbilityKind::Spell,
                        &mut ctx,
                    )
                })
            });
            let is_cross_line_alternative = override_alternative.is_some();
            if let Some(alt) = override_alternative {
                ability_ir = alt;
            }

            ability_ir
                .root_transforms
                .push(AbilityRootTransform::SetMinXValue(spell_min_x_value));
            ability_ir
                .root_transforms
                .push(AbilityRootTransform::SetDescription(description.clone()));
            // CR 608.2c: Compose ability word condition with chain-extracted condition.
            // When both exist (e.g., Revolt + MV ≤ 4), compose through
            // `merge_ability_condition` which dedupes structurally-equal conditions
            // (e.g., "Delirium —" ability word + literal "if there are four or more
            // card types..." phrase both emit the same `QuantityCheck`) and flattens
            // nested `And` trees.
            // Ability-word condition (if any) is the "existing" baseline —
            // the chain-extracted condition is merged onto it, preserving the
            // historical `[ability_word, chain]` ordering when both are distinct.
            let ability_word_condition = ability_word_to_ability_condition(&aw_condition, &mut ctx);
            let selector = match (&ability_word_condition, &instead_condition) {
                (Some(word), Some(instead)) => {
                    Some(merge_ability_condition(Some(word.clone()), instead.clone()))
                }
                (word, instead) => word.clone().or_else(|| instead.clone()),
            };
            // CR 614.6 + CR 614.15: a bound override carries its paragraph selector
            // to the fold rather than merging it into the body's own guard.
            let binds_override = (is_instead
                || is_cross_line_alternative
                || is_instead_replacement_line(&effect_line))
                && emitter.last_ability_id().is_some()
                && (selector.is_some() || lower_ability_ir(&ability_ir).condition.is_some());
            if !binds_override {
                if let Some(ability_word_condition) = ability_word_condition {
                    ability_ir
                        .root_transforms
                        .push(AbilityRootTransform::PrependCondition(
                            ability_word_condition,
                        ));
                }
                if let Some(instead_condition) = instead_condition {
                    ability_ir
                        .root_transforms
                        .push(AbilityRootTransform::AppendCondition(instead_condition));
                }
            }
            i = next_i;
            // CR 706.3b: An immediately following valid results table belongs to
            // this paragraph's die roll, even when the same ability has later
            // instructions based on that result.
            i = attach_following_die_result_table(&mut ability_ir, &lines, i);
            // CR 608.2c + CR 614.15: Cross-line "instead" self-replacement — a
            // separate printed line (usually an ability word, per CR 614.15)
            // replaces the preceding ability's effect. Emit the paragraph as its
            // own document item, then record the parse-time relation so lowering
            // can bind it to the preceding item's stable id.
            // CR 614.15: the residual self-replacement printings. The three gates above
            // recognize the shapes we can BIND: the whole-clause forms (bare trailing
            // "instead", ", instead <effect>", "<effect> instead if <cond>") and the
            // partial forms whose antecedent is a Dig or a library search. Everything
            // else that is still a self-replacement override reaches here — e.g. a
            // partial override whose replaced instruction is not the first of its
            // ability (Talent of the Telepath: "you may cast up to two instant and/or
            // sorcery spells from among the revealed cards instead of one").
            //
            // Those need a clause-level antecedent selection and a tail that survives in
            // BOTH branches, which the FirstEmitted binder cannot express. We do NOT
            // guess at them — but neither may they be published as independent abilities,
            // which is what happened before and made the engine run the base effect AND
            // the replacement (CR 614.6). They fall to the honest-failure floor below.
            //
            // The "would" exclusion is CR 614.1: a replacement effect watches for an
            // event that WOULD happen. A "would" clause names an EVENT (CR 614.1a) and is
            // owned by the replacement machinery, not by this self-replacement binder —
            // claiming it here would replace a working rider encoding with an honest red.
            let effect_line_lower = effect_line.to_lowercase();
            let is_unbindable_self_replacement = scan_contains(&effect_line_lower, "instead")
                && !scan_contains(&effect_line_lower, "would");

            if is_instead || is_cross_line_alternative || is_instead_replacement_line(&effect_line)
            {
                if binds_override {
                    // CR 601.2c + CR 614.15: The alternate damage uses the
                    // original recipient. Until the compound recipient and its
                    // prevention rider can be lowered together, keep the whole
                    // alternative as a gap to avoid adding an announcement slot.
                    if scan_at_word_boundaries(&parse_line.to_lowercase(), |input| {
                        (
                            tag("damage to "),
                            tag("that permanent or player"),
                            tag(" and "),
                            alt((tag("the damage "), tag("that damage "))),
                            alt((tag("can't be prevented"), tag("cannot be prevented"))),
                        )
                            .parse(input)
                    })
                    .is_some()
                    {
                        apply_instead_override_residual_floor(
                            &mut ability_ir,
                            &description,
                            ResidualConditionPolicy::Preserve,
                        );
                    }
                    let base = emitter
                        .last_ability_id()
                        .expect("a bound override has a preceding ability");
                    let Some(_) = previous_spell else {
                        unreachable!(
                            "`spells_emitted` holds only spell nodes, and all three spell shapes lower"
                        );
                    };
                    let override_item = emitter.ability_ir_at(item_line, ability_ir);
                    document_relations.push(DocumentRelationIr::SelfReplacementOverride {
                        base,
                        override_item,
                        selector,
                    });
                    continue;
                } else if lower_ability_ir(&ability_ir).condition.is_none()
                    && emitter.last_ability_node().is_some()
                {
                    // CR 614.6: "If an event is replaced, it never happens."
                    //
                    // The line IS a self-replacement override of the preceding
                    // ability, but no condition lowered for it (from the clause, the
                    // trailing "instead if <cond>", or an ability word), so there is
                    // nothing to branch on and the override CANNOT be bound.
                    //
                    // Publishing it as an independent ability — which is what used to
                    // happen — is the one thing we must never do: the engine then
                    // performs the base effect AND the replacement, unconditionally.
                    // Anoint with Affliction ("Corrupted — Exile that creature instead
                    // if its controller has three or more poison counters") published a
                    // second, condition-less `ChangeZone -> Exile` and exiled the target
                    // even when the printed "mana value 3 or less" gate had already
                    // refused to, and even with zero poison counters in play.
                    //
                    // Fail honestly instead: the base ability stands as printed and the
                    // unbindable override is reported as unimplemented. This mirrors the
                    // intra-chain `InsteadLowering::ConditionUnlowerable` floor.
                    apply_instead_override_residual_floor(
                        &mut ability_ir,
                        &effect_line,
                        ResidualConditionPolicy::Preserve,
                    );
                }
            } else if is_unbindable_self_replacement && emitter.last_ability_node().is_some() {
                // CR 614.6 + CR 614.15: the residual self-replacement printings — a
                // PARTIAL override that neither alternative builder above could rebuild,
                // e.g. one whose replaced instruction is not the first of its ability
                // (Talent of the Telepath: "you may cast up to two instant and/or
                // sorcery spells from among the revealed cards instead of one").
                //
                // These have a perfectly good condition, so it is tempting to hand them to
                // the binder above. That would be WRONG, and silently so: the binder binds
                // the FIRST emitted clause and parks the base's tail in `else_ability`,
                // which the runtime walks ONLY when the swap does not fire. Talent
                // of the Telepath would then cast from cards it never revealed. That
                // trades a double-execution for an effect LOSS — a different silent wrong.
                //
                // A faithful bind needs clause-level antecedent selection plus a tail that
                // survives in BOTH branches. Until that exists, fail honestly: the base
                // ability stands exactly as printed and the override is reported
                // unimplemented. Never an independent ability.
                apply_instead_override_residual_floor(
                    &mut ability_ir,
                    &effect_line,
                    ResidualConditionPolicy::Clear,
                );
            }
            emitter.ability_ir_at(item_line, ability_ir);
            continue;
        }

        // Priority 12: Roman numeral chapters (saga) — skip
        if is_saga_chapter(dispatch_line) {
            i += 1;
            continue;
        }

        // "The flashback cost is equal to its mana cost" → extract Flashback keyword
        if is_flashback_equal_mana_cost(&lower) {
            if parsed_result_recently_granted_flashback(&emitter) {
                i += 1;
                continue;
            }
            emitter.keyword_at(
                item_line,
                Keyword::Flashback(crate::types::keywords::FlashbackCost::Mana(
                    crate::types::mana::ManaCost::SelfManaCost,
                )),
            );
            i += 1;
            continue;
        }

        // CR 702.49d: Commander ninjutsu is not in MTGJSON keywords — extract explicitly.
        if lower_starts_with(&lower, "commander ninjutsu ") {
            if let Some(kw) = parse_router_keyword_fragment(&lower) {
                emitter.keyword_at(item_line, kw);
                i += 1;
                continue;
            }
        }

        // CR 702.138a: Escape is extracted by the generic keyword-cost guards —
        // the `is_spell` guard above (Priority 9) for instants/sorceries and the
        // `is_keyword_cost_line` guard below (Priority 13) for permanents — via the
        // `escape—` branch registered in `parse_keyword_line_core`, alongside its
        // evoke/embalm/eternalize/escalate em-dash siblings. No dedicated intercept
        // is needed here.

        // CR 702.24: Cumulative upkeep — parse cost from Oracle text.
        // Must run before is_keyword_cost_line so the line is not silently skipped.
        // Format: "Cumulative upkeep—[cost]" or "Cumulative upkeep {mana}" (space-separated).
        if lower_starts_with(&lower, "cumulative upkeep") {
            if let Some(kw) = parse_cumulative_upkeep_keyword(&line) {
                emitter.keyword_at(item_line, kw);
                i += 1;
                continue;
            }
        }

        // Priority 13: Keyword cost lines — extract keyword if parseable, then skip.
        // MTGJSON provides keyword names (e.g. "Morph") but not parameterized forms.
        // The Oracle text has the full form (e.g. "Morph {2}{B}{G}{U}") which we extract here.
        if lower_starts_with(&lower, "flashback") {
            if let Some((flashback_part, reduction_part)) =
                split_flashback_trailing_self_spell_cost_reduction(&line, &lower)
            {
                // ATOMIC + consume-on-success — see the identical split above (priority 7
                // guard). Both halves must parse or the line is not consumed.
                let flashback_lower = flashback_part.to_lowercase();
                if let (Some(kw), Some(def)) = (
                    parse_router_keyword_fragment(&flashback_lower),
                    parse_flashback_trailing_self_spell_cost_reduction(reduction_part),
                ) {
                    emitter.keyword_at(item_line, kw);
                    emitter.static_ir_at(item_line, StaticIr::from_definition(reduction_part, def));
                    i += 1;
                    continue;
                }
            }
        }
        // Consume-on-success. The previous form advanced `i` OUTSIDE the
        // `if let Some(kw)`, so a permanent line the candidate recognizer
        // accepted but the parser could not parse was skipped with NO keyword
        // and NO `Unimplemented` — a silent swallow that rendered as full
        // support. A strict parse is now the only licence to advance; anything
        // else falls through to priority 14a/15 and stays honestly red.
        if let Some(routed) = parse_router_keyword_line(&line) {
            if let Some(keyword) = routed.keyword {
                emitter.keyword_at(item_line, keyword);
            }
            i += 1;
            continue;
        }

        // Priority 13b: Kicker/Multikicker — skip (handled by keywords)
        if alt((tag::<_, _, OracleError<'_>>("kicker"), tag("multikicker")))
            .parse(lower.as_str())
            .is_ok()
        {
            i += 1;
            continue;
        }

        // Priority 13c: Vehicle tier lines "N+ | keyword(s)" — skip (conditional stat grant)
        if is_vehicle_tier_line(&lower) {
            i += 1;
            continue;
        }

        // Priority 13d: "Activate only..." constraint — skip
        if lower_starts_with(&lower, "activate ") {
            i += 1;
            continue;
        }

        // The former priority slot 13e ("X can't be 0.") was deleted as
        // structurally unreachable. This gravestone deliberately avoids the
        // labeled-slot comment shape that `check-skill-doc.sh` harvests: in
        // that shape it reads as a live declaration and demands a §3 row for a
        // slot that no longer exists. A retired slot is documented by its
        // absence from the table, not by a row saying it is gone.
        //
        // `strip_x_cant_be_zero_suffix` returns `""` for exactly that input, and
        // `lower` is bound once from the post-strip line and never rebound, so
        // the empty-line guard above always claims it first. Its own comment
        // called it a "defensive fallback"; it was dead, and it was one of the
        // two callers of the since-retired general `mutate_last_spell` closure
        // mutator. The surviving caller is the empty-line guard, which now calls
        // the typed `raise_last_spell_min_x`.

        // Priority 14: Ability word — strip prefix and re-classify effect.
        // B7: Known ability words (Threshold, Metalcraft, Delirium, Spell mastery, Revolt)
        // are mapped to typed conditions and attached to the resulting definition.
        if let Some((aw_name, effect_text)) = strip_ability_word_with_name(&line) {
            let aw_condition = ability_word_to_condition(&aw_name);
            let effect_lower = effect_text.to_lowercase();

            // Try as trigger
            if has_trigger_prefix(&effect_lower) {
                // CR 707.9a: Thread the running trigger count as the base index.
                let mut triggers = parse_trigger_lines_at_index_ir(
                    &effect_text,
                    card_name,
                    Some(PrintedTriggerIndex::placeholder()),
                    &mut ctx,
                );
                i += 1;
                // CR 706: Consume subsequent d20 table lines for triggered die rolls.
                if has_roll_die_pattern(&effect_lower) {
                    i = attach_trigger_die_result_branches(&mut triggers, &lines, i);
                }
                for __item in triggers {
                    emitter.trigger_ir_at(item_line, TriggerNodeIr::Parsed(Box::new(__item)));
                }
                continue;
            }
            // Try as keyword — the ability-word prefix ("Void Shields —") was
            // stripped, so the remainder may be a keyword line that Priority 1b
            // missed because it ran on the unprefixed original line. Strict: the
            // stripped remainder must be a COMPLETE keyword declaration, or the line
            // continues to the static/effect paths and ultimately an honest
            // `Effect::Unimplemented`.
            if let Some(kw) = parse_router_keyword_fragment(&effect_lower) {
                if !matches!(kw, Keyword::Unknown(_)) {
                    emitter.keyword_at(item_line, kw);
                    i += 1;
                    continue;
                }
            }
            // Try as static
            if is_static_pattern(&effect_lower) {
                let effect_static = normalize_self_refs_for_static(&effect_text, card_name);
                let mut defs = parse_static_line_with_graveyard_keyword_continuation(
                    &effect_static,
                    None,
                    None,
                );
                if !defs.is_empty() {
                    if let Some(cond) = aw_condition.clone() {
                        for def in &mut defs {
                            if def.condition.is_none() {
                                def.condition = Some(cond.clone());
                            }
                        }
                    }
                    for __item in defs {
                        emitter.static_ir_at(
                            item_line,
                            StaticIr::from_definition(&effect_static, __item),
                        );
                    }
                    i += 1;
                    continue;
                }
            }
        }

        // Leftover permanent text can still be a valid static even when classifier
        // heuristics miss it. Ask the actual static parser before any effect parser,
        // which would read an ongoing bonus as a one-shot spell effect. The static
        // parser strips a known ability word itself, so the line goes in as printed.
        let static_line = normalize_self_refs_for_static(&line, card_name);
        let defs = parse_static_line_with_graveyard_keyword_continuation(
            &static_line,
            Some(raw_line),
            Some(card_name),
        );
        if !defs.is_empty() {
            for __item in defs {
                emitter.static_ir_at(item_line, StaticIr::from_definition(&static_line, __item));
            }
            i += 1;
            continue;
        }

        // Not a static: the body under the ability word may still be an effect.
        if let Some(effect_text) = strip_ability_word(&line) {
            // Try as effect
            ctx.subject = None;
            ctx.actor = None;
            // The one site in the family whose shell stays `default()`: it stamps
            // no root field at all, not even `description`, so the conversion is
            // the bare entry-point swap with nothing to carry.
            let ir = parse_spell_line_ir(&effect_text, &mut ctx, card_spell_root);
            // Whether to emit *at all* is control flow, not a property of the
            // definition, so the guard stays here rather than becoming a shell
            // field. `has_unimplemented` reads a lowered root, and an
            // `AbilityDefinition` cannot be un-lowered into an `AbilityIr`, so the
            // predicate runs on `lower_ability_ir(&ir)` while the *retained*
            // artifact stays the IR — same shape the prevention-text site above
            // already uses. `lower_ability_ir` is a pure `&AbilityIr ->
            // AbilityDefinition` (no `ctx`, no interior mutability anywhere under
            // `oracle_effect/`), so lowering here and again in `ability_ir_at` is
            // a repeat of the same computation, never a different one.
            if !has_unimplemented(&lower_ability_ir(&ir)) {
                emitter.ability_ir_at(item_line, ir);
                i += 1;
                continue;
            }
        }

        // Priority 14a: the dispatcher parses once and retains successful spell IR.
        // Priority 15: its exact unsupported payload reaches final lowering unchanged.
        match dispatch_line_nom(
            &line,
            card_name,
            ctx.host_self_reference.clone(),
            ctx.source_core_types.clone(),
        ) {
            NomDispatchIr::Spell(mut ir) => {
                ir.shell.min_x_value = ir.shell.min_x_value.max(min_x_value);
                emitter.ability_ir_at_route(item_line, ir, OuterRoute::NomDispatch);
            }
            NomDispatchIr::Unsupported(unsupported) => {
                emitter.unsupported_ir_at(item_line, unsupported, min_x_value)
            }
        }
        i += 1;
    }

    // NOTE (u4-c2): the 4 reconciles and the swallow audit that ran here now run
    // post-fold in `lower_oracle_ir` (they read the assembled `result` vectors,
    // which the source-order cutover moves into the document builder). Reconciles
    // run once, at the placement pin, preserving today's reconciles→swallow order.

    // Emit the four order-agnostic SINGLETONS (held on `result` for mid-loop
    // read-back/merge/dedup) as Exact items at their captured source line, then
    // finish — producing items already in Oracle source order.
    if let Some(modal) = result.modal {
        emitter.modal_at(modal_line.unwrap_or(0), modal);
    }
    if let Some(cost) = result.additional_cost {
        emitter.additional_cost_at(additional_cost_line.unwrap_or(0), cost);
    }
    if let Some(condition) = result.solve_condition {
        emitter.solve_condition_at(solve_condition_line.unwrap_or(0), condition);
    }
    if let Some(cost) = result.strive_cost {
        emitter.strive_cost_at(strive_cost_line.unwrap_or(0), cost);
    }

    let mut doc = emitter.finish(
        original_oracle_text,
        card_name,
        std::mem::take(&mut ctx.diagnostics),
    );
    doc.relations = document_relations;
    finalize_document_relations(doc, types)
}

// Walk the required payments in order. Alternatives and multiplied payments
// do not establish an unconditional single payment.
fn find_mandatory_cost<'a, T>(
    cost: &'a AbilityCost,
    classify: impl Fn(&'a AbilityCost) -> Option<T> + Copy,
) -> Option<T> {
    match cost {
        AbilityCost::Composite { costs } => costs
            .iter()
            .find_map(|cost| find_mandatory_cost(cost, classify)),
        AbilityCost::OneOf { .. } | AbilityCost::PerCounter { .. } => None,
        AbilityCost::Mana { .. }
        | AbilityCost::ManaDynamic { .. }
        | AbilityCost::Tap
        | AbilityCost::Untap
        | AbilityCost::Loyalty { .. }
        | AbilityCost::SayPhrase { .. }
        | AbilityCost::Sacrifice(_)
        | AbilityCost::PayLife { .. }
        | AbilityCost::Discard { .. }
        | AbilityCost::Exile { .. }
        | AbilityCost::ExileMaterials { .. }
        | AbilityCost::CollectEvidence { .. }
        | AbilityCost::ExileWithAggregate { .. }
        | AbilityCost::TapCreatures { .. }
        | AbilityCost::RemoveCounter { .. }
        | AbilityCost::PayEnergy { .. }
        | AbilityCost::PaySpeed { .. }
        | AbilityCost::ReturnToHand { .. }
        | AbilityCost::Unattach
        | AbilityCost::UnattachFrom { .. }
        | AbilityCost::Mill { .. }
        | AbilityCost::Exert
        | AbilityCost::Blight { .. }
        | AbilityCost::Reveal { .. }
        | AbilityCost::Behold { .. }
        | AbilityCost::Waterbend { .. }
        | AbilityCost::NinjutsuFamily { .. }
        | AbilityCost::EffectCost { .. }
        | AbilityCost::KeywordCostOfCastSpell { .. }
        | AbilityCost::GetPlayerCounters { .. }
        | AbilityCost::Unimplemented { .. } => classify(cost),
    }
}

// The outer option identifies a self-exile payment. The inner option keeps
// an implicit origin distinct from an explicitly named activation zone.
fn mandatory_self_exile_zone(cost: &AbilityCost) -> Option<&Option<Zone>> {
    if let AbilityCost::Exile {
        filter: Some(TargetFilter::SelfRef),
        zone,
        count: 1,
    } = cost
    {
        Some(zone)
    } else {
        None
    }
}

fn activation_zone_from_self_cost(cost: &AbilityCost) -> Option<Zone> {
    find_mandatory_cost(cost, |cost| match cost {
        AbilityCost::Discard {
            self_scope: crate::types::ability::DiscardSelfScope::SourceCard,
            ..
        } => Some(Zone::Hand),
        AbilityCost::Sacrifice(sacrifice) if sacrifice.target == TargetFilter::SelfRef => {
            Some(Zone::Battlefield)
        }
        // CR 113.6j: an ability whose cost reveals its own card from hand
        // ("Reveal this card from your hand") functions from the hand.
        AbilityCost::Reveal { filter: None, .. } => Some(Zone::Hand),
        _ => mandatory_self_exile_zone(cost).copied().flatten(),
    })
}

/// Effect-side companion to `activation_zone_from_self_cost`.
///
/// CR 113.6m + CR 602.1: an activated ability whose *effect* moves the object
/// it's printed on out of a particular non-battlefield zone functions only from
/// that zone. The cost-based derivation cannot see this because the zone lives
/// in the effect, not the cost. This walks the parsed effect chain for a self-
/// `ChangeZone` with a non-battlefield `origin`, returning that origin as the
/// activation zone.
///
/// **The rule quantifies over the ORIGIN zone only.** CR 113.6m reads "an
/// ability whose cost or effect specifies that it moves the object it's on
/// **out of a particular zone** functions only in that zone" — the destination
/// appears nowhere in it. Both destinations are live in the corpus and both
/// derive the same way: `→ Battlefield` (Reassembling Skeleton /
/// Bloodsoaked Champion, CR 113.6m's own printed example) and `→ Hand`
/// (Gutterbones / Bestial Bloodline, "Return this card from your graveyard to
/// your hand"). Do not re-add a `destination` field to the pattern.
///
/// `origin != Zone::Battlefield` is the CR 113.6 default guard, **not** part of
/// CR 113.6m: an ability whose effect moves its own source *off* the
/// battlefield already functions there by default, so there is nothing to
/// derive. Keep it — it is the correct default and costs nothing — but do not
/// mistake it for load-bearing: **its class is empty at this corpus vintage.**
/// 0 of the 22,794 parsed abilities carry a self-`ChangeZone` with
/// `origin: Some(Zone::Battlefield)`, so no card and no test reaches this line.
/// The shape that would reach it is an effect lowering to
/// `ChangeZone { origin: Some(Zone::Battlefield), target: TargetFilter::SelfRef, .. }`
/// — a self-move whose text names the battlefield as the zone it moves out of.
/// No printed self-move does today: they leave the origin unstated
/// (`origin: None`) or lower to a different variant. The two Auras that look
/// like this class are rejected by *earlier* parts of the pattern and never
/// arrive here — Cooped Up (`{2}{W}: Exile enchanted creature.`) by
/// `target: TargetFilter::SelfRef`, because it moves the enchanted creature and
/// not its own source, and Cage of Hands (`{1}{W}: Return this Aura to its
/// owner's hand.`) by the `Effect::ChangeZone` variant match, because it lowers
/// to `Effect::Bounce`.
///
/// The canonical own-resolution traversal is **kind-agnostic** and walks direct
/// sub-, otherwise-, and modal branches. Lochmere Serpent depends on exactly
/// that: its `Graveyard → Hand` self-move sits on a sub-ability whose kind is
/// `Spell`, not `Activated`. Three parts of CR 113.6m are deliberately **not** implemented because
/// each governs a measurably empty class at this corpus vintage; each has its
/// extension point named here:
/// - the `unless` clause's effect half ("a previous part of its … effect
///   specifies that the object is put into that zone") — 0 operative cards;
///   extension point: skip a later self-move whose zone an earlier part filled.
/// - the Aura half of the `unless` clause (satisfiable by a cost, an effect
///   **or** a trigger condition specifying that the enchanted object leaves the
///   battlefield) — none of the Auras in the class qualifies; extension point:
///   a cost-chain inspection in this function.
/// - CR 113.6m sentence 2 (an effect that creates a delayed triggered ability
///   which moves the object out of a zone, CR 603.7) — 0 operative cards (the
///   abilities carrying that shape are synthesized Unearth, CR 702.84, whose
///   delayed move is `Battlefield → Exile`, i.e. the CR 113.6 default);
///   extension point: an `Effect::CreateDelayedTrigger` arm here that recurses
///   into the carried `AbilityDefinition`.
fn activation_zone_from_self_effect(def: &AbilityDefinition) -> Option<Zone> {
    let mut activation_zone = None;
    let _ = visit_ability_def_scoped(def, ResolutionScope::OwnResolutionOnly, &mut |effect| {
        if let Effect::ChangeZone {
            origin: Some(origin),
            target: TargetFilter::SelfRef,
            ..
        } = effect
        {
            if *origin != Zone::Battlefield {
                activation_zone = Some(*origin);
                return ControlFlow::Break(());
            }
        }
        ControlFlow::Continue(())
    });
    activation_zone
}

/// CR 608.2k: Source zone of a non-self `AbilityCost::Exile` component
/// ("Exile a nonland card from your hand"), if present. Effect-side companion
/// to `activation_zone_from_self_cost`: returns `None` for a self-ref exile
/// (Scavenge), which is auto-paid and never back-referenced as a cost-paid
/// object. Recurses into `Composite`.
fn non_self_exile_cost_zone(cost: &AbilityCost) -> Option<Zone> {
    find_mandatory_cost(cost, |cost| match cost {
        AbilityCost::Exile {
            filter: Some(TargetFilter::SelfRef),
            ..
        } => None,
        AbilityCost::Exile {
            zone: Some(zone @ (Zone::Hand | Zone::Graveyard)),
            ..
        } => Some(*zone),
        _ => None,
    })
}

fn parse_activated_ability_ir(
    cost_text: &str,
    effect_text: &str,
    description: &str,
    card_name: &str,
    current_ability_index: Option<PrintedAbilityIndex>,
    ctx: &mut ParseContext,
) -> (AbilityIr, String) {
    let (effect_text, activation_mana_payment_restriction) =
        strip_activated_mana_payment_restriction(effect_text);
    let (effect_text, constraints) = strip_activated_constraints(effect_text);
    // CR 207.2c / CR 207.2d: drop a leading ability-/flavor-word label so the cost
    // after the em-dash parses (covers 5–6-word Universes-Beyond flavor names that
    // exceed the 4-word ability-word cap, e.g. "The Most Important Punch in History
    // — {1}{G}, {T}"). No-op when the label was already stripped upstream
    // (Priority-6b path) or absent.
    let cost_text = strip_activated_cost_label(cost_text).unwrap_or(cost_text);
    let normalized_cost_text = normalize_self_refs_for_static(cost_text, card_name);
    let cost = parse_activation_cost(&normalized_cost_text);

    // CR 608.2k: expose this ability's exile-cost source zone so the effect
    // parser can disambiguate "the exiled card" as a cost-paid-object
    // reference. Restored after the effect parse — no leak to sibling abilities.
    let prev_exile_zone = ctx.current_ability_exile_cost_zone.take();
    ctx.current_ability_exile_cost_zone = non_self_exile_cost_zone(&cost);
    let activation_body = PrintedActivationBody {
        self_exile_origin: find_mandatory_cost(&cost, mandatory_self_exile_zone)
            .map(|zone| zone.unwrap_or(Zone::Battlefield)),
    };
    // CR 608.2k: likewise expose the cost's payment components (the
    // `AbilityCost` classifier, one entry per component, no deduplication) so
    // "the discarded card" / "the sacrificed creature" name a cost-paid object
    // only when this ability's one slot-binding payment discards / sacrifices.
    // Restored beside the exile zone.
    let cost_components = cost.component_categories();
    let single_object_cost_binding = sole_single_object_cost_binding(&cost);
    let prev_cost_components =
        std::mem::replace(&mut ctx.current_ability_cost_components, cost_components);
    // CR 608.2k + CR 701.26b: expose the singular-object untap signal beside
    // the component categories so "that land" lowers only when runtime capture
    // can bind one snapshot. Restored beside the components.
    let prev_single_object_cost_binding = std::mem::replace(
        &mut ctx.current_ability_single_object_cost_binding,
        single_object_cost_binding,
    );
    // CR 707.9a: thread the activated-ability index so "except it has this
    // ability" inside the effect body resolves to RetainPrintedAbilityFromSource.
    let prev_ability_index = ctx.current_ability_index;
    // `ParseContext` stores a raw `usize`; unwrap the printed-slot newtype here.
    ctx.current_ability_index = current_ability_index.map(PrintedAbilityIndex::get);

    // Retry with `~` normalization if the first pass left an Unimplemented node
    // or emitted a target-fallback warning.
    let previous_body = ctx.pending_printed_activation_body.replace(activation_body);
    let mut ir = parse_activated_ability_ir_with_self_ref_fallback(&effect_text, card_name, ctx);
    ctx.pending_printed_activation_body = previous_body;

    ctx.current_ability_exile_cost_zone = prev_exile_zone;
    ctx.current_ability_cost_components = prev_cost_components;
    ctx.current_ability_single_object_cost_binding = prev_single_object_cost_binding;
    ctx.current_ability_index = prev_ability_index;
    let lowered_for_activation_zone = lower_ability_ir(&ir);
    // Three-authority precedence for the activation zone. The ORDER IS A RULES
    // BOUNDARY, not a style choice — see Kogla and Yidaro below.
    //
    // 1. CR 113.6b: "An ability that states which zones it functions in
    //    functions only from those zones." When the card states the zone there
    //    is nothing to derive, and "only from those zones" is exclusive. Today
    //    this link is reachable only from the whole-line dispatch sites that
    //    stamp the shell directly (Channel, CR 207.2c; Forecast, CR 702.57a) and
    //    from the `database/` synthesis writers — never from inside this
    //    function, whose `ir` is built fresh from the post-colon effect text.
    //    It is a deliberate forward guard for the day an explicit-zone grammar
    //    routes through here, NOT dead code to be tidied away.
    // 2. CR 113.6j + CR 118.3: a cost-derived source zone takes priority over
    //    a conflicting effect origin. Battlefield remains the implicit default
    //    representation unless that priority is needed.
    // 3. CR 113.6m: an ability whose effect moves the source out of a
    //    non-battlefield zone functions only from that zone.
    //
    // 2 ≻ 3 is discriminating on **Kogla and Yidaro**: "{2}{R}{G}, Discard this
    // card: … Shuffle this card into your library from your graveyard, …".
    // The cost yields `Hand` and the effect yields `Graveyard`; `Hand` is
    // correct, because discarding is what put the card into the graveyard, so
    // CR 113.6m's `unless` clause ("a previous part of its cost … specifies
    // that the object is put into that zone") makes the effect side
    // inapplicable by rule, and CR 118.3 makes a graveyard activation
    // unpayable rather than merely suboptimal. Reversing this precedence
    // regresses that card.
    let cost_activation_zone = activation_zone_from_self_cost(&cost);
    let effect_activation_zone = activation_zone_from_self_effect(&lowered_for_activation_zone);
    ir.shell.activation_zone = lowered_for_activation_zone.activation_zone.or({
        match (cost_activation_zone, effect_activation_zone) {
            // A self-sacrifice is paid from the battlefield, but Battlefield is
            // the default activation zone. Preserve `None` until it must defeat
            // a derived non-battlefield effect origin.
            (Some(Zone::Battlefield), None) => None,
            (Some(cost_zone), _) => Some(cost_zone),
            (None, effect_zone) => effect_zone,
        }
    });
    ir.shell.cost = Some(cost);
    ir.shell.description = Some(description.to_string());
    if !constraints.restrictions.is_empty() {
        ir.shell.activation_restrictions = constraints.restrictions;
    }
    ir.shell.activation_mana_payment_restriction = activation_mana_payment_restriction;
    ir.shell.activator_filter = constraints.activator_filter.or_else(|| {
        constraints
            .any_player_may_activate
            .then_some(PlayerFilter::All)
    });
    ir.shell.stages = vec![
        ShellStage::ExtractCostReduction,
        ShellStage::ExtractManaSpendTrigger,
    ];
    (ir, effect_text)
}

/// CR 106.6: Strip the exact terminal rider "Spend only mana of the chosen
/// color to activate this ability." from an activated ability's effect body.
/// This is intentionally an all-consuming nom grammar: other possessives,
/// colors, subjects, or trailing words stay in the effect text and therefore
/// remain an explicit residual parse gap rather than weakening a cost rule.
fn strip_activated_mana_payment_restriction(
    text: &str,
) -> (&str, Option<ActivationManaPaymentRestriction>) {
    const SUFFIX: &str = ". spend only mana of the chosen color to activate this ability";
    let lower = text.to_lowercase();
    let parsed = nom_on_lower(text, &lower, |input| {
        let (input, prefix) = take_until(SUFFIX).parse(input)?;
        let (input, _) = tag(SUFFIX).parse(input)?;
        let (input, _) = opt(tag(".")).parse(input)?;
        let (input, _) = all_consuming(multispace0).parse(input)?;
        Ok((input, prefix.len()))
    });
    match parsed {
        Some((prefix_len, _)) => (
            text[..prefix_len].trim_end(),
            Some(ActivationManaPaymentRestriction::OnlySourceChosenColor),
        ),
        None => (text, None),
    }
}

/// Parse Oracle text into structured ability definitions.
///
/// This is the public API entry point — a thin wrapper around [`parse_oracle_ir`]
/// (IR production) and [`lower_oracle_ir`] (IR lowering). `parse_oracle_ir`
/// creates a fresh `ParseContext` internally so diagnostics start empty;
/// they flow through `OracleDocIr.diagnostics` → `ParsedAbilities.parse_warnings`.
#[tracing::instrument(
    level = "debug",
    skip(oracle_text, mtgjson_keyword_names, types, subtypes)
)]
pub fn parse_oracle_text(
    oracle_text: &str,
    card_name: &str,
    mtgjson_keyword_names: &[String],
    types: &[String],
    subtypes: &[String],
) -> ParsedAbilities {
    parse_oracle_pipeline(
        oracle_text,
        card_name,
        mtgjson_keyword_names,
        types,
        subtypes,
        None,
        false,
    )
    .0
}

/// CR 607.2a + CR 608.2c + CR 603.7c: decide the binding of every "the exiled card(s)"
/// return (`AbilityDefinition::linked_exile_return`) on the finished tree, and clear every
/// mark.
///
/// The decision reads the return's OWN resolution chain: the instructions before it, in
/// the order written (CR 608.2c), folded into a `ChainPriorPublishers` by the same
/// classifier the clause parser uses (`chain_clause_is_exile_producer`), while the chain
/// stays on one resolution line (`stays_on_resolution_line`). A return off that line keeps
/// the bare sentinel, the binding it had before this pass. It runs once,
/// after assembly, the relocation pass, every Phase 2 pass and lowering, so wherever those
/// stages put the return is where it is judged; no stage reports where it put it.
///
/// Roots are the definitions that resolve as their own chain: each spell/activated
/// ability, each trigger's `execute`, each replacement's `execute` and decline, each
/// definition a static grants, and a one-shot draw replacement's substitute. A
/// `CreateDelayedTrigger` payload is NOT a root and is never entered from its creator:
/// the delayed trigger's binding is fixed when it is created (CR 603.7c), so a mark inside
/// it keeps the sentinel. The sweep that follows the root walks visits every remaining
/// definition node and clears any mark a root walk did not reach (payload interiors), so
/// the payload exclusion holds by construction rather than by a list of payload routes.
///
/// Each root also carries its host (`LinkedExileReturnHost`): the printed roots (each
/// ability, each top-level trigger's `execute`, each top-level replacement's `execute` and
/// decline) are written on the source (CR 607.1), and are walked first as
/// `PrintedOnSource`, which consumes their marks. The sweep then reaches every `Trigger`,
/// `Replacement` and `Static`/`GrantAbility` node as `CreatedByEffect` (CR 607.1a / CR
/// 607.1d): a printed root's second visit is a no-op, so only granted or created nodes
/// settle there. A CR 607.1a self-grant is conservatively treated as created by an effect.
fn bind_linked_exile_returns(out: &mut ParsedAbilities) {
    use crate::types::ability::{ContinuousModification, ReplacementMode};
    use crate::types::ability_visit::{nodes_mut, DefinitionNodeMut};
    for def in &mut out.abilities {
        bind_linked_exile_returns_on_line(
            def,
            Some(ChainPriorPublishers::Absent),
            LinkedExileReturnHost::PrintedOnSource,
        );
    }
    for trigger in &mut out.triggers {
        if let Some(execute) = trigger.execute.as_deref_mut() {
            bind_linked_exile_returns_on_line(
                execute,
                Some(ChainPriorPublishers::Absent),
                LinkedExileReturnHost::PrintedOnSource,
            );
        }
    }
    for replacement in &mut out.replacements {
        if let Some(execute) = replacement.execute.as_deref_mut() {
            bind_linked_exile_returns_on_line(
                execute,
                Some(ChainPriorPublishers::Absent),
                LinkedExileReturnHost::PrintedOnSource,
            );
        }
        match &mut replacement.mode {
            ReplacementMode::MayCost { decline, .. } | ReplacementMode::Optional { decline } => {
                if let Some(decline) = decline.as_deref_mut() {
                    bind_linked_exile_returns_on_line(
                        decline,
                        Some(ChainPriorPublishers::Absent),
                        LinkedExileReturnHost::PrintedOnSource,
                    );
                }
            }
            ReplacementMode::Mandatory => {}
        }
    }
    let mut on_node = |node: DefinitionNodeMut<'_>| {
        match node {
            // Every root walk has run before the sweep reaches the nodes below its root,
            // so a mark still here sits in a delayed-trigger payload (or another node no
            // root walk enters) and keeps the sentinel.
            DefinitionNodeMut::Ability(def) => def.linked_exile_return = None,
            DefinitionNodeMut::Trigger(trigger) => {
                if let Some(execute) = trigger.execute.as_deref_mut() {
                    bind_linked_exile_returns_on_line(
                        execute,
                        Some(ChainPriorPublishers::Absent),
                        LinkedExileReturnHost::CreatedByEffect,
                    );
                }
            }
            DefinitionNodeMut::Replacement(replacement) => {
                if let Some(execute) = replacement.execute.as_deref_mut() {
                    bind_linked_exile_returns_on_line(
                        execute,
                        Some(ChainPriorPublishers::Absent),
                        LinkedExileReturnHost::CreatedByEffect,
                    );
                }
                match &mut replacement.mode {
                    ReplacementMode::MayCost { decline, .. }
                    | ReplacementMode::Optional { decline } => {
                        if let Some(decline) = decline.as_deref_mut() {
                            bind_linked_exile_returns_on_line(
                                decline,
                                Some(ChainPriorPublishers::Absent),
                                LinkedExileReturnHost::CreatedByEffect,
                            );
                        }
                    }
                    ReplacementMode::Mandatory => {}
                }
            }
            // CR 113.1a + CR 113.3b: an ability an effect grants is an ability of the object it is granted to; activating it puts it on the stack, where it resolves as its own chain. Granted triggers,
            // replacements and statics are their own nodes in this sweep.
            DefinitionNodeMut::Static(static_def) => {
                for modification in &mut static_def.modifications {
                    if let ContinuousModification::GrantAbility { definition } = modification {
                        bind_linked_exile_returns_on_line(
                            definition,
                            Some(ChainPriorPublishers::Absent),
                            LinkedExileReturnHost::CreatedByEffect,
                        );
                    }
                }
            }
        }
        std::ops::ControlFlow::Continue(())
    };
    for def in &mut out.abilities {
        let _ = nodes_mut::visit_ability_def(def, &mut on_node);
    }
    for trigger in &mut out.triggers {
        let _ = nodes_mut::visit_trigger(trigger, &mut on_node);
    }
    for static_def in &mut out.statics {
        let _ = nodes_mut::visit_static(static_def, &mut on_node);
    }
    for replacement in &mut out.replacements {
        let _ = nodes_mut::visit_replacement(replacement, &mut on_node);
    }
    #[cfg(debug_assertions)]
    debug_assert!(
        !holds_parse_mark(
            &serde_json::to_value(&*out).expect("ParsedAbilities serializes"),
            "linked_exile_return"
        ),
        "a linked_exile_return mark survived bind_linked_exile_returns"
    );
}

/// CR 608.2c + CR 118.12: does `def` stay on its chain's resolution line, the single
/// path on which every definition before it has resolved, in the order written?
///
/// `def` leaves the line when it gives the chain a second resolution path at its own
/// place. That is a condition, a "may", an unless cost, an "Otherwise" or an "instead",
/// a per-player or repeated instruction, or a mode choice. Exactly one gate stays on the
/// line: `def`'s own "If you do" (`is_optional_effect_performed`). It is admitted only
/// while the definitions before it are on the line, so no definition off the line can
/// resolve before it. The instructions that do resolve before it are some of the line's,
/// whatever set the flag (the mandatory-rider seed in `resolve_chain_body`, an effect that
/// sets its own flag, or the parent context), and the fold over all of them is therefore
/// a safe prior.
///
/// Every field is named, so a new `AbilityDefinition` field must be classified here.
fn stays_on_resolution_line(def: &AbilityDefinition) -> bool {
    let AbilityDefinition {
        // A second resolution path at `def` (CR 608.2c; CR 118.12 / CR 118.12a):
        condition,
        optional,
        optional_player,
        optional_for,
        unless_pay,
        else_ability,
        player_scope,
        repeat_for,
        repeat_until,
        modal,
        mode_abilities,
        // Only how `repeat_for`'s instances relate to each other (CR 608.2); it opens no
        // path of its own, and `repeat_for` above already takes `def` off the line.
        repeat_timing: _,
        // Walked by the caller: the effect's nested definitions and the next instruction.
        effect: _,
        sub_ability: _,
        // None of these opens a second path at `def`: targeting and announcement
        // metadata, payment-time data, provenance tags, and parser scratch.
        kind: _,
        declares_chosen_group: _,
        reads_chosen_group: _,
        declares_return_result: _,
        pawprint_row: _,
        reads_instruction_card_type: _,
        reads_return_result: _,
        cost: _,
        duration: _,
        description: _,
        target_prompt: _,
        activation_restrictions: _,
        activation_mana_payment_restriction: _,
        activation_mana_spend_concession: _,
        activated_ability_grant: _,
        activator_filter: _,
        activation_zone: _,
        ability_tag: _,
        optional_targeting: _,
        multi_target: _,
        target_constraints: _,
        target_choice_timing: _,
        distribute: _,
        min_x_value: _,
        announced_x: _,
        cant_be_copied: _,
        illegal_targets_disposition: _,
        cost_reduction: _,
        forward_result: _,
        starting_with: _,
        target_selection_mode: _,
        target_chooser: _,
        sub_link: _,
        target_reads: _,
        entry_onset: _,
        iteration_kind_binding: _,
        sibling_condition: _,
        instruction_join: _,
        unlowered_guard: _,
        linked_exile_return: _,
        linked_exile_role: _,
        face_down_in_exile: _,
        granting_object: _,
        printed_clause: _,
        grant_chain: _,
    } = def;
    condition
        .as_ref()
        .is_none_or(AbilityCondition::is_optional_effect_performed)
        && !*optional
        && optional_player.is_none()
        && optional_for.is_none()
        && unless_pay.is_none()
        && else_ability.is_none()
        && player_scope.is_none()
        && repeat_for.is_none()
        && repeat_until.is_none()
        && modal.is_none()
        && mode_abilities.is_empty()
}

/// CR 607.2a + CR 608.2c: settle the marks of one resolution chain, from `def` on.
///
/// `line` is `Some(prior)` while every definition before `def` on its chain is on the
/// resolution line (`stays_on_resolution_line`), `prior` folding their instructions in
/// the order written; it is `None` once one of them left it. A definition on the line
/// settles against `prior`. Every other definition settles against
/// `ChainPriorPublishers::Absent`, which keeps the bare sentinel.
///
/// A same-resolution branch (a coin flip's win and lose, a vote, a die result, a pile, a
/// "choose one", a declined reveal), a mode and an `else_ability` are walked off the
/// line, and the line ends after the definition that holds them. A
/// `CreateDelayedTrigger` payload is never entered: the runtime fixes its binding when it
/// is created (CR 603.7c), and the sweep clears its marks. A boon's trigger is not
/// entered from here either: it is a `Trigger` node, which the sweep walks as its own
/// root. A draw-replacement substitute resolves later as a chain of its own, so it starts a
/// fresh line, and an effect creates it, so it is not printed on the source (CR 607.1) and is a fail-closed `CreatedByEffect` host.
///
/// `host` is where the ability holding `def` is written (CR 607.1). A same-resolution
/// branch, a mode, an `else_ability` and the next instruction are the same printed ability,
/// so they keep the host.
fn bind_linked_exile_returns_on_line(
    def: &mut AbilityDefinition,
    line: Option<ChainPriorPublishers>,
    host: LinkedExileReturnHost,
) {
    use crate::types::ability::NestedDefinitionEdge;
    let here = line.filter(|_| stays_on_resolution_line(def));
    settle_linked_exile_return(def, here.unwrap_or(ChainPriorPublishers::Absent), host);
    let own = if crate::parser::oracle_effect::chain_clause_is_exile_producer(&def.effect) {
        ChainPriorPublishers::IncludesExile
    } else {
        ChainPriorPublishers::NonExileOnly
    };
    let mut after = here.map(|prior| prior.join(own));
    def.effect
        .for_each_nested_definition_mut(&mut |edge, nested| match edge {
            // CR 603.7c: a delayed trigger's binding is fixed when it is created; the
            // sweep clears the marks inside its payload.
            NestedDefinitionEdge::CreateDelayedTriggerEffect => {}
            // A boon's trigger is a `Trigger` node; the sweep walks it as its own root (no
            // creation binding; digital-only, no CR entry).
            NestedDefinitionEdge::CreateBoonTrigger => {}
            // An effect creates the substitute, so it is not printed on the source (CR 607.1);
            // no printed card reaches this edge, so it fails closed with the other created-by-effect returns.
            NestedDefinitionEdge::CreateDrawReplacementEffect => {
                bind_linked_exile_returns_on_line(
                    nested,
                    Some(ChainPriorPublishers::Absent),
                    LinkedExileReturnHost::CreatedByEffect,
                );
            }
            NestedDefinitionEdge::RevealFromHandOnDecline
            | NestedDefinitionEdge::VotePerChoice
            | NestedDefinitionEdge::VoteObjectOutcome
            | NestedDefinitionEdge::SeparateIntoPilesChosen
            | NestedDefinitionEdge::SeparateIntoPilesUnchosen
            | NestedDefinitionEdge::ExileTopCardContestWinner
            | NestedDefinitionEdge::RollDieResult
            | NestedDefinitionEdge::FlipCoinsWin
            | NestedDefinitionEdge::FlipCoinsLose
            | NestedDefinitionEdge::ChooseOneOfBranch => {
                after = None;
                bind_linked_exile_returns_on_line(nested, None, host);
            }
        });
    for mode in &mut def.mode_abilities {
        bind_linked_exile_returns_on_line(mode, None, host);
    }
    if let Some(else_def) = def.else_ability.as_deref_mut() {
        bind_linked_exile_returns_on_line(else_def, None, host);
    }
    if let Some(sub) = def.sub_ability.as_deref_mut() {
        bind_linked_exile_returns_on_line(sub, after, host);
    }
}

/// CR 706.3b + CR 608.2c: every result starts with the same preceding
/// exile. A producer in a result supersedes it on that result's line alone.
pub(crate) fn refresh_die_row_exile_demand(
    def: &mut AbilityDefinition,
    entering_exile: bool,
    inside_row: bool,
) {
    if !stays_on_resolution_line(def) || def.reads_return_result.is_some() {
        return;
    }
    if let Effect::RollDie { results, .. } = def.effect.as_mut() {
        for row in results {
            refresh_die_row_exile_demand(&mut row.effect, entering_exile, true);
        }
    }
    if inside_row && entering_exile {
        if let Effect::CreateDelayedTrigger {
            effect,
            uses_tracked_set: false,
            ..
        } = def.effect.as_ref()
        {
            if effect.effect.zone_move_tracked_set_id()
                == Some(crate::types::identifiers::TrackedSetId(0))
            {
                def.effect.refresh_delayed_creation_demand(Some(
                    crate::types::identifiers::TrackedSetId(0),
                ));
            }
        }
    }
    if let Some(next) = def.sub_ability.as_deref_mut() {
        let after = def.effect.publishes_exiled_cause_at_resolution()
            || (entering_exile && !def.effect.publishes_direct_tracked_set());
        refresh_die_row_exile_demand(next, after, inside_row);
    }
}

/// CR 607.2a: settle one definition's mark against its chain's prior publishers and the
/// host that holds it. The rewrite applies only while the return still has the shape the
/// clause lowered to (the sentinel on a `Bounce`, `ChangeZone` or `ChangeZoneAll`); a
/// return a later pass rebuilt keeps its binding.
///
/// Printed on the source (`PrintedOnSource`, CR 607.1 + CR 607.2a): the return names the
/// source's linked exile (`ExiledBySource`), and every sentinel shape lowers set-wide
/// through `return_all_to_zone_effect`, which forces `origin: Exile`. `bounce::resolve` never
/// moves a card out of exile, so a `Bounce` return becomes a set-wide move to its owners' hands (CR 400.3), and a singular linked anaphor acts on
/// each exiled card (CR 607.3), as the set-wide promotion `ltb_return_of_exiled_by_source`
/// makes for the O-ring class. Created by an effect (`CreatedByEffect`, CR 607.1d): the
/// move keeps its shape and names the narrowed chain set.
fn settle_linked_exile_return(
    def: &mut AbilityDefinition,
    prior: crate::parser::oracle_ir::context::ChainPriorPublishers,
    host: LinkedExileReturnHost,
) {
    use crate::types::ability::LinkedExileReturn;
    let Some(mark) = def.linked_exile_return.take() else {
        return;
    };
    let Some(bound) = crate::parser::oracle_target::linked_exile_return_binding(prior, host) else {
        return;
    };
    // CR 607.1: the host decides which return shapes are rewritten. Each host arm names
    // its own effect shapes, so a future host (the CR 607.5 pair) must be given an arm.
    let set_wide = match host {
        // CR 607.2a + CR 400.3: the printed linked exile's cards go to their owners'
        // hands as a set: the Tidehollow Sculler shape.
        LinkedExileReturnHost::PrintedOnSource => match &mut *def.effect {
            Effect::Bounce {
                target,
                destination,
                ..
            } if is_sentinel_tracked_set(target) => {
                super::oracle_effect::imperative::return_all_to_zone_effect(
                    None,
                    destination.unwrap_or(Zone::Hand),
                    bound,
                    None,
                    crate::types::zones::EtbTapState::Unspecified,
                    Vec::new(),
                )
            }
            other => match lower_set_wide_zone_move(other, bound) {
                Some(effect) => effect,
                None => return,
            },
        },
        // CR 607.1d + CR 607.2a: one card, or the whole set moved to a hand: the move
        // keeps its shape and names the narrowed set.
        LinkedExileReturnHost::CreatedByEffect => match &mut *def.effect {
            Effect::Bounce { target, .. } if is_sentinel_tracked_set(target) => {
                *target = bound;
                return;
            }
            Effect::ChangeZone { target, .. }
                if is_sentinel_tracked_set(target) && mark == LinkedExileReturn::OneCard =>
            {
                *target = bound;
                return;
            }
            other => match lower_set_wide_zone_move(other, bound) {
                Some(effect) => effect,
                None => return,
            },
        },
    };
    *def.effect = set_wide;
}

/// Whether `target` is the unbound `TrackedSet` sentinel a linked-exile return lowers to.
fn is_sentinel_tracked_set(target: &TargetFilter) -> bool {
    matches!(
        target,
        TargetFilter::TrackedSet {
            id: crate::types::identifiers::TrackedSetId(0)
        }
    )
}

/// CR 607.2a + CR 607.3 + CR 400.7: the whole linked set moves together. Lowers a sentinel
/// `ChangeZone` / `ChangeZoneAll` to the set-wide move over `bound`; any other shape
/// (no sentinel, or not a zone move) keeps its binding and yields `None`.
fn lower_set_wide_zone_move(effect: &mut Effect, bound: TargetFilter) -> Option<Effect> {
    match effect {
        Effect::ChangeZone {
            target,
            destination,
            enters_under,
            enter_tapped,
            enter_with_counters,
            origin,
            ..
        }
        | Effect::ChangeZoneAll {
            target,
            destination,
            enters_under,
            enter_tapped,
            enter_with_counters,
            origin,
            ..
        } if is_sentinel_tracked_set(target) => {
            Some(super::oracle_effect::imperative::return_all_to_zone_effect(
                *origin,
                *destination,
                bound,
                enters_under.take(),
                *enter_tapped,
                std::mem::take(enter_with_counters),
            ))
        }
        _ => None,
    }
}

/// CR-neutral hygiene for parser-scratch marks (`unlowered_guard`, `linked_exile_return`):
/// does any object in `value` carry `key`? A finished parse must hold none. Asked of the
/// SERIALIZED tree rather than by re-walking it, because a re-walk would use the same
/// recursion set it is meant to police: a mark left under an unrecursed key is invisible to
/// the walk that would assert its absence. This is the same predicate the corpus gate
/// applies to `card-data.json`, so the in-process guard and the corpus guard are one claim
/// measured at two scales rather than two claims that can drift apart.
///
/// `Map::contains_key` here is a map-key lookup over a `serde_json::Value` inside a
/// debug-build assertion, not parsing dispatch — no text is scanned. The `match` is
/// wildcard-free so a future `Value` variant breaks the build instead of silently
/// answering `false`.
///
/// Cost, measured rather than assumed, because "this serializes on every parse in every
/// debug build" reads alarming: on Torrential Gearhulk's verbatim text, debug profile,
/// n = 300, one `serde_json::to_value` of the finished `ParsedAbilities` is **37.6 µs**
/// against **61.3 ms** for the parse that produced it. The pipeline runs the
/// `unlowered_guard` resolver at most twice per parse, so the assertion is ~0.12 % of the
/// work it guards — and it never runs at all in the `tool`-profile builds that generate
/// `card-data.json`. Both figures scale with tree size together, so the ratio is the stable
/// quantity. Keep it.
#[cfg(debug_assertions)]
fn holds_parse_mark(value: &serde_json::Value, key: &str) -> bool {
    match value {
        serde_json::Value::Object(map) => {
            map.contains_key(key) || map.values().any(|v| holds_parse_mark(v, key))
        }
        serde_json::Value::Array(items) => items.iter().any(|v| holds_parse_mark(v, key)),
        serde_json::Value::Null
        | serde_json::Value::Bool(_)
        | serde_json::Value::Number(_)
        | serde_json::Value::String(_) => false,
    }
}

/// CR 614.1a + CR 608.2n (O1a) / CR 608.2c + CR 614.1a (O1b): does the assembled tree
/// place this body under a typed owner that consumes it in the dropped guard's stead?
/// Reads the owner head's `Effect` variant and the body link's `Effect` shape and outcome
/// gate — no card names, no Oracle text.
///
/// The guard's READING is deliberately not a parameter. The sole caller settles a verdict
/// only for `GuardReading::Event`, so a `reading == Event` conjunct in any arm here would
/// be tautological; the Event gating is stated once, at that call site.
fn guard_owner(body: &AbilityDefinition, parent: Option<&Effect>) -> bool {
    match parent {
        // O1a — CR 614.1a + CR 608.2n.
        Some(Effect::CastFromZone { .. }) => {
            graveyard_destination_rider(&body.effect, body.condition.as_ref()).is_some()
        }
        // O1b — CR 608.2c + CR 614.1a. Exile only: the counter path's library/hand
        // redirect rides `countered_spell_zone`, never a sub-ability.
        Some(Effect::Counter { .. }) => {
            is_graveyard_exile_rider_subability(&body.effect, body.condition.as_ref())
        }
        // R-a. CR-neutral hygiene, not a rules claim: the parent already records this
        // clause's unsupportedness, and a second gap over the same defect double-counts it
        // — the same per-unit suppression rule `swallow_check` applies via its
        // `any_ability_has_unimplemented` early-`continue`.
        //
        // The class is narrow and must stay narrow: "a guard whose owner was refused BY THE
        // DISPATCHER", i.e. before this pass ran. Invoke Calamity is the measured witness:
        // when its printed cast cap is unrepresentable the head is refused to
        // `unrepresentable_cast_cap` during chain assembly, the absorber that would fold
        // "If those spells would be put into your graveyard, exile them instead" into the
        // head's own typed `graveyard_replacement` field never runs, and the orphaned EVENT
        // clause reaches this resolver with the refusal node as its direct parent. On the
        // PRINTED card that clause is fully represented and never reaches here at all. Tree
        // shape measured, not assumed: `abilities.len() == 1`, with the orphan as the
        // refused head's direct `sub_ability`.
        //
        // A gap this PASS mints is excluded by construction rather than by an arm here:
        // `resolve_guards_in_ability` hands its children the owner effect as it stood
        // BEFORE its own guard rewrite, so a node that gapped a moment ago cannot pardon
        // the EVENT guards below it. Without that ordering this arm would make the verdict
        // on a clause depend on whether an ancestor happened to gap first
        // (`guard_ownership::v17_*` is the regression).
        //
        // Why suppressing the second gap is the honest answer, not a convenience. The
        // orphaned clause is not an INDEPENDENT unrepresented clause — its unrepresentedness
        // is DERIVED from the head's refusal, and repairing the head repairs it too. The
        // in-tree measurement is the paired positive in
        // `invoke_calamity_free_cast::a_free_cast_bound_the_window_cannot_represent_is_refused_not_fabricated`:
        // the identical surface with a representable cap parses with ZERO gap nodes, rider
        // included. Reporting two gaps would tell a maintainer to fix a rider that needs no
        // fixing.
        //
        // Its cost, stated rather than hidden: the pardoned body stays on the tree ungated
        // (an "exile it" sub-ability under an `Unimplemented` head). That is sound only
        // because the head's own gap keeps the card `supported == false` and therefore out
        // of the production-execution set — the same trade-off
        // `conditions::strip_unrecognized_conditional_head_when_body_optional` records.
        Some(Effect::Unimplemented { .. }) => true,
        _ => false,
    }
}

/// CR 608.2c + CR 614.1a + CR 614.6: settle every deferred guard verdict on a finished
/// parse.
///
/// Runs at the tail of `parse_oracle_pipeline`, i.e. AFTER every `has_unimplemented`-keyed
/// routing gate. That placement is load-bearing, not cosmetic: those gates trial-parse a
/// candidate line STANDALONE, so when a rider sits on its own line its owner is absent from
/// that parse by construction, and an ownership verdict reached inside one is an artifact of
/// the context the parse is missing. Torch the Tower is the corpus witness — its rider is
/// line 3 and its `DealDamage` owner line 2 — and deciding inside chain assembly loses its
/// `AddTargetReplacement` (measured: 151 flips instead of 150, with Torch the Tower the
/// extra card).
///
/// All four `ParsedAbilities` arrays that can hold a definition are walked. The struct's
/// remaining eight fields hold none and are therefore not walked: `extracted_keywords`
/// (`Keyword`), `modal` (`ModalChoice`), `additional_cost` (`AdditionalCost`),
/// `casting_restrictions` (`CastingRestriction`), `casting_options` (`SpellCastingOption`),
/// `solve_condition` (`SolveCondition`), `strive_cost` (`ManaCost`) and `parse_warnings`
/// (`OracleDiagnostic`) — none of those types carries an `AbilityDefinition`, and the
/// serialized `debug_assert!` below polices that independently of this walk.
fn resolve_unlowered_guards(out: &mut ParsedAbilities) {
    for def in &mut out.abilities {
        resolve_guards_in_ability(def, None);
    }
    for trigger in &mut out.triggers {
        resolve_guards_in_trigger(trigger);
    }
    for static_def in &mut out.statics {
        resolve_guards_in_static(static_def);
    }
    for replacement in &mut out.replacements {
        resolve_guards_in_replacement(replacement);
    }
    #[cfg(debug_assertions)]
    debug_assert!(
        !holds_parse_mark(
            &serde_json::to_value(&*out).expect("ParsedAbilities serializes"),
            "unlowered_guard"
        ),
        "an unlowered_guard mark survived resolve_unlowered_guards"
    );
}

/// Settle one definition's deferred verdict, then descend into every carrier below it.
///
/// One fact rides the recursion. `parent` is the **direct** parent's `&Effect`, which is
/// what O1a/O1b read; it is `None` at a chain root and at every definition nested inside an
/// `Effect`'s own payload, which is exact rather than merely conservative — neither
/// `Effect::CastFromZone` nor `Effect::Counter` holds a nested `AbilityDefinition` payload
/// field (their riders are always `sub_ability`), so no O1 owner can be lost that way.
///
/// **The guard rewrite is applied LAST, after the children have been settled.** Both
/// orderings resolve the same set of nodes; only the `parent` the children observe differs.
/// Deciding first and rewriting first would hand every child an `Effect::Unimplemented`
/// parent whenever this node's own guard gapped, which `guard_owner`'s R-a arm reads as
/// "owner refused" and pardons — so a clause's verdict would depend on whether an ancestor
/// happened to gap before it. R-a's class is the DISPATCHER's refusals, which are already in
/// the tree when this pass starts; a gap this pass mints is not one, and this ordering is
/// what excludes it.
fn resolve_guards_in_ability(def: &mut AbilityDefinition, parent: Option<&Effect>) {
    // CR 614.1 + CR 614.6: only the EVENT reading gaps. A guard naming an event that WOULD
    // happen describes a replacement, and CR 614.6 makes the replaced event never happen —
    // so a body emitted without its guard runs an instruction the card does not print.
    //
    // The STATE reading falls through: the guard is dropped and the body emitted. No CR
    // licenses that — it is a deliberate rules-fidelity regression at the AST layer, the
    // same trade-off `conditions::strip_unrecognized_conditional_head_when_body_optional`
    // documents for its own population, and it is sound only because the loss keeps the
    // card `supported == false` through `swallow_check`'s Condition_If detector. Gapping it
    // instead would suppress that very detector for the whole unit (its
    // `any_ability_has_unimplemented` early-`continue`), trading a counted loss for an
    // uncounted one. This change narrows nothing and widens nothing on that path; it is
    // stated here so the EVENT arm above is not read as a general guard-discard rule.
    //
    // Scope: this seam sees only guards that REACH it. A leading guard over a `"you may …"`
    // body is stripped upstream by that same
    // `strip_unrecognized_conditional_head_when_body_optional` (two live call sites) and
    // never arrives, so nothing here is an invariant over every printed leading guard.
    //
    // THE `reading == Event` CONJUNCT BELOW IS A FORWARD GUARD, NOT A LIVE DISCRIMINATOR.
    // Measured, not assumed: `rg 'unlowered_guard\s*[:=]' crates/engine/src` finds exactly one
    // site that writes a `Some` outside tests — `oracle_effect::lower_clause_ast`, gated on
    // `is_ownership_candidate`, whose own first conjunct is `reading == GuardReading::Event`
    // (`oracle_effect/mod.rs`). `assembly` only clones that field, and every other write is a
    // literal `None`. So on a tree this pass walks, `reading` is `Event` on every mark it can
    // see and this conjunct cannot currently be false.
    //
    // It stays, for two reasons, and is NOT to be read as a second live discriminator:
    //   * `guard_owner`'s doc delegates the Event gating to this one call site precisely so no
    //     arm there has to restate it — deleting the conjunct here would leave that gating
    //     stated nowhere and silently widen every O1 arm to STATE marks;
    //   * `UnloweredGuard` is `Deserialize`, so a hand-authored or externally produced tree can
    //     carry a STATE mark this pass never minted. Falling through such a mark (guard dropped,
    //     body emitted, loss counted by `swallow_check`'s Condition_If detector) is the intended
    //     behaviour described above; consulting `guard_owner` for it is not.
    // If a second mint site is ever added, this comment is the thing to re-measure.
    let guard_gap = def.unlowered_guard.take().and_then(
        |UnloweredGuard {
             reading,
             clause_text,
         }| {
            (reading == GuardReading::Event && !guard_owner(def, parent)).then(|| {
                // Before gapping, attempt the whole-body graveyard-redirect
                // authority (`parse_windowed_graveyard_redirect_install`): a
                // chain-position "If <subject> would be put into <graveyard>
                // ..., exile it instead" sentence (Magus of the Will's one-line
                // activated body) never reaches the line-level replacement
                // dispatcher, so without this attempt it gaps here while the
                // identical sentence on its own line lowers. The authority's
                // own mandatory grammar is the single recognition gate —
                // anything outside the class still gaps below. (Sibling attempt
                // serves the legacy `parse_effect_chain` path at
                // `oracle_effect::lower_clause_ast`; a clause resolved there
                // carries no mark here, so the populations are disjoint.)
                if let Some(effect) = parse_windowed_graveyard_redirect_install(&clause_text) {
                    return effect;
                }
                // CR 614.1a: nothing on the assembled tree consumes the body in the dropped
                // guard's stead, so the whole "if <guard>, <body>" clause is recorded as one
                // honest gap. The EVENT reading is the replacement reading, so the kind is
                // `Replacement` — the only kind this seam can produce.
                gap_diagnosis::clause_gap_unimplemented_as(ClauseGapKind::Replacement, &clause_text)
            })
        },
    );
    // Skipped when this node gaps: `*def.effect` is replaced wholesale below, so every node
    // inside the old payload is discarded unread. Walking it settles marks on a subtree that
    // never ships and emits `gap_diagnosis`' `tracing::debug!` for gaps nobody can observe,
    // which misreports the debug stream. Outcome-identical either way — the payload and any
    // mark in it are dropped by the assignment, so `resolve_unlowered_guards`' serialized
    // no-live-mark `debug_assert!` cannot see them. The CHILDREN below are still walked
    // unconditionally: `sub_ability` / `else_ability` / `mode_abilities` survive the rewrite
    // and are not part of the discarded payload.
    if guard_gap.is_none() {
        resolve_guards_in_effect(&mut def.effect);
    }
    {
        // The PRE-rewrite owner (see this function's doc). Unaffected by the skip above:
        // `resolve_guards_in_effect` rewrites marks nested inside a payload and never changes
        // the `Effect` variant, which is all `guard_owner` reads.
        let owner: &Effect = &def.effect;
        if let Some(sub) = def.sub_ability.as_deref_mut() {
            resolve_guards_in_ability(sub, Some(owner));
        }
        if let Some(else_ability) = def.else_ability.as_deref_mut() {
            resolve_guards_in_ability(else_ability, Some(owner));
        }
        for mode in &mut def.mode_abilities {
            resolve_guards_in_ability(mode, Some(owner));
        }
    }
    if let Some(gap) = guard_gap {
        *def.effect = gap;
    }
}

/// Descend an `Effect`'s own payload carriers. Wildcard-free on purpose: a new `Effect`
/// variant is a compile error here, which forces a descend-or-leaf decision at the point
/// that owns the answer — the same guarantee `types::ability_visit` relies on, restated here
/// because that module's traversal is immutable and `FnMut(&Effect)`-shaped and so cannot be
/// reused for a rewrite.
///
/// Every definition reached from a payload is entered with `parent: None` (see
/// `resolve_guards_in_ability`).
fn resolve_guards_in_effect(effect: &mut Effect) {
    match effect {
        // CR 614.11: a one-shot draw replacement nests a substitute definition.
        Effect::CreateDrawReplacement { replacement_effect } => {
            resolve_guards_in_ability(replacement_effect, None)
        }
        // CR 614.1a: a one-shot planeswalk replacement nests a substitute
        // `Effect`, which may itself be a definition carrier.
        Effect::CreatePlaneswalkReplacement { replacement_effect } => {
            resolve_guards_in_effect(replacement_effect)
        }
        Effect::Vote {
            per_choice_effect,
            subject,
            ..
        } => {
            for sub in per_choice_effect {
                resolve_guards_in_ability(sub, None);
            }
            // CR 701.38b: object-pool votes leave `per_choice_effect` empty and carry the
            // sole nested definition in `outcome_template`.
            if let VoteSubject::Objects {
                outcome_template, ..
            } = subject
            {
                resolve_guards_in_ability(outcome_template, None);
            }
        }
        Effect::ExileTopCardContest { winner_effect } => {
            resolve_guards_in_ability(winner_effect, None);
        }
        Effect::SeparateIntoPiles {
            chosen_pile_effect,
            unchosen_pile_effect,
            ..
        } => {
            resolve_guards_in_ability(chosen_pile_effect, None);
            if let Some(unchosen) = unchosen_pile_effect.as_deref_mut() {
                resolve_guards_in_ability(unchosen, None);
            }
        }
        Effect::RevealFromHand { on_decline, .. } => {
            if let Some(sub) = on_decline.as_deref_mut() {
                resolve_guards_in_ability(sub, None);
            }
        }
        // CR 603.7a: the delayed payload is a definition in its own right. Load-bearing for
        // the direct-parent fact — Power Pack's O1a owner sits inside one, so a walk that
        // stopped here would lose it.
        //
        // `..` DISCARDS ONE DEFINITION-BEARING FIELD, deliberately: `condition:
        // DelayedTriggerCondition` holds up to three `Box<TriggerDefinition>`
        // (`WheneverEvent.trigger`, `WhenNextEvent.trigger` / `.or_trigger`), each with its own
        // `execute: Option<Box<AbilityDefinition>>`. `ExiledSpellRider::ReturnTo.timing` is the
        // same type and is a leaf in the blanket arm below for the same reason.
        //
        // LATENT, NOT LIVE — measured rather than assumed. Those triggers are MATCHERS: the
        // variant's own doc states "the embedded trigger's `execute` field should be `None` —
        // the actual effect lives in `DelayedTrigger.ability`", `TriggerDefinition::new` (the
        // constructor every parser site here uses) sets `execute: None`, and no parser
        // construction site overrides it. With no `execute` there is no `AbilityDefinition`
        // below the condition and so no clause that could carry a mark.
        //
        // If that ever stops holding, the failure is LOUD rather than silent:
        // `resolve_unlowered_guards`' `debug_assert!` serializes the whole `ParsedAbilities`
        // and asserts no `unlowered_guard` key survives anywhere, `condition` included. Adding
        // a `resolve_guards_in_delayed_condition` arm here is the fix at that point; it is not
        // written now because it would be dead code with no reachable input.
        Effect::CreateDelayedTrigger { effect, .. } => resolve_guards_in_ability(effect, None),
        Effect::CreateBoon { trigger, .. } => {
            if let Some(execute) = trigger.execute.as_deref_mut() {
                resolve_guards_in_ability(execute, None)
            }
        }
        Effect::FlipCoins {
            win_effect,
            lose_effect,
            ..
        } => {
            if let Some(sub) = win_effect.as_deref_mut() {
                resolve_guards_in_ability(sub, None);
            }
            if let Some(sub) = lose_effect.as_deref_mut() {
                resolve_guards_in_ability(sub, None);
            }
        }
        Effect::RollDie { results, .. } => {
            for branch in results {
                resolve_guards_in_ability(&mut branch.effect, None);
            }
        }
        Effect::ChooseOneOf { branches, .. } => {
            for branch in branches {
                resolve_guards_in_ability(branch, None);
            }
        }
        // CR 611.2: statics applied at resolution can grant abilities that carry a mark —
        // measured: four cards already hold a gap of this shape at
        // `static_abilities[0].modifications[0]<GrantAbility>.definition`.
        Effect::GenericEffect {
            static_abilities, ..
        }
        | Effect::Token {
            static_abilities, ..
        } => {
            for static_def in static_abilities {
                resolve_guards_in_static(static_def);
            }
        }
        // CR 614.1: a registered replacement carries its own execute/decline definitions.
        Effect::AddTargetReplacement { replacement, .. } => {
            resolve_guards_in_replacement(replacement)
        }
        // CR 611.2: only the `LosesAbilities` rider carries a static; `countered_spell_zone`
        // is a plain zone field, not a definition carrier.
        Effect::Counter { source_rider, .. } => {
            if let Some(CounterSourceRider::LosesAbilities { static_def, .. }) = source_rider {
                resolve_guards_in_static(static_def);
            }
        }
        // CR 114.1: an emblem's granted statics and triggers are definitions too.
        Effect::CreateEmblem {
            statics, triggers, ..
        } => {
            for static_def in statics {
                resolve_guards_in_static(static_def);
            }
            for trigger in triggers {
                resolve_guards_in_trigger(trigger);
            }
        }
        // CR 603.3: `TriggerOnSpend` hangs a full definition off produced mana. Descended
        // here even though `types::ability_visit` deliberately treats `Effect::Mana` as a
        // leaf, because a mark left under it would be a live mark in a shipped tree.
        Effect::Mana { grants, .. } => {
            for grant in grants {
                if let ManaSpellGrant::TriggerOnSpend { ability, .. } = grant {
                    resolve_guards_in_ability(ability, None);
                }
            }
        }
        // CR 611.2: every `Effect` field typed `Vec<ContinuousModification>`. The vocabulary
        // itself carries definitions (`GrantAbility` / `GrantTrigger` / `GrantReplacement` /
        // `GrantStaticAbility`), so each of these is a definition carrier by TYPE — which is
        // the only reachability this wildcard-free walk can police. A struct FIELD is field
        // access rather than a match arm, so nothing makes the compiler ask; the census is
        // `Vec<ContinuousModification>` over `types::ability::Effect`, and
        // `tests::guard_walk_reaches_every_continuous_modification_carrier` plants a mark in
        // each so a field added later cannot be dropped silently.
        Effect::CopySpell {
            additional_modifications,
            ..
        }
        | Effect::CopyTokenOf {
            additional_modifications,
            ..
        }
        | Effect::BecomeCopy {
            additional_modifications,
            ..
        } => {
            for modification in additional_modifications {
                resolve_guards_in_continuous_mod(modification);
            }
        }
        Effect::ReturnAsAura { grants, .. } => {
            for modification in grants {
                resolve_guards_in_continuous_mod(modification);
            }
        }
        Effect::AddPendingEntersModifications { rider, .. } => {
            for modification in rider.modifications.iter_mut() {
                resolve_guards_in_continuous_mod(modification);
            }
        }
        Effect::EachPlayerCopyChosen {
            copy_modifications, ..
        } => {
            for modification in copy_modifications {
                resolve_guards_in_continuous_mod(modification);
            }
        }
        // CR 611.2: the seventh carrier is one level down — the granted permission's own
        // `enters_with_modifications`, the type-grant rider on a cast-this-way creature
        // (see that field's own doc).
        Effect::GrantCastingPermission { permission, .. } => {
            resolve_guards_in_casting_permission(permission)
        }
        // Leaf effects: no nested definition carrier.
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
        | Effect::CounterAll { .. }
        | Effect::GainLife { .. }
        | Effect::LoseLife { .. }
        | Effect::SetTapState { .. }
        | Effect::RemoveCounter { .. }
        | Effect::Sacrifice { .. }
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
        | Effect::Surveil { .. }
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
        | Effect::SwitchPT { .. }
        | Effect::EpicCopy { .. }
        | Effect::CastCopyOfCard { .. }
        | Effect::CreateTokenCopyFromPool { .. }
        | Effect::Myriad
        | Effect::Encore
        | Effect::CombineHost { .. }
        | Effect::ChooseAugmentAndCombineWithHost { .. }
        | Effect::Meld { .. }
        | Effect::ExileHaunting { .. }
        | Effect::HideawayConceal { .. }
        | Effect::CopyTokenBlockingAttacker { .. }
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
        | Effect::RegisterBending { .. }
        | Effect::Cleanup { .. }
        | Effect::Discard { .. }
        | Effect::Shuffle { .. }
        | Effect::Transform { .. }
        | Effect::FlipPermanent { .. }
        | Effect::SearchLibrary { .. }
        | Effect::SearchOutsideGame { .. }
        | Effect::OpenBoosterPack { .. }
        | Effect::RevealHand { .. }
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
        | Effect::AddRestriction { .. }
        | Effect::ReduceNextSpellCost { .. }
        | Effect::GrantNextSpellAbility { .. }
        | Effect::AddPendingETBCounters { .. }
        | Effect::PayCost { .. }
        | Effect::CastFromZone { .. }
        | Effect::FreeCastFromZones { .. }
        | Effect::ExileResolvingSpellInsteadOfGraveyard { .. }
        | Effect::PreventDamage { .. }
        | Effect::CreateDamageReplacement { .. }
        | Effect::LoseTheGame { .. }
        | Effect::WinTheGame { .. }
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
        | Effect::ChooseFromZone { .. }
        | Effect::RememberCard { .. }
        | Effect::NoteManaSpent
        | Effect::NoteNumber { .. }
        | Effect::ForEachCategory { .. }
        | Effect::ChooseObjectsIntoTrackedSet { .. }
        | Effect::ChooseAndSacrificeRest { .. }
        | Effect::Exploit { .. }
        | Effect::GainEnergy { .. }
        | Effect::GivePlayerCounter { .. }
        | Effect::LoseAllPlayerCounters { .. }
        | Effect::ExileFromTopUntil { .. }
        | Effect::RevealUntil { .. }
        | Effect::Discover { .. }
        | Effect::BidLife { .. }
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
        | Effect::HordePlayCard { .. }
        | Effect::Unimplemented { .. } => {}
    }
}

/// CR 603.1: a triggered ability is "[trigger condition], [effect]", so its payload is a
/// definition; its `unless_pay` is a cost, which carries no mark (a mark is minted only on a
/// clause's own `ParsedEffectClause` and copied onto the definition that clause assembles
/// into, never onto a cost).
fn resolve_guards_in_trigger(trigger: &mut TriggerDefinition) {
    if let Some(execute) = trigger.execute.as_deref_mut() {
        resolve_guards_in_ability(execute, None);
    }
}

/// CR 614.1: the replacement's own payload plus the decline continuation its mode carries.
/// `runtime_execute` is a resolution-time continuation that is never present on a parsed
/// face, so it holds no mark.
fn resolve_guards_in_replacement(replacement: &mut ReplacementDefinition) {
    if let Some(execute) = replacement.execute.as_deref_mut() {
        resolve_guards_in_ability(execute, None);
    }
    match &mut replacement.mode {
        ReplacementMode::MayCost { decline, .. } | ReplacementMode::Optional { decline } => {
            if let Some(decline) = decline.as_deref_mut() {
                resolve_guards_in_ability(decline, None);
            }
        }
        ReplacementMode::Mandatory => {}
    }
}

/// Wildcard-free for the same reason as `resolve_guards_in_effect`: a new
/// `CastingPermission` variant must force a descend-or-leaf decision here.
///
/// CR 611.2: only `ExileWithAltCost` carries modifications — the type-grant rider on a
/// cast-this-way permission. The remaining seven variants
/// carry costs, zones and turn stamps, none of which is a definition carrier.
fn resolve_guards_in_casting_permission(permission: &mut CastingPermission) {
    match permission {
        CastingPermission::ExileWithAltCost {
            enters_with_modifications,
            ..
        } => {
            for modification in enters_with_modifications.modifications.iter_mut() {
                resolve_guards_in_continuous_mod(modification);
            }
        }
        CastingPermission::AdventureCreature
        | CastingPermission::PlayFromExile { .. }
        | CastingPermission::ExileWithAltAbilityCost { .. }
        | CastingPermission::WarpExile { .. }
        | CastingPermission::Plotted { .. }
        | CastingPermission::Foretold { .. } => {}
    }
}

/// CR 611.2: a static's modifications are the only definition carriers it has
/// (a granted graveyard cast permission's `enters_modifications` holds only a
/// cast-this-way rider's modifications — today the Tomb's type change, which
/// carries no definition).
fn resolve_guards_in_static(static_def: &mut StaticDefinition) {
    for modification in &mut static_def.modifications {
        resolve_guards_in_continuous_mod(modification);
    }
}

/// Wildcard-free for the same reason as `resolve_guards_in_effect`: a new
/// `ContinuousModification` variant must force a descend-or-leaf decision here.
fn resolve_guards_in_continuous_mod(modification: &mut ContinuousModification) {
    match modification {
        ContinuousModification::GrantAbility { definition } => {
            resolve_guards_in_ability(definition, None)
        }
        ContinuousModification::GrantTrigger { trigger } => resolve_guards_in_trigger(trigger),
        ContinuousModification::GrantReplacement { replacement } => {
            resolve_guards_in_replacement(replacement)
        }
        ContinuousModification::GrantStaticAbility { definition } => {
            resolve_guards_in_static(definition)
        }
        // CR 707.2: `CopyValues` holds `Arc`-shared copies of an existing object's already
        // resolved definitions. It is parse-unreachable (no parser path constructs it), so
        // it can hold no mark, and descending it would mean `Arc::make_mut`-cloning every
        // copied definition on a path that never carries one.
        ContinuousModification::CopyValues { .. } => {}
        // Leaf modifications: no nested definition carrier.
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
        // CR 613.1f: a printed-slot index leaf — no nested definition,
        // quantity or anaphor to descend into.
        | ContinuousModification::RemoveSourceAbility { .. }
        | ContinuousModification::AddType { .. }
        | ContinuousModification::RemoveType { .. }
        | ContinuousModification::AddSubtype { .. }
        | ContinuousModification::RemoveSubtype { .. }
        | ContinuousModification::SetCardTypes { .. }
        | ContinuousModification::RemoveAllSubtypes { .. }
        | ContinuousModification::SetDynamicPower { .. }
        | ContinuousModification::SetDynamicToughness { .. }
        | ContinuousModification::SetPowerDynamic { .. }
        | ContinuousModification::SetToughnessDynamic { .. }
        | ContinuousModification::AddDynamicPower { .. }
        | ContinuousModification::AddDynamicToughness { .. }
        | ContinuousModification::AddDynamicKeyword { .. }
        | ContinuousModification::AddKeywordWithDerivedCost { .. }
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
        // Scalar designation payload: no nested guards to descend into.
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
        | ContinuousModification::AddCounterOnEnter { .. }
        | ContinuousModification::SetStartingLoyalty { .. }
        | ContinuousModification::RemoveManaCost => {}
    }
}

fn parse_oracle_pipeline(
    oracle_text: &str,
    card_name: &str,
    mtgjson_keyword_names: &[String],
    types: &[String],
    subtypes: &[String],
    observer: Option<&mut ParseObserver>,
    capture_stages: bool,
) -> (
    ParsedAbilities,
    Option<(OracleDocIr, ParsedAbilities, String)>,
) {
    let _card_span =
        tracing::debug_span!(target: "engine::parser::binding", "card", card_name).entered();
    let (normalized, refusals) = normalize_card_name_refs_reporting(oracle_text, card_name);
    let mut ir = {
        let _stage = tracing::debug_span!(target: "engine::parser::binding", "stage", stage = "ir_production").entered();
        parse_normalized_oracle_ir(
            oracle_text,
            &normalized,
            card_name,
            mtgjson_keyword_names,
            types,
            subtypes,
            observer,
        )
    };
    ir.granter_name_refusals = refusals;
    let document_ir = capture_stages.then(|| ir.clone());
    let mut parsed = {
        let _stage =
            tracing::debug_span!(target: "engine::parser::binding", "stage", stage = "ir_lowering")
                .entered();
        lower_oracle_ir(&mut ir)
    };
    // CR 607.2a + CR 608.2c + CR 603.7c: every return's chain is final here; decide
    // "the exiled card(s)" before the stage clone, so both trees carry the result.
    bind_linked_exile_returns(&mut parsed);
    let mut raw_lowered = capture_stages.then(|| parsed.clone());
    render_granting_self_descriptions(&mut parsed, card_name);
    demote_unbound_delayed_sweeps(&mut parsed);
    demote_unenforceable_replacement_lifetimes(&mut parsed);
    demote_unsupported_composite_counter_choice_costs(&mut parsed);
    demote_crew_history_population_counts(&mut parsed);
    #[cfg(debug_assertions)]
    crate::parser::oracle_effect::debug_assert_exile_top_opponent_sentinel_lifted(
        &parsed, card_name,
    );
    // CR 608.2c + CR 614.1a + CR 614.6 + CR 615.5: settle every deferred guard verdict.
    resolve_unlowered_guards(&mut parsed);
    demote_unreached_granter_references(&mut parsed);
    // The report-only stage clone is settled by the same pass, so no tree this function
    // hands out carries a live mark.
    if let Some(raw) = raw_lowered.as_mut() {
        resolve_unlowered_guards(raw);
    }
    let stages = document_ir
        .zip(raw_lowered)
        .map(|(document, raw)| (document, raw, normalized));
    (parsed, stages)
}

/// Parse once through the production pipeline while retaining report-only stage views.
pub fn parse_oracle_text_traced(
    oracle_text: &str,
    card_name: &str,
    mtgjson_keyword_names: &[String],
    types: &[String],
    subtypes: &[String],
) -> ParserTrace {
    let mut observer = ParseObserver::default();
    let (production_output, stages) = parse_oracle_pipeline(
        oracle_text,
        card_name,
        mtgjson_keyword_names,
        types,
        subtypes,
        Some(&mut observer),
        true,
    );
    let (document_ir, raw_lowered, normalized_source) =
        stages.expect("traced pipeline captures every requested stage");
    let mut omitted_evidence = Vec::new();
    let document_ir_candidate = document_candidate(&document_ir, &mut omitted_evidence);
    let raw_lowered_candidate = parsed_candidate(
        &raw_lowered,
        TraceStage::RawLoweredIr,
        &mut omitted_evidence,
    );
    let production_candidate = parsed_candidate(
        &production_output,
        TraceStage::ProductionParsedOutput,
        &mut omitted_evidence,
    );
    ParserTrace {
        original_source: oracle_text.to_string(),
        normalized_source,
        document_ir_candidate,
        raw_lowered_candidate,
        production_candidate,
        events: observer.events,
        omitted_evidence,
        production_output,
    }
}

/// CR 611.2a: Post-lowering coverage-honesty net for an `AddTargetReplacement`
/// whose stated duration the install seam cannot enforce.
///
/// The install seam refuses such a rider (`game::effects::add_target_replacement::
/// replacement_install_is_refused` — the single authority, consulted here rather
/// than restated). Without this net the refusal is invisible at parse time: the
/// card reports as fully supported, and the printed replacement only fails when
/// the ability actually resolves. That is the "parser lie" `swallow_check`'s
/// module doc names — every clause must either be represented in the AST or fail
/// the line into `Effect::Unimplemented`.
///
/// The shape is reachable from ordinary Oracle text, not merely in principle:
/// "That creature can't become untapped for as long as ~ remains on the
/// battlefield" and its "until ~ leaves the battlefield" sibling both lower to
/// this replacement path under `Duration::WhileHostOnBattlefield` /
/// `Duration::UntilHostLeavesPlay`, neither of which has an enforceable lifetime
/// at that seam (only the CONTROL wording does, via
/// `ReplacementCondition::ControllerControlsSource`). The current corpus happens
/// to print only the control wording; that is an accident of printing, not a
/// guard.
///
/// Like `demote_unbound_delayed_sweeps` this runs as a post-lowering invariant
/// rather than inside one grammar arm, and for the same reason: the ability
/// duration is attached by many builders, so the honesty requirement is a
/// property of the FINAL tree, not of any single production.
///
/// # Why the walk is wildcard-free
///
/// The carrier set is MIRRORED from `types::ability_visit` — the engine's single
/// complete `AbilityDefinition` / `Effect` traversal — because the pairing this
/// net tests (a node's `duration` beside its `effect`) is an ABILITY-NODE
/// property, and that module's walk is read-only. A first version walked only
/// `sub_ability` / `else_ability` and missed three of the corpus's 96
/// `AddTargetReplacement` nodes (two under `FlipCoins`'s win/lose payloads, one
/// under `mode_abilities`). For `mode_abilities` the parser also emits the
/// refused durations at that position on other effects, so that miss was
/// reachable rather than theoretical; under the coin-flip payloads the corpus
/// shows only `None` and `UntilEndOfTurn` today, and the miss is a carrier gap
/// rather than a measured one. Hence: no `_` arm anywhere below. A new `Effect` or
/// `ContinuousModification` variant is a compile error here, which forces a
/// descend-or-leaf decision at the one place that owns the answer.
fn demote_unenforceable_replacement_lifetimes(parsed: &mut ParsedAbilities) {
    for def in &mut parsed.abilities {
        demote_lifetimes_in_ability(def);
    }
    for trigger in &mut parsed.triggers {
        demote_lifetimes_in_trigger(trigger);
    }
    for static_def in &mut parsed.statics {
        demote_lifetimes_in_static(static_def);
    }
    for replacement in &mut parsed.replacements {
        demote_lifetimes_in_replacement(replacement);
    }
}

/// CR 118.3 + CR 601.2h: an activated ability whose cost mixes an `Any`-type
/// chosen-count `RemoveCounter` leaf with a typed (`OfType`) chosen-count
/// leaf has no sound reservation model at runtime —
/// `mana_abilities::advance_mana_ability_activation` refuses to activate it
/// outright, rather than risk either wrongly refusing a legal payment or
/// silently misallocating counters a later leaf needed. See
/// `types::ability::chosen_count_remove_counter_leaves_mix_any_with_typed`'s
/// doc comment for the full bin-packing rationale; it is the single shared
/// authority both this parser demotion and that runtime refusal call, so the
/// two layers can never disagree about which shape is unsupported.
///
/// Demoting the ability's EFFECT to `Effect::unimplemented` here — rather
/// than leaving the ordinarily-parsed effect in place — keeps the parser and
/// the coverage report honest: this specific composite-cost shape must not
/// present as an ordinary supported mana ability when the runtime
/// deliberately refuses to activate it. Only the top-level cost is checked:
/// `AbilityCost::RemoveCounter` is a leaf/activation-cost shape, never nested
/// inside a sub-ability's own effect chain the way `AbilityCost::EffectCost`
/// can carry one (see `demote_lifetimes_in_cost` above), so `def.sub_ability`
/// / `def.mode_abilities` need no parallel walk here.
///
/// The gap key is a stable snake_case pattern-class key (CLAUDE.md), distinct
/// from every previously-supported handler so the resulting coverage flip
/// lands in `coverage-regression-check.sh`'s non-fatal "coverage honesty"
/// bucket.
fn demote_unsupported_composite_counter_choice_costs(parsed: &mut ParsedAbilities) {
    for def in &mut parsed.abilities {
        let Some(cost) = def.cost.as_ref() else {
            continue;
        };
        if crate::types::ability::chosen_count_remove_counter_leaves_mix_any_with_typed(cost) {
            let fragment = def.description.clone().unwrap_or_default();
            // Replace in place rather than reallocating the Box (clippy::replace_box).
            *def.effect =
                Effect::unimplemented("counter_choice_cost_mixes_any_with_typed", &fragment);
        }
    }
}

/// CR 201.5a: a printed ability whose granter reference sits where `each_granter_symbol`
/// cannot bind it would read the host, so it lowers to the unsupported residual.
/// References are counted on the serialized tree because the walk cannot count the
/// positions it misses.
fn demote_unreached_granter_references(parsed: &mut ParsedAbilities) {
    demote_granter_references(parsed, granter_reference_unreached);
}

/// CR 702.122c + CR 400.7: a quantity over a crew-history filter must include
/// crewers that have since left the battlefield, but a filter-bearing
/// `QuantityRef` evaluates live membership, and a departed crewer is a new
/// object that matches no ledger record, so it undercounts. The ledger count is
/// `QuantityRef::CrewHistoryCount`, which carries no filter; every definition
/// still holding a filter-bearing crew-history quantity lowers to the
/// unsupported residual rather than undercounting.
///
/// Reached on the serialized tree so every nesting position (effect counts,
/// conditions, sub-abilities, granted statics) is covered by one walk; each
/// node is judged TYPED — it must decode as a `QuantityRef`, and the shared
/// `quantity_ref_uses_filter_prop` authority (exhaustive over `QuantityRef`)
/// decides whether any filter it carries reads the crew relation.
fn demote_crew_history_population_counts(parsed: &mut ParsedAbilities) {
    demote_definitions(parsed, "crew_history_population_count", |node| {
        let tree = match &node {
            DefinitionNode::Ability(def) => serde_json::to_value(def),
            DefinitionNode::Trigger(def) => serde_json::to_value(def),
            DefinitionNode::Static(def) => serde_json::to_value(def),
            DefinitionNode::Replacement(def) => serde_json::to_value(def),
        };
        tree.is_ok_and(|tree| mentions_crew_history(&tree) && holds_crew_history_quantity(&tree))
    });
}

/// Cheap prefilter: does the serialized tree name the crew-history prop at all?
/// Correctness rests on the typed walk below; this only skips trees that cannot
/// match.
fn mentions_crew_history(tree: &serde_json::Value) -> bool {
    match tree {
        serde_json::Value::Object(map) => {
            map.get("type").is_some_and(|tag| tag == "CrewedThisTurn")
                || map.values().any(mentions_crew_history)
        }
        serde_json::Value::Array(items) => items.iter().any(mentions_crew_history),
        serde_json::Value::Null
        | serde_json::Value::Bool(_)
        | serde_json::Value::Number(_)
        | serde_json::Value::String(_) => false,
    }
}

/// Whether any node of `tree` is a `QuantityRef` whose filters read
/// `FilterProp::CrewedThisTurn`.
fn holds_crew_history_quantity(tree: &serde_json::Value) -> bool {
    let reads_crew_history = |prop: &FilterProp| matches!(prop, FilterProp::CrewedThisTurn { .. });
    match tree {
        serde_json::Value::Object(map) => {
            let is_crew_quantity = map.contains_key("type")
                && <QuantityRef as serde::Deserialize>::deserialize(tree)
                    .is_ok_and(|qty| quantity_ref_uses_filter_prop(&qty, &reads_crew_history));
            is_crew_quantity || map.values().any(holds_crew_history_quantity)
        }
        serde_json::Value::Array(items) => items.iter().any(holds_crew_history_quantity),
        serde_json::Value::Null
        | serde_json::Value::Bool(_)
        | serde_json::Value::Number(_)
        | serde_json::Value::String(_) => false,
    }
}

/// Lowers each top-level definition `refuse` selects to the unsupported granter residual,
/// visiting abilities, triggers, statics and replacements each in order.
fn demote_granter_references(
    parsed: &mut ParsedAbilities,
    refuse: impl FnMut(DefinitionNode<'_>) -> bool,
) {
    demote_definitions(parsed, "granter_reference_unreached", refuse);
}

/// Lowers each top-level definition `refuse` selects to an unsupported residual keyed
/// `gap`, visiting abilities, triggers, statics and replacements each in order.
fn demote_definitions(
    parsed: &mut ParsedAbilities,
    gap: &str,
    mut refuse: impl FnMut(DefinitionNode<'_>) -> bool,
) {
    let residual = |description: &Option<String>| unsupported_residual(gap, description);
    for def in &mut parsed.abilities {
        if refuse(DefinitionNode::Ability(def)) {
            *def = residual(&def.description);
        }
    }
    let demoted: Vec<AbilityDefinition> = parsed
        .triggers
        .extract_if(.., |def| refuse(DefinitionNode::Trigger(def)))
        .map(|def| residual(&def.description))
        .collect();
    let demoted_statics: Vec<AbilityDefinition> = parsed
        .statics
        .extract_if(.., |def| refuse(DefinitionNode::Static(def)))
        .map(|def| residual(&def.description))
        .collect();
    let demoted_replacements: Vec<AbilityDefinition> = parsed
        .replacements
        .extract_if(.., |def| refuse(DefinitionNode::Replacement(def)))
        .map(|def| residual(&def.description))
        .collect();
    parsed.abilities.extend(
        demoted
            .into_iter()
            .chain(demoted_statics)
            .chain(demoted_replacements),
    );
}

/// CR 201.5a: lowers the definitions of each item whose quoted text names the card where
/// the masker refused it.
fn demote_refused_granter_names(
    result: &mut ParsedAbilities,
    ir: &OracleDocIr,
    tracks: &ItemIdTracks<'_>,
) {
    let refusals = &ir.granter_name_refusals;
    if refusals.is_empty() {
        return;
    }
    let refused = |id: &OracleItemId| {
        ir.item(*id).is_some_and(|item| {
            let span = item.source.span();
            refusals
                .range(span.first_line..=span.last_line)
                .next()
                .is_some()
        })
    };
    let mut abilities = tracks.abilities.iter();
    let mut triggers = tracks.triggers.iter();
    let mut statics = tracks.statics.iter();
    let mut replacements = tracks.replacements.iter();
    demote_granter_references(result, |node| {
        let id = match node {
            DefinitionNode::Ability(_) => abilities.next(),
            DefinitionNode::Trigger(_) => triggers.next(),
            DefinitionNode::Static(_) => statics.next(),
            DefinitionNode::Replacement(_) => replacements.next(),
        };
        id.is_some_and(refused)
    });
}

/// CR 201.5a: whether `node` holds a granter reference that `each_granter_symbol` misses,
/// a caster reference no cast latches, or a granter its resolver reads from empty targets.
pub fn granter_reference_unreached(node: DefinitionNode<'_>) -> bool {
    let tree = match &node {
        DefinitionNode::Ability(def) => serde_json::to_value(def),
        DefinitionNode::Trigger(def) => serde_json::to_value(def),
        DefinitionNode::Static(def) => serde_json::to_value(def),
        DefinitionNode::Replacement(def) => serde_json::to_value(def),
    };
    let mut reached = latched_caster_count(&node);
    let mut unserved = 0;
    granter_symbols::each_node(node, &mut |node| {
        if let DefinitionNode::Ability(def) = &node {
            unserved += usize::from(granter_read_from_empty_targets(def));
        }
        granter_symbols::node_fields(node, &mut |symbol| {
            reached += usize::from(!matches!(symbol, granter_symbols::Symbol::Caster(_)));
        });
    });
    !tree.is_ok_and(|tree| granter_reference_count(&tree) + unserved == reached)
}

/// CR 115.10a: a named granter is not a target, so `ability.targets` holds it only once the
/// "you may" prompt puts it there; an unprompted tap of the granter, or a counter list headed
/// by it, reads that empty list.
fn granter_read_from_empty_targets(def: &AbilityDefinition) -> bool {
    let granter = |target: &TargetFilter| matches!(target, TargetFilter::GrantingObject { .. });
    !def.optional
        && match &*def.effect {
            Effect::SetTapState { target, .. } => granter(target),
            Effect::PutCounter { target, .. } => {
                granter(target)
                    && def.sub_ability.as_deref().is_some_and(|sub| {
                        matches!(
                            &*sub.effect,
                            Effect::PutCounter {
                                target: TargetFilter::ParentTarget,
                                ..
                            }
                        )
                    })
            }
            _ => false,
        }
}

/// CR 601.2i + CR 707.10: only a spell's own instructions carry its cast, so a caster reference
/// lowers only in a `GenericEffect` grant on that chain.
fn latched_caster_count(node: &DefinitionNode<'_>) -> usize {
    let DefinitionNode::Ability(root) = node else {
        return 0;
    };
    if root.kind != AbilityKind::Spell {
        return 0;
    }
    let mut count = 0;
    let mut chain = vec![*root];
    while let Some(def) = chain.pop() {
        if let Effect::GenericEffect {
            static_abilities, ..
        } = &*def.effect
        {
            for m in static_abilities.iter().flat_map(|s| &s.modifications) {
                granter_symbols::each_caster_in(m, &mut |_| count += 1);
            }
        }
        chain.extend(def.sub_ability.as_deref());
        chain.extend(def.else_ability.as_deref());
    }
    count
}

fn granter_reference_count(tree: &serde_json::Value) -> usize {
    match tree {
        serde_json::Value::Object(map) => {
            usize::from(
                map.get("type")
                    .is_some_and(|tag| tag == "GrantingObject" || tag == "GrantingObjectCaster"),
            ) + map.values().map(granter_reference_count).sum::<usize>()
        }
        serde_json::Value::Array(items) => items.iter().map(granter_reference_count).sum(),
        serde_json::Value::Null
        | serde_json::Value::Bool(_)
        | serde_json::Value::Number(_)
        | serde_json::Value::String(_) => 0,
    }
}

/// The unsupported residual a demoted top-level definition lowers to, keyed `gap`.
fn unsupported_residual(gap: &str, description: &Option<String>) -> AbilityDefinition {
    let fragment = description.clone().unwrap_or_default();
    AbilityDefinition::new(AbilityKind::Spell, Effect::unimplemented(gap, &fragment))
        .description(fragment)
}

/// The decision node: `duration` and `effect` sit on the SAME
/// `AbilityDefinition`, which is exactly the pairing the resolver sees
/// (`game::ability_utils::build_resolved_from_def` copies `def.duration` onto the
/// `ResolvedAbility` built from `def.effect`, node for node).
///
/// The gap key is a stable snake_case pattern-class key (CLAUDE.md), distinct
/// from every previously-supported handler so the resulting coverage flip lands
/// in `coverage-regression-check.sh`'s non-fatal "coverage honesty" bucket.
fn demote_lifetimes_in_ability(def: &mut AbilityDefinition) {
    let refused = match &*def.effect {
        Effect::AddTargetReplacement { replacement, .. } => {
            crate::types::ability::replacement_install_is_refused(
                replacement,
                def.duration.as_ref(),
            )
        }
        // CR 615 + CR 611.2a: a prevention shield is a replacement effect too,
        // and its install seam refuses the same unenforceable lifetimes. Old
        // Fat Spider Can't See Me chapter II is the printed member: "prevent
        // all damage … for as long as this Saga remains on the battlefield".
        // Same gap key as the rider above on purpose — one class, one coverage
        // bucket.
        Effect::PreventDamage {
            prevention_duration,
            ..
        } => crate::types::ability::prevention_shield_is_refused(
            prevention_duration.as_ref(),
            def.duration.as_ref(),
        ),
        _ => false,
    };
    if refused {
        let fragment = def.description.clone().unwrap_or_default();
        // Replace in place rather than reallocating the Box (clippy::replace_box).
        *def.effect = Effect::unimplemented("unenforceable_replacement_lifetime", &fragment);
    } else {
        demote_lifetimes_in_effect(def.effect.as_mut());
    }
    // CR 602.1a: the activation cost, and CR 118.12 the "unless … pays" cost —
    // both can carry an `AbilityCost::EffectCost`, and `types::ability_visit`
    // descends both. Mijo, the Bull prints a full nested ability chain in a
    // cost today, so this axis is a live carrier, not a formality.
    if let Some(cost) = def.cost.as_mut() {
        demote_lifetimes_in_cost(cost);
    }
    if let Some(unless_pay) = def.unless_pay.as_mut() {
        demote_lifetimes_in_cost(&mut unless_pay.cost);
    }
    if let Some(sub) = def.sub_ability.as_deref_mut() {
        demote_lifetimes_in_ability(sub);
    }
    if let Some(els) = def.else_ability.as_deref_mut() {
        demote_lifetimes_in_ability(els);
    }
    for mode in def.mode_abilities.iter_mut() {
        demote_lifetimes_in_ability(mode);
    }
}

/// CR 602.1a: an activation cost can itself carry an effect
/// (`AbilityCost::EffectCost`), and that effect can carry a whole ability
/// chain. Wildcard-free for the same reason as the walks above.
fn demote_lifetimes_in_cost(cost: &mut AbilityCost) {
    match cost {
        AbilityCost::EffectCost { effect } => demote_lifetimes_in_effect(effect),
        AbilityCost::Mana { .. }
        | AbilityCost::ManaDynamic { .. }
        | AbilityCost::Tap
        | AbilityCost::Untap
        | AbilityCost::SayPhrase { .. }
        | AbilityCost::Loyalty { .. }
        | AbilityCost::Sacrifice(..)
        | AbilityCost::PayLife { .. }
        | AbilityCost::Discard { .. }
        | AbilityCost::Exile { .. }
        | AbilityCost::ExileMaterials { .. }
        | AbilityCost::CollectEvidence { .. }
        | AbilityCost::ExileWithAggregate { .. }
        | AbilityCost::TapCreatures { .. }
        | AbilityCost::RemoveCounter { .. }
        | AbilityCost::PayEnergy { .. }
        | AbilityCost::PaySpeed { .. }
        | AbilityCost::ReturnToHand { .. }
        | AbilityCost::Unattach
        | AbilityCost::UnattachFrom { .. }
        | AbilityCost::Mill { .. }
        | AbilityCost::Exert
        | AbilityCost::Blight { .. }
        | AbilityCost::Reveal { .. }
        | AbilityCost::Behold { .. }
        | AbilityCost::Composite { .. }
        | AbilityCost::OneOf { .. }
        | AbilityCost::Waterbend { .. }
        | AbilityCost::NinjutsuFamily { .. }
        | AbilityCost::PerCounter { .. }
        | AbilityCost::KeywordCostOfCastSpell { .. }
        | AbilityCost::GetPlayerCounters { .. }
        | AbilityCost::Unimplemented { .. } => {}
    }
}

fn demote_lifetimes_in_trigger(trigger: &mut TriggerDefinition) {
    if let Some(execute) = trigger.execute.as_deref_mut() {
        demote_lifetimes_in_ability(execute);
    }
    if let Some(unless_pay) = trigger.unless_pay.as_mut() {
        demote_lifetimes_in_cost(&mut unless_pay.cost);
    }
}

fn demote_lifetimes_in_static(static_def: &mut StaticDefinition) {
    for modification in static_def.modifications.iter_mut() {
        demote_lifetimes_in_modification(modification);
    }
}

fn demote_lifetimes_in_replacement(replacement: &mut ReplacementDefinition) {
    if let Some(execute) = replacement.execute.as_deref_mut() {
        demote_lifetimes_in_ability(execute);
    }
    match &mut replacement.mode {
        crate::types::ability::ReplacementMode::MayCost { cost, decline } => {
            demote_lifetimes_in_cost(cost);
            if let Some(decline) = decline.as_deref_mut() {
                demote_lifetimes_in_ability(decline);
            }
        }
        crate::types::ability::ReplacementMode::Optional { decline } => {
            if let Some(decline) = decline.as_deref_mut() {
                demote_lifetimes_in_ability(decline);
            }
        }
        // `runtime_execute` holds a resolution-time continuation that never
        // exists on a parsed face, so there is nothing to walk there.
        crate::types::ability::ReplacementMode::Mandatory => {}
    }
}

/// Descend into every nested `AbilityDefinition` an `Effect` can carry.
///
/// The arms below are the union of `types::ability_visit`'s nested-ability
/// carriers and `render_effect_descriptions`' (documented there as a strict
/// superset at the `Effect`-arm level). Wildcard-free on purpose — see the
/// header on `demote_unenforceable_replacement_lifetimes`.
fn demote_lifetimes_in_effect(effect: &mut Effect) {
    match effect {
        // --- nested effect, same shape ---
        Effect::CreatePlaneswalkReplacement { replacement_effect } => {
            demote_lifetimes_in_effect(replacement_effect)
        }
        // --- nested ability definition ---
        Effect::CreateDrawReplacement { replacement_effect } => {
            demote_lifetimes_in_ability(replacement_effect)
        }
        // --- nested ability definitions ---
        Effect::Vote {
            per_choice_effect,
            subject,
            ..
        } => {
            for sub in per_choice_effect.iter_mut() {
                demote_lifetimes_in_ability(sub);
            }
            if let crate::types::ability::VoteSubject::Objects {
                outcome_template, ..
            } = subject
            {
                demote_lifetimes_in_ability(outcome_template);
            }
        }
        Effect::ExileTopCardContest { winner_effect } => demote_lifetimes_in_ability(winner_effect),
        Effect::SeparateIntoPiles {
            chosen_pile_effect,
            unchosen_pile_effect,
            ..
        } => {
            demote_lifetimes_in_ability(chosen_pile_effect);
            if let Some(unchosen) = unchosen_pile_effect.as_deref_mut() {
                demote_lifetimes_in_ability(unchosen);
            }
        }
        Effect::RevealFromHand { on_decline, .. } => {
            if let Some(sub) = on_decline.as_deref_mut() {
                demote_lifetimes_in_ability(sub);
            }
        }
        Effect::CreateDelayedTrigger { effect, .. } => demote_lifetimes_in_ability(effect),
        Effect::CreateBoon { trigger, .. } => {
            if let Some(execute) = trigger.execute.as_deref_mut() {
                demote_lifetimes_in_ability(execute)
            }
        }
        Effect::FlipCoins {
            win_effect,
            lose_effect,
            ..
        } => {
            if let Some(sub) = win_effect.as_deref_mut() {
                demote_lifetimes_in_ability(sub);
            }
            if let Some(sub) = lose_effect.as_deref_mut() {
                demote_lifetimes_in_ability(sub);
            }
        }
        Effect::RollDie { results, .. } => {
            for branch in results.iter_mut() {
                demote_lifetimes_in_ability(&mut branch.effect);
            }
        }
        Effect::ChooseOneOf { branches, .. } => {
            for branch in branches.iter_mut() {
                demote_lifetimes_in_ability(branch);
            }
        }
        // --- nested statics / triggers / replacements ---
        Effect::GenericEffect {
            static_abilities, ..
        }
        | Effect::Token {
            static_abilities, ..
        } => {
            for static_def in static_abilities.iter_mut() {
                demote_lifetimes_in_static(static_def);
            }
        }
        Effect::CreateEmblem { statics, triggers, .. } => {
            for static_def in statics.iter_mut() {
                demote_lifetimes_in_static(static_def);
            }
            for trigger in triggers.iter_mut() {
                demote_lifetimes_in_trigger(trigger);
            }
        }
        Effect::AddTargetReplacement { replacement, .. } => {
            demote_lifetimes_in_replacement(replacement)
        }
        Effect::Counter { source_rider, .. } => {
            if let Some(crate::types::ability::CounterSourceRider::LosesAbilities {
                static_def,
                ..
            }) = source_rider.as_mut()
            {
                demote_lifetimes_in_static(static_def);
            }
        }
        // LEAF, deliberately: the rider's `timing` is a `DelayedTriggerCondition`
        // whose embedded trigger is a MATCHER with `execute: None` by
        // construction, so it carries no ability payload to demote. Same call
        // made, and documented, in `types::ability_visit`.
        Effect::ExileResolvingSpellInsteadOfGraveyard { .. } => {}
        // --- nested continuous modifications ---
        Effect::AddPendingEntersModifications { rider, .. } => {
            for m in rider.modifications.iter_mut() {
                demote_lifetimes_in_modification(m);
            }
        }
        Effect::BecomeCopy {
            additional_modifications,
            ..
        }
        | Effect::CopySpell {
            additional_modifications,
            ..
        }
        | Effect::CopyTokenOf {
            additional_modifications,
            ..
        } => {
            for m in additional_modifications.iter_mut() {
                demote_lifetimes_in_modification(m);
            }
        }
        Effect::EachPlayerCopyChosen {
            copy_modifications, ..
        } => {
            for m in copy_modifications.iter_mut() {
                demote_lifetimes_in_modification(m);
            }
        }
        Effect::ReturnAsAura { grants, .. } => {
            for m in grants.iter_mut() {
                demote_lifetimes_in_modification(m);
            }
        }
        Effect::Mana { grants, .. } => {
            for grant in grants.iter_mut() {
                if let crate::types::mana::ManaSpellGrant::TriggerOnSpend { ability, .. } = grant {
                    demote_lifetimes_in_ability(ability);
                }
            }
        }
        // --- leaves: no nested AbilityDefinition ---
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
        | Effect::CounterAll { .. }
        | Effect::GainLife { .. }
        | Effect::LoseLife { .. }
        | Effect::SetTapState { .. }
        | Effect::RemoveCounter { .. }
        | Effect::Sacrifice { .. }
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
        | Effect::Surveil { .. }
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
        | Effect::SwitchPT { .. }
        | Effect::EpicCopy { .. }
        | Effect::CastCopyOfCard { .. }
        | Effect::CreateTokenCopyFromPool { .. }
        | Effect::Myriad
        | Effect::Encore
        | Effect::CombineHost { .. }
        | Effect::ChooseAugmentAndCombineWithHost { .. }
        | Effect::Meld { .. }
        | Effect::ExileHaunting { .. }
        | Effect::HideawayConceal { .. }
        | Effect::CopyTokenBlockingAttacker { .. }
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
        | Effect::RegisterBending { .. }
        | Effect::Cleanup { .. }
        | Effect::Discard { .. }
        | Effect::Shuffle { .. }
        | Effect::Transform { .. }
        | Effect::FlipPermanent { .. }
        | Effect::SearchLibrary { .. }
        | Effect::SearchOutsideGame { .. }
        // CR 400.11b: carries no `Duration` to demote.
        | Effect::OpenBoosterPack { .. }
        | Effect::RevealHand { .. }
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
        | Effect::AddRestriction { .. }
        | Effect::ReduceNextSpellCost { .. }
        | Effect::GrantNextSpellAbility { .. }
        | Effect::AddPendingETBCounters { .. }
        | Effect::PayCost { .. }
        | Effect::CastFromZone { .. }
        | Effect::FreeCastFromZones { .. }
        | Effect::PreventDamage { .. }
        | Effect::CreateDamageReplacement { .. }
        | Effect::LoseTheGame { .. }
        | Effect::WinTheGame { .. }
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
        | Effect::Exploit { .. }
        | Effect::GainEnergy { .. }
        | Effect::GivePlayerCounter { .. }
        | Effect::LoseAllPlayerCounters { .. }
        | Effect::ExileFromTopUntil { .. }
        | Effect::RevealUntil { .. }
        | Effect::Discover { .. }
        | Effect::BidLife { .. }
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
        | Effect::HordePlayCard { .. }
        | Effect::Unimplemented { .. } => {}
    }
}

/// CR 611.2: a granted ability lives inside a continuous modification. Same
/// carrier set as `types::ability_visit::visit_continuous_mod_scoped`, and
/// wildcard-free for the same reason.
fn demote_lifetimes_in_modification(modification: &mut ContinuousModification) {
    match modification {
        ContinuousModification::GrantAbility { definition } => {
            demote_lifetimes_in_ability(definition)
        }
        ContinuousModification::GrantTrigger { trigger } => demote_lifetimes_in_trigger(trigger),
        ContinuousModification::GrantReplacement { replacement } => {
            demote_lifetimes_in_replacement(replacement)
        }
        ContinuousModification::GrantStaticAbility { definition } => {
            demote_lifetimes_in_static(definition)
        }
        // `CopyValues` carries copiable characteristics, not a parsed ability
        // chain this net can demote — `ability_visit` descends it for conjure
        // NAMES, which is a different question.
        ContinuousModification::CopyValues { .. } => {}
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
        // CR 613.1f: a printed-slot index leaf — no nested definition,
        // quantity or anaphor to descend into.
        | ContinuousModification::RemoveSourceAbility { .. }
        | ContinuousModification::AddType { .. }
        | ContinuousModification::RemoveType { .. }
        | ContinuousModification::AddSubtype { .. }
        | ContinuousModification::RemoveSubtype { .. }
        | ContinuousModification::SetCardTypes { .. }
        | ContinuousModification::RemoveAllSubtypes { .. }
        | ContinuousModification::SetDynamicPower { .. }
        | ContinuousModification::SetDynamicToughness { .. }
        | ContinuousModification::SetPowerDynamic { .. }
        | ContinuousModification::SetToughnessDynamic { .. }
        | ContinuousModification::AddDynamicPower { .. }
        | ContinuousModification::AddDynamicToughness { .. }
        | ContinuousModification::AddDynamicKeyword { .. }
        | ContinuousModification::AddKeywordWithDerivedCost { .. }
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
        // No lifetimes to demote: the designation payload is fully owned.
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
        | ContinuousModification::AddCounterOnEnter { .. }
        | ContinuousModification::SetStartingLoyalty { .. }
        | ContinuousModification::RemoveManaCost => {}
    }
}

/// CR 603.7a + CR 603.7c + CR 400.7: Post-lowering coverage-honesty net for the
/// impulse-cleanup **sweep** — a delayed graveyard move whose swept objects were
/// never bound to a concrete set.
///
/// `oracle_effect::delayed_sweep_is_unbound_anaphor` documents the shape and why
/// it cannot work: the zone change is left targeting `ParentTarget`, which
/// resolves to the parent instruction's chosen target (for Grinning Totem the
/// targeted *opponent*, not the exiled card), so the swept card is stranded in
/// its zone while the card reports as fully supported.
///
/// This runs as a post-lowering invariant rather than inside one grammar arm on
/// purpose: several builders can emit a `CreateDelayedTrigger`, and the honesty
/// requirement is a property of the FINAL tree, not of any single production. It
/// sits beside `render_granting_self_descriptions` for the same reason —
/// that pass is the existing precedent for a whole-tree degrade net.
fn demote_unbound_delayed_sweeps(parsed: &mut ParsedAbilities) {
    for def in &mut parsed.abilities {
        demote_sweeps_in_ability(def);
    }
    for trig in &mut parsed.triggers {
        if let Some(exec) = trig.execute.as_deref_mut() {
            demote_sweeps_in_ability(exec);
        }
    }
}

/// Walk one ability chain, replacing any `CreateDelayedTrigger` whose inner
/// chain is an unbound graveyard sweep with an honest `Effect::unimplemented`.
/// The gap key is a stable snake_case pattern-class key (CLAUDE.md), distinct
/// from every previously-supported handler so the resulting coverage flip lands
/// in `coverage-regression-check.sh`'s non-fatal "coverage honesty" bucket.
fn demote_sweeps_in_ability(def: &mut AbilityDefinition) {
    let demote = match &*def.effect {
        Effect::CreateDelayedTrigger { effect, .. } => {
            crate::parser::oracle_effect::delayed_sweep_is_unbound_anaphor(effect)
        }
        _ => false,
    };
    if demote {
        let fragment = def.description.clone().unwrap_or_default();
        // Replace in place rather than reallocating the Box (clippy::replace_box).
        *def.effect = Effect::unimplemented("delayed_unplayed_exile_sweep", &fragment);
    }
    if let Some(sub) = def.sub_ability.as_deref_mut() {
        demote_sweeps_in_ability(sub);
    }
    if let Some(els) = def.else_ability.as_deref_mut() {
        demote_sweeps_in_ability(els);
    }
}

/// CR 201.5a: The DISPLAY-channel authority for [`GRANTING_SELF_PLACEHOLDER`] —
/// the mirror of the typed channel's Layer-6 granter stamp
/// (`game::layers::stamp_granter`).
///
/// The masker inserts the marker into verb-object self-ref positions so the
/// self-ref combinators can map it to `TargetFilter::GrantingObject`. After
/// parsing, the residual marker survives in exactly two kinds of DISPLAY
/// surface, and this net renders both to the granting card's PRINTED name so the
/// client's `~` substitution (CR 201.5b) can never capture a granter reference:
///
/// * the `description` field of an `AbilityDefinition` / `TriggerDefinition` /
///   `StaticDefinition` / `ReplacementDefinition`, and of
///   `Effect::Unimplemented` — all of which embed the raw quoted text (e.g. an
///   equipment's outer "…has \"…\"" static description); and
/// * `ModalChoice::mode_descriptions` (CR 700.2), which is not a `description`
///   field at all but a `Vec<String>` copied from each mode's RAW Oracle line —
///   already masked, because `parse` normalizes before it splits lines. See
///   [`render_modal_descriptions`].
///
/// Those two bullets are the COMPLETE RENDERED SET — the whole of what this net
/// writes to, checkable in one read against the arms below. EVERYTHING ELSE
/// reachable from `ParsedAbilities` is UN-WALKED.
///
/// That complement is a PROPERTY, not a roster. This comment does not enumerate
/// it and must not be read as if it did: an enumeration that must stay
/// exhaustive to be true has repeatedly rotted here, so the exhaustive-list
/// framing is retired on purpose. The standing authority that the un-walked
/// complement is nonetheless marker-free is NOT this comment — it is the
/// corpus-wide `serde_json` guard
/// `granted_ability_self_binding::placeholder_never_leaks_into_any_description`,
/// which serializes the WHOLE `ParsedAbilities` (every `String` at every depth,
/// the `condition` fields and `parse_warnings` included — serde drops only
/// `None`/empty values here, never a populated string) across every member of
/// its class corpus, together with the token-catalog gate in the note below.
///
/// Notable un-walked axes, as NON-EXHAUSTIVE EXAMPLES: `AbilityCost`, the
/// structurally forced exclusion (point 5); the two parse-unreachable carriers
/// (point 4); the CONDITION axis — the `condition` field of `StaticDefinition`,
/// `TriggerDefinition` and `ReplacementDefinition`, ONE axis spanning the three
/// enums `StaticCondition` / `TriggerCondition` / `ReplacementCondition`,
/// un-walked here EVERYWHERE and not just under a modal's `constraints` (see
/// [`render_modal_descriptions`]); the DIAGNOSTIC axis
/// `ParsedAbilities::parse_warnings`, whose text-bearing `OracleDiagnostic`
/// variants no arm visits; and the un-rendered diagnostic axis in
/// `game::effects::token`'s `unparsed_rules_text_lines` (the note below).
///
/// A contributor adding a member of this class must RE-MEASURE rather than
/// trust those examples: put the card in that guard's class corpus and run it.
/// If a marker reaches any un-walked string the guard reds, and the repair is a
/// new render arm here — never a new entry in the example list above.
///
/// MEASURED OUT-OF-SCOPE AXIS — `game::effects::token`'s independent entry point
/// returns `unparsed_rules_text_lines` taken from the SAME masked text and does
/// NOT render them (they feed coverage gap text, not a player-facing string).
/// That axis is unreachable in the production input domain rather than merely
/// unlikely: of the 2,869 presets in `data/known-tokens.toml`, exactly ONE
/// ("Rock") has a quoted granter self-reference in a masked verb-object
/// position, and both of its lines parse, so its unparsed vector is empty. The
/// measurement is a standing gate, not a claim — see
/// `game::effects::token::tests::no_catalog_preset_leaks_the_placeholder_into_unparsed_lines`.
///
/// TRAVERSAL CONTRACT — read before changing an arm:
///
/// 1. At the `Effect`-ARM level the descend set is a strict SUPERSET of
///    `types::ability_visit::visit_effect_scoped`'s: all 16 of that walker's
///    descend arms appear in [`render_effect_descriptions`], plus
///    `BecomeCopy`/`CopySpell`/`CopyTokenOf`, `AddPendingEntersModifications`,
///    `EachPlayerCopyChosen`, `ReturnAsAura`, `Mana`, `GrantCastingPermission`,
///    `ExileResolvingSpellInsteadOfGraveyard`, and
///    `CreateDelayedTrigger.condition`, all leaves there. The superset claim is
///    scoped to that level ON PURPOSE: ONE LEVEL DOWN it is FALSE.
///    `ability_visit` descends `ContinuousModification::CopyValues` into
///    `visit_copiable_values_scoped`; this net does NOT (see point 4).
/// 2. It descends unconditionally, where `ability_visit` gates several arms
///    behind `ResolutionScope::IncludeRegisteredLater` — display rendering has no
///    resolution scope. In particular `Effect::Mana` is descended here and is a
///    deliberate leaf there, for a reason that does not transfer (see that arm).
/// 3. The descend set is derived by following FIELD TYPES transitively into
///    named types declared under `crates/engine/src` (`ManaSpellGrant`,
///    `CastingPermission`, `ExiledSpellRider`, `DelayedTriggerCondition`,
///    `CounterSourceRider`, `VoteSubject`, `DieResultBranch`,
///    `ContinuousModification`, the four `*Definition`s), NOT by scanning for
///    `*Definition`/`ContinuousModification`/`Box<Effect>` payloads — that
///    weaker rule is what previously missed four carriers. The regenerating
///    closure script lives in the plan's carrier-enumeration section and is
///    named again in the census's failure message.
/// 4. One carrier is deliberately NOT descended because it is
///    PARSE-UNREACHABLE, not because it is description-free:
///    `ContinuousModification::CopyValues`
///    (`CopiableValues.abilities`/`trigger_definitions`/`replacement_definitions`
///    /`static_definitions`; constructed only at runtime by `types::layers`,
///    `game::derived_views`, `game::merge`). This is the one place the
///    superset claim in point 1 breaks (`ability_visit` DOES descend
///    `CopyValues`).
/// 5. `AbilityCost` is an EXCLUDED AXIS, and structurally must be: blocking it
///    is what keeps the closure equal to the net's descend set (`RENDER_DESCEND`
///    in `tests/integration/parser_oracle.rs` `render_net_effect_carrier_census`) — unblocked,
///    `TargetFilter` -> `TypedFilter` -> `FilterProp` -> `Keyword` ->
///    `AbilityCost` makes most of `Effect`'s variants "carriers" (184 of the 232
///    it had when measured; `Effect` has 237 at base, pinned by
///    `EFFECT_VARIANT_PIN` in the same census), i.e. the cost axis is
///    reachable from nearly every `TargetFilter` in the tree rather than being
///    a sidecar on `def.cost`. Precedent: `ability_visit`'s module doc keeps the cost walk
///    separate for the same type-level reason. MEASURED: a marker planted in
///    `AbilityCost::Unimplemented.description` survives this net; no production
///    parse path plants one.
/// 6. [`render_effect_descriptions`] is NOT wildcard-free over `Effect`
///    (duplicating `ability_visit`'s ~206-name leaf list here would be the
///    duplication CLAUDE.md forbids; `types::ability_visit::ability_tree_any` is the
///    in-tree precedent). Completeness therefore rests on named standing
///    instruments plus one contributor obligation, across THREE distinct drift
///    classes. (a) A new `Effect` VARIANT: caught by
///    `parser_oracle::render_net_effect_carrier_census` (integration). (b) A new VARIANT on an
///    INTERMEDIATE PAYLOAD ENUM (`ManaSpellGrant`, `CastingPermission`,
///    `ExiledSpellRider`, `CounterSourceRider`, `VoteSubject`) — each has
///    exactly ONE description-reaching variant today, so a new sibling falls
///    through this net's outer `_ => {}` unseen, and neither (a) nor (c) can
///    see it: caught by that same census's `PAYLOAD_ENUM_PINS` table. (c) A
///    new description-bearing FIELD on an existing carrier's payload: NOT
///    caught automatically, and this is the weak class. Most descend arms below
///    destructure with `..`, so a new field on those payloads is field access
///    rather than a match arm — neither a compile error here nor planted by
///    `tests::render_net_reaches_every_nested_description_carrier`, which
///    plants markers only in the carriers it already names. (The arms that
///    destructure exhaustively do break the build, but they are the minority.)
///    The corpus-wide `serde_json` leak guards are the only automatic backstop,
///    and only for shapes a SHIPPED card actually exercises — a parse-reachable
///    but corpus-absent shape passes them green. (c) therefore rests on a
///    CONTRIBUTOR OBLIGATION, framed exactly as `types::ability_visit`'s module
///    doc frames the same limit for its own three fixtures:
///    A carrier OR a description-bearing field added anywhere this net walks
///    must extend all three planted-marker fixtures: `game::printed_cards`'s,
///    `ai_support::targeted_exchange`'s, and this module's.
/// 7. [`render_modification_descriptions`]'s `ContinuousModification` match and
///    [`render_delayed_condition_descriptions`]'s `DelayedTriggerCondition`
///    match remain WILDCARD-FREE, so a new variant on either is a compile error
///    here. [`render_modal_descriptions`] destructures `ModalChoice`
///    EXHAUSTIVELY for the same reason: it is a STRUCT reached by field, so none
///    of the census's three pins can see a new field on it, and drift class (c)
///    is exactly what let its `mode_descriptions` go unrendered until now. The
///    compile-time guarantee is kept exactly where it is affordable.
fn render_granting_self_descriptions(parsed: &mut ParsedAbilities, card_name: &str) {
    for def in &mut parsed.abilities {
        render_ability_descriptions(def, card_name);
    }
    for trig in &mut parsed.triggers {
        render_trigger_descriptions(trig, card_name);
    }
    for st in &mut parsed.statics {
        render_static_descriptions(st, card_name);
    }
    for rep in &mut parsed.replacements {
        render_replacement_descriptions(rep, card_name);
    }
    if let Some(modal) = parsed.modal.as_mut() {
        render_modal_descriptions(modal, card_name);
    }
}

/// CR 700.2 + CR 201.5a: a modal header's per-mode display text is the ONE
/// rendered surface that is not a field named `description`, so it needs its own
/// arm rather than riding [`render_granter_ref_in_description`].
///
/// It is reached — not merely description-shaped — because `mode_descriptions`
/// is copied from each mode's RAW Oracle line, and that line is already MASKED:
/// `parse` runs `normalize_card_name_refs` before it splits lines, so the marker
/// is present in `mode.raw` by construction. `mode_descriptions` is then
/// serialized into `ParsedAbilities`, projected as a player-facing prompt by
/// `game::interaction`, and rendered verbatim by the client's mode-choice modal.
///
/// The destructure is EXHAUSTIVE on purpose, in the spirit of traversal-contract
/// point 7: `ModalChoice` is a struct reached by FIELD, not an `Effect` arm, so
/// none of `parser_oracle::render_net_effect_carrier_census`' three pins (integration) can see a new
/// field on it. Naming every field makes that addition a COMPILE ERROR here —
/// strictly stronger than a pin, and affordable at twelve fields.
///
/// Every field bound to `_` below is numeric, boolean, a typed cost, a typed
/// quantity, or a typed selection constraint, with ONE string-bearing thing
/// reachable past them: `constraints` -> `ModalSelectionCondition::Static` ->
/// `StaticCondition::{Unrecognized.text, ChosenLabelIs.label}`. That is NOT
/// walked, and the omission is not a modal-specific decision — this net does not
/// walk `StaticCondition` ANYWHERE (`render_static_descriptions` walks
/// `st.description` and `st.modifications`, never `st.condition`), so it is the
/// same whole-net axis that is un-walked at BASE_SHA rather than a hole this arm
/// opens. `ChosenLabelIs.label` is an anchor WORD, never quoted prose;
/// `Unrecognized.text` is a diagnostic condition fragment. MEASURED: the
/// exported `client/public/card-data.json` carries zero markers, raw or escaped,
/// at any depth, so no corpus card reaches this axis today.
fn render_modal_descriptions(modal: &mut ModalChoice, card_name: &str) {
    let ModalChoice {
        mode_descriptions,
        min_choices: _,
        max_choices: _,
        mode_count: _,
        allow_repeat_modes: _,
        constraints: _,
        mode_costs: _,
        mode_pawprints: _,
        pawprint_block: _,
        entwine_cost: _,
        chooser: _,
        selection: _,
        dynamic_max_choices: _,
    } = modal;
    for description in mode_descriptions.iter_mut() {
        *description = render_granting_self_reference(description, card_name);
    }
}

fn render_granter_ref_in_description(desc: &mut Option<String>, card_name: &str) {
    if let Some(s) = desc {
        *s = render_granting_self_reference(s, card_name);
    }
}

fn render_ability_descriptions(def: &mut AbilityDefinition, card_name: &str) {
    render_granter_ref_in_description(&mut def.description, card_name);
    render_effect_descriptions(def.effect.as_mut(), card_name);
    if let Some(modal) = def.modal.as_mut() {
        render_modal_descriptions(modal, card_name);
    }
    if let Some(sub) = def.sub_ability.as_mut() {
        render_ability_descriptions(sub, card_name);
    }
    if let Some(els) = def.else_ability.as_mut() {
        render_ability_descriptions(els, card_name);
    }
    for mode in def.mode_abilities.iter_mut() {
        render_ability_descriptions(mode, card_name);
    }
}

/// CR 603.7a: a delayed triggered ability's CONDITION carries its own
/// `TriggerDefinition`, whose `description` is a display surface. Both
/// `Effect::CreateDelayedTrigger.condition` and `ExiledSpellRider::ReturnTo.timing`
/// are this same type, so one helper serves both. (`types::ability_visit` walks
/// the delayed `effect` only, on the documented ground that the condition's
/// trigger is a MATCHER with `execute: None`; that is a claim about `execute`,
/// not about `description`.)
///
/// WILDCARD-FREE on purpose, for the same reason
/// [`render_modification_descriptions`] is: `DelayedTriggerCondition` has eleven
/// variants, so the non-descending arm costs nine leaf names — not the ~206
/// that justify the wildcard in [`render_effect_descriptions`]. A new variant
/// carrying a `TriggerDefinition` must be a COMPILE ERROR here, not a silent
/// pass-through.
fn render_delayed_condition_descriptions(
    condition: &mut crate::types::ability::DelayedTriggerCondition,
    card_name: &str,
) {
    use crate::types::ability::DelayedTriggerCondition as D;
    match condition {
        D::WheneverEvent { trigger, .. } => render_trigger_descriptions(trigger, card_name),
        D::WhenNextEvent {
            trigger,
            or_trigger,
            ..
        } => {
            render_trigger_descriptions(trigger, card_name);
            if let Some(other) = or_trigger.as_mut() {
                render_trigger_descriptions(other, card_name);
            }
        }
        // The remaining nine conditions are phase gates or object/filter
        // matchers with no nested `TriggerDefinition`, hence no description.
        D::AtNextPhase { .. }
        | D::AtNextPhaseForPlayer { .. }
        | D::AtBeginningOfAddedPhase { .. }
        | D::AtBeginningOfGrantedTurn { .. }
        | D::WhenLeavesPlay { .. }
        | D::WhenDies { .. }
        | D::WhenLeavesPlayFiltered { .. }
        | D::WhenEntersBattlefield { .. }
        | D::WhenDiesOrExiled { .. } => {}
    }
}

/// CR 201.5a: the `Effect`-level half of the display-render net. See
/// [`render_granting_self_descriptions`]'s traversal contract for the descend
/// set's derivation rule, the two deliberate parse-unreachable non-descents, the
/// excluded `AbilityCost` axis, and why this match ends in `_ => {}` while its
/// two sibling matches do not.
fn render_effect_descriptions(effect: &mut Effect, card_name: &str) {
    use crate::types::ability::{
        CastingPermission, CounterSourceRider, ExiledSpellRider, VoteSubject,
    };
    use crate::types::mana::ManaSpellGrant;
    match effect {
        // allow-noncombinator: destructure-read of the Unimplemented gap description
        // (a display string), not a hand-constructed literal or parsing dispatch.
        Effect::Unimplemented { description, .. } => {
            render_granter_ref_in_description(description, card_name)
        }
        Effect::AddPendingEntersModifications { rider, .. } => {
            for m in rider.modifications.iter_mut() {
                render_modification_descriptions(m, card_name);
            }
        }
        // CR 201.5a: a copy-except SELF-grant nests the granted body's description
        // inside the copy effect's payload (Sakashima the Impostor). MEASURED
        // load-bearing: without this arm the raw U+E0004 marker ships into
        // `client/public/card-data.json` for that card.
        Effect::BecomeCopy {
            additional_modifications,
            ..
        }
        | Effect::CopySpell {
            additional_modifications,
            ..
        }
        | Effect::CopyTokenOf {
            additional_modifications,
            ..
        } => {
            for m in additional_modifications.iter_mut() {
                render_modification_descriptions(m, card_name);
            }
        }
        Effect::EachPlayerCopyChosen {
            copy_modifications, ..
        } => {
            for m in copy_modifications.iter_mut() {
                render_modification_descriptions(m, card_name);
            }
        }
        Effect::ReturnAsAura { grants, .. } => {
            for m in grants.iter_mut() {
                render_modification_descriptions(m, card_name);
            }
        }
        Effect::AddTargetReplacement { replacement, .. } => {
            render_replacement_descriptions(replacement, card_name)
        }
        Effect::CreateDrawReplacement { replacement_effect } => {
            render_ability_descriptions(replacement_effect, card_name)
        }
        Effect::CreatePlaneswalkReplacement { replacement_effect } => {
            render_effect_descriptions(replacement_effect, card_name)
        }
        // CR 611.2 + CR 111.1: a resolution-time grant onto a target, and a created
        // token's own statics. MEASURED: the GenericEffect route leaks a raw
        // U+E0004 at BASE_SHA today; the Token route regresses without this arm.
        Effect::GenericEffect {
            static_abilities, ..
        }
        | Effect::Token {
            static_abilities, ..
        } => {
            for st in static_abilities.iter_mut() {
                render_static_descriptions(st, card_name);
            }
        }
        Effect::CreateEmblem {
            statics, triggers, ..
        } => {
            for st in statics.iter_mut() {
                render_static_descriptions(st, card_name);
            }
            for tr in triggers.iter_mut() {
                render_trigger_descriptions(tr, card_name);
            }
        }
        // Destructured in the match head: an inner `if let` fails clippy::collapsible_match.
        Effect::Counter {
            source_rider: Some(CounterSourceRider::LosesAbilities { static_def, .. }),
            ..
        } => render_static_descriptions(static_def, card_name),
        // CR 603.7a: BOTH the delayed payload and the condition's own matcher
        // trigger carry a `description`.
        Effect::CreateDelayedTrigger {
            effect, condition, ..
        } => {
            render_ability_descriptions(effect, card_name);
            render_delayed_condition_descriptions(condition, card_name);
        }
        // Digital-only Alchemy (no CR entry): the granted trigger carries a
        // `description` (the quoted text) plus a full execute body.
        Effect::CreateBoon { trigger, .. } => {
            render_trigger_descriptions(trigger, card_name);
        }
        // CR 614.1 + CR 603.7a: the exile-instead rider arms a delayed trigger
        // (Feather, the Redeemed). Field is `on_exile`, not `rider`.
        Effect::ExileResolvingSpellInsteadOfGraveyard {
            on_exile: Some(ExiledSpellRider::ReturnTo { timing, .. }),
            ..
        } => render_delayed_condition_descriptions(timing, card_name),
        // CR 106.6 + CR 603.3: a mana-spend grant can ride a reflexive triggered
        // ability (Gilanra, Pyromancer's Goggles). `types::ability_visit` treats
        // `Effect::Mana` as a DELIBERATE leaf on a RESOLUTION-SCOPE ground (the
        // grant resolves later, separately) and to protect its CR 605.1a
        // mana-ability guard. Neither reason transfers here: display rendering has
        // no resolution scope and asks no mana-ability question, and
        // `TriggerOnSpend`'s `AbilityDefinition.description` is a live display
        // surface. Do NOT "restore parity" by deleting this arm.
        Effect::Mana { grants, .. } => {
            for grant in grants.iter_mut() {
                if let ManaSpellGrant::TriggerOnSpend { ability, .. } = grant {
                    render_ability_descriptions(ability, card_name);
                }
            }
        }
        // CR 611.2: an exile-with-alt-cost permission can carry enters-with
        // continuous modifications, which nest granted definitions.
        // Destructured in the match head: clippy::collapsible_match — MEASURED.
        Effect::GrantCastingPermission {
            permission:
                CastingPermission::ExileWithAltCost {
                    enters_with_modifications,
                    ..
                },
            ..
        } => {
            for m in enters_with_modifications.modifications.iter_mut() {
                render_modification_descriptions(m, card_name);
            }
        }
        Effect::ChooseOneOf { branches, .. } => {
            for b in branches.iter_mut() {
                render_ability_descriptions(b, card_name);
            }
        }
        Effect::FlipCoins {
            win_effect,
            lose_effect,
            ..
        } => {
            if let Some(w) = win_effect.as_mut() {
                render_ability_descriptions(w, card_name);
            }
            if let Some(l) = lose_effect.as_mut() {
                render_ability_descriptions(l, card_name);
            }
        }
        Effect::RevealFromHand { on_decline, .. } => {
            if let Some(d) = on_decline.as_mut() {
                render_ability_descriptions(d, card_name);
            }
        }
        Effect::RollDie { results, .. } => {
            for branch in results.iter_mut() {
                render_ability_descriptions(&mut branch.effect, card_name);
            }
        }
        Effect::ExileTopCardContest { winner_effect } => {
            render_ability_descriptions(winner_effect, card_name);
        }
        Effect::SeparateIntoPiles {
            chosen_pile_effect,
            unchosen_pile_effect,
            ..
        } => {
            render_ability_descriptions(chosen_pile_effect, card_name);
            if let Some(u) = unchosen_pile_effect.as_mut() {
                render_ability_descriptions(u, card_name);
            }
        }
        Effect::Vote {
            per_choice_effect,
            subject,
            ..
        } => {
            for sub in per_choice_effect.iter_mut() {
                render_ability_descriptions(sub, card_name);
            }
            if let VoteSubject::Objects {
                outcome_template, ..
            } = subject
            {
                render_ability_descriptions(outcome_template, card_name);
            }
        }
        _ => {}
    }
}

fn render_trigger_descriptions(trig: &mut TriggerDefinition, card_name: &str) {
    render_granter_ref_in_description(&mut trig.description, card_name);
    if let Some(execute) = trig.execute.as_mut() {
        render_ability_descriptions(execute, card_name);
    }
}

pub fn render_static_descriptions(st: &mut StaticDefinition, card_name: &str) {
    render_granter_ref_in_description(&mut st.description, card_name);
    for modification in st.modifications.iter_mut() {
        render_modification_descriptions(modification, card_name);
    }
}

pub fn render_modification_descriptions(
    modification: &mut ContinuousModification,
    card_name: &str,
) {
    match modification {
        ContinuousModification::GrantAbility { definition } => {
            render_ability_descriptions(definition, card_name)
        }
        ContinuousModification::GrantTrigger { trigger } => {
            render_trigger_descriptions(trigger, card_name)
        }
        ContinuousModification::GrantStaticAbility { definition } => {
            render_static_descriptions(definition, card_name)
        }
        ContinuousModification::GrantReplacement { replacement } => {
            render_replacement_descriptions(replacement, card_name)
        }
        // Remaining modifications carry no nested ability/trigger/static/
        // replacement description to render — mirrors the exhaustive-match
        // model in `ability_visit.rs`'s `visit_continuous_mod_scoped`, minus
        // that walker's `CopyValues` recursion. `CopyValues` is the one leaf
        // here that IS description-bearing — `CopiableValues` carries
        // `abilities`, `trigger_definitions`, `replacement_definitions`, and
        // `static_definitions` (CR 707.2 copiable values). It is not walked
        // because it is PARSE-UNREACHABLE: every construction site is runtime
        // (`types::layers`, `game::derived_views`, `game::merge`), and the
        // parser only matches on it. The earlier claim that it carries no
        // description was simply false.
        ContinuousModification::GrantAllActivatedAbilitiesOf { .. }
        | ContinuousModification::GrantAllTriggeredAbilitiesOf { .. }
        | ContinuousModification::CopyValues { .. }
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
        | ContinuousModification::RemoveAllAbilities
        // CR 613.1f: a printed-slot index leaf — no nested definition,
        // quantity or anaphor to descend into.
        | ContinuousModification::RemoveSourceAbility { .. }
        | ContinuousModification::AddType { .. }
        | ContinuousModification::RemoveType { .. }
        | ContinuousModification::AddSubtype { .. }
        | ContinuousModification::RemoveSubtype { .. }
        | ContinuousModification::SetCardTypes { .. }
        | ContinuousModification::RemoveAllSubtypes { .. }
        | ContinuousModification::SetDynamicPower { .. }
        | ContinuousModification::SetDynamicToughness { .. }
        | ContinuousModification::SetPowerDynamic { .. }
        | ContinuousModification::SetToughnessDynamic { .. }
        | ContinuousModification::AddDynamicPower { .. }
        | ContinuousModification::AddDynamicToughness { .. }
        | ContinuousModification::AddDynamicKeyword { .. }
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
        // Nothing per-modification to render: the static's description comes
        // from the Oracle line, same as its source-controller sibling.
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
        | ContinuousModification::AddCounterOnEnter { .. }
        | ContinuousModification::SetStartingLoyalty { .. }
        | ContinuousModification::RemoveManaCost => {}
    }
}

fn render_replacement_descriptions(rep: &mut ReplacementDefinition, card_name: &str) {
    render_granter_ref_in_description(&mut rep.description, card_name);
    if let Some(execute) = rep.execute.as_mut() {
        render_ability_descriptions(execute, card_name);
    }
}

/// Try to parse "Equip {cost}" or "Equip — {cost}" lines.
/// Caller must verify the line starts with "equip" (case-insensitive) before calling.
///
/// CR 702.6a: Equip is the keyword. Distinct from "equipment" (a subtype noun)
/// and "equipped" (the static-grant subject) — both of which begin with the
/// same five letters. The caller's `lower_starts_with("equip")` check matches
/// all three; this function defends with a word-boundary guard so
/// "Equipment you control have equip {0}" (Puresteel Paladin granted-equip
/// pattern) does not slice off the first 5 bytes of "Equipment" and parse the
/// remainder ("ment you control...") as a malformed activated ability cost.
pub(crate) fn try_parse_equip(line: &str) -> Option<AbilityIr> {
    let (activation_line, cost_reduction) = split_trailing_self_cost_reduction(line);
    // Caller already verified lower.starts_with("equip") — strip 5-char prefix.
    // "equip" is always ASCII so byte length == char length.
    let rest = activation_line.get("equip".len()..)?;
    // Word-boundary guard: the keyword "equip" must terminate before a
    // non-keyword character. Permitted continuations: whitespace, em-dash,
    // hyphen, `{` (mana cost), or end-of-string. Anything else (e.g. 'm' from
    // "equipment", 'p' from "equipped" — though that's filtered earlier, 'a'
    // from a hypothetical "equipa") is a different word and must not match.
    if let Some(next) = rest.chars().next() {
        if !matches!(next, ' ' | '\t' | '\u{2014}' | '-' | '{' | '.') {
            return None;
        }
    }
    let rest = rest.trim();
    // Strip leading "—" or "- "
    let cost_text = rest
        .strip_prefix('—')
        .or_else(|| rest.strip_prefix('-'))
        .unwrap_or(rest)
        .trim();

    if cost_text.is_empty() {
        return None;
    }

    let (cost_text, constraints) = strip_activated_constraints(cost_text);
    let target = parse_equip_target_filter(&cost_text)?;
    let cost = parse_equip_cost(&cost_text);
    let mut activation_restrictions = vec![ActivationRestriction::AsSorcery];
    for restriction in constraints.restrictions {
        if !activation_restrictions.contains(&restriction) {
            activation_restrictions.push(restriction);
        }
    }

    Some(AbilityIr {
        source_text: line.to_string(),
        body: EffectChainIr::single_clause(
            line,
            AbilityKind::Activated,
            parsed_clause(Effect::Attach {
                attachment: crate::types::ability::TargetFilter::SelfRef,
                target,
                // CR 702.6a: the keyword's "target" names the HOST; the
                // attachment ("this permanent") is determined.
                selection: crate::types::ability::AttachSelection::AtResolution {
                    count: crate::types::ability::AttachCardinality::One,
                },
            }),
            None,
            None,
            false,
        ),
        shell: AbilityShellIr {
            cost: Some(cost),
            cost_reduction,
            activation_restrictions,
            ability_tag: Some(AbilityTag::Equip),
            description: Some(line.to_string()),
            ..AbilityShellIr::default()
        },
        die_results: vec![],
        modal: None,
        root_transforms: vec![],
    })
}

/// Lower native Equip IR for grant/token consumers that are not document emitters.
pub fn try_parse_equip_lowered(line: &str) -> Option<AbilityDefinition> {
    try_parse_equip(line).map(|ir| lower_ability_ir(&ir))
}

fn parse_equip_target_filter(cost_text: &str) -> Option<TargetFilter> {
    let lower = cost_text.to_ascii_lowercase();
    let Ok((_, descriptor)) =
        nom::sequence::terminated(take_until::<_, _, OracleError<'_>>("{"), tag("{"))
            .parse(lower.as_str())
    else {
        return Some(TargetFilter::equip_target());
    };
    let descriptor = descriptor.trim();
    if descriptor.is_empty() {
        return Some(TargetFilter::equip_target());
    }

    if tag::<_, _, OracleError<'_>>("pay")
        .parse(descriptor)
        .is_ok()
    {
        return Some(TargetFilter::equip_target());
    }

    if alt((
        tag::<_, _, OracleError<'_>>("abilities"),
        tag::<_, _, OracleError<'_>>("costs"),
    ))
    .parse(descriptor)
    .is_ok()
    {
        return None;
    }

    if all_consuming(tag::<_, _, OracleError<'_>>("commander"))
        .parse(descriptor)
        .is_ok()
    {
        return Some(TargetFilter::Typed(
            TypedFilter::creature()
                .controller(crate::types::ability::ControllerRef::You)
                .properties(vec![crate::types::ability::FilterProp::IsCommander]),
        ));
    }

    let (filter, rest) = super::oracle_target::parse_type_phrase_folding(descriptor);
    if !rest.trim().is_empty() {
        return None;
    }

    equip_target_filter_with_controller(filter)
}

fn equip_target_filter_with_controller(filter: TargetFilter) -> Option<TargetFilter> {
    match filter {
        TargetFilter::Typed(mut typed) => {
            typed.controller = Some(crate::types::ability::ControllerRef::You);
            if !equip_target_has_explicit_attachable_type(&typed) {
                typed
                    .type_filters
                    .insert(0, crate::types::ability::TypeFilter::Creature);
            }
            Some(TargetFilter::Typed(typed))
        }
        TargetFilter::Or { filters } => Some(TargetFilter::Or {
            filters: filters
                .into_iter()
                .map(equip_target_filter_with_controller)
                .collect::<Option<Vec<_>>>()?,
        }),
        _ => None,
    }
}

fn equip_target_has_explicit_attachable_type(typed: &TypedFilter) -> bool {
    typed.type_filters.iter().any(|filter| {
        matches!(
            filter,
            crate::types::ability::TypeFilter::Creature
                | crate::types::ability::TypeFilter::Planeswalker
        )
    })
}

fn parse_equip_cost(cost_text: &str) -> AbilityCost {
    let cost = parse_activation_cost(cost_text);
    if !matches!(cost, AbilityCost::Unimplemented { .. }) {
        return cost;
    }

    parse_first_mana_cost_in_text(cost_text)
        .map(|cost| AbilityCost::Mana { cost })
        .unwrap_or(cost)
}

fn parse_first_mana_cost_in_text(text: &str) -> Option<ManaCost> {
    let upper = text.to_ascii_uppercase();
    let (_, cost) = nom::sequence::preceded(
        take_until::<_, _, OracleError<'_>>("{"),
        super::oracle_nom::primitives::parse_mana_cost,
    )
    .parse(upper.as_str())
    .ok()?;
    Some(cost)
}

fn split_trailing_self_cost_reduction(
    line: &str,
) -> (&str, Option<crate::types::ability::CostReduction>) {
    let lower = line.to_lowercase();
    let Some(((), reduction_text)) = nom_on_lower(line, &lower, |input| {
        value((), (take_until(". this ability costs "), tag(". "))).parse(input)
    }) else {
        return (line, None);
    };
    let Some(reduction) = try_parse_cost_reduction(reduction_text) else {
        return (line, None);
    };
    let activation_len = line.len() - ". ".len() - reduction_text.len();
    (line[..activation_len].trim(), Some(reduction))
}

/// CR 606.5 + CR 107.3: True when a loyalty-cost inner token is the variable
/// `−X` form (any minus glyph followed by a lone `X`), e.g. the inner of
/// `[−X]:`. The fixed `[−N]` forms are handled by `parse_loyalty_number`.
fn is_minus_x_loyalty(inner: &str) -> bool {
    let trimmed = inner.trim();
    let mut chars = trimmed.chars();
    match chars.next() {
        // U+2212 minus, en dash, ASCII hyphen — mirrors `parse_loyalty_number`.
        Some('−') | Some('–') | Some('-') => {}
        _ => return false,
    }
    chars.as_str().trim().eq_ignore_ascii_case("x")
}

/// CR 606.5 + CR 107.3: Build the cost for a `[−X]` loyalty ability — remove X
/// loyalty counters, where the controller chooses X at activation. Modeled as a
/// chosen-X `RemoveCounter` of `Loyalty` counters so it reuses the existing
/// chosen-X announcement (`max` derives from the source's loyalty counters),
/// concretization (`count` → chosen X), and replacement-aware payment (which
/// keeps `obj.loyalty` in sync per CR 306.5b). The chosen X is stamped to
/// `cost_x_paid`, so `X` references in the effect resolve to it. `is_loyalty_ability_cost`
/// recognizes this shape so the CR 606.3 once-per-turn gate still applies.
fn minus_x_loyalty_cost() -> AbilityCost {
    AbilityCost::RemoveCounter {
        count: crate::types::ability::REMOVE_COUNTER_COST_X,
        counter_type: crate::types::counter::CounterMatch::OfType(
            crate::types::counter::CounterType::Loyalty,
        ),
        target: None,
        selection: crate::types::ability::CounterCostSelection::default(),
    }
}

/// Try to parse a planeswalker loyalty line: "+N:", "−N:", "0:", "[+N]:", "[−N]:", "[0]:", "[−X]:"
fn try_parse_loyalty_line(line: &str, ctx: &mut ParseContext) -> Option<AbilityIr> {
    let trimmed = line.trim();

    // Try bracket format first: [+2]: ..., [−1]: ..., [0]: ..., [−X]: ...
    if let Some(after_open) = trimmed.strip_prefix('[') {
        if let Some((inner, rest)) = after_open.split_once(']') {
            if let Some(effect_text) = rest.trim().strip_prefix(':') {
                // CR 606.5 + CR 107.3: "[−X]" variable-loyalty ability — the
                // controller chooses X at activation (0..=current loyalty) and X
                // feeds the effect via `cost_x_paid`. Checked before
                // `parse_loyalty_number`, which only handles fixed amounts.
                if is_minus_x_loyalty(inner) {
                    return Some(parse_loyalty_ability_ir(
                        effect_text.trim(),
                        trimmed,
                        minus_x_loyalty_cost(),
                        ctx,
                    ));
                }
                if let Some(amount) = parse_loyalty_number(inner) {
                    return Some(parse_loyalty_ability_ir(
                        effect_text.trim(),
                        trimmed,
                        AbilityCost::Loyalty { amount },
                        ctx,
                    ));
                }
            }
        }
    }

    // Try bare format: +2: ..., −1: ..., 0: ..., −X: ...
    if let Some((prefix, effect_text)) = trimmed.split_once(':') {
        // CR 606.5 + CR 107.3: bare "−X:" variable-loyalty ability (mirrors the
        // bracket branch). `parse_loyalty_number` rejects "X", so this must be
        // checked first.
        if is_minus_x_loyalty(prefix) {
            return Some(parse_loyalty_ability_ir(
                effect_text.trim(),
                trimmed,
                minus_x_loyalty_cost(),
                ctx,
            ));
        }
        if let Some(amount) = parse_loyalty_number(prefix) {
            // Verify it looks like a loyalty prefix (starts with +, −, –, -, or is "0")
            let first_char = prefix.trim().chars().next()?;
            if first_char == '+'
                || first_char == '−'
                || first_char == '–'
                || first_char == '-'
                || prefix.trim() == "0"
            {
                return Some(parse_loyalty_ability_ir(
                    effect_text.trim(),
                    trimmed,
                    AbilityCost::Loyalty { amount },
                    ctx,
                ));
            }
        }
    }

    None
}

/// Build native IR for an already-recognized loyalty header. The context reset
/// remains immediately before body parsing, matching the prior lowered route.
fn parse_loyalty_ability_ir(
    effect_text: &str,
    description: &str,
    cost: AbilityCost,
    ctx: &mut ParseContext,
) -> AbilityIr {
    // CR 602.1b + CR 602.5: lower printed activation restrictions through the
    // shared stripper so the loyalty activation gate can enforce them.
    //
    // Keep the original text when the stripper finds no restriction or peels
    // an activator permission. The loyalty gate only supports the controller,
    // so an explicit permission must remain visible to coverage.
    let (stripped_effect_text, constraints) = strip_activated_constraints(effect_text);
    let has_supported_restrictions = !constraints.restrictions.is_empty()
        && constraints.activator_filter.is_none()
        && !constraints.any_player_may_activate;
    let effect_text = if has_supported_restrictions {
        stripped_effect_text.as_str()
    } else {
        effect_text
    };
    ctx.subject = None;
    ctx.actor = None;
    let previous_body = ctx
        .pending_printed_activation_body
        .replace(PrintedActivationBody {
            self_exile_origin: None,
        });
    let mut ir = parse_ability_ir_with_context(effect_text, AbilityKind::Activated, ctx);
    ctx.pending_printed_activation_body = previous_body;
    ir.shell.cost = Some(cost);
    ir.shell.description = Some(description.to_string());
    if has_supported_restrictions {
        ir.shell.activation_restrictions = constraints.restrictions;
    }
    apply_loyalty_restrictions(&mut ir.shell);
    ir
}

/// CR 606.3: A player may activate a loyalty ability only during a main phase
/// of their turn with an empty stack, and only if no player has previously
/// activated a loyalty ability of that permanent that turn. The planeswalker
/// activation path (`game::planeswalker::can_activate_loyalty_ability`) is the
/// authoritative gate for the "once per permanent per turn" rule — it reads
/// `obj.loyalty_activations_this_turn` against a cap raised by
/// `state.extra_loyalty_activations_this_turn` (The Chain Veil class). We do
/// NOT add `ActivationRestriction::OnlyOnceEachTurn` here: that restriction is
/// per-ability-index, while CR 606.3 is per-permanent (across ALL loyalty
/// ability indices). Conflating the two would (a) incorrectly allow a +2 and
/// a -1 on the same planeswalker in one turn and (b) block The Chain Veil's
/// "as though none of its loyalty abilities have been activated this turn"
/// cap-raise from ever taking effect.
///
/// Loyalty abilities granted through quoted text ("Planeswalkers you control
/// have "[+1]: Add {R}."") receive the same `AsSorcery` stamp in
/// `parser::oracle_static::grammar::parse_quoted_ability`.
fn apply_loyalty_restrictions(shell: &mut AbilityShellIr) {
    // CR 606.3: "...only during a main phase of their turn when the stack is empty..."
    if !shell
        .activation_restrictions
        .contains(&ActivationRestriction::AsSorcery)
    {
        shell
            .activation_restrictions
            .push(ActivationRestriction::AsSorcery);
    }
}

/// Parse a loyalty number string like "+2", "−3", "0", "-1".
fn parse_loyalty_number(s: &str) -> Option<i32> {
    let s = s.trim();
    // Normalize Unicode minus signs
    let normalized = s.replace(['−', '–'], "-");
    // "+N" → positive
    if let Some(rest) = normalized.strip_prefix('+') {
        return rest.parse::<i32>().ok();
    }
    // "-N" or bare number
    normalized.parse::<i32>().ok()
}

/// CR 601.2f: Walk the sub_ability chain to find a terminal `Unimplemented` that is
/// a cost reduction pattern. If found, remove it from the chain and return the parsed
/// `CostReduction`. The cost reduction may be several levels deep (e.g., Boseiju has
/// SearchLibrary → ChangeZone → ChangeZone → Unimplemented(cost reduction)).
pub(crate) fn extract_cost_reduction_from_chain(def: &mut AbilityDefinition) {
    if let Some(reduction) = strip_cost_reduction_node(&mut def.sub_ability) {
        def.cost_reduction = Some(reduction);
    }
}

/// Recursively walk the sub_ability chain. If a node is an `Unimplemented` cost
/// reduction, remove it and return the parsed `CostReduction`.
fn strip_cost_reduction_node(
    slot: &mut Option<Box<AbilityDefinition>>,
) -> Option<crate::types::ability::CostReduction> {
    let sub = slot.as_mut()?;
    if let Effect::Unimplemented {
        description: Some(ref desc),
        ..
    } = *sub.effect
    {
        if let Some(reduction) = super::oracle_cost::try_parse_cost_reduction(&desc.to_lowercase())
        {
            // Remove this node, promote its child (usually None).
            *slot = sub.sub_ability.take();
            return Some(reduction);
        }
    }
    // Recurse into the chain.
    strip_cost_reduction_node(&mut sub.sub_ability)
}

/// CR 106.6 + CR 603.3: Fold a trailing "When you spend this mana to cast a
/// [filter] spell, [effect]" sub-ability into the parent mana effect's `grants`
/// as a `ManaSpellGrant::TriggerOnSpend` (Lapis Orb of Dragonkind, Scaled
/// Nurturer, Gilanra). Only applies to mana abilities; otherwise the clause
/// drops to an `Effect:when` gap.
pub(crate) fn extract_mana_spend_trigger_from_chain(def: &mut AbilityDefinition) {
    if !matches!(&*def.effect, Effect::Mana { .. }) {
        return;
    }
    if let Some(mut grant) = strip_mana_spend_trigger_node(&mut def.sub_ability) {
        // CR 707.10c: "… copy that spell AND you may choose new targets for the copy"
        // (Pyromancer's Goggles, Primal Wellspring). The retarget sentence could not
        // bind on the ordinary clause-streaming path, and not by accident: THIS fold is
        // a post-pass, so when the continuation recognizer went looking for the
        // sentence's antecedent the `CopySpell` did not exist yet — the copy is born
        // right here, one pass later. The sentence therefore survived as an honest
        // `orphaned_copy_retarget` residual, and now that the copy is real we reclaim
        // it. Without this the copy is modeled but permanently un-retargetable.
        if let crate::types::mana::ManaSpellGrant::TriggerOnSpend { ability, .. } = &mut grant {
            strip_orphaned_copy_retarget_node(&mut def.sub_ability, ability);
        }
        if let Effect::Mana { grants, .. } = &mut *def.effect {
            grants.push(grant);
        }
    }
}

/// CR 707.10c: Walk the sub-ability chain for the `orphaned_copy_retarget` residual left
/// by the retarget sentence, fold it into `copy_ability`'s `CopySpell`, and remove the
/// node. Declines any gap node whose text is not a retarget clause, so an unrelated
/// residual is never silently swallowed.
fn strip_orphaned_copy_retarget_node(
    slot: &mut Option<Box<AbilityDefinition>>,
    copy_ability: &mut AbilityDefinition,
) -> bool {
    let Some(sub) = slot.as_mut() else {
        return false;
    };
    if let Some(desc) = sub.effect.unimplemented_description() {
        let lower = desc.to_lowercase();
        if super::oracle_effect::sequence::absorb_orphaned_copy_retarget(copy_ability, &lower) {
            // Remove this node, promote its child (usually None).
            *slot = sub.sub_ability.take();
            return true;
        }
    }
    strip_orphaned_copy_retarget_node(&mut sub.sub_ability, copy_ability)
}

/// Recursively walk the sub_ability chain. If a node is an `Unimplemented`
/// "When you spend this mana to cast …" clause, remove it and return the parsed
/// `ManaSpellGrant`.
fn strip_mana_spend_trigger_node(
    slot: &mut Option<Box<AbilityDefinition>>,
) -> Option<crate::types::mana::ManaSpellGrant> {
    let sub = slot.as_mut()?;
    // Re-parse the gap node's text via the `Effect` accessor (rather than a
    // hand-matched `Effect::Unimplemented` literal, which the parser-combinator
    // gate forbids in parser modules).
    if let Some(desc) = sub.effect.unimplemented_description() {
        if let Some(grant) =
            super::oracle_effect::mana::parse_mana_spend_trigger(&desc.to_lowercase())
        {
            // Remove this node, promote its child (usually None).
            *slot = sub.sub_ability.take();
            return Some(grant);
        }
    }
    strip_mana_spend_trigger_node(&mut sub.sub_ability)
}

/// Find the position of ":" that indicates an activated ability cost/effect split.
/// The left side must look like a cost (contains "{", or starts with cost-like words,
/// or is a loyalty marker).
pub(super) fn find_activated_colon(line: &str) -> Option<usize> {
    let colon_pos = find_top_level_colon(line)?;
    let prefix = &line[..colon_pos];

    if cost_prefix_is_activated(prefix) {
        return Some(colon_pos);
    }

    // CR 207.2c / CR 207.2d + CR 602.1: an ability-word (<=4 words) or flavor-word
    // (Universes Beyond, any length) label may precede the activation cost
    // ("Mental Organism — Pay 3 life: ~ connives" — M.O.D.O.K.; "I've Come Up with
    // a New Recipe! — {1}{G}{U}, {T}: ..." — Ignis Scientia). Labels have no rules
    // meaning, so strip the italic label and re-test the remaining cost prefix.
    // `strip_activated_cost_label` re-validates via `cost_prefix_is_activated` and
    // `split_short_label_prefix` rejects prefixes containing `{` or `:`, so this
    // never misclassifies an em-dash that lives inside the cost itself.
    if strip_activated_cost_label(prefix).is_some() {
        return Some(colon_pos);
    }

    None
}

/// Whether the text preceding a top-level colon reads as an activation cost.
/// Shared by `find_activated_colon` (and, transitively,
/// `strip_activated_cost_label`) so the bare and ability-word-prefixed paths
/// apply identical cost recognition.
///
/// Three admitting signals, in precedence order:
///  1. mana symbols (`'{'` fast path);
///  2. a cost-starter verb prefix (the original allowlist) — admits the
///     effect-shaped activation costs ("Put a -1/-1 counter on ~", "Return ~ to
///     its owner's hand") whose `parse_single_cost` form is an `EffectCost`;
///  3. a `parse_single_cost` probe that yields a concrete cost which is neither
///     `Unimplemented` nor `EffectCost`.
///
/// Signal 3 is the K0 widening: it admits keyword-action and other named
/// activation costs — "Collect evidence N" (CR 701.59a, Kylox's Voltstrider line
/// 0), Mill, Exert, Behold, Reveal, etc. — that a hardcoded verb list would
/// miss, without a fixed keyword list. `EffectCost` is deliberately EXCLUDED
/// from signal 3: that arm of `parse_single_cost` parses an arbitrary effect, so
/// an effect fragment that happens to precede an EMBEDDED colon — "...or Magic:
/// The Gathering Online avatar" (Clear, Fair Magic), "...at random: Ash Zealot;
/// ..." (The Ash Lizard) — would otherwise be misread as a cost and split the
/// line at the wrong colon. The legitimate effect-shaped costs are recovered by
/// signal 2's verb allowlist (those prefixes start with a cost verb; the
/// embedded-colon effect fragments do not). The card-data coverage-regression
/// gate covers the corpus-wide blast radius of signal 3.
fn cost_prefix_is_activated(prefix: &str) -> bool {
    // Contains mana symbols — fast path (skips the lowercase/parse work below).
    if prefix.contains('{') {
        return true;
    }
    let trimmed = prefix.trim();
    // CR 602.1: cost-starter verbs — the effect-shaped activation costs whose
    // `parse_single_cost` form is an `EffectCost` (excluded from the probe).
    // Recognized with a nom `alt`/`tag` combinator over the lowercased prefix
    // (the parser is the detector; no `starts_with` dispatch).
    let starts_with_cost_verb = nom_on_lower(trimmed, &trimmed.to_lowercase(), |i| {
        value(
            (),
            alt((
                tag("sacrifice"),
                tag("discard"),
                tag("pay"),
                tag("remove"),
                tag("exile"),
                tag("return"),
                tag("tap"),
                tag("untap"),
                tag("put"),
            )),
        )
        .parse(i)
    })
    .is_some();
    if starts_with_cost_verb {
        return true;
    }
    !matches!(
        parse_single_cost(trimmed),
        AbilityCost::Unimplemented { .. } | AbilityCost::EffectCost { .. }
    )
}

/// CR 207.2c / CR 207.2d: an ability word (<=4 words) or a flavor word (Universes
/// Beyond, any length) may label an activated ability — e.g. "The Most Important
/// Punch in History — {1}{G}, {T}: ..." (6 words, Duggan) or "I've Come Up with a
/// New Recipe! — {1}{G}{U}, {T}: ..." (7 words, Ignis Scientia). Labels have no
/// rules meaning, so strip the "<label> — " prefix before parsing the activation
/// cost. Returns the cost remainder ONLY when it reads as a genuine activation
/// cost (`cost_prefix_is_activated`); this guarantees a real em-dash-bearing cost
/// is never mistaken for a label, and an un-labeled cost is reported via `None`
/// (the caller keeps the original text untouched). `cost_prefix_is_activated` —
/// not a word count — is the discriminator, so the label strip is uncapped
/// (`FLAVOR_WORD_COST_LABEL_MAX_WORDS`); a longer flavor name can never widen the
/// set of em-dash lines accepted, only the labels that reach the cost validator.
fn strip_activated_cost_label(cost_text: &str) -> Option<&str> {
    let (_label, rest) = split_short_label_prefix(cost_text, FLAVOR_WORD_COST_LABEL_MAX_WORDS)?;
    cost_prefix_is_activated(rest).then_some(rest)
}

fn find_top_level_colon(line: &str) -> Option<usize> {
    let mut paren_depth = 0u32;
    let mut in_quotes = false;

    for (idx, ch) in line.char_indices() {
        match ch {
            '"' => in_quotes = !in_quotes,
            '(' if !in_quotes => paren_depth += 1,
            ')' if !in_quotes => paren_depth = paren_depth.saturating_sub(1),
            ':' if !in_quotes && paren_depth == 0 => return Some(idx),
            _ => {}
        }
    }

    None
}

/// CR 602.5: Map a trailing activation-timing phrase to its
/// `ActivationRestriction`(s). Used for the "Any player may activate this ability
/// but only <phrase>" form (and composable with other timing-suffix handlers).
/// Returns `None` for phrases without a recognized timing gate so the caller can
/// decline rather than mis-classify.
/// The single-gate `during`-role / speed sub-combinator, factored out so it can
/// be the first half of a compound "X and only Y" / "X, Y" activation-timing
/// gate. Every arm emits an EXISTING `ActivationRestriction` variant — the
/// opponent-scoped arms express their scope as a `ParsedCondition` under the
/// existing `RequiresCondition`, so no `DuringOpponents*` restriction sibling
/// is introduced.
///
/// The `during ...` half is nested prefix dispatch rather than a flat list of
/// whole-clause tags: the shared `"during "` prefix is matched once, then the
/// turn-role and turn-window axes are consumed by their own sub-combinators, so
/// the four role×window gates come from four small tags instead of eight
/// enumerated phrases (and a new spelling on either axis is a one-tag change).
/// The unscoped determiner×step arm ("during the <step> step" / "during any
/// <step> step") shares the same prefix and still lowers to the existing
/// `RequiresCondition` variant.
fn parse_activation_during_role_gate(i: &str) -> OracleResult<'_, ActivationRestriction> {
    alt((
        value(
            ActivationRestriction::AsSorcery,
            tag::<_, _, OracleError<'_>>("as a sorcery"),
        ),
        value(ActivationRestriction::AsInstant, tag("as an instant")),
        parse_activation_during_gate,
    ))
    .parse(i)
}

/// CR 508.1 + CR 509.1 + CR 510: the combat-window half of an activation-timing
/// gate. Each phrasing maps to an EXISTING enforced variant, so no new variant is
/// introduced:
/// - "before the combat damage step" / "before combat damage [has been dealt]"
///   → `BeforeCombatDamage` (CR 510) — Angus Mackenzie, Save Point.
/// - "before attackers are declared" / "before combat" → `BeforeAttackersDeclared`
///   (CR 508.1) — Arcum's Whistle.
///
/// The combat-damage arm is tried BEFORE the `before combat` arm, which is a
/// prefix of "before combat damage" and would otherwise shadow it; within that
/// arm the longest phrasing is first so it consumes fully rather than leaving a
/// "has been dealt" / "step" residual for the caller's whole-consumption check.
fn parse_activation_before_window_gate(i: &str) -> OracleResult<'_, ActivationRestriction> {
    alt((
        value(
            ActivationRestriction::BeforeCombatDamage,
            alt((
                tag("before combat damage has been dealt"),
                tag("before the combat damage step"),
                tag("before combat damage"),
            )),
        ),
        value(
            ActivationRestriction::BeforeAttackersDeclared,
            alt((tag("before attackers are declared"), tag("before combat"))),
        ),
    ))
    .parse(i)
}

fn parse_activation_timing_restriction(phrase: &str) -> Option<Vec<ActivationRestriction>> {
    let phrase = phrase.trim().trim_end_matches('.').trim();
    let lower = phrase.to_lowercase();
    // Speed / turn / upkeep gates — case-insensitive value matches. "their" is the
    // activating player's possessive, equivalent to "your" once an activator is fixed.
    let gate = parse_activation_during_role_gate(lower.as_str());
    if let Ok((rest, restr)) = gate {
        if rest.trim().is_empty() {
            return Some(vec![restr]);
        }
        // CR 602.5b + CR 102.1 + CR 509.1: compound
        // "during <turn-role> [and only | , ] before combat/attackers"
        // activation-timing gate — turn-role half reuses
        // RequiresCondition{IsOpponentsTurn} / DuringYourTurn (CR 102.3 +
        // CR 805.4a), combat-window half reuses BeforeAttackersDeclared.
        // Composed with a trailing
        // `opt(pair(separator, before-window))`, no permutation enumeration and no
        // `contains`/`split_once` dispatch. Preserves the single-gate behavior
        // above (a bare "during an opponent's turn" still returns one restriction).
        let compound = (
            alt((tag::<_, _, OracleError<'_>>(" and only "), tag(", "))),
            parse_activation_before_window_gate,
        )
            .parse(rest);
        if let Ok((tail, (_sep, window))) = compound {
            if tail.trim().is_empty() {
                return Some(vec![restr, window]);
            }
        }
    }
    // CR 508.1: a STANDALONE combat-window gate with no "during <role>" first
    // half — "Activate only before attackers are declared" / "before combat"
    // (Arcum's Whistle, Arcum's Sleigh). Reuses the same enforced
    // `BeforeAttackersDeclared` variant as the compound form above; it only fires
    // when the whole phrase is a bare before-window that would otherwise fall
    // through to `Effect::Unimplemented`.
    if let Ok((tail, window)) = parse_activation_before_window_gate(lower.as_str()) {
        if tail.trim().is_empty() {
            return Some(vec![window]);
        }
    }
    // CR 509.1 + CR 510: "during combat, before <window>" — the leading half is the
    // combat phase itself (not a turn-role), so it pairs `DuringCombat` with the
    // before-window gate. Save Point: "during combat before combat damage has been
    // dealt" → [DuringCombat, BeforeCombatDamage]. Replaces the former verbatim
    // strip_suffix special case; bare "during combat" (no trailing window) is left
    // to its own single-restriction branch because `tag` requires the space.
    if let Ok((rest, ())) =
        value((), tag::<_, _, OracleError<'_>>("during combat ")).parse(lower.as_str())
    {
        if let Ok((tail, window)) = parse_activation_before_window_gate(rest) {
            if tail.trim().is_empty() {
                return Some(vec![ActivationRestriction::DuringCombat, window]);
            }
        }
    }
    // CR 602.5: "if <condition>" gate (Lightning Storm "if ~ is on the stack").
    // An unrecognized condition fails the whole gate (the `?`) — see
    // `require_restriction_condition`.
    if let Ok((rest, ())) = value((), tag::<_, _, OracleError<'_>>("if ")).parse(lower.as_str()) {
        let condition_start = phrase.len() - rest.len();
        let condition_text = phrase[condition_start..].trim();
        return Some(vec![require_restriction_condition(condition_text)?]);
    }
    None
}

/// The item separator of a compound "Activate only <A>, only <B>, and only <C>"
/// instruction. Longest first, so ", and only " is never read as ", " plus a
/// residual "and only ".
fn parse_activation_restriction_list_separator(i: &str) -> OracleResult<'_, ()> {
    value(
        (),
        alt((
            tag::<_, _, OracleError<'_>>(", and only "),
            tag(", only "),
            tag(" and only "),
        )),
    )
    .parse(i)
}

/// One item of a compound activation-restriction list: a cadence ("once" /
/// "once each turn") or any phrase the single-restriction authority
/// `parse_activation_timing_restriction` accepts (speed, turn/step gates,
/// before-windows, "if <condition>").
fn parse_activation_restriction_item(item: &str) -> Option<Vec<ActivationRestriction>> {
    if let Ok((_, cadence)) = all_consuming(parse_activation_cadence).parse(item) {
        return Some(vec![cadence]);
    }
    parse_activation_timing_restriction(item)
}

/// CR 602.1b + CR 602.5: an "Activate only <A> and only <B>[, and only <C>]…"
/// instruction is a list of activation restrictions, every one of which must
/// hold (Defenders of Humanity: "Activate only if you control no creatures and
/// only during your turn"; Grizzled Wolverine: "Activate only during the
/// declare blockers step, only if at least one creature is blocking this
/// creature, and only once each turn").
///
/// All-or-nothing: if any item fails to parse the whole list returns `None`, so
/// the caller leaves the sentence intact and it surfaces as
/// `Effect::Unimplemented` rather than committing a partial, more permissive
/// gate. A single item is refused (`None`) — single phrases belong to
/// `parse_activation_timing_restriction` and the dedicated condition branch.
///
/// Items are emitted in REVERSE text order. Restrictions are conjunctive, so
/// order carries no rules meaning; reversing matches the right-to-left peeling
/// order `strip_activated_constraints` already produces for two-item forms,
/// keeping their output byte-identical.
fn parse_activation_restriction_list(phrase: &str) -> Option<Vec<ActivationRestriction>> {
    let lower = phrase.trim().trim_end_matches('.').trim().to_lowercase();
    let (_, items) = all_consuming(separated_list1(
        parse_activation_restriction_list_separator,
        recognize(many1((
            not(parse_activation_restriction_list_separator),
            anychar,
        ))),
    ))
    .parse(lower.as_str())
    .ok()?;
    if items.len() < 2 {
        return None;
    }
    let per_item = items
        .into_iter()
        .map(parse_activation_restriction_item)
        .collect::<Option<Vec<_>>>()?;
    Some(per_item.into_iter().rev().flatten().collect())
}

/// CR 602.5: Build a `RequiresCondition` activation restriction, or fail.
///
/// The single authority for turning restriction text into an `ActivationRestriction`.
/// It returns `None` — never `RequiresCondition { condition: None }` — when the
/// condition does not parse.
///
/// This distinction is the whole point: `restrictions::evaluate_activation_restriction`
/// evaluates a `None` condition with `Option::is_none_or`, i.e. as ALWAYS TRUE. So an
/// unparsed condition stored as `None` does not merely lose the restriction — it
/// consumes the source clause (removing it from the text that would otherwise become
/// `Effect::Unimplemented`) and then reports the ability as fully supported while
/// letting it be activated in precisely the situations the card forbids. Callers must
/// propagate this `None` so the source text stays visible to the ordinary fallback.
fn require_restriction_condition(condition_text: &str) -> Option<ActivationRestriction> {
    Some(ActivationRestriction::RequiresCondition {
        condition: Some(parse_restriction_condition(condition_text)?),
    })
}

/// CR 602.5: Atomically commit an "activate only if <condition>" gate found while
/// peeling activation constraints off the end of an ability line.
///
/// The single authority for that commit. Every peeling branch must route through it,
/// because the commit is not one mutation but three that have to succeed or fail
/// together: the trailing cadence suffix ("… and only once each turn") records its own
/// restriction, the condition records another, and the caller truncates the source line
/// to drop the text it just consumed.
///
/// Returns `false` having mutated NOTHING when the condition does not parse. The caller
/// must then leave `remaining` intact so the clause stays in the ability text and
/// surfaces as `Effect::Unimplemented`. Committing the cadence restriction while
/// dropping the condition — the pre-`SharedRestrictionParse` behavior — produced an
/// ability that was rate-limited but otherwise activatable at will, which is not what
/// any of these cards say.
fn commit_requires_condition(
    condition_text: &str,
    restrictions: &mut Vec<ActivationRestriction>,
) -> bool {
    let mut text = condition_text.trim().to_string();
    // Stage the cadence restrictions so a failed condition parse commits none of them.
    let mut staged: Vec<ActivationRestriction> = Vec::new();
    strip_once_per_turn_suffix(&mut text, &mut staged);
    let Some(condition) = parse_restriction_condition(&text) else {
        return false;
    };
    restrictions.append(&mut staged);
    restrictions.push(ActivationRestriction::RequiresCondition {
        condition: Some(condition),
    });
    true
}

// CR 602.1b: Activation instructions after the colon restrict when an ability
// can be activated and are not part of the ability's effect.
// CR 304.5 / CR 307.5: "Only as an instant" and "only as a sorcery" define
// the priority and timing permissions for activating the ability.
fn parse_activation_speed_parenthetical_body(phrase: &str) -> Option<Vec<ActivationRestriction>> {
    let lower = phrase.to_lowercase();
    let (_, rest_original) = nom_on_lower(phrase, &lower, |i| {
        value((), tag("activate only ")).parse(i)
    })?;
    let restrictions = parse_activation_timing_restriction(rest_original)?;
    restrictions
        .iter()
        .all(|restriction| {
            matches!(
                restriction,
                ActivationRestriction::AsInstant | ActivationRestriction::AsSorcery
            )
        })
        .then_some(restrictions)
}

// CR 602.1b: A parenthesized speed instruction after an activated ability is
// still an activation restriction, so keep it visible before reminder stripping.
fn preserve_activation_timing_parenthetical(raw_line: &str) -> Option<String> {
    let lower = raw_line.to_lowercase();
    let (_, parenthetical_original) = nom_on_lower(raw_line, &lower, |i| {
        let (i, _) = take_until::<_, _, OracleError<'_>>(" (activate only ").parse(i)?;
        let (i, _) = tag::<_, _, OracleError<'_>>(" (").parse(i)?;
        Ok((i, ()))
    })?;
    let prefix_len = raw_line.len() - parenthetical_original.len() - " (".len();
    let prefix = raw_line[..prefix_len].trim_end();

    let Ok((tail, inner_original)) = terminated(take_until::<_, _, OracleError<'_>>(")"), tag(")"))
        .parse(parenthetical_original)
    else {
        return None;
    };
    if !tail.trim().trim_end_matches('.').trim().is_empty() {
        return None;
    }

    let timing_text = inner_original.trim().trim_end_matches('.').trim();
    parse_activation_speed_parenthetical_body(timing_text)?;
    Some(format!("{prefix} {timing_text}."))
}

/// CR 102.1 + CR 102.3: whose turn an activation-timing gate scopes to. The two
/// roles are NOT complements — under shared team turns (CR 805.4) "your turn"
/// is a seat question and "an opponent's turn" is a team question — so each
/// lowers to its own predicate rather than one negated flag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActivationTurnRole {
    /// "your " / "their " — the activating player's own turn.
    Yours,
    /// "an opponent's " / "an opponents " — a turn of a player on another team.
    Opponents,
}

/// CR 500.1 + CR 503.1: which window of the scoped turn the gate admits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActivationTurnWindow {
    /// "turn" — the whole turn, any step or phase.
    WholeTurn,
    /// "upkeep" — the upkeep step only.
    Upkeep,
}

/// The turn-role axis of a `during ...` activation gate. Both possessive
/// spellings of the opponent role are accepted (Oracle text and the misparse
/// corpus both occur with and without the apostrophe).
fn parse_activation_turn_role(i: &str) -> OracleResult<'_, ActivationTurnRole> {
    alt((
        value(
            ActivationTurnRole::Opponents,
            alt((
                tag::<_, _, OracleError<'_>>("an opponent's "),
                tag("an opponents "),
            )),
        ),
        value(
            ActivationTurnRole::Yours,
            // "their" is the activating player's possessive — equivalent to
            // "your" once an activator is fixed.
            alt((tag("your "), tag("their "))),
        ),
    ))
    .parse(i)
}

/// The turn-window axis of a `during ...` activation gate.
fn parse_activation_turn_window(i: &str) -> OracleResult<'_, ActivationTurnWindow> {
    alt((
        value(
            ActivationTurnWindow::Upkeep,
            tag::<_, _, OracleError<'_>>("upkeep"),
        ),
        value(ActivationTurnWindow::WholeTurn, tag("turn")),
    ))
    .parse(i)
}

/// The unscoped step-determiner axis of a `during ...` activation gate:
/// "the" / "any" name a step with no turn owner. Plumbing only — the rules
/// reading lives in `named_step_activation_restriction`. The trailing space is
/// load-bearing: "their" (a turn-role possessive) cannot match "the ".
fn parse_unscoped_step_determiner(i: &str) -> OracleResult<'_, ()> {
    value((), alt((tag::<_, _, OracleError<'_>>("the "), tag("any ")))).parse(i)
}

/// CR 602.1b: the composed `during ...` activation gate — the shared prefix is
/// consumed once, then either the unscoped determiner×step axes ("during the
/// <step> step" / "during any <step> step", via the shared step-name grammar
/// `parse_phase_name_set`) or the `<role> <window>` axes, each by its own
/// sub-combinator. Every arm emits an EXISTING `ActivationRestriction` variant.
fn parse_activation_during_gate(i: &str) -> OracleResult<'_, ActivationRestriction> {
    preceded(
        tag::<_, _, OracleError<'_>>("during "),
        alt((
            map(
                preceded(parse_unscoped_step_determiner, parse_phase_name_set),
                named_step_activation_restriction,
            ),
            map(
                (parse_activation_turn_role, parse_activation_turn_window),
                |(role, window)| activation_turn_gate(role, window),
            ),
        )),
    )
    .parse(i)
}

/// CR 602.5b: map a (role, window) pair onto an EXISTING enforced
/// `ActivationRestriction`. No arm introduces a new variant — the opponent
/// arms compose `ParsedCondition` leaves under `RequiresCondition`.
fn activation_turn_gate(
    role: ActivationTurnRole,
    window: ActivationTurnWindow,
) -> ActivationRestriction {
    match (role, window) {
        (ActivationTurnRole::Yours, ActivationTurnWindow::WholeTurn) => {
            ActivationRestriction::DuringYourTurn
        }
        (ActivationTurnRole::Yours, ActivationTurnWindow::Upkeep) => {
            ActivationRestriction::DuringYourUpkeep
        }
        (ActivationTurnRole::Opponents, ActivationTurnWindow::WholeTurn) => {
            opponents_turn_activation_restriction()
        }
        (ActivationTurnRole::Opponents, ActivationTurnWindow::Upkeep) => {
            opponents_upkeep_activation_restriction()
        }
    }
}

fn opponents_turn_activation_restriction() -> ActivationRestriction {
    ActivationRestriction::RequiresCondition {
        condition: Some(opponents_turn_activation_condition()),
    }
}

/// CR 602.5b + CR 102.3 + CR 805.4a: "Activate only during an opponent's turn"
/// gates activation to turns belonging to an opposing TEAM. Not
/// `Not(IsYourTurn)`: that also admits a turn with no active player (CR 800.4j).
fn opponents_turn_activation_condition() -> ParsedCondition {
    ParsedCondition::IsOpponentsTurn
}

/// CR 602.5b + CR 102.3 + CR 503.1: "Activate only during an opponent's upkeep"
/// gates activation to the upkeep step of an opponent's turn (Trade Caravan).
/// Composed from the same team-aware opponent-turn leaf as
/// `opponents_turn_activation_condition` plus the step predicate
/// `CurrentPhaseIs { phases: [Upkeep] }`, so the opponent scope reuses the
/// existing composition idiom instead of a dedicated `DuringOpponents*`
/// restriction sibling per step.
fn opponents_upkeep_activation_restriction() -> ActivationRestriction {
    ActivationRestriction::RequiresCondition {
        condition: Some(ParsedCondition::And {
            conditions: vec![
                opponents_turn_activation_condition(),
                ParsedCondition::CurrentPhaseIs {
                    phases: vec![Phase::Upkeep],
                },
            ],
        }),
    }
}

/// CR 602.1b + CR 500.1 + CR 506.1: "during the <step> step" / "during any <step>
/// step" names one turn step with no turn owner.
fn named_step_activation_restriction(phases: Vec<Phase>) -> ActivationRestriction {
    ActivationRestriction::RequiresCondition {
        condition: Some(ParsedCondition::CurrentPhaseIs { phases }),
    }
}

pub(super) fn strip_activated_constraints(text: &str) -> (String, ActivatedConstraintAst) {
    let mut remaining = text.trim().trim_end_matches('.').trim().to_string();
    let mut constraints = ActivatedConstraintAst::default();

    'parse_constraints: loop {
        let lower = remaining.to_lowercase();
        let tp = TextPair::new(&remaining, &lower);

        // CR 602.5b: A printed "Once each turn" activation restriction stays
        // attached to this activated ability even if the object changes control.
        if let Some(((), rest_original)) = nom_on_lower(&remaining, &lower, |i| {
            value((), tag("once each turn, ")).parse(i)
        }) {
            constraints
                .restrictions
                .push(ActivationRestriction::OnlyOnceEachTurn);
            remaining = rest_original.trim().to_string();
            continue;
        }

        if let Some((before, after)) = tp.rsplit_around(" and only if ") {
            if !before.original.trim().is_empty() {
                // Commit before truncating: an unparsed condition must leave `remaining`
                // whole so the clause reaches the Unimplemented fallback.
                if !commit_requires_condition(after.original, &mut constraints.restrictions) {
                    break;
                }
                remaining = before
                    .original
                    .trim_end_matches(|c: char| c == '.' || c == ',' || c.is_whitespace())
                    .to_string();
                continue;
            }
        }

        // CR 602.2 + CR 602.5: "Any player may activate this ability but only
        // <restriction>" combines the any-player permission with an activation
        // timing restriction (Endbringer's Revel "as a sorcery", Volrath's Dungeon
        // "during their turn", Lightning Storm "if ~ is on the stack"). Split so
        // BOTH are recorded; otherwise the whole trailing sentence is dropped and
        // the runtime-enforced timing restriction is silently lost. Must precede
        // the terminal "any player may activate this ability" strip below, which
        // would not match because the sentence continues past that phrase.
        if let Some((before, restriction)) =
            tp.rsplit_around("any player may activate this ability but only ")
        {
            if let Some(parsed) = parse_activation_timing_restriction(restriction.original) {
                constraints.any_player_may_activate = true;
                constraints.restrictions.extend(parsed);
                remaining = before
                    .original
                    .trim_end_matches(|c: char| c == '.' || c == ',' || c.is_whitespace())
                    .to_string();
                if remaining.trim().is_empty() {
                    break;
                }
                continue;
            }
        }

        // CR 602.2a + CR 602.5: "Only your opponents may activate this ability and only
        // <restriction>" — mirror the any-player composition: record the opponent
        // permission and delegate the timing axis to `parse_activation_timing_restriction`.
        if let Some((before, restriction)) =
            tp.rsplit_around("only your opponents may activate this ability and only ")
        {
            if let Some(parsed) = parse_activation_timing_restriction(restriction.original) {
                constraints.activator_filter = Some(PlayerFilter::Opponent);
                constraints.restrictions.extend(parsed);
                remaining = before
                    .original
                    .trim_end_matches(|c: char| c == '.' || c == ',' || c.is_whitespace())
                    .to_string();
                if remaining.trim().is_empty() {
                    break;
                }
                continue;
            }
        }

        if let Some((before, restrictions)) = split_legacy_play_this_ability_timing(&remaining) {
            remaining = before
                .trim_end_matches(|c: char| c == '.' || c == ',' || c.is_whitespace())
                .to_string();
            constraints.restrictions.extend(restrictions);
            if remaining.is_empty() {
                break;
            }
            continue;
        }

        const OPPONENTS_ACTIVATE_SUFFIX: &str = "only your opponents may activate this ability";
        if lower.ends_with(OPPONENTS_ACTIVATE_SUFFIX) {
            let end = remaining.len() - OPPONENTS_ACTIVATE_SUFFIX.len();
            remaining = remaining[..end]
                .trim_end_matches(|c: char| c == '.' || c == ',' || c.is_whitespace())
                .to_string();
            constraints.activator_filter = Some(PlayerFilter::Opponent);
            if remaining.is_empty() {
                break 'parse_constraints;
            }
            continue 'parse_constraints;
        }

        // CR 602.2: "Any player may activate this ability." — strip as a recognized
        // annotation. This appears as a trailing sentence on activated abilities.
        const ANY_PLAYER_ACTIVATE_SUFFIX: &str = "any player may activate this ability";
        let any_player_suffix = all_consuming(terminated(
            take_until::<_, _, OracleError<'_>>(ANY_PLAYER_ACTIVATE_SUFFIX),
            tag::<_, _, OracleError<'_>>(ANY_PLAYER_ACTIVATE_SUFFIX),
        ))
        .parse(lower.as_str())
        .is_ok();
        if any_player_suffix {
            let end = remaining.len() - ANY_PLAYER_ACTIVATE_SUFFIX.len();
            let prefix = lower[..end].trim();
            remaining = remaining[..end]
                .trim_end_matches(|c: char| c == '.' || c == ',' || c.is_whitespace())
                .to_string();
            constraints.any_player_may_activate = true;
            if prefix.is_empty() {
                break;
            }
            continue;
        }

        // CR 602.5b: Delegate bare "Activate only <timing>" phrases to the same
        // timing parser used by the "Any player may activate ... but only"
        // composition path. A lone condition ("Activate only if …") stays on its
        // specialized branch below so the once-per-turn rider is stripped before
        // condition parsing. Here and below, the unmodernized "Activate this
        // ability only …" wording (M'Odo, the Gnarled Oracle; Piercing Rays; Riku
        // and Riku) is the same restriction as "Activate only …".
        // CR 602.1b + CR 602.5: when the tail is not one phrase, it may be a
        // compound list ("if you control no creatures and only during your
        // turn", "once each turn and only during your turn") — every item must
        // parse or nothing is committed. The list only applies when the
        // instruction opens its own sentence.
        if let Some((before, restriction)) = tp
            .rsplit_around("activate this ability only ")
            .or_else(|| tp.rsplit_around("activate only "))
        {
            let is_condition_tail = tag::<_, _, OracleError<'_>>("if ")
                .parse(restriction.lower.trim_start())
                .is_ok();
            let single = (!is_condition_tail)
                .then(|| parse_activation_timing_restriction(restriction.original))
                .flatten();
            let parsed = single.or_else(|| {
                is_empty_or_sentence_boundary(before.original)
                    .then(|| parse_activation_restriction_list(restriction.original))
                    .flatten()
            });
            if let Some(parsed) = parsed {
                constraints.restrictions.extend(parsed);
                remaining = before
                    .original
                    .trim_end_matches(|c: char| c == '.' || c == ',' || c.is_whitespace())
                    .to_string();
                if remaining.is_empty() {
                    break;
                }
                continue;
            }
        }

        let strip_activated_constraint_suffix =
            |text: &str, suffixes: &[&str]| -> Option<(usize, usize)> {
                for &sfx in suffixes {
                    // allow-noncombinator: structural suffix match on activated ability constraints
                    if let Some(p) = text.strip_suffix(sfx) {
                        return Some((p.len(), sfx.len()));
                    }
                }
                None
            };

        if let Some((prefix_len, suffix_len)) = strip_activated_constraint_suffix(
            &lower,
            &[
                "activate this ability only during combat",
                "activate only during combat",
            ],
        ) {
            let end = remaining.len() - suffix_len;
            remaining = remaining[..end]
                .trim_end_matches(|c: char| c == '.' || c == ',' || c.is_whitespace())
                .to_string();
            constraints
                .restrictions
                .push(ActivationRestriction::DuringCombat);
            if lower[..prefix_len].trim().is_empty() {
                break;
            }
            continue;
        }

        // CR 602.5b + CR 102.1 + CR 509.1 + CR 510: The former verbatim-string
        // hacks for "activate only during your turn, before attackers are declared"
        // and "activate only during combat before combat damage has been dealt" are
        // both subsumed by the `parse_activation_timing_restriction` grammar, which
        // the `activate only ` routing arm above reaches BEFORE this point (it emits
        // `[DuringYourTurn, BeforeAttackersDeclared]` / `[DuringCombat,
        // BeforeCombatDamage]` via the during-role + before-window sub-combinators).
        // Pinned by Test 10c and the combat-damage building-block tests.

        if let Some((prefix_len, suffix_len)) = strip_activated_constraint_suffix(
            &lower,
            &[
                "activate this ability only once each turn",
                "activate only once each turn",
            ],
        ) {
            let end = remaining.len() - suffix_len;
            remaining = remaining[..end]
                .trim_end_matches(|c: char| c == '.' || c == ',' || c.is_whitespace())
                .to_string();
            constraints
                .restrictions
                .push(ActivationRestriction::OnlyOnceEachTurn);
            if lower[..prefix_len].trim().is_empty() {
                break;
            }
            continue;
        }

        if let Some((prefix_len, suffix_len)) = strip_activated_constraint_suffix(
            &lower,
            &["activate this ability only once", "activate only once"],
        ) {
            let end = remaining.len() - suffix_len;
            remaining = remaining[..end]
                .trim_end_matches(|c: char| c == '.' || c == ',' || c.is_whitespace())
                .to_string();
            constraints
                .restrictions
                .push(ActivationRestriction::OnlyOnce);
            if lower[..prefix_len].trim().is_empty() {
                break;
            }
            continue;
        }

        // CR 602.5b + CR 602.5c: An "... and only once [each turn]" activation-limit
        // rider can trail any timing restriction — "Activate only during your turn
        // and only once" (Loch Larent), "... and only once each turn", etc. Each
        // "activate only <timing>" arm above anchors on the literal "activate", so a
        // conjoined rider is left stranded and the whole sentence would be dropped
        // (the swallowed `ActivateOnlyDuring` clause, issue #2238). Peel the rider
        // here and loop so the bare "activate only <timing>" core matches its own
        // arm next pass — composing the limit and timing axes rather than
        // enumerating every timing × limit pairing. Guarded on a preceding
        // "activate only" clause so an effect sentence that merely ends in "and only
        // once" is never mis-stripped. ("each turn" form first: longest match.)
        if let Some((kept_len, restriction)) = peel_only_once_rider(&lower) {
            remaining = remaining[..kept_len]
                .trim_end_matches(|c: char| c == '.' || c == ',' || c.is_whitespace())
                .to_string();
            constraints.restrictions.push(restriction);
            continue 'parse_constraints;
        }

        if let Some((prefix_len, suffix_len)) = strip_activated_constraint_suffix(
            &lower,
            &[
                "activate this ability no more than twice each turn",
                "activate no more than twice each turn",
            ],
        ) {
            let end = remaining.len() - suffix_len;
            remaining = remaining[..end]
                .trim_end_matches(|c: char| c == '.' || c == ',' || c.is_whitespace())
                .to_string();
            constraints
                .restrictions
                .push(ActivationRestriction::MaxTimesEachTurn { count: 2 });
            if lower[..prefix_len].trim().is_empty() {
                break;
            }
            continue;
        }

        if let Some((prefix_len, suffix_len)) = strip_activated_constraint_suffix(
            &lower,
            &[
                "activate this ability no more than three times each turn",
                "activate no more than three times each turn",
            ],
        ) {
            let end = remaining.len() - suffix_len;
            remaining = remaining[..end]
                .trim_end_matches(|c: char| c == '.' || c == ',' || c.is_whitespace())
                .to_string();
            constraints
                .restrictions
                .push(ActivationRestriction::MaxTimesEachTurn { count: 3 });
            if lower[..prefix_len].trim().is_empty() {
                break;
            }
            continue;
        }

        if let Some((idx, trigger_len)) = ["activate this ability only if ", "activate only if "]
            .into_iter()
            .find_map(|pfx| tp.rfind(pfx).map(|idx| (idx, pfx.len())))
        {
            if idx == 0 {
                let condition_text = remaining[trigger_len..].to_string();
                if !commit_requires_condition(&condition_text, &mut constraints.restrictions) {
                    break;
                }
                remaining.clear();
                break;
            }
            if lower[..idx].ends_with(". ") {
                let condition_text = remaining[idx + trigger_len..].to_string();
                if !commit_requires_condition(&condition_text, &mut constraints.restrictions) {
                    break;
                }
                remaining = remaining[..idx]
                    .trim_end_matches(|c: char| c == '.' || c == ',' || c.is_whitespace())
                    .to_string();
                continue;
            }
        }

        if let Some((idx, trigger_len)) =
            ["activate this ability only from ", "activate only from "]
                .into_iter()
                .find_map(|pfx| tp.rfind(pfx).map(|idx| (idx, pfx.len())))
        {
            if idx == 0 || lower[..idx].ends_with(". ") {
                let restriction_text = remaining[idx + trigger_len..].trim();
                let full_text = format!("from {restriction_text}");
                if !commit_requires_condition(&full_text, &mut constraints.restrictions) {
                    break;
                }
                remaining = remaining[..idx]
                    .trim_end_matches(|c: char| c == '.' || c == ',' || c.is_whitespace())
                    .to_string();
                continue;
            }
        }

        if let Some((idx, trigger_len)) = ["activate this ability only ", "activate only "]
            .into_iter()
            .find_map(|pfx| tp.rfind(pfx).map(|idx| (idx, pfx.len())))
        {
            if idx == 0 || lower[..idx].ends_with(". ") {
                let restriction_text = remaining[idx + trigger_len..].to_string();
                if !commit_requires_condition(&restriction_text, &mut constraints.restrictions) {
                    break;
                }
                remaining = remaining[..idx]
                    .trim_end_matches(|c: char| c == '.' || c == ',' || c.is_whitespace())
                    .to_string();
                continue;
            }
        }

        if let Some((idx, trigger_len)) = [
            "activate this ability no more than ",
            "activate no more than ",
        ]
        .into_iter()
        .find_map(|pfx| tp.rfind(pfx).map(|idx| (idx, pfx.len())))
        {
            if idx == 0 || lower[..idx].ends_with(". ") {
                let restriction_text = remaining[idx + trigger_len..].trim();
                let full_text = format!("no more than {restriction_text}");
                if !commit_requires_condition(&full_text, &mut constraints.restrictions) {
                    break;
                }
                remaining = remaining[..idx]
                    .trim_end_matches(|c: char| c == '.' || c == ',' || c.is_whitespace())
                    .to_string();
                continue;
            }
        }

        break;
    }

    (remaining, constraints)
}

// CR 602.1d: Older cards referred to activating an activated ability as
// "playing" that ability.
// CR 602.1b + CR 307.5: "Play this ability as a sorcery" is a trailing
// activation instruction, not part of the ability's effect.
fn split_legacy_play_this_ability_timing(text: &str) -> Option<(&str, Vec<ActivationRestriction>)> {
    let lower = text.to_lowercase();
    let (_, restriction_original) = nom_on_lower(text, &lower, |i| {
        let (i, before) = take_until::<_, _, OracleError<'_>>("play this ability ").parse(i)?;
        if !is_empty_or_sentence_boundary(before) {
            return Err(nom::Err::Error(OracleError::new(
                before,
                nom::error::ErrorKind::Tag,
            )));
        }
        let (i, _) = tag::<_, _, OracleError<'_>>("play this ability ").parse(i)?;
        Ok((i, ()))
    })?;
    let prefix_len = text.len() - restriction_original.len() - "play this ability ".len();
    let restrictions = parse_activation_timing_restriction(restriction_original)?;
    Some((&text[..prefix_len], restrictions))
}

fn is_empty_or_sentence_boundary(text: &str) -> bool {
    text.trim_end()
        .chars()
        .next_back()
        .is_none_or(|ch| ch == '.')
}

/// CR 602.5b: Recognize a standalone `"Activate only once each turn"` cadence
/// sentence — the trailing restriction on cards like Luxurious Locomotive's
/// "Crew 1. Activate only once each turn." Pure / side-effect-free.
///
/// Only the standalone imperative sentence is recognized here. The conjoined
/// `"activate only if [X] and only once each turn"` tail is a different
/// grammatical shape with its own slicing requirement, handled by
/// `strip_once_per_turn_suffix`; the strictly-once-ever `" and only once"`
/// form is likewise that function's concern (it maps to
/// `ActivationRestriction::OnlyOnce`, which the once-each-turn cadence does not
/// model).
fn recognize_once_each_turn_cadence(text: &str) -> bool {
    let lower = text.trim().trim_end_matches('.').to_lowercase();
    let matched = all_consuming(tag::<_, _, OracleError<'_>>("activate only once each turn"))
        .parse(lower.as_str())
        .is_ok();
    matched
}

/// CR 702.122 + CR 602.5b: Parse a Crew keyword line, capturing an optional
/// trailing "Activate only once each turn." cadence sentence. MTGJSON supplies
/// `Crew:N` without the cadence, so this re-extracts the full keyword from Oracle
/// text when the line carries the standalone restriction sentence; the merge in
/// `synthesis.rs` then replaces the cadence-less MTGJSON keyword. Returns `None`
/// when there is no cadence sentence, leaving the MTGJSON keyword untouched.
/// `lower` is the reminder-stripped, lowercased line.
fn parse_crew_keyword(lower: &str) -> Option<Keyword> {
    let (rest, _) = tag::<_, _, OracleError<'_>>("crew ").parse(lower).ok()?;
    let (power, after_power) = parse_number(rest)?;
    // After the power, the only modeled tail is the cadence sentence: "Crew N.
    // Activate only once each turn." A bare "Crew N" (no tail) yields None so the
    // MTGJSON keyword is kept as-is.
    let tail = after_power.trim_start_matches(|c: char| c == '.' || c.is_whitespace());
    if recognize_once_each_turn_cadence(tail) {
        Some(Keyword::Crew {
            power,
            // CR 602.5b: "Activate only once each turn."
            once_per_turn: Some(Box::new(ActivationRestriction::OnlyOnceEachTurn)),
        })
    } else {
        None
    }
}

/// Strip "and only once each turn" / "and only once" compound suffixes from a condition_text
/// extracted from "activate only if [condition_text]", pushing the corresponding
/// `OnlyOnceEachTurn`/`OnlyOnce` restriction.
///
/// Uses the `text.len() - suffix.len()` offset idiom (CR 602.5b): all suffixes are ASCII,
/// so byte-length slicing is safe.
fn strip_once_per_turn_suffix(
    condition_text: &mut String,
    restrictions: &mut Vec<ActivationRestriction>,
) {
    if strip_condition_suffix(
        condition_text,
        " and only as a sorcery",
        ActivationRestriction::AsSorcery,
        restrictions,
    ) {
        strip_once_per_turn_suffix(condition_text, restrictions);
        return;
    }

    let lower = condition_text.to_lowercase();
    if lower.ends_with(" and only once each turn") {
        let stripped_len = condition_text.len() - " and only once each turn".len();
        *condition_text = condition_text[..stripped_len]
            .trim_end_matches(|c: char| c == ',' || c.is_whitespace())
            .to_string();
        restrictions.push(ActivationRestriction::OnlyOnceEachTurn);
    } else if lower.ends_with(" and only once") {
        let stripped_len = condition_text.len() - " and only once".len();
        *condition_text = condition_text[..stripped_len]
            .trim_end_matches(|c: char| c == ',' || c.is_whitespace())
            .to_string();
        restrictions.push(ActivationRestriction::OnlyOnce);
    }
}

fn strip_condition_suffix(
    condition_text: &mut String,
    suffix: &'static str,
    restriction: ActivationRestriction,
    restrictions: &mut Vec<ActivationRestriction>,
) -> bool {
    let lower = condition_text.to_lowercase();
    let suffix_len = match take_until::<_, _, OracleError<'_>>(suffix).parse(lower.as_str()) {
        Ok((rest, _))
            if all_consuming(tag::<_, _, OracleError<'_>>(suffix))
                .parse(rest)
                .is_ok() =>
        {
            suffix.len()
        }
        Err(_) => return false,
        _ => return false,
    };
    let stripped_len = condition_text.len() - suffix_len;
    *condition_text = condition_text[..stripped_len]
        .trim_end_matches(|c: char| c == ',' || c.is_whitespace()) // allow-noncombinator: structural punctuation cleanup after suffix parse
        .to_string();
    restrictions.push(restriction);
    true
}

/// CR 602.5b + CR 602.5c: Peel a trailing "and only once [each turn]"
/// activation-limit rider that conjoins onto an "activate only <timing>" clause
/// ("Activate only during your turn and only once", Loch Larent). Forward nom
/// combinators locate the rider (`take_until`) and confirm it trails an
/// "activate only" clause, composing the limit axis with the timing axis rather
/// than enumerating every timing × limit pairing. Returns the byte length of the
/// text to keep (everything before the rider) and the limit restriction.
fn peel_only_once_rider(lower: &str) -> Option<(usize, ActivationRestriction)> {
    let (rider_onward, before) = take_until::<_, _, OracleError<'_>>(" and only once")
        .parse(lower)
        .ok()?;
    // The rider must trail an "activate only ..." clause, never an effect
    // sentence that merely ends in "and only once".
    take_until::<_, _, OracleError<'_>>("activate only")
        .parse(before)
        .ok()?;
    // The cadence grammar is shared with the restriction list; the rider must
    // end the line.
    let (_, restriction) = all_consuming(preceded(
        tag::<_, _, OracleError<'_>>(" and only "),
        parse_activation_cadence,
    ))
    .parse(rider_onward)
    .ok()?;
    Some((before.len(), restriction))
}

/// CR 602.5b: the activation-cadence item of an "Activate only …" instruction —
/// "once each turn" → `OnlyOnceEachTurn`, "once" → `OnlyOnce`. Longest match
/// first so "once each turn" is never read as "once" with a residual. Callers
/// wrap it in `all_consuming` so "once more" / "twice" are refused.
fn parse_activation_cadence(i: &str) -> OracleResult<'_, ActivationRestriction> {
    alt((
        value(
            ActivationRestriction::OnlyOnceEachTurn,
            tag::<_, _, OracleError<'_>>("once each turn"),
        ),
        value(ActivationRestriction::OnlyOnce, tag("once")),
    ))
    .parse(i)
}

/// Strip trailing "X can't be 0." / "This ability can't be copied and X can't
/// be 0." constraint annotations from Oracle text. These are activation/casting
/// restrictions that annotate X-cost abilities but are not themselves effects.
fn strip_x_cant_be_zero_suffix(line: &str) -> String {
    let lower = line.to_lowercase();
    let trimmed = lower.trim_end_matches('.');
    // Standalone cases: entire line is only an activation/casting annotation.
    if matches!(
        trimmed,
        "x can't be 0" | "this ability can't be copied and x can't be 0"
    ) {
        return String::new();
    }
    // Suffix / mid-line case: the "X can't be 0." annotation is EXCISED in place,
    // never truncated. Everything before it is kept, and any sentence(s) that
    // follow it on the same line are re-attached. Katara, Water Tribe's Hope is
    // the witness (#2238): "Waterbend {X}: … until end of turn. X can't be 0.
    // Activate only during your turn." — the trailing "Activate only during your
    // turn." must survive so the activated-ability parser still sees its timing
    // restriction. (Reminder text is already stripped by the caller, so a
    // trailing parenthetical never reaches here.) The annotation is located with
    // a forward `take_until` combinator (longest "this ability..." form first),
    // not a string-method scan.
    for (annotation, had_period) in [
        (". this ability can't be copied and x can't be 0", true),
        (" this ability can't be copied and x can't be 0", false),
        (". x can't be 0", true),
        (" x can't be 0", false),
    ] {
        if let Ok((_, before)) = take_until::<_, _, OracleError<'_>>(annotation).parse(trimmed) {
            let pos = before.len();
            let mut result = line[..pos].trim_end().to_string();
            // Preserve the sentence boundary the annotation occupied.
            if had_period {
                result.push('.');
            }
            // Re-attach any sentence that followed the annotation. The annotation
            // ends at `pos + annotation.len()`, optionally followed by its own
            // sentence-terminating '.' (peeled with a nom `opt(tag("."))`).
            let after = line.get(pos + annotation.len()..).unwrap_or("");
            let after = opt(tag::<_, _, OracleError<'_>>("."))
                .parse(after)
                .map(|(rest, _)| rest)
                .unwrap_or(after)
                .trim_start();
            if !after.is_empty() {
                result.push(' ');
                result.push_str(after);
            }
            return result.trim_end().to_string();
        }
    }
    line.to_string()
}

fn x_annotation_marks_ability_uncopyable(line: &str) -> bool {
    let lower = line.to_lowercase();
    scan_contains(&lower, "this ability can't be copied and x can't be 0")
}

fn x_annotation_min_value(line: &str) -> u32 {
    let lower = line.to_lowercase();
    if scan_contains(&lower, "x can't be 0") {
        1
    } else {
        0
    }
}

/// CR 601.2b + CR 107.3a: a kicker line's "X can't be 0." ("Kicker {X}. X can't be
/// 0.", Thieving Skydiver) floors the X announced for the kicker. The line is
/// consumed as a keyword plus an additional cost and a permanent spell has no
/// spell node to carry the floor, so it rides the object as
/// `CastingRestriction::MinimumX`. Only the kicker consumers call this: a Suspend
/// X annotation bounds the X of the suspend special action (CR 107.3d + CR 116.2f),
/// so `raise_suspend_x_floor` puts it on the keyword instead.
fn emit_kicker_x_floor(emitter: &mut DocEmitter<'_>, line: usize, min_x_value: u32) {
    if min_x_value > 0 {
        emitter.casting_restriction_at(line, CastingRestriction::MinimumX { value: min_x_value });
    }
}

/// Primary nom-based dispatcher for Oracle text lines.
///
/// Lower an `OracleNodeIr::Unsupported` residual to the definition it stands for.
///
/// The only authority that constructs a residual definition. It delegates to
/// `Effect::unimplemented` so every IR producer preserves the coverage payload
/// without constructing an effect literal itself.
///
/// CR 601.2b: the floor is applied with `max`, matching
/// `apply_ability_shell_envelope` — the node's `0` default can then never lower a
/// floor, and the operation composes with a later raise the same way both other
/// spell shapes do.
pub(super) fn lower_unsupported_node(
    unsupported: &UnsupportedAbilityIr,
    min_x_value: u32,
) -> AbilityDefinition {
    tracing::debug!(
        oracle_text = unsupported.description,
        "unimplemented ability line"
    );
    let mut def = AbilityDefinition::new(
        AbilityKind::Spell,
        Effect::unimplemented(unsupported.category.legacy_name(), &unsupported.fragment),
    )
    .description(unsupported.description.clone());
    def.min_x_value = def.min_x_value.max(min_x_value);
    def
}

/// Check if an `AbilityDefinition` contains `Unimplemented` effects anywhere the
/// continuation gate can observe — its own effect, the definitions nested
/// inside that effect, its `sub_ability` chain, or its `else_ability` branch.
///
/// CR 706.3b + coverage honesty: a parse failure nested inside a wrapper effect
/// must be visible here. Reporting a chain clean because the failure hid under a
/// delayed trigger or a die-result branch is a coverage-honesty defect — the
/// card silently claims support it does not have. The measured live instance is
/// Lae'zel's Acrobatics, whose swallowed `1—9` row lowered to
/// `CreateDelayedTrigger { effect: Unimplemented { name: "1—9" } }`.
///
/// The `sub_ability` recursion is an `||` disjunct, NOT an early `return`: the
/// previous body returned the sub-chain's verdict outright and therefore never
/// consulted `else_ability` (or anything else) when a `sub_ability` was present
/// and clean.
///
/// The nested-definition step delegates to [`Effect::for_each_nested_definition`]
/// (`types/ability.rs`), the single authority for which effects carry a direct
/// executable payload. It replaces a bounded enumeration that wildcarded
/// `ChooseOneOf`, `SeparateIntoPiles`, `RevealFromHand` and `Vote` to `false`:
/// a failure under any of those four was invisible to this gate, so a chain
/// carrying one was reported clean. Because the visitor's match is exhaustive
/// and wildcard-free, a newly added definition-carrying `Effect` variant is now
/// a compile error there rather than a silent miss here.
pub fn has_unimplemented(def: &AbilityDefinition) -> bool {
    any_unimplemented(def, &|_| true)
}

/// True when any `Effect::Unimplemented` reachable from `def` (root, nested
/// definitions, `sub_ability`, `else_ability`) has a gap `name` accepted by
/// `matches_name`. `has_unimplemented` is the accept-everything instance.
fn any_unimplemented(def: &AbilityDefinition, matches_name: &dyn Fn(&str) -> bool) -> bool {
    if matches!(&*def.effect, Effect::Unimplemented { name, .. } if matches_name(name)) {
        return true;
    }
    // `||` rather than `|=`: once a nested failure is found the remaining
    // payloads are not re-descended, which keeps this the same short-circuiting
    // walk the `.any()`/`||` chain it replaced was.
    let mut nested_has_unimplemented = false;
    def.effect.for_each_nested_definition(&mut |_, nested| {
        nested_has_unimplemented =
            nested_has_unimplemented || any_unimplemented(nested, matches_name);
    });
    nested_has_unimplemented
        || def
            .sub_ability
            .as_deref()
            .is_some_and(|d| any_unimplemented(d, matches_name))
        || def
            .else_ability
            .as_deref()
            .is_some_and(|d| any_unimplemented(d, matches_name))
}

/// CR 602.2 + CR 608.2c: parse an activated ability's effect, which resolves
/// as that ability's root node, handing the chain parse the card's
/// resolved-root proof for activated abilities
/// ([`ParseContext::activated_chain_root`]). The proof is cleared afterwards
/// even when the parse never reached a chain body, because `ctx` outlives this
/// one parse.
fn parse_activated_effect_ir(text: &str, ctx: &mut ParseContext) -> AbilityIr {
    ctx.resolved_chain_root = ctx.activated_chain_root;
    let ir = parse_ability_ir_with_context(text, AbilityKind::Activated, ctx);
    ctx.resolved_chain_root = ResolvedChainRoot::Unproven;
    ir
}

/// Parse an activated-ability effect chain with self-reference fallback.
///
/// Tries the raw text first so patterns that depend on the literal card name
/// (e.g. possessive forms like "Marwyn's power") keep working, then retries
/// with `~`-normalized text if the first pass left the result unimplemented
/// *or* emitted a `target-fallback` warning. The latter is the Metalhead
/// class: the effect parsed to a concrete variant but `parse_target` silently
/// fell back to `TargetFilter::Any` because the bare card-name wasn't
/// recognized as a self-reference. Warnings from the discarded pass are
/// dropped so they don't pollute coverage output.
pub(super) fn parse_activated_ability_ir_with_self_ref_fallback(
    effect_text: &str,
    card_name: &str,
    ctx: &mut ParseContext,
) -> AbilityIr {
    // Pre-diagnostics stay in ctx naturally — only manage trial-parse diagnostics.
    let activation_body = ctx.pending_printed_activation_body;
    let pre_snapshot = ctx.diagnostics.len();

    ctx.subject = None;
    ctx.actor = None;
    let ir = parse_activated_effect_ir(effect_text, ctx);
    let first_has_target_fallback = ctx.diagnostics[pre_snapshot..]
        .iter()
        .any(|d| matches!(d, OracleDiagnostic::TargetFallback { .. }));
    let first_clean = !has_unimplemented(&lower_ability_ir(&ir)) && !first_has_target_fallback;

    if first_clean {
        // First parse is clean — keep its diagnostics.
        return ir;
    }

    let normalized = normalize_self_refs_for_static(effect_text, card_name);
    if normalized == effect_text {
        // No normalization change — keep first-pass diagnostics.
        return ir;
    }

    // Save first-pass diagnostics for potential restoration.
    let first_diagnostics: Vec<OracleDiagnostic> = ctx.diagnostics[pre_snapshot..].to_vec();
    ctx.diagnostics.truncate(pre_snapshot);

    ctx.subject = None;
    ctx.actor = None;
    ctx.pending_printed_activation_body = activation_body;
    let alt = parse_activated_effect_ir(&normalized, ctx);
    let alt_has_target_fallback = ctx.diagnostics[pre_snapshot..]
        .iter()
        .any(|d| matches!(d, OracleDiagnostic::TargetFallback { .. }));
    let alt_clean = !has_unimplemented(&lower_ability_ir(&alt)) && !alt_has_target_fallback;

    if alt_clean {
        // Normalized pass is strictly better — keep only its diagnostics (already in ctx).
        alt
    } else {
        // Neither pass was clean; prefer the original result and preserve
        // both passes' diagnostics so the coverage dashboard reflects reality.
        let alt_diagnostics: Vec<OracleDiagnostic> = ctx.diagnostics[pre_snapshot..].to_vec();
        ctx.diagnostics.truncate(pre_snapshot);
        ctx.diagnostics.extend(first_diagnostics);
        ctx.diagnostics.extend(alt_diagnostics);
        ir
    }
}

#[cfg(test)]
#[path = "oracle_tests.rs"]
mod tests;

/// Test helpers shared by `oracle_tests.rs` and the tests relocated out of it.
#[cfg(any(test, feature = "test-support"))]
pub mod test_helpers {
    use super::*;

    pub fn parse(
        text: &str,
        name: &str,
        kw: &[Keyword],
        types: &[&str],
        subtypes: &[&str],
    ) -> ParsedAbilities {
        let keyword_names: Vec<String> = kw.iter().map(keyword_display_name).collect();
        let types: Vec<String> = types.iter().map(|s| s.to_string()).collect();
        let subtypes: Vec<String> = subtypes.iter().map(|s| s.to_string()).collect();
        parse_oracle_text(text, name, &keyword_names, &types, &subtypes)
    }
}

#[cfg(test)]
#[path = "oracle_pipeline_snapshot_tests.rs"]
mod pipeline_snapshot_tests;

#[cfg(test)]
#[path = "scheme_tests.rs"]
mod scheme_tests;

/// Row 1.J — the continuation gate's failure-recursion helper must see a parse
/// failure nested inside a WRAPPER EFFECT, not only inside a `sub_ability` chain.
///
/// Every test here fails against the pre-change body, which was:
/// ```ignore
/// if matches!(*def.effect, Effect::Unimplemented { .. }) { return true; }
/// if let Some(ref sub) = def.sub_ability { return has_unimplemented(sub); }
/// false
/// ```
/// — it examined no wrapper payload at all, and its `sub_ability` arm was an
/// early `return` that suppressed every later field.
#[cfg(test)]
mod has_unimplemented_wrapper_recursion_tests {
    use super::has_unimplemented;
    use crate::types::ability::{
        AbilityDefinition, AbilityKind, ChooseOneOfKind, CoinFlipRun, ControllerRef,
        DelayedTriggerCondition, DieResultBranch, Effect, NestedDefinitionEdge, PileSource,
        PlayerFilter, PlayerScope, QuantityExpr, TargetFilter, VoteSubject, VoteTally,
        VoteVisibility, VoterScope,
    };
    use crate::types::phase::Phase;

    fn clean() -> AbilityDefinition {
        AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Shuffle {
                target: TargetFilter::Controller,
            },
        )
    }

    fn failure() -> AbilityDefinition {
        AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::unimplemented("test-gap", "an unparsed fragment"),
        )
    }

    /// PAIRED POSITIVE REACH-GUARD (C1.4). Without this, a helper that returned
    /// `true` unconditionally would pass every other test in this module.
    #[test]
    fn a_definition_with_no_failure_anywhere_still_reports_clean() {
        let mut def = clean().sub_ability(clean());
        def.else_ability = Some(Box::new(clean()));
        let mut wrapped = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::CreateDelayedTrigger {
                condition: DelayedTriggerCondition::AtNextPhase { phase: Phase::End },
                effect: Box::new(clean()),
                uses_tracked_set: true,
            },
        );
        wrapped.else_ability = Some(Box::new(clean()));
        assert!(!has_unimplemented(&def));
        assert!(!has_unimplemented(&wrapped));
    }

    /// The MEASURED LIVE INSTANCE: Lae'zel's Acrobatics' swallowed `1—9` row
    /// lowered to `CreateDelayedTrigger { effect: Unimplemented { .. } }`, and
    /// the gate reported the whole chain clean.
    #[test]
    fn sees_a_failure_under_a_delayed_trigger() {
        let def = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::CreateDelayedTrigger {
                condition: DelayedTriggerCondition::AtNextPhase { phase: Phase::End },
                effect: Box::new(failure()),
                uses_tracked_set: true,
            },
        );
        assert!(
            has_unimplemented(&def),
            "a failure under CreateDelayedTrigger.effect must be visible to the \
             continuation gate — this is the Lae'zel's Acrobatics instance"
        );
    }

    /// CR 706.3a: a restored results-table row whose body could not be parsed
    /// must keep the card honestly red rather than silently accepted.
    #[test]
    fn sees_a_failure_under_a_die_result_branch() {
        let def = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::RollDie {
                count: QuantityExpr::Fixed { value: 1 },
                sides: 20,
                results: vec![
                    DieResultBranch {
                        min: 1,
                        max: 9,
                        effect: Box::new(clean()),
                    },
                    DieResultBranch {
                        min: 10,
                        max: 20,
                        effect: Box::new(failure()),
                    },
                ],
                modifier: None,
            },
        );
        assert!(
            has_unimplemented(&def),
            "a failure in ANY results-table branch must be visible"
        );
    }

    /// CR 705.1: the coin-flip branch shapes. Covered as one sibling cluster —
    /// splitting it would leave the gate blind on a neighbouring variant.
    #[test]
    fn sees_a_failure_under_either_coin_flip_branch() {
        let win_bad = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::FlipCoins {
                flips: CoinFlipRun::single(),
                win_effect: Some(Box::new(failure())),
                lose_effect: Some(Box::new(clean())),
                flipper: TargetFilter::Controller,
            },
        );
        let lose_bad = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::FlipCoins {
                flips: CoinFlipRun::single(),
                win_effect: Some(Box::new(clean())),
                lose_effect: Some(Box::new(failure())),
                flipper: TargetFilter::Controller,
            },
        );
        let until_lose_bad = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::FlipCoins {
                flips: CoinFlipRun::UntilLoss,
                win_effect: Some(Box::new(failure())),
                lose_effect: None,
                flipper: TargetFilter::Controller,
            },
        );
        assert!(has_unimplemented(&win_bad), "win_effect branch");
        assert!(has_unimplemented(&lose_bad), "lose_effect branch");
        assert!(
            has_unimplemented(&until_lose_bad),
            "FlipCoins {{ flips: UntilLoss }}"
        );
    }

    /// The SECOND half of the C1.4 gap, and the easy one to miss: the old body
    /// `return`ed the `sub_ability` verdict, so a CLEAN sub-chain masked a dirty
    /// `else_ability` entirely.
    #[test]
    fn a_clean_sub_ability_no_longer_masks_a_dirty_else_branch() {
        let mut def = clean().sub_ability(clean());
        def.else_ability = Some(Box::new(failure()));
        assert!(
            has_unimplemented(&def),
            "a clean sub_ability must not short-circuit the else_ability check"
        );
    }

    /// SIBLING: the pre-existing `sub_ability` path is not regressed by the
    /// conversion from an early `return` to an `||` chain.
    #[test]
    fn still_sees_a_failure_under_a_plain_sub_ability() {
        assert!(has_unimplemented(&clean().sub_ability(failure())));
        assert!(has_unimplemented(
            &clean().sub_ability(clean().sub_ability(failure()))
        ));
        assert!(has_unimplemented(&failure()));
    }

    /// The bound that DEFERRED(phase 4) was holding is GONE, and its absence is
    /// asserted rather than merely commented.
    ///
    /// These four wrapper shapes — `ChooseOneOf`, `SeparateIntoPiles`,
    /// `RevealFromHand` and `Vote` — were wildcarded to `false` by the bounded
    /// enumeration this replaced, so a parse failure under any of them was
    /// invisible to the continuation gate and the chain was reported clean.
    /// This is the assertion the superseded
    /// `the_deferred_wrapper_shapes_are_still_invisible_as_documented` said
    /// "is expected to flip and must be updated deliberately".
    #[test]
    fn the_previously_invisible_wrapper_shapes_are_now_seen() {
        let choose_one_of = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::ChooseOneOf {
                chooser: PlayerFilter::Controller,
                branches: vec![failure()],
                kind: ChooseOneOfKind::Ordinary,
            },
        );
        assert!(has_unimplemented(&choose_one_of), "ChooseOneOf branch");

        let separate_chosen = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::SeparateIntoPiles {
                partition_subject: VoterScope::EachOpponent,
                separator: None,
                pile_chooser: None,
                pile_faces: None,
                object_filter: TargetFilter::Any,
                chooser: PlayerScope::Controller,
                chosen_pile_effect: Box::new(failure()),
                pile_source: PileSource::Battlefield,
                unchosen_pile_effect: None,
            },
        );
        assert!(
            has_unimplemented(&separate_chosen),
            "SeparateIntoPiles chosen pile"
        );

        let separate_unchosen = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::SeparateIntoPiles {
                partition_subject: VoterScope::EachOpponent,
                separator: None,
                pile_chooser: None,
                pile_faces: None,
                object_filter: TargetFilter::Any,
                chooser: PlayerScope::Controller,
                chosen_pile_effect: Box::new(clean()),
                pile_source: PileSource::Battlefield,
                unchosen_pile_effect: Some(Box::new(failure())),
            },
        );
        assert!(
            has_unimplemented(&separate_unchosen),
            "SeparateIntoPiles unchosen pile"
        );

        let reveal = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::RevealFromHand {
                filter: TargetFilter::Any,
                on_decline: Some(Box::new(failure())),
            },
        );
        assert!(has_unimplemented(&reveal), "RevealFromHand on_decline");

        let vote_per_choice = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Vote {
                choices: vec!["choice one".into()],
                per_choice_effect: vec![Box::new(failure())],
                starting_with: ControllerRef::You,
                voter_scope: VoterScope::AllPlayers,
                tally_mode: VoteTally::PerVote,
                subject: VoteSubject::Named,
                visibility: VoteVisibility::Open,
            },
        );
        assert!(has_unimplemented(&vote_per_choice), "Vote per-choice");

        let vote_object_outcome = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Vote {
                choices: vec![],
                per_choice_effect: vec![],
                starting_with: ControllerRef::You,
                voter_scope: VoterScope::AllPlayers,
                tally_mode: VoteTally::PerVote,
                subject: VoteSubject::Objects {
                    candidate_filter: TargetFilter::Any,
                    outcome_template: Box::new(failure()),
                },
                visibility: VoteVisibility::Open,
            },
        );
        assert!(
            has_unimplemented(&vote_object_outcome),
            "Vote object outcome template"
        );
    }

    /// PAIRED NEGATIVE for the four newly-visible shapes: the gate got wider,
    /// not indiscriminate. A clean payload under each wrapper still reports
    /// clean, so `the_previously_invisible_wrapper_shapes_are_now_seen` is
    /// measuring the nested failure rather than the wrapper's mere presence.
    #[test]
    fn the_newly_visible_wrapper_shapes_still_report_clean_when_their_payload_is() {
        let choose_one_of = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::ChooseOneOf {
                chooser: PlayerFilter::Controller,
                branches: vec![clean(), clean()],
                kind: ChooseOneOfKind::Ordinary,
            },
        );
        assert!(!has_unimplemented(&choose_one_of), "ChooseOneOf branch");

        let separate = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::SeparateIntoPiles {
                partition_subject: VoterScope::EachOpponent,
                separator: None,
                pile_chooser: None,
                pile_faces: None,
                object_filter: TargetFilter::Any,
                chooser: PlayerScope::Controller,
                chosen_pile_effect: Box::new(clean()),
                pile_source: PileSource::Battlefield,
                unchosen_pile_effect: Some(Box::new(clean())),
            },
        );
        assert!(!has_unimplemented(&separate), "SeparateIntoPiles");

        let reveal = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::RevealFromHand {
                filter: TargetFilter::Any,
                on_decline: Some(Box::new(clean())),
            },
        );
        assert!(!has_unimplemented(&reveal), "RevealFromHand on_decline");

        let vote = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Vote {
                choices: vec!["choice one".into()],
                per_choice_effect: vec![Box::new(clean())],
                starting_with: ControllerRef::You,
                voter_scope: VoterScope::AllPlayers,
                tally_mode: VoteTally::PerVote,
                subject: VoteSubject::Objects {
                    candidate_filter: TargetFilter::Any,
                    outcome_template: Box::new(clean()),
                },
                visibility: VoteVisibility::Open,
            },
        );
        assert!(!has_unimplemented(&vote), "Vote");
    }

    /// EDGE-SET GUARD. Pins the exact sequence
    /// [`Effect::for_each_nested_definition`] emits, so the visitor cannot
    /// silently drift from the consumers that depend on its completeness —
    /// including `game/coverage.rs`, whose `DirectEffectPayloadEdge` traversal
    /// covers this same payload set.
    ///
    /// A DROPPED edge here is the exact defect this whole change exists to
    /// remove: it makes a nested parse failure invisible again, and the card
    /// silently reclaims support it does not have. The visitor's match is
    /// wildcard-free so a NEW definition-carrying variant is a compile error;
    /// this test covers the other direction, an edge quietly stopping being
    /// emitted for a variant that still carries a payload.
    #[test]
    fn the_nested_definition_edge_set_is_pinned() {
        let payload = |name: &str| {
            Box::new(AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::unimplemented(name, format!("unsupported {name}")),
            ))
        };
        let effects = vec![
            Effect::Vote {
                choices: vec!["one".into(), "two".into()],
                per_choice_effect: vec![payload("vote_one"), payload("vote_two")],
                starting_with: ControllerRef::You,
                voter_scope: VoterScope::AllPlayers,
                tally_mode: VoteTally::PerVote,
                subject: VoteSubject::Objects {
                    candidate_filter: TargetFilter::Any,
                    outcome_template: payload("vote_outcome"),
                },
                visibility: VoteVisibility::Open,
            },
            Effect::SeparateIntoPiles {
                partition_subject: VoterScope::EachOpponent,
                separator: None,
                pile_chooser: None,
                pile_faces: None,
                object_filter: TargetFilter::Any,
                chooser: PlayerScope::Controller,
                chosen_pile_effect: payload("chosen"),
                pile_source: PileSource::Battlefield,
                unchosen_pile_effect: Some(payload("unchosen")),
            },
            Effect::RevealFromHand {
                filter: TargetFilter::Any,
                on_decline: Some(payload("decline")),
            },
            Effect::CreateDelayedTrigger {
                condition: DelayedTriggerCondition::AtNextPhase { phase: Phase::End },
                effect: payload("delayed"),
                uses_tracked_set: false,
            },
            Effect::CreateDrawReplacement {
                replacement_effect: payload("draw_replacement"),
            },
            Effect::RollDie {
                count: QuantityExpr::Fixed { value: 1 },
                sides: 6,
                results: vec![
                    DieResultBranch {
                        min: 1,
                        max: 3,
                        effect: payload("row_low"),
                    },
                    DieResultBranch {
                        min: 4,
                        max: 6,
                        effect: payload("row_high"),
                    },
                ],
                modifier: None,
            },
            Effect::FlipCoins {
                flips: CoinFlipRun::single(),
                win_effect: Some(payload("flip_win")),
                lose_effect: Some(payload("flip_lose")),
                flipper: TargetFilter::Controller,
            },
            Effect::FlipCoins {
                flips: CoinFlipRun::Exactly {
                    count: QuantityExpr::Fixed { value: 2 },
                    call: Default::default(),
                },
                win_effect: Some(payload("flips_win")),
                lose_effect: Some(payload("flips_lose")),
                flipper: TargetFilter::Controller,
            },
            Effect::FlipCoins {
                flips: CoinFlipRun::UntilLoss,
                win_effect: Some(payload("until_lose_win")),
                lose_effect: None,
                flipper: TargetFilter::Controller,
            },
            Effect::ChooseOneOf {
                chooser: PlayerFilter::Controller,
                branches: vec![*payload("branch_one"), *payload("branch_two")],
                kind: ChooseOneOfKind::Ordinary,
            },
        ];

        let mut edges = Vec::new();
        for effect in &effects {
            effect.for_each_nested_definition(&mut |edge, definition| {
                assert!(
                    matches!(*definition.effect, Effect::Unimplemented { .. }),
                    "every payload in this matrix is an unimplemented leaf"
                );
                edges.push(edge);
            });
        }

        assert_eq!(
            edges,
            vec![
                NestedDefinitionEdge::VotePerChoice,
                NestedDefinitionEdge::VotePerChoice,
                NestedDefinitionEdge::VoteObjectOutcome,
                NestedDefinitionEdge::SeparateIntoPilesChosen,
                NestedDefinitionEdge::SeparateIntoPilesUnchosen,
                NestedDefinitionEdge::RevealFromHandOnDecline,
                NestedDefinitionEdge::CreateDelayedTriggerEffect,
                NestedDefinitionEdge::CreateDrawReplacementEffect,
                NestedDefinitionEdge::RollDieResult,
                NestedDefinitionEdge::RollDieResult,
                NestedDefinitionEdge::FlipCoinsWin,
                NestedDefinitionEdge::FlipCoinsLose,
                NestedDefinitionEdge::FlipCoinsWin,
                NestedDefinitionEdge::FlipCoinsLose,
                NestedDefinitionEdge::FlipCoinsWin,
                NestedDefinitionEdge::ChooseOneOfBranch,
                NestedDefinitionEdge::ChooseOneOfBranch,
            ]
        );

        // Every effect in the matrix reaches the gate through the visitor.
        for effect in &effects {
            let def = AbilityDefinition::new(AbilityKind::Spell, effect.clone());
            assert!(has_unimplemented(&def));
        }
    }

    /// CONTROL for the edge-set guard: a carrier whose optional payloads are all
    /// absent emits nothing and reports clean, so the pinned sequence above is
    /// driven by the payloads present rather than by the carrier variants.
    #[test]
    fn a_carrier_with_no_payload_emits_no_edge() {
        let empty = Effect::FlipCoins {
            flips: CoinFlipRun::single(),
            win_effect: None,
            lose_effect: None,
            flipper: TargetFilter::Controller,
        };
        let mut edges = Vec::new();
        empty.for_each_nested_definition(&mut |edge, _| edges.push(edge));
        assert!(edges.is_empty());
        assert!(!has_unimplemented(&AbilityDefinition::new(
            AbilityKind::Spell,
            empty
        )));
    }
}

/// Row 1.B' / claim C1.3 — the ATTACH-PREDICATE SEAM, measured directly.
///
/// Finding P3: the exported `results` vector is written by the attach pass, so a
/// post-attach export CANNOT decide whether the pre-attach predicate fired. This
/// module therefore calls the predicate on the IR the production path hands it,
/// rather than inferring the verdict from card-data.
///
/// With the continuation guard in place, the spell-resolution loop breaks AT the
/// first results-table row, so the `effect_line` the attach site at `oracle.rs`
/// sees is exactly the card's HEADER LINE — which is what each fixture below
/// reconstructs.
///
/// VERDICT THIS PINS: the guard restores the predicate's own precondition for
/// every in-scope spell card, so `oracle_ir/effect_chain.rs` and
/// `oracle_special.rs` are NOT widened by this phase (row 1.B' branch (iii)).
/// If a future change made a header line lower with a partially-populated
/// `results`, the predicate would silently return `false`, NO table would attach,
/// and these assertions are what fail.
#[cfg(test)]
mod die_table_attach_seam_tests {
    use crate::parser::oracle_effect::parse_ability_ir_standalone;
    use crate::types::ability::{AbilityKind, Effect};

    /// Every in-scope SPELL card's header line, exactly as the continuation loop
    /// hands it to the attach site once the guard has stopped at row 1.
    const SPELL_HEADERS: [(&str, &str); 3] = [
        (
            "Lae'zel's Acrobatics",
            "Exile all nontoken creatures you control, then roll a d20.",
        ),
        (
            "Overwhelming Encounter",
            "Creatures you control gain vigilance and trample until end of turn. Roll a d20.",
        ),
        (
            "Farideh's Fireball",
            "Farideh's Fireball deals 5 damage to target creature or planeswalker. Roll a d20.",
        ),
    ];

    /// (iii) The node reaching the writer carries NO partial `results`, so the
    /// `results.is_empty()` precondition holds and the predicate fires.
    #[test]
    fn the_attach_predicate_fires_on_every_in_scope_spell_header() {
        for (card, header) in SPELL_HEADERS {
            let ir = parse_ability_ir_standalone(header, AbilityKind::Spell);
            let roll_results: Vec<usize> = ir
                .body
                .clauses
                .iter()
                .filter_map(|clause| match &clause.parsed.effect {
                    Effect::RollDie { results, .. } => Some(results.len()),
                    _ => None,
                })
                .collect();
            assert_eq!(
                roll_results,
                vec![0],
                "{card}: the header line must lower to exactly one RollDie \
                 carrying an EMPTY results vector — a partial table here is the \
                 row 1.B' trigger that would require widening the predicate"
            );
            assert!(
                ir.has_result_table_roll_die(),
                "{card}: the attach predicate must fire, or no table attaches \
                 and the printed rows are lost"
            );
        }
    }

    /// SIBLING / HOSTILE (row 1.B' branch (ii)'s guard, asserted even though the
    /// widening did NOT fire): a roll node whose table is ALREADY attached must
    /// still be REFUSED, so the predicate never becomes an unconditional accept.
    ///
    /// FIRST PRODUCTION BRANCH REACHED: `results.is_empty()` inside
    /// `has_result_table_roll_die`, evaluating to `false`.
    #[test]
    fn the_attach_predicate_refuses_a_roll_whose_table_is_already_attached() {
        use crate::types::ability::{AbilityDefinition, DieResultBranch, TargetFilter};

        let mut ir = parse_ability_ir_standalone(
            "Exile all nontoken creatures you control, then roll a d20.",
            AbilityKind::Spell,
        );
        // PAIRED POSITIVE REACH-GUARD: with an empty table the node IS claimable,
        // so the refusal below is selective rather than inert.
        assert!(
            ir.has_result_table_roll_die(),
            "reach-guard: a roll with no attached table must be claimable"
        );

        // Populate the table, exactly as the writer would have.
        for clause in &mut ir.body.clauses {
            if let Effect::RollDie { results, .. } = &mut clause.parsed.effect {
                results.push(DieResultBranch {
                    min: 1,
                    max: 20,
                    effect: Box::new(AbilityDefinition::new(
                        AbilityKind::Spell,
                        Effect::Shuffle {
                            target: TargetFilter::Controller,
                        },
                    )),
                });
            }
        }
        assert!(
            !ir.has_result_table_roll_die(),
            "a roll whose table is ALREADY attached must still be refused — \
             otherwise the predicate is an unconditional accept and a second \
             table could be stapled onto the same roll"
        );
    }

    /// Druid of the Emerald Grove is a TRIGGER, so it reaches the P-D path whose
    /// predicate (`has_terminal_roll_die`) carries NO emptiness requirement. Its
    /// rows were never lost to the predicate — they were lost because the row
    /// GRAMMAR declined the "9 or less" wording. Pinning that keeps the two
    /// fixes separately attributable.
    #[test]
    fn the_druid_row_loss_is_attributable_to_the_row_grammar_not_the_predicate() {
        use crate::parser::oracle_effect::imperative::try_parse_die_result_line;
        assert!(
            try_parse_die_result_line("9 or less | Put those cards into your hand, then shuffle.")
                .is_some(),
            "the row grammar — not the attach predicate — is what fixes Druid"
        );
    }
}

/// CR 706.3b: the attach every ability site shares — an ability that rolls a die
/// owns the results-table rows that follow it, and nothing is consumed when it has
/// no roll awaiting a table or when the next line is not a row.
#[cfg(test)]
mod following_die_result_table_attach_tests {
    use super::attach_following_die_result_table;
    use crate::parser::oracle_effect::parse_ability_ir_standalone;
    use crate::types::ability::AbilityKind;

    const LINES: [&str; 4] = [
        "[0]: Roll a six-sided die.",
        "1 or 2 \u{2014} Draw a card.",
        "3 \u{2014} Draw two cards.",
        "[\u{2212}2]: Draw three cards.",
    ];

    /// The roll takes the contiguous rows after it and the scanner resumes at the
    /// first line that is not one: the next printed ability.
    #[test]
    fn a_roll_collects_the_rows_that_follow_and_stops_at_the_next_ability() {
        let mut ir = parse_ability_ir_standalone("Roll a six-sided die.", AbilityKind::Activated);
        assert!(ir.has_result_table_roll_die(), "reach-guard");

        let next = attach_following_die_result_table(&mut ir, &LINES, 1);

        assert_eq!(next, 3, "the scanner resumes at the next ability");
        assert_eq!(
            ir.die_results
                .iter()
                .map(|row| (row.min, row.max))
                .collect::<Vec<_>>(),
            [(1, 2), (3, 3)]
        );
    }

    /// With no roll, or a roll followed by a line that is not a row, nothing is
    /// consumed and the scanner stays where it was. The reach-guards show that each
    /// ability is otherwise a valid owner of the rows.
    #[test]
    fn nothing_is_consumed_without_a_roll_or_without_a_row() {
        let mut roll = parse_ability_ir_standalone("Roll a six-sided die.", AbilityKind::Activated);
        assert!(roll.has_result_table_roll_die(), "reach-guard");
        assert_eq!(attach_following_die_result_table(&mut roll, &LINES, 3), 3);
        assert!(roll.die_results.is_empty(), "the next line is not a row");

        let mut draw = parse_ability_ir_standalone("Draw a card.", AbilityKind::Activated);
        assert!(!draw.has_result_table_roll_die());
        assert_eq!(attach_following_die_result_table(&mut draw, &LINES, 1), 1);
        assert!(draw.die_results.is_empty(), "no roll owns the rows");
    }
}

/// Row 1.D — a results-table row whose body genuinely cannot be parsed must
/// surface an HONEST failure marker rather than vanishing, and it must do so on
/// the PRODUCTION path.
///
/// The `has_unimplemented` tests elsewhere in this file hand-build a `RollDie`
/// AST, which proves the gate can SEE such a marker but not that the row
/// collector ever PRODUCES one. This module drives the real collector
/// (`parse_die_result_branches_ir` → `parse_ability_ir` in `Standalone` mode), so the
/// marker path is actually exercised end to end.
#[cfg(test)]
mod die_result_row_failure_marker_tests {
    use super::has_unimplemented;
    use crate::parser::oracle_effect::lower_ability_ir;
    use crate::parser::oracle_ir::context::SpellAnaphorBinding;
    use crate::parser::oracle_special::parse_die_result_branches_ir;
    use crate::types::ability::{AbilityKind, Effect};

    /// A synthetic two-row table: row 1 is ordinary, row 2's body is prose no
    /// effect parser claims. Both rows must survive — one as a real effect, one
    /// as an honest marker.
    const LINES: [&str; 2] = [
        "1—9 | Draw a card.",
        "10—20 | Zyzzyx the ineffable quorbulates prismatically.",
    ];

    #[test]
    fn an_unparseable_row_body_surfaces_a_marker_instead_of_vanishing() {
        let (branches, next_line) = parse_die_result_branches_ir(
            &LINES,
            0,
            AbilityKind::Spell,
            SpellAnaphorBinding::ParentTarget,
            None,
        );
        // A row that VANISHES is worse than a row that fails: the table would
        // silently shrink and the printed instruction would be unrecoverable.
        assert_eq!(branches.len(), 2, "both printed rows must be collected");
        assert_eq!(next_line, 2, "the collector must consume both rows");
        assert_eq!((branches[0].min, branches[0].max), (1, 9));
        assert_eq!((branches[1].min, branches[1].max), (10, 20));

        let unparseable = lower_ability_ir(&branches[1].effect);
        assert!(
            matches!(unparseable.effect.as_ref(), Effect::Unimplemented { .. }),
            "the unparseable row body must lower to an honest failure marker, \
             got {:?}",
            unparseable.effect
        );
        // The marker must be visible to the continuation gate, or the card would
        // still advertise support it does not have.
        assert!(
            has_unimplemented(&unparseable),
            "the marker must be observable by the acceptance gate"
        );
    }

    /// PAIRED POSITIVE REACH-GUARD: the parseable row IN THE SAME TABLE attaches
    /// a real effect. Without it, a collector that marked every row would pass
    /// the assertion above while being completely inert.
    #[test]
    fn the_sibling_row_in_the_same_table_still_carries_a_real_effect() {
        let (branches, _) = parse_die_result_branches_ir(
            &LINES,
            0,
            AbilityKind::Spell,
            SpellAnaphorBinding::ParentTarget,
            None,
        );
        let parseable = lower_ability_ir(&branches[0].effect);
        assert!(
            matches!(parseable.effect.as_ref(), Effect::Draw { .. }),
            "the ordinary row must still lower to its real effect, got {:?}",
            parseable.effect
        );
        assert!(!has_unimplemented(&parseable));
    }
}

/// CR 706.3b + CR 608.2k: the spell-anaphor binding handed to
/// `parse_die_result_branches_ir` is honored by a row's bare "that spell"
/// consumer. A resolving die-roll spell's table names its own announced spell
/// (`ParentTarget`); a trigger-owned table names the event's spell
/// (`EventSource` -> `TriggeringSource`).
///
/// No printed card has a bare "that spell" Counter row in any results table
/// (checked against AtomicCards). The nearest printed card is Mathise, Surge
/// Channeler ("20 | Copy that spell. You may choose new targets for the
/// copy."), whose CopySpell row cannot tell the bindings apart because the
/// copy consumer keeps the event-source default. This table therefore uses the
/// Counter consumer, which does read the binding, as a regression guard for the
/// hand-off rather than a coverage change.
#[cfg(test)]
mod die_result_row_spell_anaphor_tests {
    use crate::parser::oracle_effect::lower_ability_ir;
    use crate::parser::oracle_ir::context::SpellAnaphorBinding;
    use crate::parser::oracle_special::parse_die_result_branches_ir;
    use crate::types::ability::{AbilityKind, Effect, TargetFilter};

    const LINES: [&str; 2] = ["1—19 | Draw a card.", "20 | Counter that spell."];

    #[test]
    fn die_result_row_counter_anaphor_follows_the_handed_down_binding() {
        for (binding, expected) in [
            (
                SpellAnaphorBinding::ParentTarget,
                TargetFilter::ParentTarget,
            ),
            (
                SpellAnaphorBinding::EventSource,
                TargetFilter::TriggeringSource,
            ),
        ] {
            let (branches, _) =
                parse_die_result_branches_ir(&LINES, 0, AbilityKind::Spell, binding, None);
            // Reach guard: both rows were collected, so row 20 is the Counter row.
            assert_eq!(
                branches.len(),
                2,
                "{binding:?}: both rows must be collected"
            );
            let row = lower_ability_ir(&branches[1].effect);
            match row.effect.as_ref() {
                Effect::Counter { target, .. } => assert_eq!(
                    *target, expected,
                    "{binding:?}: the row's bare 'that spell' must follow the binding"
                ),
                other => panic!("{binding:?}: row 20 must lower to Counter, got {other:?}"),
            }
        }
    }
}

/// U7: the resolution line that decides "the exiled card(s)" (`stays_on_resolution_line`,
/// `bind_linked_exile_returns_on_line`).
///
/// No printed card exhibits these shapes. The nearest printed card is Day of the Dragons,
/// whose own-chain return follows a non-exile sacrifice: "When this enchantment leaves the
/// battlefield, sacrifice all Dragons you control. Then return the exiled cards to the
/// battlefield under your control." The admitted gate's printed card is The Spot, Living
/// Portal: "When The Spot dies, put him on the bottom of his owner's library. If you do,
/// return the exiled cards to their owners' hands."
///
/// The binding a settled return gets depends on its host (CR 607.1): printed on the source,
/// it is the source's linked exile (`ExiledBySource`, CR 607.2a); written inside an ability
/// an effect creates (`walk_as(.., CreatedByEffect)`), it is the `Exiled`-caused chain set
/// (CR 607.1d). `walk` is the printed host.
#[cfg(test)]
mod linked_exile_return_line_tests {
    use super::{bind_linked_exile_returns_on_line, stays_on_resolution_line};
    use crate::parser::oracle_effect::parse_effect_chain;
    use crate::parser::oracle_ir::context::ChainPriorPublishers;
    use crate::parser::oracle_target::{exiled_caused_tracked_set, LinkedExileReturnHost};
    use crate::types::ability::{
        AbilityCondition, AbilityDefinition, AbilityKind, Effect, LinkedExileReturn, ModalChoice,
        NestedDefinitionEdge, OpponentMayScope, PlayerFilter, QuantityExpr, RepeatContinuation,
        TargetFilter,
    };
    use crate::types::identifiers::TrackedSetId;
    use crate::types::zones::Zone;

    /// One path-forming mutation of a definition (U7f).
    type Mutation = Box<dyn Fn(&mut AbilityDefinition)>;

    const RETURN: &str = "return the exiled cards to the battlefield under your control.";
    const DAY: &str = "Sacrifice all Dragons you control. Then return the exiled cards to the battlefield under your control.";

    fn chain(text: &str) -> AbilityDefinition {
        parse_effect_chain(text, AbilityKind::Spell)
    }
    /// Walk a chain as a return printed on the source (CR 607.1).
    fn walk(def: AbilityDefinition) -> AbilityDefinition {
        walk_as(def, LinkedExileReturnHost::PrintedOnSource)
    }
    fn walk_as(mut def: AbilityDefinition, host: LinkedExileReturnHost) -> AbilityDefinition {
        bind_linked_exile_returns_on_line(&mut def, Some(ChainPriorPublishers::Absent), host);
        def
    }
    fn nth(def: &AbilityDefinition, n: usize) -> &AbilityDefinition {
        (0..n).fold(def, |d, _| d.sub_ability.as_deref().expect("sub"))
    }
    fn last(def: &AbilityDefinition) -> &AbilityDefinition {
        def.sub_ability.as_deref().map_or(def, last)
    }
    fn last_mut(def: &mut AbilityDefinition) -> &mut AbilityDefinition {
        match def.sub_ability {
            Some(ref mut sub) => last_mut(sub),
            None => def,
        }
    }
    fn is_do_gate(def: &AbilityDefinition) -> bool {
        def.condition
            .as_ref()
            .is_some_and(AbilityCondition::is_optional_effect_performed)
    }
    fn sentinel() -> TargetFilter {
        TargetFilter::TrackedSet {
            id: TrackedSetId(0),
        }
    }
    /// Reach guard: the return still carries its mark before the walk.
    fn marked(def: AbilityDefinition) -> AbilityDefinition {
        assert_eq!(
            last(&def).linked_exile_return,
            Some(LinkedExileReturn::WholeSet),
            "reach guard: the return's mark"
        );
        def
    }
    /// CR 607.1 + CR 607.2a + CR 607.3: a printed return binds the source's linked exile
    /// and moves the whole set out of exile, whatever shape (`Bounce` included) it lowered to.
    fn assert_printed(ret: &AbilityDefinition, what: &str) {
        assert_eq!(ret.linked_exile_return, None, "{what}: mark consumed");
        match &*ret.effect {
            Effect::ChangeZoneAll { origin, target, .. } => {
                assert_eq!(*origin, Some(Zone::Exile), "{what}");
                assert_eq!(*target, TargetFilter::ExiledBySource, "{what}");
            }
            other => panic!("{what}: expected the printed binding, got {other:?}"),
        }
    }
    /// CR 607.1d: a created-by-effect return narrows the chain set to its `Exiled`-caused
    /// members (D8).
    fn assert_d8(ret: &AbilityDefinition, what: &str) {
        assert_eq!(ret.linked_exile_return, None, "{what}: mark consumed");
        match &*ret.effect {
            Effect::ChangeZoneAll { origin, target, .. } => {
                assert_eq!(*origin, Some(Zone::Exile), "{what}");
                assert_eq!(*target, exiled_caused_tracked_set(), "{what}");
            }
            Effect::ChangeZone { target, .. } | Effect::Bounce { target, .. } => {
                assert_eq!(*target, exiled_caused_tracked_set(), "{what}")
            }
            other => panic!("{what}: expected D8, got {other:?}"),
        }
    }
    fn assert_bare(ret: &AbilityDefinition, what: &str) {
        assert_eq!(ret.linked_exile_return, None, "{what}: mark consumed");
        match &*ret.effect {
            Effect::ChangeZone { target, .. }
            | Effect::ChangeZoneAll { target, .. }
            | Effect::Bounce { target, .. } => assert_eq!(*target, sentinel(), "{what}"),
            other => panic!("{what}: expected the bare sentinel, got {other:?}"),
        }
    }

    #[test]
    fn u7a_line_binds_the_linked_exile_after_a_non_exile_instruction() {
        let t = walk(marked(chain(DAY)));
        assert!(stays_on_resolution_line(&t), "reach guard: the sacrifice");
        assert_printed(last(&t), "Day of the Dragons' chain");
    }

    #[test]
    fn u7b_line_keeps_the_sentinel_after_an_exile_or_with_nothing_before() {
        let t = walk(marked(chain(&format!("Exile target creature. {RETURN}"))));
        assert_bare(last(&t), "after an exile");
        let t = walk(marked(chain(
            "Return the exiled cards to the battlefield under your control.",
        )));
        assert_bare(&t, "nothing before");
    }

    #[test]
    fn u7c_if_you_do_after_a_mandatory_instruction_stays_on_the_line() {
        let t = walk(marked(chain(&format!(
            "Sacrifice a creature. If you do, {RETURN}"
        ))));
        assert!(!t.optional, "reach guard: mandatory antecedent");
        assert!(is_do_gate(nth(&t, 1)), "reach guard: If you do");
        assert_printed(nth(&t, 1), "admitted gate");
        let t = walk(marked(chain(
            "Sacrifice a creature. If you do, return the exiled cards to their owners' hands.",
        )));
        assert!(is_do_gate(nth(&t, 1)), "reach guard: If you do");
        assert_printed(nth(&t, 1), "admitted gate, to hand (The Spot's Bounce)");
        assert!(
            matches!(
                &*nth(&t, 1).effect,
                Effect::ChangeZoneAll {
                    destination: Zone::Hand,
                    ..
                }
            ),
            "CR 400.3: The Spot's Bounce becomes a set-wide move to hand"
        );
    }

    #[test]
    fn u7d_if_you_do_after_an_exile_keeps_the_sentinel() {
        let t = walk(marked(chain(&format!(
            "Sacrifice all Dragons you control. Exile target creature. If you do, {RETURN}"
        ))));
        assert!(is_do_gate(nth(&t, 2)), "reach guard: If you do");
        assert_bare(nth(&t, 2), "admitted gate after an exile");
    }

    #[test]
    fn u7e_if_you_do_after_an_optional_instruction_leaves_the_line() {
        let t = walk(marked(chain(&format!(
            "Sacrifice all Dragons you control. You may draw a card. If you do, {RETURN}"
        ))));
        assert!(nth(&t, 1).optional, "reach guard: optional draw");
        assert!(is_do_gate(nth(&t, 2)), "reach guard: If you do");
        assert_bare(nth(&t, 2), "gate on an optional antecedent");
    }

    /// Every field that gives the chain a second path leaves the line, on the head (so
    /// the return after it keeps the sentinel) and on the return itself.
    #[test]
    fn u7f_every_path_forming_field_leaves_the_line() {
        let unless = chain("Draw a card unless target opponent pays 3 life.")
            .unless_pay
            .expect("reach guard: parsed unless cost");
        let draw = chain("Draw a card.");
        let cases: Vec<(&str, Mutation)> = vec![
            (
                "condition",
                Box::new(|d| d.condition = Some(AbilityCondition::IsMonarch)),
            ),
            (
                "If you don't",
                Box::new(|d| {
                    d.condition = Some(AbilityCondition::Not {
                        condition: Box::new(AbilityCondition::effect_performed()),
                    })
                }),
            ),
            ("optional", Box::new(|d| d.optional = true)),
            (
                "optional_player",
                Box::new(|d| d.optional_player = Some(TargetFilter::Any)),
            ),
            (
                "optional_for",
                Box::new(|d| d.optional_for = Some(OpponentMayScope::AnyOpponent)),
            ),
            (
                "unless_pay",
                Box::new(move |d| d.unless_pay = Some(unless.clone())),
            ),
            (
                "else_ability",
                Box::new({
                    let draw = draw.clone();
                    move |d| d.else_ability = Some(Box::new(draw.clone()))
                }),
            ),
            (
                "player_scope",
                Box::new(|d| d.player_scope = Some(PlayerFilter::Opponent)),
            ),
            (
                "repeat_for",
                Box::new(|d| d.repeat_for = Some(QuantityExpr::Fixed { value: 2 })),
            ),
            (
                "repeat_until",
                Box::new(|d| d.repeat_until = Some(RepeatContinuation::ControllerChoice)),
            ),
            (
                "modal",
                Box::new(|d| d.modal = Some(ModalChoice::default())),
            ),
            (
                "mode_abilities",
                Box::new(move |d| d.mode_abilities = vec![draw.clone()]),
            ),
        ];
        for (what, mutate) in &cases {
            let mut head = marked(chain(DAY));
            mutate(&mut head);
            assert!(!stays_on_resolution_line(&head), "{what}: head leaves");
            assert_bare(last(&walk(head)), &format!("{what} on the head"));
            let mut t = marked(chain(DAY));
            mutate(last_mut(&mut t));
            assert!(!stays_on_resolution_line(last(&t)), "{what}: return leaves");
            assert_bare(last(&walk(t)), &format!("{what} on the return"));
        }
    }

    #[test]
    fn u7g_a_branch_ends_the_line() {
        let t = chain(&format!("Flip a coin. If you win the flip, {RETURN}"));
        let Effect::FlipCoins {
            win_effect: Some(win),
            ..
        } = &*t.effect
        else {
            panic!("reach guard: FlipCoins win branch, got {:?}", t.effect);
        };
        assert_eq!(
            win.linked_exile_return,
            Some(LinkedExileReturn::WholeSet),
            "reach guard: the branch return's mark"
        );
        let t = walk(t);
        let Effect::FlipCoins {
            win_effect: Some(win),
            ..
        } = &*t.effect
        else {
            panic!("FlipCoins win branch survives the walk, got {:?}", t.effect);
        };
        assert_bare(win, "the win branch");
        let t = walk(marked(chain(
            "Sacrifice all Dragons you control. Flip a coin. If you win the flip, draw a card. Return the exiled cards to the battlefield under your control.",
        )));
        assert!(
            matches!(&*nth(&t, 1).effect, Effect::FlipCoins { .. }),
            "reach guard: the flip"
        );
        assert_bare(last(&t), "after the flip");
    }

    #[test]
    fn u7h_otherwise_instead_and_if_you_cant_leave_the_line() {
        let t = chain(&format!(
            "Sacrifice all Dragons you control. Draw a card if you control a Dragon. Otherwise, {RETURN}"
        ));
        let else_def = nth(&t, 1)
            .else_ability
            .as_deref()
            .expect("reach guard: else");
        assert_eq!(
            else_def.linked_exile_return,
            Some(LinkedExileReturn::WholeSet),
            "reach guard: the else return's mark"
        );
        let t = walk(t);
        let else_def = nth(&t, 1)
            .else_ability
            .as_deref()
            .expect("the else survives the walk");
        assert_bare(else_def, "Otherwise");
        let t = walk(marked(chain(&format!(
            "Sacrifice all Dragons you control. Draw a card. If you control a Dragon, instead {RETURN}"
        ))));
        assert!(
            last(&t)
                .condition
                .as_ref()
                .is_some_and(AbilityCondition::is_instead_override),
            "reach guard: instead"
        );
        assert_bare(last(&t), "instead");
        let t = walk(marked(chain(&format!(
            "Draw a card. Sacrifice a creature. If you can't, {RETURN}"
        ))));
        assert!(
            matches!(
                last(&t).condition,
                Some(AbilityCondition::Not { ref condition })
                    if matches!(**condition, AbilityCondition::ZoneChangedThisWay { .. })
            ),
            "reach guard: If you can't"
        );
        assert_bare(last(&t), "If you can't");
    }

    #[test]
    fn u7i_a_delayed_payload_is_not_entered() {
        let mut t = chain(&format!(
            "Sacrifice all Dragons you control. At the beginning of the next end step, {RETURN}"
        ));
        bind_linked_exile_returns_on_line(
            &mut t,
            Some(ChainPriorPublishers::Absent),
            LinkedExileReturnHost::PrintedOnSource,
        );
        let mut payloads = 0;
        fn visit(def: &AbilityDefinition, payloads: &mut usize) {
            def.effect.for_each_nested_definition(&mut |edge, nested| {
                if edge == NestedDefinitionEdge::CreateDelayedTriggerEffect {
                    *payloads += 1;
                    let ret = last(nested);
                    assert_eq!(
                        ret.linked_exile_return,
                        Some(LinkedExileReturn::WholeSet),
                        "the payload's mark is left for the sweep"
                    );
                    match &*ret.effect {
                        Effect::ChangeZone { target, .. } => assert_eq!(*target, sentinel()),
                        other => panic!("payload return: {other:?}"),
                    }
                }
            });
            if let Some(sub) = def.sub_ability.as_deref() {
                visit(sub, payloads);
            }
        }
        visit(&t, &mut payloads);
        assert_eq!(payloads, 1, "reach guard: one delayed payload");
    }

    #[test]
    fn u7j_settle_keeps_a_rebuilt_return_and_is_idempotent() {
        let mut t = marked(chain(DAY));
        match &mut *last_mut(&mut t).effect {
            Effect::ChangeZone { target, .. } | Effect::ChangeZoneAll { target, .. } => {
                *target = TargetFilter::ParentTarget
            }
            other => panic!("reach guard: return shape, got {other:?}"),
        }
        let t = walk(t);
        assert_eq!(last(&t).linked_exile_return, None, "mark consumed");
        assert!(
            matches!(
                &*last(&t).effect,
                Effect::ChangeZone {
                    target: TargetFilter::ParentTarget,
                    ..
                } | Effect::ChangeZoneAll {
                    target: TargetFilter::ParentTarget,
                    ..
                }
            ),
            "a rebuilt return keeps its binding"
        );
        let once = walk(chain(DAY));
        let twice = walk(once.clone());
        assert_eq!(once, twice, "a second walk changes nothing");
    }

    /// CR 607.1d: the same chain written inside an ability an effect creates keeps the
    /// D8 binding. The set-wide return names the `Exiled`-caused chain set; a one-card
    /// `ChangeZone` keeps its shape with the swapped target.
    #[test]
    fn u7k_a_created_by_effect_host_binds_the_exiled_caused_set() {
        let t = walk_as(marked(chain(DAY)), LinkedExileReturnHost::CreatedByEffect);
        assert!(stays_on_resolution_line(&t), "reach guard: the sacrifice");
        assert_d8(last(&t), "Day's chain, created by an effect");
        assert!(
            matches!(&*last(&t).effect, Effect::ChangeZoneAll { .. }),
            "the set-wide return is a ChangeZoneAll"
        );
        let mut one = marked(chain(DAY));
        last_mut(&mut one).linked_exile_return = Some(LinkedExileReturn::OneCard);
        let one = walk_as(one, LinkedExileReturnHost::CreatedByEffect);
        assert_d8(last(&one), "a one-card return, created by an effect");
        assert!(
            matches!(&*last(&one).effect, Effect::ChangeZone { .. }),
            "the one-card return keeps its shape"
        );
    }
}
