use std::borrow::Cow;

use crate::parser::oracle_nom::bridge::nom_on_lower;
use crate::parser::oracle_nom::error::OracleError;
use nom::branch::alt;
use nom::bytes::complete::{tag, take_until};
use nom::character::complete::anychar;
use nom::combinator::{all_consuming, eof, opt, peek, recognize, rest, success, value, verify};
use nom::multi::many_till;
use nom::sequence::{preceded, terminated};
use nom::Parser;

use crate::parser::oracle_ir::context::{ParseContext, TokenPtFollowup};
use crate::parser::oracle_nom::error::{oracle_err, OracleResult};
use crate::types::ability::AttackRelationReading;
use crate::types::ability::{
    ContinuousModification, ControllerRef, Effect, FilterProp, NamedDefenderScope, ObjectScope,
    PtValue, QuantityExpr, QuantityRef, StaticDefinition, TargetChoiceTiming, TargetFilter,
    ThisWayCause, TokenAttackDestination, TokenCreationMember, TypeFilter,
};
use crate::types::ability_visit::{
    nested_definitions_name_granter, own_fields_name_granter, token_static_creator_grant,
    token_static_grants_to_itself,
};
use crate::types::card_type::Supertype;
use crate::types::keywords::Keyword;
use crate::types::mana::ManaColor;
use crate::types::zones::Zone;

use super::super::oracle_nom::primitives as nom_primitives;
use super::super::oracle_static::{
    classify_quoted_inner, parse_static_line_multi, promote_nested_ability_quotes,
    strip_enclosing_sentence_comma,
};
use super::super::oracle_target::{parse_direct_attacker_target, parse_target_with_ctx};
use super::super::oracle_util::{
    comma_short_self_name, granting_self_reference_count, normalize_card_name_refs_reporting,
    parse_count_head, parse_count_slot, parse_rounding_suffix_only, rewrite_quantity_expr_rounding,
    strip_reminder_text, CountHead, TextPair,
};
use crate::parser::oracle_ir::ast::*;

/// CR 111.4 + CR 704.5j: a token clause ending "... and name it" (A Girl and
/// Her Dogs) lets the controller choose each token's name. Nothing implements
/// that choice, and without it every legendary token would share one name and
/// the legend rule would put all but one into the graveyard, so the whole
/// clause stays an honest gap instead of creating a misnamed token.
pub(super) fn try_fence_token_naming(tp: TextPair<'_>) -> Option<Effect> {
    nom_primitives::scan_at_word_boundaries(tp.lower.trim(), |input| {
        value(
            (),
            all_consuming(terminated(tag("and name it"), opt(tag(".")))),
        )
        .parse(input)
    })
    .map(|()| Effect::unimplemented("name_created_token", tp.original))
}

pub fn try_parse_token(_lower: &str, text: &str, ctx: &mut ParseContext) -> Option<Effect> {
    let text = strip_reminder_text(text);
    let lower = text.to_lowercase();

    if let Some(gap) = try_fence_token_naming(TextPair::new(&text, &lower)) {
        return Some(gap);
    }

    // "create a token that's a copy of {target}"
    if let Ok((_, (mut tapped, mut enters_attacking))) = parse_copy_token_entry_modifiers(&lower) {
        let tp = TextPair::new(&text, &lower);
        let after_copy_tp = tp
            .strip_after("copy of ")
            .or_else(|| tp.strip_after("copies of "))
            .unwrap_or(tp);
        // Handle "another target ..." -- strip "another" prefix and add FilterProp::Another
        let has_another = nom_on_lower(after_copy_tp.original, after_copy_tp.lower, |i| {
            value((), tag("another ")).parse(i)
        })
        .is_some();
        let target_text = if has_another {
            after_copy_tp.strip_prefix("another ").unwrap().original
        } else {
            after_copy_tp.original
        };
        // CR 707.2 + CR 707.9: "…copy of {target}, except <body>" — strip the
        // optional except clause before target parsing so the trailing
        // modification phrase doesn't pollute the target filter. The except
        // body may produce both keyword grants (`extra_keywords`) and
        // non-keyword modifications such as `RemoveSupertype` for Miirym's
        // "except the token isn't legendary" — both are channelled through
        // the shared `parse_except_clause` building block. `card_name` is
        // empty here because the copy source is unknown at parse time;
        // `SetName` arms in the except clause decline gracefully when
        // `card_name` is empty (see `become_copy_except.rs::parse_name_override`).
        let (target_text, extra_keywords, additional_modifications) =
            split_token_except_clause(target_text, ctx);
        let target_lower = target_text.trim().to_lowercase();
        let linked_attack = parse_exiled_copy_source(&target_lower)
            .and_then(|(rest, ())| parse_copy_token_attack_destination(rest))
            .ok();
        let (mut target, target_remainder) = if linked_attack.is_some() {
            (
                super::resolve_singular_exiled_card_target(
                    ctx.chain_prior_publishers,
                    TargetFilter::TrackedSet {
                        id: crate::types::identifiers::TrackedSetId(0),
                    },
                ),
                "",
            )
        } else if parse_cost_paid_object_copy_target(&target_lower) {
            (TargetFilter::CostPaidObject, "")
        } else {
            parse_target_with_ctx(target_text, ctx)
        };
        if has_another {
            if let TargetFilter::Typed(ref mut typed) = target {
                if !typed.properties.contains(&FilterProp::Another) {
                    typed.properties.push(FilterProp::Another);
                }
            }
        }
        // CR 303.4 + CR 702.103: Inside an Aura/bestow card, a `"that creature"`
        // anaphor in the copy-token clause is the antecedent of the attachment
        // host ("a creature you control") in the enclosing condition — not a
        // chosen target. The generic `parse_target` family returns
        // `TargetFilter::ParentTarget` for "that creature" because attachment
        // context is not threaded through the effect parser. When the parse
        // context exposes a typed host self-reference (`host_self_reference`,
        // set by `parse_oracle_ir` only for Aura/bestow cards), remap a
        // `ParentTarget` copy target to the host filter so the runtime resolves
        // the copy against the enchanted creature. Non-Aura cards leave
        // `host_self_reference` `None`, so `ParentTarget` keeps its
        // chosen-target meaning (Twinflame Strike's "for each of them").
        if let (TargetFilter::ParentTarget, Some(host)) = (&target, &ctx.host_self_reference) {
            target = host.clone();
        }
        // CR 107.3c + CR 111.1: the copy count is the shared count position
        // ("X tokens …, where X is …" binds X — Devastating Onslaught, Nacatl
        // War-Pride, Rionya; a bare X stays `Variable("X")` for the spell's X
        // cost — Aggressive Biomancy). An unrepresentable binder fails the clause
        // instead of fabricating a count.
        let (_, after_create) =
            nom_on_lower(&text, &lower, |i| value((), tag("create ")).parse(i))?;
        let count_slot = parse_count_slot(after_create, ctx)?;
        let count = count_slot.count;
        // CR 508.4: A creature put onto the battlefield attacking is attacking
        // without having attacked. Some copy effects state this entry condition
        // after the copy target (for example, Flamerush Rider's "...attacking
        // creature and that's tapped and attacking"). Parse only the target
        // parser's unconsumed remainder so the target's Attacking restriction
        // never sets the token's entry flags.
        if let Some((suffix_tapped, suffix_enters_attacking)) =
            parse_copy_token_trailing_entry_modifiers(
                &target_remainder.to_lowercase(),
                count_slot.where_x.is_some(),
            )
        {
            tapped |= suffix_tapped;
            enters_attacking |= suffix_enters_attacking;
        }
        return Some(Effect::CopyTokenOf {
            target,
            // CR 109.4: Default to the controller; a "target [player] creates"
            // subject is lifted into `owner` later by `inject_subject_target`.
            owner: TargetFilter::Controller,
            source_filter: None,
            enters_attacking: enters_attacking || linked_attack.is_some(),
            // CR 508.4: an explicitly named defender takes precedence over
            // the controller's default choice on entry.
            attack_destination: linked_attack.map_or(
                TokenAttackDestination::ControllerChooses,
                |(_, destination)| destination,
            ),
            tapped,
            count,
            extra_keywords,
            additional_modifications,
        });
    }

    let after = nom_on_lower(&text, &lower, |i| value((), tag("create ")).parse(i))
        .map(|(_, rest)| rest)
        .unwrap_or(&text)
        .trim();
    let mut token = parse_token_description_with_context(after, ctx)?;
    // CR 608.2k + CR 113.7a: an "its" in the count whose antecedent is the
    // trigger's own self subject ("Whenever this creature enters or attacks,
    // create … equal to its power") is the ability's source, read live or from
    // its last known information. The deferred anaphor has no referent when the
    // trigger event names several objects (an attack beside other creatures).
    // A nearer antecedent (an earlier clause's target, an "if you do" object, a
    // condition pin) keeps the deferred anaphor.
    if ctx.in_trigger
        && ctx.subject == Some(TargetFilter::SelfRef)
        && super::resolve_it_pronoun(ctx) == TargetFilter::SelfRef
    {
        super::rebind_anaphoric_object_scope(&mut token.count, ObjectScope::Source);
    }
    Some(token_description_to_effect(token))
}

fn token_description_to_effect(token: TokenDescription) -> Effect {
    Effect::Token {
        attack_requirement: token.attack_requirement,
        name: token.name,
        power: token.power.unwrap_or(PtValue::Fixed(0)),
        toughness: token.toughness.unwrap_or(PtValue::Fixed(0)),
        types: token.types,
        colors: token.colors,
        keywords: token.keywords,
        tapped: token.tapped,
        count: token.count,
        owner: TargetFilter::Controller,
        attach_to: token.attach_to,
        enters_attacking: token.enters_attacking,
        attack_destination: token.attack_destination,
        enters_blocking: token.enters_blocking,
        // CR 205.4a: Carry parsed supertypes (e.g. "legendary" for Marit Lage)
        // onto the token so the legend rule (CR 704.5j) applies.
        supertypes: token.supertypes,
        static_abilities: token.static_abilities,
        enter_with_counters: vec![],
        additional_members: Vec::new(),
    }
}

pub(super) fn parse_copy_token_entry_modifiers(input: &str) -> OracleResult<'_, (bool, bool)> {
    let (rest, _) = tag("create ").parse(input)?;
    // The count word ("a", "one", "X", "two", "twice X", "that many", …) is only
    // recognized here to reach the copy wording; `try_parse_token` reads the
    // count itself through the shared count position. Without this, "Create X
    // tokens that are copies of …" failed to parse and the whole effect was
    // dropped.
    let (rest, has_count) =
        if let Ok((rest, _)) = alt((tag::<_, _, OracleError<'_>>("a "), tag("one "))).parse(rest) {
            (rest, true)
        } else {
            let (rest, count) =
                opt(super::super::oracle_util::parse_count_expr_combinator).parse(rest)?;
            (rest, count.is_some())
        };
    let (rest, _) = if has_count {
        opt(tag(" ")).parse(rest)?
    } else {
        (rest, None)
    };
    let (rest, flags) = alt((
        value((true, true), tag("tapped and attacking ")),
        value((true, false), tag("tapped ")),
        value((false, true), tag("attacking ")),
        value((false, false), tag("")),
    ))
    .parse(rest)?;
    let (rest, _) = alt((
        tag("token that's a copy of"),
        tag("token thats a copy of"),
        tag("tokens that are copies of"),
    ))
    .parse(rest)?;
    Ok((rest, flags))
}

/// Parse an optional entry-state suffix after the copied-object target, such
/// as `and that's tapped and attacking`. The caller supplies only the
/// unconsumed target remainder, keeping target restrictions separate from
/// token-entry instructions.
fn parse_copy_token_trailing_entry_modifiers(
    remainder: &str,
    count_bound_by_where_x: bool,
) -> Option<(bool, bool)> {
    fn parse_suffix(input: &str, count_bound_by_where_x: bool) -> OracleResult<'_, (bool, bool)> {
        let (rest, _) = tag("and ").parse(input)?;
        let (rest, _) =
            alt((tag("that's"), tag("that is"), tag("thats"), tag("that are"))).parse(rest)?;
        let (rest, flags) = alt((
            // The longer alternative must precede `tapped` so it is not
            // consumed as a tapped-only suffix.
            value((true, true), tag(" tapped and attacking")),
            value((true, false), tag(" tapped")),
            value((false, true), tag(" attacking")),
        ))
        .parse(rest)?;
        let rest = if count_bound_by_where_x {
            // CR 107.3c: A following where-X clause defines the token count.
            // `parse_count_slot` already bound the count from this binder and
            // parsed its quantity in full, so the clause is consumed whole here
            // rather than re-validated by a second quantity grammar; without
            // that binder, arbitrary text after the entry modifier is not an
            // entry clause.
            opt(preceded(
                tag(", where x is "),
                nom::combinator::rest::<_, OracleError<'_>>,
            ))
            .parse(rest)?
            .0
        } else {
            rest
        };
        let (rest, _) = opt(alt((tag("."), tag(",")))).parse(rest)?;
        let (rest, _) = nom::character::complete::multispace0.parse(rest)?;
        let (rest, _) = eof.parse(rest)?;
        Ok((rest, flags))
    }
    parse_suffix(remainder.trim_start(), count_bound_by_where_x)
        .ok()
        .map(|(_, flags)| flags)
}

/// CR 607.3: "a card exiled with" selects one member of the linked pile.
/// The ordinary target parser supplies the filter, including the card type.
pub(super) fn chooses_linked_copy_source(input: &str) -> bool {
    let Ok((donor, _)) = parse_copy_token_entry_modifiers(input) else {
        return false;
    };
    let donor = parse_token_except_boundary(donor).map_or(donor, |(_, head)| head);
    let Ok((tail, _)) = (
        alt((tag("a "), tag("an "))),
        opt(terminated(nom_primitives::parse_core_type, tag(" "))),
        tag("card exiled with "),
        verify(
            crate::parser::oracle_nom::target::parse_self_reference,
            |f| *f == TargetFilter::SelfRef,
        ),
    )
        .parse(donor.trim())
    else {
        return false;
    };
    all_consuming(opt(tag::<_, _, OracleError<'_>>(".")))
        .parse(tail)
        .is_ok()
        || parse_copy_token_trailing_entry_modifiers(tail, false).is_some()
}

fn parse_exiled_copy_source(input: &str) -> OracleResult<'_, ()> {
    value((), tag("the exiled card")).parse(input)
}

fn complete_exiled_copy_source(input: &str) -> OracleResult<'_, ()> {
    all_consuming(terminated(parse_exiled_copy_source, opt(tag(".")))).parse(input)
}

/// CR 607.3: only the naked singular definite operand requests a printed
/// supplier. Entry modifiers, exceptions and indefinite operands bind separately.
pub(crate) fn parse_direct_exiled_card_copy(input: &str) -> OracleResult<'_, ()> {
    let (input, _) = peek(tag("create a token ")).parse(input)?;
    let (input, _) = verify(parse_copy_token_entry_modifiers, |flags| {
        *flags == (false, false)
    })
    .parse(input)?;
    preceded(tag(" "), complete_exiled_copy_source).parse(input)
}

fn parse_copy_token_attack_destination(input: &str) -> OracleResult<'_, TokenAttackDestination> {
    all_consuming(terminated(
        preceded(tag(" attacking"), parse_token_attack_destination),
        opt(tag(".")),
    ))
    .parse(input)
}

fn parse_cost_paid_object_copy_target(lower: &str) -> bool {
    complete_exiled_copy_source(lower).is_ok()
        || all_consuming(terminated(
            tag::<_, _, OracleError<'_>>("the card exiled this way"),
            opt(tag(".")),
        ))
        .parse(lower)
        .is_ok()
}

/// CR 707.2 + CR 707.9: Split off a trailing `[, ]except <body>` clause from a
/// copy-of-target phrase, channeling both keyword grants and non-keyword
/// modifications through the shared `parse_except_clause` building block.
///
/// Returns `(target_text_without_clause, extra_keywords, additional_modifications)`.
///
/// The keyword list is extracted from the modifications by filtering out
/// `ContinuousModification::AddKeyword` variants — `Effect::CopyTokenOf` keeps
/// `extra_keywords: Vec<Keyword>` as a typed convenience for the keyword case
/// (Twinflame), and the rest of the modifications populate
/// `additional_modifications: Vec<ContinuousModification>` (Miirym's
/// `RemoveSupertype`, conditional counter additions, etc.).
///
/// Example: `"that creature, except it has haste"` →
///   (`"that creature"`, `vec![Keyword::Haste]`, `vec![]`)
///
/// Example: `"it, except the token isn't legendary"` →
///   (`"it"`, `vec![]`, `vec![RemoveSupertype { Legendary }]`)
fn split_token_except_clause<'a>(
    text: &'a str,
    ctx: &ParseContext,
) -> (&'a str, Vec<Keyword>, Vec<ContinuousModification>) {
    let lower = text.to_lowercase();
    let Ok((_, head_lower)) = parse_token_except_boundary(&lower) else {
        return (text, Vec::new(), Vec::new());
    };
    let head = &text[..head_lower.len()];
    // CR 707.9b + CR 707.2: a token-copy exception can rename the copy with a
    // literal name ("…named Mishra's Warform…", Mishra, Eminent One). Unlike the
    // self-name "its name is ~" arm — which keys off the copying card's own name
    // and so cannot apply to a token copy (`card_name` empty below) — a literal
    // override carries the name in the text itself, so peel it off here (original
    // case preserved) and strip the "named <X>" span before the body reaches the
    // shared except parser. Without this the name words leak into the copied
    // creature's subtype list AND the override is dropped, so a token copying a
    // legendary permanent keeps the source's name and wrongly collides with it
    // under the legend rule (CR 704.5j). The original-case except body is
    // byte-aligned to its lowercase form (mirrors the `head` slice above).
    let except_original = &text[head_lower.len()..];
    let (name_is_override, except_body) =
        strip_copy_except_name_is_override(except_original, ctx.card_name.as_deref());
    let (named_override, except_body) = if name_is_override.is_none() {
        strip_copy_except_named_override(&except_body)
    } else {
        (None, except_body)
    };
    let name_override = name_is_override.or(named_override);
    let except_lower = except_body.to_lowercase();

    // Pass the lowercase suffix starting at `[, ]except ` to the shared
    // building block. The except parser is the single authority for the
    // grammar (CR 707.9 + CR 707.2): keyword lists, supertype additions /
    // removals, conditional counter placement, etc.
    let card_name = ""; // SetName cannot apply to token-copy (source unknown at parse time).
    let mut extra_keywords = Vec::new();
    let mut additional_modifications = Vec::new();
    match super::become_copy_except::parse_except_clause(&except_lower, card_name, ctx) {
        Some((_, modifications)) => push_token_copy_exceptions(
            modifications,
            &mut extra_keywords,
            &mut additional_modifications,
        ),
        // A clause that is *only* a literal name override (no other recognised
        // body) still yields the rename — don't discard it.
        None if name_override.is_none() => return (head, Vec::new(), Vec::new()),
        None => {}
    }

    if let Some(name) = name_override {
        additional_modifications.push(ContinuousModification::SetName { name });
    }
    (head, extra_keywords, additional_modifications)
}

/// CR 707.9a: route a token copy's exceptions into the two fields
/// `Effect::CopyTokenOf` keeps for them: keyword grants in `extra_keywords`,
/// everything else in `additional_modifications`.
pub(super) fn push_token_copy_exceptions(
    modifications: Vec<ContinuousModification>,
    extra_keywords: &mut Vec<Keyword>,
    additional_modifications: &mut Vec<ContinuousModification>,
) {
    for modification in modifications {
        match modification {
            ContinuousModification::AddKeyword { keyword } => extra_keywords.push(keyword),
            other => additional_modifications.push(other),
        }
    }
}

/// CR 201.5c + CR 707.9b: peel a literal `"<possessive> name is <X>"`
/// rename off a token-copy `, except <body>` clause while preserving the
/// following exception body for the shared copy-except parser.
fn strip_copy_except_name_is_override(
    body: &str,
    card_name: Option<&str>,
) -> (Option<String>, String) {
    let lower = body.to_lowercase();
    let Some((possessive, after_prefix)) = nom_on_lower(body, &lower, |i| {
        let (i, _) = alt((tag::<_, _, OracleError<'_>>(", except "), tag(" except "))).parse(i)?;
        super::become_copy_except::parse_copy_name_is_prefix(i)
    }) else {
        return (None, body.to_string());
    };
    let after_prefix_lower = after_prefix.to_lowercase();
    let Some((name_text, continuation)) =
        split_copy_name_body(after_prefix, &after_prefix_lower, possessive)
    else {
        return (None, body.to_string());
    };
    let name_override = reconstruct_copy_exception_name(name_text, card_name);
    let stripped = format!("{}{}", copy_except_prefix(body, &lower), continuation);
    (name_override, stripped)
}

fn copy_except_prefix<'a>(body: &'a str, lower: &str) -> &'a str {
    let Some((_, rest)) = nom_on_lower(body, lower, |i| {
        value(
            (),
            alt((tag::<_, _, OracleError<'_>>(", except "), tag(" except "))),
        )
        .parse(i)
    }) else {
        return "";
    };
    let prefix_len = body.len() - rest.len();
    &body[..prefix_len]
}

fn split_copy_name_body<'a>(
    original: &'a str,
    lower: &str,
    possessive: super::become_copy_except::CopyNamePossessive,
) -> Option<(&'a str, &'a str)> {
    for pos in original
        .char_indices()
        .map(|(pos, _)| pos)
        .chain(std::iter::once(original.len()))
    {
        let boundary = &lower[pos..];
        let Ok((_, boundary_kind)) =
            super::become_copy_except::parse_copy_name_continuation_boundary(boundary, possessive)
        else {
            continue;
        };
        let name_text = original[..pos].trim().trim_matches('"');
        if name_text.is_empty() {
            return None;
        }
        let continuation = match boundary_kind {
            super::become_copy_except::CopyNameBoundary::ContinuationAfterConnector(len) => {
                &original[pos + len..]
            }
            super::become_copy_except::CopyNameBoundary::PunctuationOrEof => &original[pos..],
        };
        return Some((name_text, continuation));
    }
    None
}

fn reconstruct_copy_exception_name(name_text: &str, card_name: Option<&str>) -> Option<String> {
    let lower = name_text.to_lowercase();
    if nom_on_lower(name_text, &lower, |i| {
        all_consuming(value((), tag::<_, _, OracleError<'_>>("~"))).parse(i)
    })
    .is_some()
    {
        return None;
    }
    if let Some(((), rest)) = nom_on_lower(name_text, &lower, |i| {
        value(
            (),
            alt((tag::<_, _, OracleError<'_>>("~'s "), tag("~\u{2019}s "))),
        )
        .parse(i)
    }) {
        if let Some(short_name) = card_name.and_then(comma_short_self_name) {
            let suffix = rest.trim();
            if !suffix.is_empty() {
                return Some(format!("{short_name}'s {suffix}"));
            }
        }
        return None;
    }
    Some(name_text.to_string())
}

/// CR 707.9b + CR 707.2: peel a literal `"named <X>"` rename off a token-copy
/// `, except <body>` clause, returning the original-case name and the body with
/// the `"named <X>"` span removed. Mishra, Eminent One: "…except it's a 4/4
/// Construct artifact creature named Mishra's Warform in addition to its other
/// types." — the name must not be ingested as creature subtypes, and must
/// override the copied name so the legend rule (CR 704.5j) sees the distinct
/// token name.
///
/// Quoted-ability exceptions ("…except it has \"…\"") are left untouched: any
/// `named` inside a granted ability is part of that ability's own text, not a
/// rename of the copy, so the strip is skipped when the body carries a `"`.
fn strip_copy_except_named_override(body: &str) -> (Option<String>, String) {
    if body.contains('"') {
        return (None, body.to_string());
    }
    let lower = body.to_lowercase();
    let tp = TextPair::new(body, &lower);
    let Some((before, after)) = tp.split_around(" named ") else {
        return (None, body.to_string());
    };
    // The literal name runs to the next copy-exception boundary: the additive
    // type carve-out, a further `and`-joined body, or sentence punctuation.
    let mut end = after.original.len();
    for needle in [" in addition to", " and ", " with ", " that ", ",", "."] {
        if let Some(pos) = after.find(needle) {
            end = end.min(pos);
        }
    }
    let name = after.original[..end].trim().trim_matches('"');
    if name.is_empty() {
        return (None, body.to_string());
    }
    // Reassemble the body without the " named <X>" span so the type list parses
    // cleanly ("…artifact creature in addition to its other types").
    let stripped = format!("{}{}", before.original, &after.original[end..]);
    (Some(name.to_string()), stripped)
}

fn parse_token_except_boundary(input: &str) -> OracleResult<'_, &str> {
    alt((
        take_until::<_, _, OracleError<'_>>(", except "),
        take_until::<_, _, OracleError<'_>>(" except "),
    ))
    .parse(input)
}

pub(crate) fn parse_token_description(text: &str) -> Option<TokenDescription> {
    parse_token_description_with_context(text, &ParseContext::default())
}

/// CR 111.3: Parse one characteristic-only modal token bullet into
/// the same typed token data used by ordinary create-token instructions. The
/// modal header supplies the shared colors; the bullet supplies P/T and the
/// remaining token characteristics.
///
/// This deliberately returns the typed effect rather than rewriting the mode's
/// Oracle text. The caller can therefore keep the original mode source and
/// parsing context while replacing only the fail-closed placeholder effect.
pub(crate) fn parse_characteristic_only_token_modal_mode(
    header: &str,
    mode: &str,
    ctx: &ParseContext,
) -> Option<Effect> {
    let shared_colors = parse_characteristic_only_token_header(header)?;
    let token = parse_characteristic_only_token_mode(mode, &shared_colors, ctx)?;
    Some(token_description_to_effect(token))
}

fn parse_characteristic_only_token_header(header: &str) -> Option<Vec<ManaColor>> {
    let lower = header.to_lowercase();
    let (_, _, after_create) =
        nom_primitives::scan_preceded(&lower, |input| value((), tag("create ")).parse(input))?;
    let (after_article, _) = tag::<_, _, OracleError<'_>>("a ")
        .parse(after_create)
        .ok()?;
    let (colors, rest) = parse_token_color_prefix(after_article);
    let (rest, _) = tag::<_, _, OracleError<'_>>("creature token with those characteristics")
        .parse(rest)
        .ok()?;
    all_consuming(terminated(
        opt(tag::<_, _, OracleError<'_>>(".")),
        nom::character::complete::multispace0,
    ))
    .parse(rest)
    .ok()?;
    Some(colors)
}

fn parse_characteristic_only_token_mode(
    mode: &str,
    shared_colors: &[ManaColor],
    ctx: &ParseContext,
) -> Option<TokenDescription> {
    let mode = mode.trim();
    let mode = mode.trim_end_matches('.').trim_end();
    let mut supertypes = Vec::new();
    let characteristics = strip_token_supertypes(mode, &mut supertypes);
    let (after_pt, (power, toughness)) = nom_primitives::parse_pt_value
        .parse(characteristics.trim_start())
        .ok()?;
    let characteristics = after_pt.trim_start();
    let characteristics_lower = characteristics.to_lowercase();
    let with_offset =
        nom_primitives::scan_at_word_boundaries_with_offset(&characteristics_lower, |input| {
            value((), tag("with ")).parse(input)
        })
        .map(|(offset, _, _)| offset);
    let (head, suffix) = with_offset.map_or((characteristics, ""), |offset| {
        (&characteristics[..offset], &characteristics[offset..])
    });
    let (mode_colors, descriptor) = parse_token_color_prefix(head.trim());
    if descriptor.trim().is_empty() {
        return None;
    }
    let (name, types) = parse_token_identity_with_default_type(
        descriptor.trim(),
        ctx.card_name.as_deref(),
        Some("Creature"),
    )?;
    let (suffix, is_all_colors) = strip_token_all_colors_suffix(suffix.trim());
    let mut colors = if is_all_colors {
        ManaColor::ALL.to_vec()
    } else {
        shared_colors.to_vec()
    };
    for color in mode_colors {
        if !colors.contains(&color) {
            colors.push(color);
        }
    }
    let keywords = parse_token_keyword_clause(suffix);
    let static_abilities = extract_token_static_abilities(suffix, &name)?;

    Some(TokenDescription {
        attack_requirement: None,
        name,
        power: Some(power),
        toughness: Some(toughness),
        types,
        supertypes,
        colors,
        keywords,
        tapped: false,
        count: QuantityExpr::Fixed { value: 1 },
        attach_to: None,
        static_abilities,
        enters_attacking: false,
        enters_blocking: None,
        attack_destination: TokenAttackDestination::ControllerChooses,
    })
}

/// True iff a `for each … this way` count restricts to a specific card type
/// (Dread Summons' "creature card"), so it should override the unfiltered
/// `TrackedSetSize`. A bare/generic "card" filter (e.g. "card discarded this
/// way") is not restrictive and keeps `TrackedSetSize`.
fn tracked_set_count_is_type_restricted(qty: &QuantityRef) -> bool {
    let QuantityRef::FilteredTrackedSetSize { filter, .. } = qty else {
        return false;
    };
    let TargetFilter::Typed(typed) = filter.as_ref() else {
        return false;
    };
    typed
        .type_filters
        .iter()
        .any(|type_filter| !matches!(type_filter, TypeFilter::Card))
}

/// CR 608.2c + CR 400.7: A bare, untyped "card put into a/your/their graveyard
/// this way" TOKEN count (Dihada, Binder of Wills's -3: "Reveal the top four
/// cards of your library. Put any number of legendary cards from among them
/// into your hand and the rest into your graveyard. Create a Treasure token
/// for each card put into your graveyard this way.").
///
/// The shared, context-free `oracle_quantity::parse_for_each_clause` dispatch
/// correctly keeps this exact bare phrase on the unfiltered `TrackedSetSize`
/// (see `bare_card_put_into_graveyard_this_way_keeps_tracked_set_size`):
/// in isolation it cannot tell a Dig-style reveal/split's REST partition from
/// a single-pile destroy/mill producer's whole set, and the latter reading
/// must not regress (Volcanic Eruption-style "Mountains put into a graveyard
/// this way" producers publish their whole destroyed set with no complementary
/// kept pile to disambiguate from). A TOKEN's own "for each" count is never
/// itself the producer of the tracked set, though, so a bare "graveyard"
/// destination named directly here always identifies the discarded/rest half
/// of a preceding reveal split — never the producer's own homogeneous set.
/// Tagging the resulting quantity with the dedicated `PutIntoGraveyard` cause
/// is what lets the Dig continuation runtime
/// (`engine_resolution_choices::dig_continuation_wants_rest_pile_for_count`)
/// tell this apart from a sibling "for each card put into your HAND this way"
/// token count (which must keep reading the default kept-pile publish).
pub(super) fn parse_bare_graveyard_this_way_token_count(clause: &str) -> Option<QuantityRef> {
    let (rest, _) = tag::<_, _, OracleError<'_>>("card put into ")
        .parse(clause)
        .ok()?;
    let (rest, _) =
        crate::parser::oracle_quantity::parse_graveyard_destination_phrase(rest).ok()?;
    let (rest, _) = tag::<_, _, OracleError<'_>>(" this way").parse(rest).ok()?;
    if !rest.trim().is_empty() {
        return None;
    }
    Some(QuantityRef::FilteredTrackedSetSize {
        filter: Box::new(TargetFilter::Any),
        caused_by: Some(ThisWayCause::PutIntoGraveyard),
        destination: None,
    })
}

/// CR 303.4: The printed surfaces that bind a created token to a host inside the
/// same create-token instruction — "an Aura enters the battlefield attached to
/// an object or player". `" attached to "` states the relation and
/// `" and attach it to "` states the action; the resulting permanent is
/// identical, so both feed one `attach_to` field rather than two code paths.
///
/// Scanned at word boundaries with a single `alt`, so the connector that occurs
/// FIRST in the text wins regardless of which spelling it is — testing each
/// spelling over the whole string separately would let a later "attached to"
/// beat an earlier "and attach it to".
fn first_token_attachment_connector(lower: &str) -> Option<&'static str> {
    nom_primitives::scan_at_word_boundaries(lower, |input| {
        alt((
            value(
                " and attach it to ",
                tag::<_, _, OracleError<'_>>("and attach it to "),
            ),
            value(" attached to ", tag("attached to ")),
        ))
        .parse(input)
    })
}

pub(super) fn parse_token_creation_member(
    original: &str,
    lower: &str,
    ctx: &mut ParseContext,
) -> Option<TokenCreationMember> {
    let effect = try_parse_token(lower, original.trim(), ctx)?;
    let timing = match &effect {
        Effect::Token {
            attach_to: Some(filter),
            ..
        } if !filter.is_context_ref() => {
            let connector = first_token_attachment_connector(lower)?;
            let (_, host) = TextPair::new(original, lower).split_around(connector)?;
            // CR 115.10a: the host description announces a target only if it
            // uses the word "target" ("target creature", "up to one target
            // creature you control"). Only the instruction's own token surfaces
            // a target slot, so a later member's announced target would be
            // lost: leave the whole list unparsed instead.
            let names_target = nom_primitives::scan_at_word_boundaries(host.lower, |input| {
                value(
                    (),
                    terminated(
                        tag::<_, _, OracleError<'_>>("target"),
                        alt((tag("s "), tag(" "), eof)),
                    ),
                )
                .parse(input)
            });
            if names_target.is_some() {
                return None;
            }
            TargetChoiceTiming::Resolution
        }
        _ => TargetChoiceTiming::Stack,
    };
    TokenCreationMember::with_host_choice_timing(effect, timing)
}

fn token_player_anaphor(input: &str) -> OracleResult<'_, ()> {
    value((), (tag(" that "), alt((tag("player"), tag("opponent"))))).parse(input)
}

fn parse_token_description_with_context(
    text: &str,
    ctx: &ParseContext,
) -> Option<TokenDescription> {
    let text = text.trim().trim_end_matches('.');
    let masked = nom_primitives::mask_double_quoted_spans_preserving_len(text).to_ascii_lowercase();
    let (text, attack_requirement) = if let Some((offset, _, rest)) =
        nom_primitives::scan_at_word_boundaries_with_offset(&masked, |i| {
            (tag("that attack"), opt(tag("s")), token_player_anaphor).parse(i)
        }) {
        let defenders = ctx.clause_player_iteration.clone()?;
        let (_, duration) = all_consuming(preceded(
            tag(" "),
            super::imperative::attack_requirement_window,
        ))
        .parse(rest)
        .ok()?;
        (
            text[..offset].trim_end(),
            Some(crate::types::ability::TokenAttackRequirement {
                defenders,
                duration,
            }),
        )
    } else {
        (text, None)
    };
    let lower = text.to_lowercase();

    // CR 303.4: Strip the attachment clause and capture its target. Oracle
    // prints the same relation two ways in a create-token instruction — as a
    // STATE ("create a Cursed Role token attached to target creature") and as an
    // ACTION ("create a Questing Role token and attach it to target creature").
    // Both mean the token enters attached, in the same instruction, so both bind
    // the same `attach_to` field; only the printed surface differs. Keying on the
    // state form alone dropped the attachment entirely for the action form, and
    // CR 303.4i then says a hostless Aura token is not created at all (#7302).
    let tp = TextPair::new(text, &lower);
    let (text, attach_to) = first_token_attachment_connector(&lower)
        .and_then(|connector| tp.split_around(connector))
        .map_or((text, None), |(before, after)| {
            let (target, _) =
                parse_target_with_ctx(after.original, &mut ctx.clone_player_antecedents());
            (before.original, Some(target))
        });

    let (text, rider_count) = split_token_for_each_rider(text);
    // CR 111.1 + CR 107.3c: the token count is the shared count position; its
    // noun is the token descriptor. A body with no count word is a named-token
    // preamble ("Tibalt, the Fiend-Blooded, a … token").
    let (slot_count, slot_where_x, text) =
        if matches!(parse_count_head(text).ok()?.0, CountHead::Absent) {
            (None, None, text)
        } else {
            let slot = parse_count_slot(text, &mut ctx.clone())?;
            (Some(slot.count), slot.where_x, slot.noun)
        };

    // CR 508.4 + CR 506.3a: Strip inline "that's tapped and attacking" /
    // "that is tapped and attacking" / "thats tapped and attacking" /
    // "that are tapped and attacking" / "that are attacking" suffix (singular
    // apostrophe variants Oracle normalizes to, plus the plural forms for
    // "create N tokens ...").
    // This is the single-clause form; the trailing "It enters tapped and
    // attacking" sentence form is patched via
    // `ContinuationAst::EntersTappedAttacking`.
    let lower_trimmed = text.to_lowercase();
    // Single combinator for the whole clause: relative-pronoun variants
    // factored into one `alt`, shared tail appears once.
    // CR 107.3: the clause may also be followed by ", where X is …" (e.g. Anim
    // Pakal, Thousandth Moon) — accept that as a valid terminator in addition
    // to EOF so the attacking flag is captured even when a variable-X binding
    // trails the clause.
    // CR 508.4: a defender phrase after "attacking" names the destination
    // (`parse_token_attack_destination`); any other following word still ends
    // the clause at a word boundary.
    let attacking_clause = |i| -> OracleResult<'_, (bool, TokenAttackDestination)> {
        let (i, _) = alt((
            tag(" that's"),
            tag(" that is"),
            tag(" thats"),
            tag(" that are"),
        ))
        .parse(i)?;
        let (i, tapped) = alt((
            value(true, tag(" tapped and attacking")),
            value(false, tag(" attacking")),
        ))
        .parse(i)?;
        let (i, destination) = opt(parse_token_attack_destination).parse(i)?;
        let (i, _) = alt((
            value((), nom::combinator::eof),
            value((), tag(", where ")),
            value((), tag(" ")),
            value((), tag(",")),
            value((), tag(".")),
        ))
        .parse(i)?;
        Ok((i, (tapped, destination.unwrap_or_default())))
    };
    // Nom parses forward; scan byte positions (only those starting with the
    // leading space the clause requires) for the first place where the clause
    // matches. That byte offset is the body length.
    let entry_clause = (0..lower_trimmed.len()).find_map(|pos| {
        (lower_trimmed.as_bytes().get(pos) == Some(&b' '))
            .then(|| {
                attacking_clause(&lower_trimmed[pos..])
                    .ok()
                    .map(|(_, (tapped, destination))| (pos, tapped, destination))
            })
            .flatten()
    });
    // When the attacking clause is detected and text is truncated at `pos`, any
    // trailing ", where X is …" that followed the clause is cut off from the
    // token body.  Extract and save it now (from the pre-truncation text) so
    // the X-binding step below can still bind an X/X token's P/T.
    let saved_where_x_expr: Option<String> = entry_clause
        .as_ref()
        .and_then(|(pos, _, _)| extract_token_where_x_expression(&text[*pos..]));
    let (text, mut enters_attacking, enters_tapped_attacking, attack_destination) =
        match entry_clause {
            Some((len, tapped, destination)) => (&text[..len], true, tapped, destination),
            None => (
                text,
                false,
                false,
                TokenAttackDestination::ControllerChooses,
            ),
        };
    // CR 509.1h + CR 506.3e + CR 509.4: Read the blocking rider before token keywords.
    // An attack trigger supplies its attacker; a qualified block trigger
    // instead binds the attacker from the declared blocker/attacker pair.
    let blocking_lower = text.to_ascii_lowercase();
    let outside = nom_primitives::mask_double_quoted_spans_preserving_len(&blocking_lower);
    let blocking_clause = |i| -> OracleResult<'_, TargetFilter> {
        let (i, _) =
            alt((tag("that's"), tag("that is"), tag("thats"), tag("that are"))).parse(i)?;
        let (i, _) = tag(" blocking ").parse(i)?;
        let (i, filter) = alt((
            value(
                ctx.blocking_rider_antecedent
                    .clone()
                    .unwrap_or(TargetFilter::TriggeringSource),
                tag("that creature"),
            ),
            parse_direct_attacker_target,
        ))
        .parse(i)?;
        let (i, _) = alt((
            value((), nom::combinator::eof),
            value((), tag(" ")),
            value((), tag(",")),
            value((), tag(".")),
        ))
        .parse(i)?;
        Ok((i, filter))
    };
    let (text, enters_blocking) =
        match nom_primitives::scan_at_word_boundaries_with_offset(&outside, blocking_clause) {
            Some((offset, filter, _)) => (text[..offset].trim_end(), Some(filter)),
            None => (text, None),
        };
    let (mut count, leading_name, mut rest) = match slot_count {
        Some(count) => (count, None, text),
        None => {
            let (name, rest) = parse_named_token_preamble(text)?;
            (QuantityExpr::Fixed { value: 1 }, Some(name), rest)
        }
    };
    // CR 603.2 + CR 603.4 + CR 107.4: "create that many tokens" on a colored-pip
    // cast trigger (Namor the Sub-Mariner) back-references the cast spell's
    // colored-symbol count (EventSource), not the generic EventContextAmount —
    // a SpellCast event carries no amount, so EventContextAmount resolves to 0.
    // The qualifier color was staged onto the context from the trigger's
    // "with one or more <color> mana symbols in its mana cost" valid_card phrase.
    // Gated on `pending_mana_symbol_count_color`, so Chatterfang-style "that many"
    // counters (color None) are untouched.
    if matches!(
        &count,
        QuantityExpr::Ref {
            qty: QuantityRef::EventContextAmount
        }
    ) {
        if let Some(color) = ctx.pending_mana_symbol_count_color {
            count = QuantityExpr::Ref {
                qty: QuantityRef::ManaSymbolsInManaCost {
                    scope: ObjectScope::EventSource,
                    color: Some(color),
                },
            };
        }
    }
    // CR 508.4: Seed `tapped` from the inline "tapped and attacking" suffix
    // detected earlier so the "tapped " / "untapped " leading-word loop below
    // can still flip it if the token text also carries a leading "tapped".
    let mut tapped = enters_tapped_attacking;

    loop {
        let trimmed = rest.trim_start();
        let trimmed_lower = trimmed.to_lowercase();
        // CR 508.4: a token created attacking, never declared as an attacker,
        // via the LEADING-modifier surface form ("Create a tapped and attacking
        // X/X green Dinosaur creature token...", Ghalta and Mavren / Pugnacious
        // Pugilist / Maestros Diabolist) as opposed to the TRAILING "...that's
        // tapped and attacking" form the `entry_clause` combinator above already
        // handles. Mirrors `parse_copy_token_entry_modifiers`'s leading 3-way
        // alt (token.rs:189-194) for the copy-token path. Longest alternative
        // first: without this ordering (or without this arm at all) the bare
        // "tapped " arm below consumes only the first word and strands
        // "and attacking ..." unconsumed, which fails every downstream step
        // (P/T, color, type) and drops the whole clause to
        // `Effect::Unimplemented`.
        if let Some((_, after)) = nom_on_lower(trimmed, &trimmed_lower, |i| {
            value((), tag("tapped and attacking ")).parse(i)
        }) {
            tapped = true;
            enters_attacking = true;
            rest = after;
            continue;
        }
        if let Some((_, after)) = nom_on_lower(trimmed, &trimmed_lower, |i| {
            value((), tag("tapped ")).parse(i)
        }) {
            tapped = true;
            rest = after;
            continue;
        }
        if let Some((_, after)) = nom_on_lower(trimmed, &trimmed_lower, |i| {
            value((), tag("untapped ")).parse(i)
        }) {
            rest = after;
            continue;
        }
        // CR 508.4: leading "attacking" without "tapped" — completes the same
        // three-way flag pair `parse_copy_token_entry_modifiers` already exposes
        // for copy tokens (its third alt arm, token.rs:192). No currently-
        // unsupported non-copy card needs this arm alone, but the building
        // block should not stop short of its sibling's coverage.
        if let Some((_, after)) = nom_on_lower(trimmed, &trimmed_lower, |i| {
            value((), tag("attacking ")).parse(i)
        }) {
            enters_attacking = true;
            rest = after;
            continue;
        }
        break;
    }

    let mut supertypes = Vec::new();
    rest = strip_token_supertypes(rest, &mut supertypes);

    let (mut power, mut toughness, rest) =
        if let Ok((rest, (power, toughness))) = nom_primitives::parse_pt_value.parse(rest) {
            (Some(power), Some(toughness), rest.trim_start())
        } else {
            (None, None, rest)
        };

    let (mut colors, rest) = parse_token_color_prefix(rest);
    let rest = strip_token_supertypes(rest, &mut supertypes);
    let (descriptor, suffix) = split_token_head(rest)?;
    let (name_override, suffix) = parse_token_name_clause(suffix);
    // CR 105.1 + CR 105.2: "that's all colors" (Mechtitan Core, etc.) makes the
    // token each of the five colors. Strip the clause before keyword parsing so
    // the trailing keyword ("... and haste that's all colors") still survives,
    // then set the colors.
    let saved_all_colors_where_x_expr = extract_token_where_x_expression(&suffix);
    let (suffix, is_all_colors) = strip_token_all_colors_suffix(&suffix);
    // CR 111.3: the spell or ability that creates the token defines its
    // characteristics, so "Beast creature token that's red, green, and white"
    // names the token's colours in a relative-pronoun clause rather than in the
    // leading descriptor; the shared colour-list reader therefore takes the
    // list from the suffix too (Godsire). The words it reads are the five
    // colours of CR 105.1.
    let (suffix, suffix_colors) = strip_token_color_suffix(suffix);
    if is_all_colors {
        colors = ManaColor::ALL.to_vec();
    }
    for color in suffix_colors {
        if !colors.contains(&color) {
            colors.push(color);
        }
    }
    // CR 107.1a: Parse and apply standalone trailing rounding suffix.
    if let Some(rounding) = parse_rounding_suffix_only(suffix) {
        rewrite_quantity_expr_rounding(&mut count, rounding);
    }
    let mut keywords = parse_token_keyword_clause(suffix);
    let (mut name, types) = parse_token_identity(descriptor, ctx.card_name.as_deref())?;

    // CR 111.4 + CR 111.1: When the token is a registry-defined named token
    // (descriptor is a bare catalog name such as "Vibranium" / "Mutavault" with
    // no inline core type), fill its catalog body characteristics — power,
    // toughness, colors, keywords — that the effect text didn't already
    // specify. CR 111.10 lets the creating effect modify/add to predefined
    // characteristics, so inline P/T, colors, and keywords from the Oracle text
    // take precedence and are never overwritten. The lookup keys on the bare
    // descriptor, so type-bearing descriptors ("Soldier creature") never match
    // a catalog `display_name` and are left untouched.
    if let Some(body) = crate::types::token_presets::known_token_body_by_name_for_source(
        descriptor,
        ctx.card_name.as_deref(),
    ) {
        if power.is_none() {
            power = body.power.map(PtValue::Fixed);
        }
        if toughness.is_none() {
            toughness = body.toughness.map(PtValue::Fixed);
        }
        if colors.is_empty() {
            colors = body.colors.clone();
        }
        for keyword in &body.keywords {
            if !keywords.contains(keyword) {
                keywords.push(keyword.clone());
            }
        }
    }

    if let Some(name_override) = leading_name.or(name_override) {
        name = name_override;
    }

    // CR 107.3: when the attacking clause was stripped and took the ", where X
    // is …" tail with it, `saved_where_x_expr` carries the expression; fall
    // back to it so an X/X token's P/T is still bound.
    // CR 107.3c + CR 107.3i: a token's "X/X … where X is …" P/T binds X through
    // `super::parse_where_x_quantity_expression`, then the CDA grammar; a
    // definition neither reads fails the clause. A where-X binder on the count
    // ("create X … tokens, where X is …", Alliance of Arms) is bound by
    // `oracle_util::parse_count_slot` and reaches here as `slot_where_x`.
    let binds_x = matches!(&power, Some(PtValue::Variable(alias)) if alias == "X")
        || matches!(&toughness, Some(PtValue::Variable(alias)) if alias == "X");
    if binds_x {
        // CR 107.3c: the clause DEFINES X. If the definition is not
        // representable, this token clause does not lower — fail the parse
        // instead of fabricating a raw-text placeholder.
        //
        // The fabricated forms (`PtValue::Variable("<oracle text>")` and
        // `QuantityRef::Variable { name: "<oracle text>" }`) are well-typed
        // but DEAD: nothing resolves a non-`X` variable name, so the token
        // entered as a 0/0 (or with a count of 0) while the raw text still
        // rendered as a supported dynamic quantity in the coverage report —
        // a fabricated green. Honest failure is the only correct answer.
        //
        // A where-X binder the count position consumed ("X X/X … tokens,
        // where X is …") already defined X there.
        let bound = match (
            slot_where_x,
            extract_token_where_x_expression(suffix)
                .or(saved_where_x_expr)
                .or(saved_all_colors_where_x_expr),
        ) {
            (Some(bound), _) => Some(bound),
            (None, Some(where_expression)) => Some(
                super::parse_where_x_quantity_expression(&where_expression).or_else(|| {
                    crate::parser::oracle_quantity::parse_cda_quantity_with_context(
                        &where_expression,
                        &mut ctx.clone_player_antecedents(),
                    )
                })?,
            ),
            (None, None) => None,
        };
        if let Some(bound) = bound {
            if matches!(&power, Some(PtValue::Variable(alias)) if alias == "X") {
                power = Some(PtValue::Quantity(bound.clone()));
            }
            if matches!(&toughness, Some(PtValue::Variable(alias)) if alias == "X") {
                toughness = Some(PtValue::Quantity(bound));
            }
        }
    }
    bind_bare_token_x_pt_to_cost_x(&mut power);
    bind_bare_token_x_pt_to_cost_x(&mut toughness);

    // CR 608.2c: a "for each … this way" / "for each opponent dealt damage"
    // rider multiplies the count position ("two … tokens for each …").
    if let Some(rider_count) = rider_count {
        count = replace_fixed_quantity(count, rider_count);
    }

    if power.is_none() || toughness.is_none() {
        if let Some(pt_expression) = extract_token_pt_expression(suffix) {
            // CR 107.3c + CR 208.2: a token whose P/T is defined by an
            // expression ("an X/X token, where X is …") must bind that
            // expression to a typed quantity. If it is not representable the
            // token clause does not lower — a raw-text `PtValue::Variable` is a
            // dead node that silently produces a 0/0 token.
            let parsed = crate::parser::oracle_quantity::parse_cda_quantity_with_context(
                &pt_expression,
                &mut ctx.clone_player_antecedents(),
            )?;
            power = Some(PtValue::Quantity(parsed.clone()));
            toughness = Some(PtValue::Quantity(parsed));
        }
    }

    let is_creature = types.iter().any(|token_type| token_type == "Creature");
    if is_creature && (power.is_none() || toughness.is_none()) {
        if let Some(TokenPtFollowup::PowerToughness {
            power: followup_power,
            toughness: followup_toughness,
        }) = &ctx.token_pt_followup
        {
            power = Some(followup_power.clone());
            toughness = Some(followup_toughness.clone());
        } else {
            return None;
        }
    }

    // Extract quoted static abilities: `and "This token can't block."` / `"~ can't block."`
    // CR 201.5a: a token body whose granter references cannot bind to the object
    // they name does not lower (as an unrepresentable P/T above).
    let static_abilities = extract_token_static_abilities(suffix, &name)?;

    Some(TokenDescription {
        attack_requirement,
        name,
        power,
        toughness,
        types,
        supertypes,
        colors,
        keywords,
        tapped,
        count,
        attach_to,
        static_abilities,
        enters_attacking,
        attack_destination,
        enters_blocking,
    })
}

/// CR 508.4: the defender a token instruction names after "attacking":
/// "that player", "that opponent", optionally "or a planeswalker they
/// control". Input starts at the space after "attacking"; the phrase must end
/// the clause.
///
/// The `DefendingPlayer` is the context-free "that player" placeholder; an
/// attack-declaration head rebinds it to `DefendingPlayer { reading: AsDeclared }`
/// (`oracle_effect::rebind_attack_anaphor_placeholders_to_attacked_player`).
pub(super) fn parse_token_attack_destination(
    input: &str,
) -> OracleResult<'_, TokenAttackDestination> {
    let (rest, ()) = token_player_anaphor(input)?;
    let (rest, scope) = alt((
        value(
            NamedDefenderScope::PlayerOrPlaneswalker,
            tag(" or a planeswalker they control"),
        ),
        success(NamedDefenderScope::Player),
    ))
    .parse(rest)?;
    let (rest, ()) = nom_primitives::peek_clause_terminator(rest)?;
    Ok((
        rest,
        TokenAttackDestination::Player {
            player: ControllerRef::DefendingPlayer {
                reading: AttackRelationReading::Current,
            },
            scope,
        },
    ))
}

/// CR 608.2c + CR 120.1 + CR 603.2c: split a trailing token-count rider off a
/// create-token body — "for each opponent dealt damage" (Malcolm) or "for each
/// <thing> … this way" (the preceding instruction's tracked set). The rider is
/// read ahead of the count position, which it multiplies; the body before "for
/// each" is the token descriptor. Any other "for each" stays in the body for
/// the count position's for-each binder.
fn split_token_for_each_rider(text: &str) -> (&str, Option<QuantityExpr>) {
    let lower = text.to_lowercase();
    let Ok((clause, before)) = terminated(
        take_until::<_, _, OracleError<'_>>("for each "),
        tag("for each "),
    )
    .parse(lower.as_str()) else {
        return (text, None);
    };
    let clause = clause.trim_end_matches('.').trim();
    let rider = if let Ok(("", qty)) =
        crate::parser::oracle_nom::quantity::parse_event_context_opponent_dealt_damage(clause)
    {
        QuantityExpr::Ref { qty }
    } else if nom_primitives::scan_contains(&lower, "this way") {
        this_way_token_count(clause)
    } else {
        return (text, None);
    };
    let body = text[..before.len()]
        .trim_end()
        .trim_end_matches(',')
        .trim_end();
    (body, Some(rider))
}

/// CR 608.2c: "for each [thing] this way" — the "this way" anaphor counts from
/// the preceding zone moves in the same effect ("for each card put into a
/// graveyard this way", "for each creature exiled this way"). `clause` is the
/// lowercased text after "for each ".
fn this_way_token_count(clause: &str) -> QuantityExpr {
    // CR 608.2c + CR 205.2a: route ONLY "card type among cards <verb> this way"
    // to the cause-filtered distinct-card-types count (Occult Epiphany #3307);
    // every other "... this way" token keeps `TrackedSetSize`.
    crate::parser::oracle_nom::quantity::parse_distinct_card_types_among_tracked_set(clause)
        .ok()
        .filter(|(rest, _)| rest.is_empty())
        .map(|(_, qty)| qty)
        // CR 120.1 + CR 603.2c + CR 608.2c: Malcolm-style token counts named
        // players in the current trigger event batch, not the previous chain
        // tracked object set.
        .or_else(|| {
            crate::parser::oracle_quantity::parse_for_each_clause(clause)
                .filter(|qty| matches!(qty, QuantityRef::EventContextPlayerCount { .. }))
        })
        // CR 608.2c + CR 205.2a: a TYPE-restricted "for each <type> card <verb>
        // this way" (Dread Summons: "for each creature card put into a graveyard
        // this way") counts only the matching cards moved this way —
        // `FilteredTrackedSetSize` — not every card moved (`TrackedSetSize`,
        // which would create X tokens). Only a restrictive type overrides; a
        // bare/"card" filter keeps `TrackedSetSize`.
        .or_else(|| {
            crate::parser::oracle_quantity::parse_for_each_clause(clause)
                .filter(tracked_set_count_is_type_restricted)
        })
        // CR 608.2c + CR 400.7: a bare "card put into a/your/their graveyard
        // this way" TOKEN count (Dihada, Binder of Wills). Tried last, after
        // every TYPE-restricted count above declines, so a Dread Summons-style
        // "creature card put into a graveyard this way" still binds to its own
        // FilteredTrackedSetSize rather than being re-tagged here.
        .or_else(|| parse_bare_graveyard_this_way_token_count(clause))
        .map_or(
            QuantityExpr::Ref {
                qty: QuantityRef::TrackedSetSize,
            },
            |qty| QuantityExpr::Ref { qty },
        )
}

fn bind_bare_token_x_pt_to_cost_x(value: &mut Option<PtValue>) {
    // CR 107.3a + CR 107.3i + CR 111.3: a bare X in token P/T shares the
    // spell or ability's chosen X unless an explicit "where X is" clause
    // already rebound it above.
    if matches!(value, Some(PtValue::Variable(alias)) if alias == "X") {
        *value = Some(PtValue::Quantity(QuantityExpr::Ref {
            qty: QuantityRef::Variable {
                name: "X".to_string(),
            },
        }));
    }
}

fn parse_named_token_preamble(text: &str) -> Option<(String, &str)> {
    // CR 111.4: A named-token preamble is "<Name>, a/an <characteristics> token".
    // The token name may itself contain a comma ("Primo, the Indivisible";
    // "Tibalt, the Fiend-Blooded"), so the FIRST comma is not necessarily the
    // name/body boundary. The boundary is the comma immediately followed by the
    // article that introduces the token's characteristics (", a "/", an "). Scan
    // every comma and pick the one whose remainder begins with an article, so
    // the full epithet stays in the name. Mirrors the article guard already used
    // for the single-comma case.
    for (idx, _) in text.match_indices(',') {
        let after_comma = text[idx + 1..].trim_start();
        let after_lower = after_comma.to_lowercase();
        let Some((_, rest)) =
            nom_on_lower(after_comma, &after_lower, nom_primitives::parse_article)
        else {
            continue;
        };
        let name = text[..idx].trim().trim_matches('"');
        if name.is_empty() {
            continue;
        }
        return Some((name.to_string(), rest));
    }
    None
}

/// CR 205.4a: Capture leading supertype words into `supertypes` and return
/// the rest of the token description. Called before the P/T and again after
/// the color descriptor ("a colorless snow artifact token"), so legendary and
/// snow tokens (Marit Lage, Icy Manalith) carry their supertypes through to
/// `Effect::Token`, which the legend rule (CR 704.5j) needs.
fn strip_token_supertypes<'a>(mut text: &'a str, supertypes: &mut Vec<Supertype>) -> &'a str {
    loop {
        let trimmed = text.trim_start();
        let trimmed_lower = trimmed.to_lowercase();
        let Some((supertype, stripped)) = nom_on_lower(trimmed, &trimmed_lower, |i| {
            alt((
                value(Supertype::Legendary, tag("legendary ")),
                value(Supertype::Snow, tag("snow ")),
                value(Supertype::Basic, tag("basic ")),
            ))
            .parse(i)
        }) else {
            return trimmed;
        };
        if !supertypes.contains(&supertype) {
            supertypes.push(supertype);
        }
        text = stripped;
    }
}

/// CR 105.1 + CR 105.2: the lowercase "that's all colors" clause that closes a
/// token description (end of text or a following ", where X is ..."). Shared
/// by the all-colors strip and the token-name terminator, so a late name
/// ("named Reliquary Dragon that's all colors") ends before the clause.
fn token_all_colors_clause(i: &str) -> OracleResult<'_, ()> {
    let (i, _) = alt((tag("that's"), tag("that is"), tag("thats"), tag("that are"))).parse(i)?;
    let (i, _) = value((), tag(" all colors")).parse(i)?;
    let (i, _) = alt((value((), nom::combinator::eof), value((), tag(", where ")))).parse(i)?;
    Ok((i, ()))
}

/// Strip a trailing "that's all colors" color clause from a token suffix.
///
/// CR 105.1 + CR 105.2: a token that is "all colors" is each of the five
/// WUBRG colors. The clause appears as a relative-pronoun suffix on the token
/// description (e.g. Mechtitan Core's "... and haste that's all colors" or a
/// bare "... token that's all colors"), so it is detected by scanning word
/// boundaries for the relative-pronoun variants followed by "all colors".
/// Returns the suffix with the clause removed and a flag indicating whether it
/// was present, so the caller can both set the five colors and keep the
/// preceding keyword list intact.
///
/// Building block for the whole class of "create <token> ... that's all colors"
/// effects, not just Mechtitan Core.
fn strip_token_all_colors_suffix(text: &str) -> (&str, bool) {
    let lower = text.to_lowercase();
    if token_all_colors_clause(&lower).is_ok() {
        return ("", true);
    }

    for (pos, ch) in text.char_indices() {
        if ch != ' ' {
            continue;
        }
        let candidate = &text[pos + ch.len_utf8()..];
        let candidate_lower = candidate.to_lowercase();
        if token_all_colors_clause(&candidate_lower).is_ok() {
            return (text[..pos].trim_end(), true);
        }
    }

    (text, false)
}

/// Read one token colour list — the five CR 105.1 colour words joined by the
/// separators of `token_color_list_separator` — from the start of `text`,
/// returning the colours in printed order and the text after the list.
///
/// CR 111.3: the creating ability defines the token's characteristics, and its
/// colours are one of them, so both surfaces that name them share this reader:
/// the leading descriptor form ("a red, green, and white Sand Warrior creature
/// token") and the relative-pronoun suffix (`strip_token_color_suffix`). One
/// grammar, so a list shape learned on one surface is read on the other.
fn take_token_color_list(mut text: &str) -> (Vec<ManaColor>, &str) {
    let mut colors = Vec::new();

    loop {
        let trimmed = text.trim_start();
        let Some((color, rest)) = strip_color_word(trimmed) else {
            break;
        };
        if let Some(color) = color {
            colors.push(color);
        }
        text = rest;

        let trimmed = text.trim_start();
        let trimmed_lower = trimmed.to_lowercase();
        if let Some((_, rest)) = nom_on_lower(trimmed, &trimmed_lower, token_color_list_separator) {
            text = rest;
            continue;
        }
        break;
    }

    (colors, text.trim_start())
}

/// The leading-descriptor surface of `take_token_color_list` ("a red, green, and
/// white Sand Warrior creature token").
fn parse_token_color_prefix(text: &str) -> (Vec<ManaColor>, &str) {
    take_token_color_list(text)
}

/// CR 111.3: the relative-pronoun colour clause of a token description —
/// "that's red, green, and white" / "that are …" — is one surface on which the
/// creating ability defines the token's characteristics. The pronoun is the
/// same relative clause `token_all_colors_clause` reads for "that's all
/// colors", and the list after it is read by `take_token_color_list` (the five
/// CR 105.1 colour words), so both colour surfaces speak one grammar.
///
/// The clause must close the description (end of input, or a printed full stop).
/// That terminator is a parser convention, not a rule: a colour list followed by
/// more prose ("… that are red, green, and white at the beginning of your next
/// upkeep") is a different clause and is left for its own parser.
fn token_color_suffix_clause(i: &str) -> OracleResult<'_, Vec<ManaColor>> {
    let (i, _) = alt((tag("that's"), tag("that is"), tag("thats"), tag("that are"))).parse(i)?;
    let (i, _) = tag(" ").parse(i)?;
    let (colors, i) = take_token_color_list(i);
    if colors.is_empty() {
        return Err(oracle_err(i));
    }
    let (i, _) = opt(tag(".")).parse(i)?;
    if !i.is_empty() {
        return Err(oracle_err(i));
    }
    Ok((i, colors))
}

/// Strip a relative-pronoun colour clause from a token description and return
/// the colours it named. Mirrors `strip_token_all_colors_suffix`: the clause may
/// open the suffix (Godsire's "Beast creature token that's red, green, and
/// white") or trail a keyword clause ("… with flying that's red, green, and
/// white").
fn strip_token_color_suffix(text: &str) -> (&str, Vec<ManaColor>) {
    let trimmed = text.trim_start();
    // The shared scanner owns the word-boundary traversal and returns an offset
    // that indexes `trimmed`, so the caller splits the original text instead of
    // re-implementing the cursor. The clause needs a case-folded view and
    // `to_lowercase()` can change byte lengths, so each candidate is folded on
    // its own; the clause is all-consuming, which is why the remainder it
    // returns is always empty.
    let Some((offset, colors, _)) = nom_primitives::scan_at_word_boundaries_with_offset(
        trimmed,
        |candidate| -> OracleResult<'_, Vec<ManaColor>> {
            match token_color_suffix_clause(&candidate.to_lowercase()) {
                Ok((_, colors)) => Ok((&candidate[candidate.len()..], colors)),
                Err(_) => Err(oracle_err(candidate)),
            }
        },
    ) else {
        return (text, Vec::new());
    };

    (trimmed[..offset].trim_end(), colors)
}

/// The separators of a token's colour list. CR 105.1 supplies the colour
/// vocabulary (the five named colours) but says nothing about punctuation; the
/// list surface — "red, green, and white" (Oxford comma), "red, green" (bare
/// comma list), "green and white" (plain conjunction) — is an Oracle-text
/// convention this parser reads.
///
/// The conjunction leg of the Oxford form must be consumed with its comma, and
/// the longest alternative is tried first, or `", and "` is read as `", "` and
/// leaves a stranded "and" for the type-line reader.
fn token_color_list_separator(i: &str) -> OracleResult<'_, ()> {
    alt((
        value((), tag(", and ")),
        // The separator input is left-trimmed (`take_token_color_list` trims
        // before matching), so an arm opening with a space can never match:
        // the plain conjunction is `"and "`, and `", and "` above is what
        // rescues the Oxford form.
        value((), tag("and ")),
        value((), tag(", ")),
    ))
    .parse(i)
}

/// Strip a lowercase color word from the start of text, returning the parsed
/// color and remainder.
///
/// Delegates to `nom_primitives::parse_color` for the five MTG colors, with a
/// manual "colorless" check (which maps to `None` since it's not a `ManaColor`).
/// Note: only matches lowercase color words (matching the original behavior)
/// since token descriptions preserve Oracle casing.
fn strip_color_word(text: &str) -> Option<(Option<ManaColor>, &str)> {
    // "colorless" is not a ManaColor -- handle before delegating to nom
    let text_lower = text.to_lowercase();
    if let Some((_, rest)) =
        nom_on_lower(text, &text_lower, |i| value((), tag("colorless")).parse(i))
    {
        if is_color_word_boundary(rest) {
            return Some((None, rest.trim_start()));
        }
    }
    // Delegate the five named colors to nom combinator.
    // nom's parse_color expects lowercase, and we match only lowercase here
    // (Oracle text preserves original casing in token descriptions).
    if let Ok((rest, color)) = nom_primitives::parse_color.parse(text) {
        if is_color_word_boundary(rest) {
            return Some((Some(color), rest.trim_start()));
        }
    }
    None
}

/// A colour word ends at end of input, whitespace, or a comma. CR 105.1 gives
/// the colour vocabulary, not the boundary; the boundary mechanics here are a
/// parser convention. The comma is a list separator ("red, green, and white"),
/// so refusing it would reject the whole list before the separator can be read —
/// the first word of every multi-colour token description is comma-terminated.
fn is_color_word_boundary(rest: &str) -> bool {
    rest.is_empty() || rest.starts_with(char::is_whitespace) || rest.starts_with(',')
}

fn split_token_head(text: &str) -> Option<(&str, &str)> {
    let lower = text.to_lowercase();
    let pos = lower.find(" token")?;
    let head = text[..pos].trim();
    let mut suffix = &text[pos + " token".len()..];
    // Strip plural 's' suffix
    if suffix.starts_with('s') {
        suffix = &suffix[1..];
    }
    if head.is_empty() {
        return None;
    }
    Some((head, suffix.trim()))
}

/// Parse the text of a token `named <name>` clause without consuming the
/// clause terminator.
///
/// CR 111.4: A token-creating effect sets its name, so a late name clause must
/// override the descriptor-derived fallback while leaving the remaining token
/// characteristics available to their existing parsers.
fn parse_token_name_comma_clause(input: &str) -> OracleResult<'_, ()> {
    preceded(tag(", "), value((), tag("where "))).parse(input)
}

fn parse_token_name_terminator(input: &str) -> OracleResult<'_, ()> {
    alt((
        value((), tag(" with ")),
        value((), tag(" attached ")),
        // A comma belongs to a token name unless it introduces a distinct
        // token clause. For example, `Osgood, Operation Double` is a complete
        // supported token name, while `, where X is …` remains a suffix.
        value((), parse_token_name_comma_clause),
        // CR 111.4 + CR 105.2: "named Reliquary Dragon that's all colors" —
        // the color clause closes the descriptor, not the name.
        value((), preceded(tag(" "), token_all_colors_clause)),
        value((), tag(".")),
        value((), eof),
    ))
    .parse(input)
}

fn parse_token_name_text(input: &str) -> OracleResult<'_, &str> {
    recognize(many_till(anychar, peek(parse_token_name_terminator))).parse(input)
}

/// CR 111.4: a token-creating effect sets its token's name when it specifies
/// one, so this late clause overrides the descriptor-derived fallback.
///
/// Parse the late token-name form after the token's own keyword clause.
///
/// `named` also occurs in count filters and follow-up instructions, so the
/// late form must begin at `with <keyword list>` rather than scanning every
/// word-boundary `named` occurrence in the token suffix.
fn parse_late_token_name_clause(input: &str) -> OracleResult<'_, &str> {
    let (input, _) = tag("with ").parse(input)?;
    let (input, _keywords) = verify(
        recognize(many_till(anychar, peek(tag(" named ")))),
        |keywords: &&str| parse_complete_token_keyword_list(keywords).is_some(),
    )
    .parse(input)?;
    let (input, _) = tag(" named ").parse(input)?;
    parse_token_name_text(input)
}

fn parse_token_name_clause(text: &str) -> (Option<String>, Cow<'_, str>) {
    let trimmed = text.trim_start();
    let trimmed_lower = trimmed.to_lowercase();

    // Preserve the long-supported leading form (`token named <name> with …`).
    if let Some((_, after_named)) = nom_on_lower(trimmed, &trimmed_lower, |i| {
        value((), tag("named ")).parse(i)
    }) {
        let after_named_lower = after_named.to_lowercase();
        if let Ok((lower_rest, _)) = parse_token_name_text(&after_named_lower) {
            let name_end = after_named_lower.len() - lower_rest.len();
            let name = after_named[..name_end].trim().trim_matches('"');
            let suffix = &after_named[name_end..];
            return if name.is_empty() {
                (None, Cow::Borrowed(suffix.trim_start()))
            } else {
                (Some(name.to_string()), Cow::Borrowed(suffix.trim_start()))
            };
        }
    }

    // `scan_preceded` only visits word boundaries. Mask quoted static abilities
    // first so their prose cannot supply a token name; the ASCII lowercase view
    // and mask both preserve byte offsets into `trimmed`.
    let ascii_lower = trimmed.to_ascii_lowercase();
    let masked_lower = nom_primitives::mask_double_quoted_spans_preserving_len(&ascii_lower);
    let Some((_before, lower_name, lower_rest)) =
        nom_primitives::scan_preceded(&masked_lower, parse_late_token_name_clause)
    else {
        return (None, Cow::Borrowed(trimmed));
    };

    let name_end = masked_lower.len() - lower_rest.len();
    let name_start = name_end - lower_name.len();
    let name = trimmed[name_start..name_end].trim().trim_matches('"');
    if name.is_empty() {
        return (None, Cow::Borrowed(trimmed));
    }

    // Retain `with <keywords>` as part of the token suffix.  The late-name
    // parser consumes it only to prove that this `named` belongs to the token
    // descriptor; keyword extraction still needs that same clause below.  The
    // matched grammar guarantees the seven bytes immediately before the name
    // are exactly `" named "`.
    let late_name_marker_start = name_start - " named ".len();
    let mut suffix = String::with_capacity(trimmed.len() - (name_end - late_name_marker_start));
    suffix.push_str(&trimmed[..late_name_marker_start]);
    suffix.push_str(&trimmed[name_end..]);
    (
        Some(name.to_string()),
        Cow::Owned(suffix.trim().to_string()),
    )
}

/// Extract quoted static abilities from token suffix text.
///
/// Handles patterns like:
/// - `and "This token can't block."` → `[StaticDefinition::new(StaticMode::CantBlock)]`
/// - `and "This creature can't block."` → same
/// - `with 'This token gets +1/+1 for each artifact you control.'` → continuous
///   `BoostByCount`-style modifications.
///
/// Double-quoted spans are unambiguous and parsed greedily. Single-quoted spans
/// only appear when the token-creation effect is itself nested inside a
/// double-quoted activated ability ("This Saga gains \"…create a token with
/// 'X.'\""). They are extracted only via a structurally-anchored single pass:
/// the opening `'` must follow a phrase boundary (`with `, `and `, `or `, or
/// `, `) and the closing `'` is the last `'` in the text. This pairing rule
/// guarantees that any `'` inside the span (apostrophes from "can't" /
/// possessives) is never mistaken for the close quote.
///
/// Returns `None` when a quoted body is refused by [`push_parsed_statics`]
/// (CR 201.5a: a granter reference that cannot bind to the object it names),
/// so the token clause does not lower.
fn extract_token_static_abilities(text: &str, token_name: &str) -> Option<Vec<StaticDefinition>> {
    let mut statics = Vec::new();

    // Pass 1: double-quoted abilities — unambiguous delimiters.
    let mut pos = 0;
    while pos < text.len() {
        let Some(start) = text[pos..].find('"') else {
            break;
        };
        let abs_start = pos + start + '"'.len_utf8();
        let Some(end) = text[abs_start..].find('"') else {
            break;
        };
        let quoted = &text[abs_start..abs_start + end];
        push_parsed_statics(quoted.trim(), token_name, &mut statics)?;
        pos = abs_start + end + '"'.len_utf8();
    }

    // Pass 2: single-quoted abilities (nested inside a double-quoted
    // activated ability). Skipped when double-quoted spans were found —
    // Oracle text never mixes both delimiters at the same nesting level.
    if statics.is_empty() {
        if let Some(span) = find_anchored_single_quoted_span(text) {
            push_parsed_statics(span.trim(), token_name, &mut statics)?;
        }
    }

    // Pass 3: unquoted Equip grants in the token "with …" suffix (CR 702.6a).
    // U.S.Agent, John Walker's Sturdy Shield: `with "Equipped creature gets
    // +1/+2" and equip {2}` — the equip clause is a sibling of the quoted
    // static, not inside it. Nahiri's "It has … and equip {0}" path folds a
    // GenericEffect sibling instead; inline token descriptions need this pass.
    append_unquoted_equip_grants(text, &mut statics);

    Some(statics)
}

/// CR 702.6a: Scan the token "with …" suffix for standalone Equip activated
/// abilities (`equip {cost}`) that sit *outside* double-quoted granted text,
/// and append `GrantAbility(Attach SelfRef → creature)` statics.
///
/// Quote-aware masking reuses [`nom_primitives::strip_double_quoted_spans`];
/// keyword location is a word-boundary scan over `tag("equip")` plus the shared
/// [`super::super::oracle::try_parse_equip`] semantic parser (same authority as
/// Priority-3 / quoted keyword-grant paths). No hand-rolled byte-index scanner.
fn append_unquoted_equip_grants(text: &str, out: &mut Vec<StaticDefinition>) {
    let unquoted = nom_primitives::strip_double_quoted_spans(text);
    // ASCII fold keeps byte lengths aligned with `unquoted` for clause remapping.
    let lower = unquoted.to_ascii_lowercase();
    let mut remaining_lower = lower.as_str();
    let mut remaining_orig = unquoted.as_ref();

    while let Some((before, clause_lower, rest_lower)) =
        nom_primitives::scan_preceded(remaining_lower, recognize_equip_clause)
    {
        let start = before.len();
        let clause_orig = remaining_orig
            .get(start..start + clause_lower.len())
            .unwrap_or(clause_lower)
            .trim();
        if let Some(ability) = super::super::oracle::try_parse_equip_lowered(clause_orig) {
            out.push(
                StaticDefinition::continuous()
                    .affected(TargetFilter::SelfRef)
                    .modifications(vec![ContinuousModification::GrantAbility {
                        definition: Box::new(ability),
                    }]),
            );
        }
        let consumed = remaining_lower.len() - rest_lower.len();
        remaining_orig = remaining_orig.get(consumed..).unwrap_or("");
        remaining_lower = rest_lower;
    }
}

/// Recognize an `equip …` clause at the start of already-lowercased `input`.
///
/// Consumes through a terminating `.` when present. Validation (word-boundary
/// vs "equipment"/"equipped", cost shape) is deferred to [`try_parse_equip`] —
/// a failed semantic parse rejects this combinator so
/// [`nom_primitives::scan_preceded`] advances to the next word boundary rather
/// than swallowing a later real Equip.
fn recognize_equip_clause(input: &str) -> OracleResult<'_, &str> {
    let (_, _) = tag("equip").parse(input)?;
    let (rest, clause) = match take_until::<_, _, OracleError<'_>>(".").parse(input) {
        Ok((at_dot, clause)) => {
            let (rest, _) = tag(".").parse(at_dot)?;
            (rest, clause)
        }
        Err(_) => ("", input),
    };
    if super::super::oracle::try_parse_equip(clause.trim()).is_none() {
        return Err(nom::Err::Error(OracleError::new(
            input,
            nom::error::ErrorKind::Verify,
        )));
    }
    Ok((rest, clause))
}

/// Parse one quoted token body into its statics — the third display/typed entry
/// point into the CR 201.5a granter-reference machinery, after
/// `parser::oracle::parse_oracle_text` and
/// `game::effects::token::catalog_rules_text_abilities`.
///
/// CR 111.3 + CR 111.4: the creating effect defines the token's text and name.
/// The body is un-nested one quote level (the emblem/boon convention), then the
/// token's printed name is masked: inside a nested grant, the token's name names
/// the token as that grant's source (CR 201.5a), so it lowers to
/// `TargetFilter::GrantingObject` and is bound to the token at layer 6.
///
/// Returns `None` (the token clause does not lower) when a granter reference
/// cannot bind to the object it names: the masker refused a token-name position
/// (it would read the host); a creator-name reference reached a grant to another
/// object (layer 6 would bind it to the token); or a token-name reference reached
/// a token static's own fields or a grant made by the token's own text (the
/// creation stamp would bind it to the creator).
fn push_parsed_statics(
    ability_text: &str,
    token_name: &str,
    out: &mut Vec<StaticDefinition>,
) -> Option<()> {
    // CR 111.3: un-nest the token's own text one quote level (emblem/boon convention).
    let promoted = promote_nested_ability_quotes(ability_text);
    // CR 201.5a: markers already present come from the card pass — the creator frame.
    let creator_refs = granting_self_reference_count(&promoted);
    let (static_text, token_refs) = if token_name.is_empty() {
        (promoted, 0)
    } else {
        let (normalized, refused) = normalize_card_name_refs_reporting(&promoted, token_name);
        // CR 201.5a: a refused token-name position would read the host.
        if !refused.is_empty() {
            return None;
        }
        let token_refs = granting_self_reference_count(&normalized).saturating_sub(creator_refs);
        (normalized, token_refs)
    };
    let static_text = strip_enclosing_sentence_comma(&static_text);
    let mut defs = parse_static_line_multi(static_text);
    if defs.is_empty() {
        let modifications = classify_quoted_inner(static_text);
        if !modifications.is_empty() {
            defs.push(
                StaticDefinition::continuous()
                    .affected(TargetFilter::SelfRef)
                    .modifications(modifications),
            );
        }
    }
    // CR 201.5a: a creator reference in a grant to another object would bind to the
    // token at layer 6, not to the creator it names.
    if creator_refs > 0
        && defs
            .iter()
            .any(|d| !token_static_grants_to_itself(d) && nested_definitions_name_granter(d))
    {
        return None;
    }
    // CR 111.3 + CR 201.5a: a token-name reference in a token static's own fields, or in a
    // grant made by the token's own text, would be bound to the creator at creation, not
    // to the token it names. An own field cannot tell a token marker from a creator one.
    if token_refs > 0
        && defs.iter().any(|d| {
            own_fields_name_granter(d)
                || d.modifications
                    .iter()
                    .filter_map(token_static_creator_grant)
                    .any(own_fields_name_granter)
                || (token_static_grants_to_itself(d) && nested_definitions_name_granter(d))
        })
    {
        return None;
    }
    // CR 201.5a display: render token-frame references with the token's printed
    // name before the card-level net renders any marker with the creator's name.
    if token_refs > 0 {
        for def in &mut defs {
            crate::parser::oracle::render_static_descriptions(def, token_name);
        }
    }
    out.extend(defs);
    Some(())
}

/// Locate a single-quoted ability span in `text`, returning the content
/// between the open and close quotes (exclusive).
///
/// Anchoring rules (both must hold):
///   - The opening `'` must immediately follow one of the phrase boundaries
///     `with `, `and `, `or `, `, ` — at the start of `text` or preceded by
///     whitespace (so apostrophes embedded in possessives like "creature's"
///     cannot pose as opening quotes).
///   - The closing `'` is the last `'` in `text` (so any internal apostrophe
///     from contractions or possessives is treated as content, not delimiter).
pub(crate) fn find_anchored_single_quoted_span(text: &str) -> Option<&str> {
    let close = text.rfind('\'')?;
    let prefix = &text[..close];

    // Phrase anchors paired (start-of-text form, mid-text form). The mid-text
    // form requires a leading space; the start form does not.
    const ANCHORS: &[(&str, &str)] = &[
        ("with '", " with '"),
        ("and '", " and '"),
        ("or '", " or '"),
        (", '", ", '"),
    ];
    let mut earliest: Option<usize> = None;
    for &(start_anchor, mid_anchor) in ANCHORS {
        if prefix.starts_with(start_anchor) {
            let open = start_anchor.len();
            earliest = Some(earliest.map_or(open, |prev| prev.min(open)));
        }
        if let Some(pos) = prefix.find(mid_anchor) {
            let open = pos + mid_anchor.len();
            earliest = Some(earliest.map_or(open, |prev| prev.min(open)));
        }
    }

    let open = earliest?;
    if close <= open {
        return None;
    }
    Some(&text[open..close])
}

fn extract_token_where_x_expression(text: &str) -> Option<String> {
    let lower = text.to_lowercase();
    let tp = TextPair::new(text, &lower);
    // The X-expression is a single sentence terminated by the next period.
    // `trim_end_matches('.')` only strips the tail period, which lets trailing
    // sentences ("It gains haste until end of turn.") leak into the extracted
    // expression and poison downstream quantity parsing. Terminate at the
    // first period via `take_until(".")`, falling back to `rest` when the
    // expression has no trailing period.
    let after = tp.strip_after("where x is ")?.original.trim();
    let (_, x_expr) = alt((
        take_until::<_, _, OracleError<'_>>("."),
        rest::<_, OracleError<'_>>,
    ))
    .parse(after)
    .ok()?;
    Some(x_expr.trim().to_string())
}

/// CR 109.4: In a token effect's `for each` clause, a "their <zone>"
/// possessive binds to the player creating the token. The parsed ObjectCount
/// filter comes back with `controller: None` (parse_zone_qual maps "their " to
/// a scope-less `OtherPoss`); stamp `ScopedPlayer` so a per-player "each player
/// creates …" iteration counts each player's OWN zone, not all zones combined.
/// When only the controller creates the token, `ScopedPlayer` falls back to
/// the ability controller at runtime — rules-correct in both cases.
///
/// Called from `try_parse_for_each_effect`'s Token arm in `mod.rs`, which is
/// the single site that lowers "create … token … for each <clause>" to an
/// `Effect::Token` with a dynamic `count`.
pub(super) fn scope_token_for_each_to_iterating_player(expr: QuantityExpr) -> QuantityExpr {
    fn fix_filter(filter: TargetFilter) -> TargetFilter {
        match filter {
            TargetFilter::Typed(tf)
                if tf.controller.is_none()
                    && tf.properties.iter().any(
                        |p| matches!(p, FilterProp::InZone { zone } if *zone != Zone::Battlefield),
                    ) =>
            {
                // `TypedFilter::controller` is `pub`; call it directly. The
                // `None`-guard must live here, so do NOT route through the
                // module-private `inject_controller` (it stamps
                // unconditionally). A filter that already carries a
                // controller, or whose zone is the battlefield, is untouched.
                TargetFilter::Typed(tf.controller(ControllerRef::ScopedPlayer))
            }
            other => other,
        }
    }
    match expr {
        QuantityExpr::Ref {
            qty: QuantityRef::ObjectCount { filter },
        } => QuantityExpr::Ref {
            qty: QuantityRef::ObjectCount {
                filter: fix_filter(filter),
            },
        },
        QuantityExpr::Sum { exprs } => QuantityExpr::Sum {
            exprs: exprs
                .into_iter()
                .map(scope_token_for_each_to_iterating_player)
                .collect(),
        },
        QuantityExpr::Max { exprs } => QuantityExpr::Max {
            exprs: exprs
                .into_iter()
                .map(scope_token_for_each_to_iterating_player)
                .collect(),
        },
        other => other,
    }
}

fn extract_token_pt_expression(text: &str) -> Option<String> {
    let lower = text.to_lowercase();
    // SCAN (not anchor) to the "power and toughness" P/T marker anywhere in the
    // token suffix, then accept an optional "are "/"is " copula and the shared
    // "each equal to " tail. `take_until` discards any leading "base " for free,
    // so the combinator subsumes the two prior literals ("… are/is each equal
    // to") AND Skullspore's copula-less "base power and toughness each equal to"
    // — without an anchored `opt(tag("base "))` that would only match at position
    // 0 and silently regress every existing mid-suffix P/T token to 0/0.
    let (_, after) = nom_on_lower(text, &lower, |i| {
        let (i, _) = take_until::<_, _, OracleError<'_>>("power and toughness").parse(i)?;
        let (i, _) = tag("power and toughness ").parse(i)?;
        let (i, _) = opt(alt((tag("are "), tag("is ")))).parse(i)?;
        let (i, _) = tag("each equal to ").parse(i)?;
        Ok((i, ()))
    })?;
    Some(
        after
            .trim()
            .trim_matches('"')
            .trim_end_matches('.')
            .to_string(),
    )
}

fn parse_token_identity(
    descriptor: &str,
    source_name: Option<&str>,
) -> Option<(String, Vec<String>)> {
    parse_token_identity_with_default_type(descriptor, source_name, None)
}

fn parse_token_identity_with_default_type(
    descriptor: &str,
    source_name: Option<&str>,
    default_core_type: Option<&str>,
) -> Option<(String, Vec<String>)> {
    let mut core_types = Vec::new();
    let mut subtypes = Vec::new();

    for word in descriptor.split_whitespace() {
        match word.to_lowercase().as_str() {
            "artifact" => push_unique_string(&mut core_types, "Artifact"),
            "creature" => push_unique_string(&mut core_types, "Creature"),
            "enchantment" => push_unique_string(&mut core_types, "Enchantment"),
            "land" => push_unique_string(&mut core_types, "Land"),
            // CR 205.4a: supertypes are captured by `strip_token_supertypes`
            // before the descriptor; never mistake one for a subtype.
            "snow" | "legendary" | "basic" => {}
            _ => subtypes.push(title_case_word(word)),
        }
    }

    if core_types.is_empty() {
        if let Some(default_core_type) = default_core_type {
            push_unique_string(&mut core_types, default_core_type);
        } else {
            return known_named_token_identity(descriptor, source_name);
        }
    }

    let name = if subtypes.is_empty() {
        "Token".to_string()
    } else {
        subtypes.join(" ")
    };

    let mut types = core_types;
    for subtype in subtypes {
        push_unique_string(&mut types, subtype);
    }

    Some((name, types))
}

fn known_named_token_identity(
    descriptor: &str,
    source_name: Option<&str>,
) -> Option<(String, Vec<String>)> {
    let lower = descriptor.trim().to_lowercase();

    // CR 303.7: Role tokens are Enchantment -- Aura Role tokens.
    if let Some(identity) = known_role_token_identity(&lower) {
        return Some(identity);
    }

    let name = match lower.as_str() {
        "treasure" => "Treasure",
        "food" => "Food",
        "clue" => "Clue",
        "blood" => "Blood",
        "map" => "Map",
        "powerstone" => "Powerstone",
        "junk" => "Junk",
        "gold" => "Gold",
        "lander" => "Lander",
        "mutagen" => "Mutagen",
        // CR 111.4: Any other named token (Vibranium, Mutavault, …) whose
        // identity is catalogued in the predefined-token registry resolves to
        // that catalog body. This generalizes the hardcoded predefined-subtype
        // list above to the entire registry-defined named-token class instead
        // of an allowlist that drops every uncatalogued name to Unimplemented.
        // The simple-artifact predefined subtypes above are kept inline so
        // their canonical name/type-line is independent of catalog presence.
        _ => return known_registry_token_identity(descriptor, source_name),
    };

    Some((
        name.to_string(),
        vec!["Artifact".to_string(), name.to_string()],
    ))
}

/// CR 111.4 + CR 111.1 + CR 111.11: Resolve a named token's `(name, type strings)`
/// from the predefined-token registry (`known-tokens.toml`). The returned name
/// is the Oracle descriptor trimmed of surrounding whitespace — the CR 111.11
/// card name the effect named — not the catalog `display_name` (which carries
/// MTGJSON's trailing `" Token"` suffix on some rows, e.g. `"Gingerbrute Token"`).
/// Types still come from the catalog body. The type string
/// list follows the parser convention used by [`parse_token_identity`]: core
/// types first (in catalog order), then subtypes. Returns `None` for names not
/// present in the catalog, leaving the token unparsed (Unimplemented) as before.
fn known_registry_token_identity(
    descriptor: &str,
    source_name: Option<&str>,
) -> Option<(String, Vec<String>)> {
    let body =
        crate::types::token_presets::known_token_body_by_name_for_source(descriptor, source_name)?;
    let mut types: Vec<String> = body
        .core_types
        .iter()
        .map(|core| core.to_string())
        .collect();
    for subtype in &body.subtypes {
        push_unique_string(&mut types, subtype);
    }
    Some((descriptor.trim().to_string(), types))
}

/// CR 303.7: Role tokens are predefined Enchantment -- Aura Role tokens with
/// "enchant creature you control". Each Role type grants fixed abilities to the
/// enchanted creature.
fn known_role_token_identity(descriptor: &str) -> Option<(String, Vec<String>)> {
    let name = match descriptor {
        "cursed role" => "Cursed Role",
        "monster role" => "Monster Role",
        "royal role" => "Royal Role",
        "sorcerer role" => "Sorcerer Role",
        "wicked role" => "Wicked Role",
        "young hero role" => "Young Hero Role",
        "virtuous role" => "Virtuous Role",
        "huntsman role" => "Huntsman Role",
        "chef role" => "Chef Role",
        "questing role" => "Questing Role",
        _ => return None,
    };

    Some((
        name.to_string(),
        vec![
            "Enchantment".to_string(),
            "Aura".to_string(),
            "Role".to_string(),
        ],
    ))
}

/// Strip trailing dynamic/attachment clauses from a token "with …" keyword phrase.
///
/// CR 111.3 + CR 702.122a: the keyword list is the text OUTSIDE every quoted span
/// ("with flying, "This creature gets ...," and crew 2" keeps `flying` and `crew 2`);
/// quoted abilities are parsed separately as token static/granted abilities. Quote
/// masking is [`nom_primitives::strip_double_quoted_spans`], which passes an
/// unterminated quote through unchanged.
fn strip_token_keyword_clause_suffixes(text: &str) -> String {
    let outside = nom_primitives::strip_double_quoted_spans(text);
    let mut clause: &str = &outside;
    for marker in [" where ", " equal to ", " attached ", " named "] {
        clause = truncate_token_keyword_clause_before(clause, marker);
    }
    clause.to_string()
}

/// Strip a token keyword clause at the first `marker` (e.g. `" equal to "`).
fn truncate_token_keyword_clause_before<'a>(text: &'a str, marker: &str) -> &'a str {
    let lower = text.to_ascii_lowercase();
    let head_len = match take_until::<_, _, nom::error::Error<&str>>(marker).parse(&lower) {
        Ok((rest, _)) => lower.len() - rest.len(),
        Err(_) => return text,
    };
    &text[..head_len]
}

pub(super) fn parse_token_keyword_clause(text: &str) -> Vec<Keyword> {
    let trimmed = text.trim_start();
    let trimmed_lower = trimmed.to_lowercase();
    let Some((_, after_with)) = nom_on_lower(trimmed, &trimmed_lower, |i| {
        value((), tag("with ")).parse(i)
    }) else {
        return Vec::new();
    };

    let stripped = strip_token_keyword_clause_suffixes(after_with);
    let raw_clause = stripped
        .trim()
        .trim_end_matches(&['.', ','][..])
        .trim_end_matches(" and")
        .trim_end_matches(&['.', ','][..])
        .trim();

    parse_token_keyword_list(raw_clause)
}

/// Parse the keyword list that defines a token's inline characteristics.
///
/// This is shared with the card-name normalizer so its literal-name masking
/// recognizes exactly the same late `with <keywords> named <name>` grammar as
/// token parsing does.
pub(crate) fn parse_token_keyword_list(raw_clause: &str) -> Vec<Keyword> {
    split_token_keyword_list(raw_clause)
        .into_iter()
        .filter_map(map_token_keyword)
        .collect()
}

/// Parse a token keyword list only when every nonempty fragment is a keyword.
///
/// Token suffix extraction intentionally retains recognized keywords around
/// other defining clauses. Late `with <keywords> named <name>` grammar, on the
/// other hand, must prove the whole intervening clause is a keyword list before
/// it can rebind the token name or mask a literal name during normalization.
pub(crate) fn parse_complete_token_keyword_list(raw_clause: &str) -> Option<Vec<Keyword>> {
    let fragments = split_token_keyword_list(raw_clause);
    if fragments.is_empty() {
        return None;
    }
    fragments.into_iter().map(map_token_keyword).collect()
}

pub(super) fn split_token_keyword_list(text: &str) -> Vec<&str> {
    text.split(", and ")
        .flat_map(|chunk| chunk.split(" and "))
        .flat_map(|sub| sub.split(", "))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect()
}

pub(super) fn map_token_keyword(text: &str) -> Option<Keyword> {
    // "all creature types" is a type grant, never the Changeling keyword
    // (CR 205.3m + CR 613.1d); animation lists classify it through
    // `classify_animation_grant`.
    let trimmed = text.trim();
    match super::super::oracle_keyword::parse_oracle_keyword_from_str(trimmed) {
        Some(Keyword::Unknown(_)) => {
            super::super::oracle_keyword::parse_granted_keyword_fragment(&trimmed.to_lowercase())
        }
        keyword => keyword,
    }
}

pub(super) fn title_case_word(word: &str) -> String {
    let mut chars = word.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

pub(super) fn push_unique_string(values: &mut Vec<String>, value: impl Into<String> + AsRef<str>) {
    if !values.iter().any(|existing| existing == value.as_ref()) {
        values.push(value.into());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::oracle_target::parse_target;
    use crate::types::ability::{
        ObjectScope, PlayerFilter, QuantityExpr, QuantityRef, RoundingMode, TypeFilter,
    };
    use crate::types::card_type::CoreType;

    #[test]
    fn extract_token_pt_expression_covers_base_and_are_is_copula_classes() {
        // Gap A regression guard (scan-not-anchor). `extract_token_pt_expression`
        // receives the FULL token suffix, so the "power and toughness … each equal
        // to" marker is MID-suffix. The combinator must SCAN to it, not anchor at
        // position 0. Each input is a full suffix; each asserts the trailing
        // expression string (non-vacuous — a bare `is_some` would pass while the
        // anchored mis-implementation regressed the existing tokens to 0/0).
        let cases = [
            // NEW: "base " prefix, no copula (The Skullspore Nexus). Reverting the
            // scan to the original two literals makes this return None.
            (
                "green Fungus Dinosaur creature token with base power and toughness each equal to the total power of those creatures",
                "the total power of those creatures",
            ),
            // EXISTING "are" copula, mid-suffix. Reverting the scan to an anchored
            // `tag("power and toughness ")` at pos 0 makes this return None.
            (
                "0/0 green Ooze creature token with power and toughness are each equal to the number of creatures you control",
                "the number of creatures you control",
            ),
            // EXISTING "is" copula, mid-suffix.
            (
                "green Plant creature token with power and toughness is each equal to your life total",
                "your life total",
            ),
        ];
        for (suffix, expected) in cases {
            assert_eq!(
                extract_token_pt_expression(suffix).as_deref(),
                Some(expected),
                "full-suffix P/T marker must be scanned, not anchored: {suffix:?}"
            );
        }
    }

    #[test]
    fn skullspore_token_lowers_to_triggering_batch_dynamic_pt() {
        // Gap A + Gap B composed. The Skullspore Nexus create clause (verbatim)
        // must lower to a dynamic-P/T token whose base P/T reads the triggering
        // batch's total power. Baseline: `Effect::Unimplemented` (measured).
        use crate::types::ability::{AggregateFunction, ObjectProperty};
        let txt = "Create a green Fungus Dinosaur creature token with base power and toughness each equal to the total power of those creatures.";
        let effect = try_parse_token(&txt.to_lowercase(), txt, &mut ParseContext::default())
            .expect("Skullspore token must parse (was Unimplemented)");
        let Effect::Token {
            power,
            toughness,
            types,
            colors,
            count,
            ..
        } = effect
        else {
            panic!("expected Effect::Token, got {effect:?}");
        };
        let expected_pt = PtValue::Quantity(QuantityExpr::Ref {
            qty: QuantityRef::PropertyAggregate(
                crate::types::ability::PropertyAggregate::new(
                    AggregateFunction::Sum,
                    ObjectProperty::Power,
                    crate::types::ability::CardTypeSetSource::TrackedSet {
                        set: crate::types::ability::TrackedAnaphorSource::TriggeringBatch,
                        caused_by: None,
                        filter: None,
                    },
                )
                .expect("statically valid property aggregate"),
            ),
        });
        assert_eq!(power, expected_pt.clone(), "base power must be batch sum");
        assert_eq!(toughness, expected_pt, "base toughness must be batch sum");
        assert!(types.iter().any(|t| t == "Creature"));
        assert!(
            types.iter().any(|t| t == "Fungus") && types.iter().any(|t| t == "Dinosaur"),
            "subtypes must include Fungus and Dinosaur, got {types:?}"
        );
        assert_eq!(colors, vec![ManaColor::Green]);
        assert_eq!(count, QuantityExpr::Fixed { value: 1 });
    }

    #[test]
    fn bare_x_x_token_pt_lowers_to_cost_x_quantity_shape() {
        let txt = "Create an X/X green Ooze creature token.";
        let effect = try_parse_token(&txt.to_lowercase(), txt, &mut ParseContext::default())
            .expect("expected Token effect");
        let Effect::Token {
            power,
            toughness,
            count,
            types,
            colors,
            ..
        } = effect
        else {
            panic!("expected Effect::Token, got {effect:?}");
        };
        let expected_pt = PtValue::Quantity(QuantityExpr::Ref {
            qty: QuantityRef::Variable {
                name: "X".to_string(),
            },
        });
        assert_eq!(
            power,
            expected_pt.clone(),
            "bare X power must bind to cost X"
        );
        assert_eq!(
            toughness, expected_pt,
            "bare X toughness must bind to cost X"
        );
        assert_eq!(count, QuantityExpr::Fixed { value: 1 });
        assert_eq!(colors, vec![ManaColor::Green]);
        assert!(
            types.iter().any(|t| t == "Creature") && types.iter().any(|t| t == "Ooze"),
            "types must include Creature and Ooze, got {types:?}"
        );
    }

    #[test]
    fn variable_count_and_bare_x_x_token_pt_share_cost_x_shape() {
        let txt = "Create X X/X green Ooze creature tokens.";
        let effect = try_parse_token(&txt.to_lowercase(), txt, &mut ParseContext::default())
            .expect("expected Token effect");
        let Effect::Token {
            power,
            toughness,
            count,
            types,
            ..
        } = effect
        else {
            panic!("expected Effect::Token, got {effect:?}");
        };
        let expected_x = QuantityExpr::Ref {
            qty: QuantityRef::Variable {
                name: "X".to_string(),
            },
        };
        assert_eq!(count, expected_x.clone(), "token count must bind to cost X");
        let expected_pt = PtValue::Quantity(expected_x);
        assert_eq!(
            power,
            expected_pt.clone(),
            "bare X power must bind to cost X"
        );
        assert_eq!(
            toughness, expected_pt,
            "bare X toughness must bind to cost X"
        );
        assert!(
            types.iter().any(|t| t == "Creature") && types.iter().any(|t| t == "Ooze"),
            "types must include Creature and Ooze, got {types:?}"
        );
    }

    #[test]
    fn where_x_token_pt_keeps_explicit_greatest_power_quantity_shape() {
        let txt = "Create an X/X green Ooze creature token, where X is the greatest power among creatures you control.";
        let effect = try_parse_token(&txt.to_lowercase(), txt, &mut ParseContext::default())
            .expect("expected Token effect");
        let Effect::Token {
            power, toughness, ..
        } = effect
        else {
            panic!("expected Effect::Token, got {effect:?}");
        };
        let expected = crate::parser::oracle_quantity::parse_cda_quantity(
            "the greatest power among creatures you control",
        )
        .expect("greatest-power quantity must parse");
        let expected_pt = PtValue::Quantity(expected);
        assert_eq!(
            power,
            expected_pt.clone(),
            "where-X power must keep the explicit greatest-power quantity"
        );
        assert_eq!(
            toughness, expected_pt,
            "where-X toughness must keep the explicit greatest-power quantity"
        );
    }

    #[test]
    fn where_x_token_pt_covers_known_ooze_source_expressions() {
        let cases = [
            (
                "Create an X/X green Ooze creature token, where X is that spell's mana value.",
                QuantityExpr::Ref {
                    qty: QuantityRef::ObjectManaValue {
                        scope: ObjectScope::EventSource,
                    },
                },
            ),
            (
                "Create an X/X green Ooze creature token, where X is the number of +1/+1 counters removed this way.",
                QuantityExpr::Ref {
                    qty: QuantityRef::PreviousEffectAmount {
                        channel: crate::types::ability::DamageChannel::Total,
                        aggregate: crate::types::ability::AggregateFunction::Sum,
                    },
                },
            ),
            (
                "Create an X/X green Ooze creature token, where X is the sacrificed creature's power.",
                QuantityExpr::Ref {
                    qty: QuantityRef::Power {
                        scope: ObjectScope::CostPaidObject, target_slot: crate::types::ability::PowerTargetSlot::Derived,
                    },
                },
            ),
            (
                "Create an X/X green Ooze creature token, where X is this card's power.",
                QuantityExpr::Ref {
                    qty: QuantityRef::Power {
                        scope: ObjectScope::Source, target_slot: crate::types::ability::PowerTargetSlot::Derived,
                    },
                },
            ),
        ];

        for (txt, expected) in cases {
            let effect = try_parse_token(&txt.to_lowercase(), txt, &mut ParseContext::default())
                .unwrap_or_else(|| panic!("expected Token effect for {txt:?}"));
            let Effect::Token {
                power, toughness, ..
            } = effect
            else {
                panic!("expected Effect::Token, got {effect:?}");
            };
            let expected_pt = PtValue::Quantity(expected);
            assert_eq!(
                power,
                expected_pt.clone(),
                "where-X power must bind for {txt:?}"
            );
            assert_eq!(
                toughness, expected_pt,
                "where-X toughness must bind for {txt:?}"
            );
        }
    }

    #[test]
    fn where_x_token_pt_covers_cards_exiled_this_way_aggregate() {
        use crate::types::ability::{AggregateFunction, ObjectProperty};

        let txt = "Create an X/X blue Zombie creature token, where X is the total power of the cards exiled this way.";
        let effect = try_parse_token(&txt.to_lowercase(), txt, &mut ParseContext::default())
            .expect("expected Stitcher Geralf token effect");
        let Effect::Token {
            name,
            power,
            toughness,
            types,
            colors,
            ..
        } = effect
        else {
            panic!("expected Effect::Token, got {effect:?}");
        };
        let expected_pt = PtValue::Quantity(QuantityExpr::Ref {
            qty: QuantityRef::PropertyAggregate(
                crate::types::ability::PropertyAggregate::new(
                    AggregateFunction::Sum,
                    ObjectProperty::Power,
                    crate::types::ability::CardTypeSetSource::TrackedSet {
                        set: crate::types::ability::TrackedAnaphorSource::ChainSet,
                        caused_by: None,
                        filter: None,
                    },
                )
                .expect("statically valid property aggregate"),
            ),
        });
        assert_eq!(name, "Zombie");
        assert!(
            types.iter().any(|t| t == "Creature") && types.iter().any(|t| t == "Zombie"),
            "types must include Creature and Zombie, got {types:?}"
        );
        assert_eq!(colors, vec![ManaColor::Blue]);
        assert_eq!(power, expected_pt.clone());
        assert_eq!(toughness, expected_pt);
    }

    #[test]
    fn occult_epiphany_token_counts_distinct_types_of_discarded() {
        // Occult Epiphany #3307: the token count must be DISTINCT CARD TYPES
        // among the DISCARDED chain members (cause-filtered), NOT TrackedSetSize.
        let txt = "Create a 1/1 white Spirit creature token with flying for each card type among cards discarded this way.";
        let effect = try_parse_token(&txt.to_lowercase(), txt, &mut ParseContext::default())
            .expect("expected Token effect");
        let Effect::Token { count, .. } = effect else {
            panic!("expected Effect::Token, got {effect:?}");
        };
        assert_eq!(
            count,
            QuantityExpr::Ref {
                qty: QuantityRef::DistinctCardTypes {
                    source: crate::types::ability::CardTypeSetSource::TrackedSet {
                        set: crate::types::ability::TrackedAnaphorSource::ChainSet,
                        caused_by: Some(crate::types::ability::ThisWayCause::Discarded),
                        filter: None,
                    },
                },
            },
            "Occult Epiphany must count distinct discarded card types, not TrackedSetSize"
        );
    }

    #[test]
    fn bare_for_each_card_discarded_this_way_keeps_tracked_set_size() {
        // No-regression: a plain "for each card discarded this way" token (member
        // count, NOT distinct types) must still resolve to TrackedSetSize.
        let txt = "Create a 1/1 white Spirit creature token with flying for each card discarded this way.";
        let effect = try_parse_token(&txt.to_lowercase(), txt, &mut ParseContext::default())
            .expect("expected Token effect");
        let Effect::Token { count, .. } = effect else {
            panic!("expected Effect::Token, got {effect:?}");
        };
        assert_eq!(
            count,
            QuantityExpr::Ref {
                qty: QuantityRef::TrackedSetSize,
            },
            "bare 'card discarded this way' must keep TrackedSetSize"
        );
    }

    #[test]
    fn treasure_for_each_opponent_dealt_damage_counts_trigger_players() {
        let txt = "Create a Treasure token for each opponent dealt damage.";
        let effect = try_parse_token(&txt.to_lowercase(), txt, &mut ParseContext::default())
            .expect("expected Malcolm token effect");
        let Effect::Token { name, count, .. } = effect else {
            panic!("expected Effect::Token, got {effect:?}");
        };
        assert_eq!(name, "Treasure");
        assert_eq!(
            count,
            QuantityExpr::Ref {
                qty: QuantityRef::EventContextPlayerCount {
                    filter: PlayerFilter::Opponent,
                },
            },
            "Malcolm must count damaged opponents, not damage amount or tracked objects"
        );
    }

    #[test]
    fn for_each_creature_card_this_way_counts_only_creatures() {
        // #4746 Dread Summons: "For each creature card put into a graveyard this
        // way, you create a … token." The token count must restrict to CREATURE
        // cards moved this way (`FilteredTrackedSetSize`), not every card
        // (`TrackedSetSize`, which would create X tokens for X cards milled).
        let txt = "Create a tapped 2/2 black Zombie creature token for each creature card put into a graveyard this way.";
        let effect = try_parse_token(&txt.to_lowercase(), txt, &mut ParseContext::default())
            .expect("expected Token effect");
        let Effect::Token { count, .. } = effect else {
            panic!("expected Effect::Token, got {effect:?}");
        };
        let QuantityExpr::Ref {
            qty: QuantityRef::FilteredTrackedSetSize { filter, .. },
        } = &count
        else {
            panic!("expected FilteredTrackedSetSize (creature-restricted), got {count:?}");
        };
        assert!(
            matches!(
                filter.as_ref(),
                TargetFilter::Typed(typed) if typed.type_filters == vec![TypeFilter::Creature]
            ),
            "count must restrict to creature cards milled, got {filter:?}"
        );
    }

    /// Issue #8159: Dihada, Binder of Wills's -3 ("Reveal the top four cards
    /// of your library. Put any number of legendary cards from among them
    /// into your hand and the rest into your graveyard. Create a Treasure
    /// token for each card put into your graveyard this way.") must count the
    /// REST (graveyard) partition, not the default kept-hand partition the
    /// generic `TrackedSetSize` fallback would bind to at runtime. A bare
    /// "card" filter (no type restriction) still needs the dedicated
    /// `PutIntoGraveyard` cause — the type-restricted path above only fires on
    /// a non-trivial filter (Dread Summons' "creature card"), and this clause
    /// has none.
    #[test]
    fn for_each_card_put_into_graveyard_this_way_binds_rest_partition_cause() {
        let txt = "Create a Treasure token for each card put into your graveyard this way.";
        let effect = try_parse_token(&txt.to_lowercase(), txt, &mut ParseContext::default())
            .expect("expected Token effect");
        let Effect::Token { name, count, .. } = effect else {
            panic!("expected Effect::Token, got {effect:?}");
        };
        assert_eq!(name, "Treasure");
        assert_eq!(
            count,
            QuantityExpr::Ref {
                qty: QuantityRef::FilteredTrackedSetSize {
                    filter: Box::new(TargetFilter::Any),
                    caused_by: Some(ThisWayCause::PutIntoGraveyard),
                    destination: None,
                },
            },
            "a bare 'card put into your graveyard this way' token count must bind \
             the dedicated PutIntoGraveyard cause so the Dig continuation runtime \
             can publish the REST partition instead of the default kept partition"
        );
    }

    /// Sibling regression guard: Search for Blex ("Look at the top five cards
    /// of your library. You may put any number of them into your hand and the
    /// rest into your graveyard. You lose 3 life for each card you put into
    /// your hand this way.") names the KEPT (hand) partition, not the rest —
    /// it must keep the plain `TrackedSetSize` fallback so the Dig
    /// continuation runtime keeps publishing the default kept-pile set. This
    /// pins the discriminator: only a clause naming the GRAVEYARD zone gets
    /// the new cause.
    #[test]
    fn for_each_card_put_into_hand_this_way_keeps_tracked_set_size() {
        let txt = "Create a Treasure token for each card put into your hand this way.";
        let effect = try_parse_token(&txt.to_lowercase(), txt, &mut ParseContext::default())
            .expect("expected Token effect");
        let Effect::Token { count, .. } = effect else {
            panic!("expected Effect::Token, got {effect:?}");
        };
        assert_eq!(
            count,
            QuantityExpr::Ref {
                qty: QuantityRef::TrackedSetSize,
            },
            "'card put into your hand this way' names the KEPT partition and must \
             NOT be re-tagged with PutIntoGraveyard"
        );
    }

    #[test]
    fn copy_x_tokens_of_target_parses_variable_count() {
        // CR 707.2 + CR 107.3: variable X count in copy-token creation.
        let effect = try_parse_token(
            "create x tokens that are copies of target creature you control",
            "Create X tokens that are copies of target creature you control",
            &mut ParseContext::default(),
        )
        .expect("expected CopyTokenOf");
        let Effect::CopyTokenOf { count, .. } = effect else {
            panic!("expected CopyTokenOf, got {effect:?}");
        };
        assert_eq!(
            count,
            QuantityExpr::Ref {
                qty: QuantityRef::Variable {
                    name: "X".to_string()
                }
            }
        );
    }

    #[test]
    fn flamerush_rider_copy_target_and_post_target_entry_clause_parse() {
        // Flamerush Rider: the attacking property on the copied target is a
        // target restriction; the later "and that's tapped and attacking"
        // independently controls how the token enters.
        let target_text = "target attacking creature and that's tapped and attacking.";
        let (target, remainder) = parse_target(target_text);
        let TargetFilter::Typed(typed_target) = target else {
            panic!("expected typed target, got {target:?}");
        };
        assert!(typed_target.type_filters.contains(&TypeFilter::Creature));
        assert!(typed_target.properties.contains(&FilterProp::Attacking {
            scope: Default::default(),
            defender: None
        }));
        assert_eq!(remainder, " and that's tapped and attacking.");

        let oracle = "Create a token that's a copy of another target attacking creature and that's tapped and attacking.";
        let effect = try_parse_token(&oracle.to_lowercase(), oracle, &mut ParseContext::default())
            .expect("Flamerush Rider copy clause must parse");
        let Effect::CopyTokenOf {
            target,
            tapped,
            enters_attacking,
            ..
        } = effect
        else {
            panic!("expected CopyTokenOf, got {effect:?}");
        };
        let TargetFilter::Typed(typed_target) = target else {
            panic!("expected typed copy target, got {target:?}");
        };
        assert!(typed_target.type_filters.contains(&TypeFilter::Creature));
        assert!(typed_target.properties.contains(&FilterProp::Attacking {
            scope: Default::default(),
            defender: None
        }));
        assert!(typed_target.properties.contains(&FilterProp::Another));
        assert!(tapped, "trailing tapped clause must set tapped=true");
        assert!(
            enters_attacking,
            "trailing attacking clause must set enters_attacking=true"
        );

        let restricted_target = "Create a token that's a copy of target attacking creature.";
        let effect = try_parse_token(
            &restricted_target.to_lowercase(),
            restricted_target,
            &mut ParseContext::default(),
        )
        .expect("copy of an attacking target must parse");
        let Effect::CopyTokenOf {
            target,
            tapped,
            enters_attacking,
            ..
        } = effect
        else {
            panic!("expected CopyTokenOf, got {effect:?}");
        };
        assert!(matches!(
            target,
            TargetFilter::Typed(ref typed)
                if typed.properties.contains(&FilterProp::Attacking { scope: Default::default(), defender: None })
        ));
        assert!(
            !tapped,
            "target's Attacking restriction must not tap the token"
        );
        assert!(
            !enters_attacking,
            "target's Attacking restriction must not make the token enter attacking"
        );

        // Exercise the full printed Oracle through trigger parsing too. The
        // delayed end-of-combat exile must remain linked after the target
        // suffix is consumed.
        let full_oracle = "Whenever this creature attacks, create a token that's a copy of another target attacking creature and that's tapped and attacking. Exile the token at end of combat.\nDash {2}{R}{R} (You may cast this spell for its dash cost. If you do, it gains haste, and it's returned from the battlefield to its owner's hand at the beginning of the next end step.)";
        let parsed = crate::parser::oracle::parse_oracle_text(
            full_oracle,
            "Flamerush Rider",
            &["Dash".to_string()],
            &["Creature".to_string()],
            &["Human".to_string(), "Warrior".to_string()],
        );
        let attack_trigger = parsed
            .triggers
            .iter()
            .find(|trigger| trigger.mode == crate::types::triggers::TriggerMode::Attacks)
            .expect("full Flamerush Rider Oracle must parse its attack trigger");
        let execute = attack_trigger
            .execute
            .as_deref()
            .expect("Flamerush Rider attack trigger execute");
        let Effect::CopyTokenOf {
            target: TargetFilter::Typed(target),
            tapped,
            enters_attacking,
            ..
        } = execute.effect.as_ref()
        else {
            panic!("expected full attack trigger to start with CopyTokenOf, got {execute:?}");
        };
        assert!(target.type_filters.contains(&TypeFilter::Creature));
        assert!(target.properties.contains(&FilterProp::Attacking {
            scope: Default::default(),
            defender: None
        }));
        assert!(target.properties.contains(&FilterProp::Another));
        assert!(*tapped && *enters_attacking);

        fn find_delayed_exile(
            definition: &crate::types::ability::AbilityDefinition,
        ) -> Option<&crate::types::ability::AbilityDefinition> {
            if matches!(
                definition.effect.as_ref(),
                Effect::CreateDelayedTrigger {
                    condition: crate::types::ability::DelayedTriggerCondition::AtNextPhase {
                        phase: crate::types::phase::Phase::EndCombat,
                    },
                    effect,
                    ..
                } if matches!(
                    effect.effect.as_ref(),
                    Effect::ChangeZone {
                        destination: Zone::Exile,
                        target: TargetFilter::LastCreated,
                        ..
                    }
                )
            ) {
                return Some(definition);
            }
            definition
                .sub_ability
                .as_deref()
                .and_then(find_delayed_exile)
                .or_else(|| {
                    definition
                        .else_ability
                        .as_deref()
                        .and_then(find_delayed_exile)
                })
        }
        assert!(
            find_delayed_exile(execute).is_some(),
            "the full attack trigger must retain its end-of-combat exile of the created token"
        );
    }

    #[test]
    fn copy_token_entry_suffix_and_leading_forms_remain_composable() {
        for (suffix, expected) in [
            (" and that's tapped and attacking.", (true, true)),
            (" and that is tapped.", (true, false)),
            (" and thats attacking,", (false, true)),
        ] {
            assert_eq!(
                parse_copy_token_trailing_entry_modifiers(suffix, false),
                Some(expected),
                "copy-token trailing entry suffix: {suffix:?}"
            );
        }
        assert_eq!(
            parse_copy_token_trailing_entry_modifiers(
                " and that are tapped and attacking, with flying.",
                true,
            ),
            None,
            "an unrelated trailing clause must not be accepted as an entry modifier"
        );

        let (_, (tapped, enters_attacking)) = parse_copy_token_entry_modifiers(
            "create a tapped and attacking token that's a copy of target creature",
        )
        .expect("existing leading copy-token form must stay supported");
        assert!(tapped && enters_attacking);
    }

    #[test]
    fn copy_of_the_blighted_creature_binds_the_blight_choice() {
        // CR 701.68c: "the blighted creature" is the creature chosen for the
        // blight, never a new target, and the except clause stays on the token.
        let txt = "create a tapped and attacking token that's a copy of the blighted creature, \
                   except it has \"At the beginning of the end step, sacrifice this token.\"";
        let effect = try_parse_token(&txt.to_lowercase(), txt, &mut ParseContext::default())
            .expect("expected CopyTokenOf");
        let Effect::CopyTokenOf {
            target,
            tapped,
            enters_attacking,
            additional_modifications,
            ..
        } = effect
        else {
            panic!("expected CopyTokenOf")
        };
        assert_eq!(target, TargetFilter::CostPaidObject);
        assert!(tapped && enters_attacking);
        assert!(additional_modifications
            .iter()
            .any(|m| matches!(m, ContinuousModification::GrantTrigger { .. })));
    }

    #[test]
    fn copy_x_tokens_binds_where_clause() {
        // CR 107.3: X bound to a trailing "where X is <quantity>" clause.
        let txt = "Create X tokens that are copies of target creature you control, where X is the number of Clues you control.";
        let effect = try_parse_token(&txt.to_lowercase(), txt, &mut ParseContext::default())
            .expect("expected CopyTokenOf");
        let Effect::CopyTokenOf { count, .. } = effect else {
            panic!("expected CopyTokenOf")
        };
        let QuantityExpr::Ref {
            qty:
                QuantityRef::ObjectCount {
                    filter: TargetFilter::Typed(tf),
                },
        } = count
        else {
            panic!("expected where-clause to bind X to an ObjectCount, got {count:?}");
        };
        assert_eq!(tf.controller, Some(ControllerRef::You));
        assert!(
            tf.type_filters
                .contains(&TypeFilter::Subtype("Clue".to_string())),
            "X must count controlled Clues, got {:?}",
            tf.type_filters
        );
    }

    #[test]
    fn nacatl_war_pride_copy_tokens_bind_count_and_entry_state() {
        // Nacatl War-Pride's printed token sentence combines a copied-source
        // anaphor, a trailing entry-state clause, and a where-X count binding.
        let oracle = "create X tokens that are copies of it and that are tapped and attacking, where X is the number of creatures defending player controls.";
        let effect = try_parse_token(&oracle.to_lowercase(), oracle, &mut ParseContext::default())
            .expect("Nacatl War-Pride token sentence must parse");
        let Effect::CopyTokenOf {
            count,
            tapped,
            enters_attacking,
            ..
        } = effect
        else {
            panic!("expected CopyTokenOf, got {effect:?}");
        };
        assert!(tapped && enters_attacking);
        assert!(
            matches!(
                &count,
                QuantityExpr::Ref {
                    qty: QuantityRef::ObjectCount {
                        filter: TargetFilter::Typed(filter),
                    },
                } if filter.controller == Some(ControllerRef::DefendingPlayer { reading: AttackRelationReading::Current })
                    && filter.type_filters.contains(&TypeFilter::Creature)
            ),
            "where-X must count creatures defending player controls, got {count:?}"
        );
    }

    #[test]
    fn copy_tokens_of_exiled_cost_card_use_cost_paid_object_source() {
        let effect = try_parse_token(
            "create two tokens that are copies of the exiled card",
            "Create two tokens that are copies of the exiled card",
            &mut ParseContext::default(),
        )
        .expect("expected CopyTokenOf");
        let Effect::CopyTokenOf { target, count, .. } = effect else {
            panic!("expected CopyTokenOf, got {effect:?}");
        };
        assert_eq!(target, TargetFilter::CostPaidObject);
        assert_eq!(count, QuantityExpr::Fixed { value: 2 });
    }

    #[test]
    fn copy_token_with_literal_named_override_emits_set_name() {
        // CR 707.9b + CR 704.5j (issue #4444): Mishra, Eminent One creates a
        // token copy renamed by a literal "named <X>" exception. The override
        // must reach `additional_modifications` as a `SetName` (so the copy of a
        // legendary permanent does not collide with its source under the legend
        // rule), and the name words must NOT leak into the copied subtype list.
        let txt = "create a token that's a copy of target artifact you control, except it's a 4/4 Construct artifact creature named Mishra's Warform in addition to its other types";
        let effect = try_parse_token(&txt.to_lowercase(), txt, &mut ParseContext::default())
            .expect("expected CopyTokenOf");
        let Effect::CopyTokenOf {
            additional_modifications,
            ..
        } = effect
        else {
            panic!("expected CopyTokenOf, got {effect:?}");
        };
        assert!(
            additional_modifications.iter().any(|m| matches!(
                m,
                ContinuousModification::SetName { name } if name == "Mishra's Warform"
            )),
            "literal name override must emit SetName with original casing, got {additional_modifications:?}"
        );
        // The name words must not be misclassified as creature subtypes.
        assert!(
            !additional_modifications.iter().any(|m| matches!(
                m,
                ContinuousModification::AddSubtype { subtype }
                    if matches!(subtype.as_str(), "Named" | "Mishra's" | "Warform")
            )),
            "name words must not leak into the subtype list, got {additional_modifications:?}"
        );
        // The genuine copy exceptions still flow through.
        assert!(additional_modifications
            .iter()
            .any(|m| matches!(m, ContinuousModification::SetPower { value: 4 })));
        assert!(additional_modifications.iter().any(|m| matches!(
            m,
            ContinuousModification::AddType {
                core_type: CoreType::Artifact
            }
        )));
        assert!(additional_modifications.iter().any(|m| matches!(
            m,
            ContinuousModification::AddSubtype { subtype } if subtype == "Construct"
        )));
    }

    #[test]
    fn token_keyword_clause_parses_firebending_amount() {
        assert_eq!(
            parse_token_keyword_clause("with firebending 1"),
            vec![Keyword::Firebending(QuantityExpr::Fixed { value: 1 })]
        );
    }

    #[test]
    fn copy_token_of_that_creature_remaps_to_attached_to_for_aura_card() {
        // CR 303.4 + CR 702.103: Inside an Aura/bestow card (Springheart
        // Nantuko), `host_self_reference` is set to `AttachedTo`. The
        // "that creature" anaphor in "create a token that's a copy of that
        // creature" must remap from `ParentTarget` to `AttachedTo` — "that
        // creature" is the enchanted host.
        let mut ctx = ParseContext {
            host_self_reference: Some(TargetFilter::AttachedTo),
            ..ParseContext::default()
        };
        let effect = try_parse_token(
            "create a token that's a copy of that creature",
            "Create a token that's a copy of that creature",
            &mut ctx,
        )
        .expect("expected CopyTokenOf");
        let Effect::CopyTokenOf { target, .. } = effect else {
            panic!("expected CopyTokenOf, got {effect:?}");
        };
        assert_eq!(target, TargetFilter::AttachedTo);
    }

    #[test]
    fn copy_token_of_that_creature_keeps_parent_target_for_non_aura_card() {
        // Twinflame Strike class: a non-Aura card leaves `host_self_reference`
        // `None`, so the "that creature" anaphor keeps its `ParentTarget`
        // chosen-target semantics. The Aura-only remap must not corrupt it.
        let effect = try_parse_token(
            "create a token that's a copy of that creature",
            "Create a token that's a copy of that creature",
            &mut ParseContext::default(),
        )
        .expect("expected CopyTokenOf");
        let Effect::CopyTokenOf { target, .. } = effect else {
            panic!("expected CopyTokenOf, got {effect:?}");
        };
        assert_eq!(target, TargetFilter::ParentTarget);
    }

    #[test]
    fn copy_token_exception_without_comma_adds_artifact_type() {
        let effect = try_parse_token(
            "create a token that's a copy of that creature except it's an artifact in addition to its other types",
            "Create a token that's a copy of that creature except it's an artifact in addition to its other types",
            &mut ParseContext::default(),
        )
        .expect("expected CopyTokenOf");
        let Effect::CopyTokenOf {
            target,
            additional_modifications,
            ..
        } = effect
        else {
            panic!("expected CopyTokenOf, got {effect:?}");
        };
        assert_eq!(target, TargetFilter::ParentTarget);
        assert_eq!(
            additional_modifications,
            vec![ContinuousModification::AddType {
                core_type: CoreType::Artifact,
            }]
        );
    }

    /// CR 707.9b + CR 205.1b: The Apprentice's Folly — elided-subject "is a
    /// Reflection in addition to its other types" in a comma-anded token-copy
    /// except clause must restore `AddSubtype(Reflection)` to
    /// `CopyTokenOf.additional_modifications`. Uses the TRUNCATED text the saga
    /// sentence-splitter produces (no "and has haste" — that is diverted upstream
    /// into a separate Unimplemented sibling, a separate out-of-scope saga bug).
    /// We assert nothing about `extra_keywords`: on this card path there is no
    /// surviving keyword in the clause.
    #[test]
    fn elided_subtype_token_copy_routes_subtype_to_additional_modifications() {
        let effect = try_parse_token(
            "create a token that's a copy of that permanent, except it isn't legendary, is a reflection in addition to its other types",
            "Create a token that's a copy of that permanent, except it isn't legendary, is a Reflection in addition to its other types",
            &mut ParseContext::default(),
        )
        .expect("expected CopyTokenOf");
        let Effect::CopyTokenOf {
            additional_modifications,
            ..
        } = effect
        else {
            panic!("expected CopyTokenOf, got {effect:?}");
        };
        assert!(
            additional_modifications.iter().any(|m| matches!(
                m,
                ContinuousModification::AddSubtype { subtype } if subtype == "Reflection"
            )),
            "AddSubtype(Reflection) must reach CopyTokenOf.additional_modifications; got {additional_modifications:?}"
        );
    }

    #[test]
    fn copy_token_with_name_is_short_self_override_emits_set_name_and_trailing_mods() {
        let txt = "create a token that's a copy of target noncreature artifact you control, except its name is ~'s Warform and it's a 4/4 Construct artifact creature in addition to its other types";
        let mut ctx = ParseContext {
            card_name: Some("Mishra, Eminent One".to_string()),
            ..ParseContext::default()
        };
        let effect =
            try_parse_token(&txt.to_lowercase(), txt, &mut ctx).expect("expected CopyTokenOf");
        let Effect::CopyTokenOf {
            additional_modifications,
            ..
        } = effect
        else {
            panic!("expected CopyTokenOf, got {effect:?}");
        };

        assert!(
            additional_modifications.iter().any(|m| matches!(
                m,
                ContinuousModification::SetName { name } if name == "Mishra's Warform"
            )),
            "short-self name override must reconstruct Mishra's Warform, got {additional_modifications:?}"
        );
        assert!(additional_modifications
            .iter()
            .any(|m| matches!(m, ContinuousModification::SetPower { value: 4 })));
        assert!(additional_modifications
            .iter()
            .any(|m| matches!(m, ContinuousModification::SetToughness { value: 4 })));
        assert!(additional_modifications.iter().any(|m| matches!(
            m,
            ContinuousModification::AddType {
                core_type: CoreType::Artifact
            }
        )));
        assert!(additional_modifications.iter().any(|m| matches!(
            m,
            ContinuousModification::AddType {
                core_type: CoreType::Creature
            }
        )));
        assert!(additional_modifications.iter().any(|m| matches!(
            m,
            ContinuousModification::AddSubtype { subtype } if subtype == "Construct"
        )));
        assert!(
            !additional_modifications.iter().any(|m| matches!(
                m,
                ContinuousModification::AddSubtype { subtype }
                    if matches!(subtype.as_str(), "Mishra's" | "Warform")
            )),
            "name words must not leak into the subtype list, got {additional_modifications:?}"
        );
    }

    #[test]
    fn copy_token_exact_self_name_is_declines_but_keeps_trailing_mods() {
        let txt = "create a token that's a copy of target artifact you control, except its name is ~ and it's a 4/4 Construct artifact creature in addition to its other types";
        let mut ctx = ParseContext {
            card_name: Some("Mishra, Eminent One".to_string()),
            ..ParseContext::default()
        };
        let effect =
            try_parse_token(&txt.to_lowercase(), txt, &mut ctx).expect("expected CopyTokenOf");
        let Effect::CopyTokenOf {
            additional_modifications,
            ..
        } = effect
        else {
            panic!("expected CopyTokenOf, got {effect:?}");
        };
        assert!(
            !additional_modifications
                .iter()
                .any(|m| matches!(m, ContinuousModification::SetName { .. })),
            "exact ~ should not name a token after the source; got {additional_modifications:?}"
        );
        assert!(additional_modifications
            .iter()
            .any(|m| matches!(m, ContinuousModification::SetPower { value: 4 })));
        assert!(additional_modifications.iter().any(|m| matches!(
            m,
            ContinuousModification::AddSubtype { subtype } if subtype == "Construct"
        )));
    }

    #[test]
    fn copy_token_missing_card_name_declines_short_self_but_keeps_trailing_mods() {
        let txt = "create a token that's a copy of target artifact you control, except its name is ~'s Warform and it's a 4/4 Construct artifact creature in addition to its other types";
        let effect = try_parse_token(&txt.to_lowercase(), txt, &mut ParseContext::default())
            .expect("expected CopyTokenOf");
        let Effect::CopyTokenOf {
            additional_modifications,
            ..
        } = effect
        else {
            panic!("expected CopyTokenOf, got {effect:?}");
        };
        assert!(
            !additional_modifications
                .iter()
                .any(|m| matches!(m, ContinuousModification::SetName { .. })),
            "missing card_name must not guess a short-self name; got {additional_modifications:?}"
        );
        assert!(additional_modifications
            .iter()
            .any(|m| matches!(m, ContinuousModification::SetPower { value: 4 })));
        assert!(additional_modifications.iter().any(|m| matches!(
            m,
            ContinuousModification::AddSubtype { subtype } if subtype == "Construct"
        )));
    }

    /// Issue #823 — Jace, Mirror Mage: the copy token exception includes both
    /// "not legendary" and a starting-loyalty override. Both are non-keyword
    /// copy exceptions and must reach `CopyTokenOf.additional_modifications`.
    #[test]
    fn jace_copy_token_routes_starting_loyalty_override() {
        let effect = try_parse_token(
            "create a token that's a copy of ~, except it's not legendary and its starting loyalty is 1",
            "create a token that's a copy of ~, except it's not legendary and its starting loyalty is 1",
            &mut ParseContext::default(),
        )
        .expect("expected CopyTokenOf");
        let Effect::CopyTokenOf {
            target,
            additional_modifications,
            ..
        } = effect
        else {
            panic!("expected CopyTokenOf, got {effect:?}");
        };
        assert_eq!(target, TargetFilter::SelfRef);
        assert!(additional_modifications.iter().any(|m| matches!(
            m,
            ContinuousModification::RemoveSupertype {
                supertype: Supertype::Legendary
            }
        )));
        assert!(additional_modifications
            .iter()
            .any(|m| matches!(m, ContinuousModification::SetStartingLoyalty { value: 1 })));
    }

    /// Issue #1696 — Myrkul, Lord of Bones: "create a token that's a copy of
    /// that card, except it's an enchantment and loses all other card types."
    /// CR 205.1a + CR 707.9d: the "loses all other card types" suffix is the
    /// set-replacement signal, so the copy carries `SetCardTypes`, replacing
    /// (not adding to) the copied creature's card types. The "that card"
    /// anaphor stays `ParentTarget` here (the exile→tracked-set rewrite happens
    /// during chain stitching, exercised by `parse_effect_chain` elsewhere).
    #[test]
    fn myrkul_copy_token_carries_set_card_types_enchantment() {
        let effect = try_parse_token(
            "create a token that's a copy of that card, except it's an enchantment and loses all other card types",
            "Create a token that's a copy of that card, except it's an enchantment and loses all other card types.",
            &mut ParseContext::default(),
        )
        .expect("expected CopyTokenOf");
        let Effect::CopyTokenOf {
            target,
            additional_modifications,
            ..
        } = effect
        else {
            panic!("expected CopyTokenOf, got {effect:?}");
        };
        assert_eq!(target, TargetFilter::ParentTarget);
        assert_eq!(
            additional_modifications,
            vec![ContinuousModification::SetCardTypes {
                core_types: vec![CoreType::Enchantment],
            }]
        );
    }

    /// Issue #1424 — The Scarab God activated: 4/4 black Zombie copy exceptions.
    /// CR 707.9d: with no "in addition to its other types" carve-out, color and
    /// creature subtypes replace the copied values via `SetColor`,
    /// `RemoveAllSubtypes { Creature }`, and `AddSubtype("Zombie")`.
    #[test]
    fn scarab_god_copy_token_carries_pt_color_and_zombie_modifications() {
        let effect = try_parse_token(
            "create a token that's a copy of it, except it's a 4/4 black zombie",
            "Create a token that's a copy of it, except it's a 4/4 black Zombie.",
            &mut ParseContext::default(),
        )
        .expect("expected CopyTokenOf");
        let Effect::CopyTokenOf {
            additional_modifications,
            ..
        } = effect
        else {
            panic!("expected CopyTokenOf, got {effect:?}");
        };
        assert!(additional_modifications.contains(&ContinuousModification::SetPower { value: 4 }));
        assert!(
            additional_modifications.contains(&ContinuousModification::SetToughness { value: 4 })
        );
        assert!(additional_modifications.iter().any(|m| matches!(
            m,
            ContinuousModification::SetColor { colors }
                if colors == &vec![ManaColor::Black]
        )));
        assert!(additional_modifications.iter().any(|m| matches!(
            m,
            ContinuousModification::RemoveAllSubtypes {
                set: crate::types::card_type::SubtypeSet::Creature
            }
        )));
        assert!(!additional_modifications.iter().any(|m| matches!(
            m,
            ContinuousModification::AddType {
                core_type: CoreType::Creature
            }
        )));
        assert!(additional_modifications.iter().any(|m| matches!(
            m,
            ContinuousModification::AddSubtype { subtype } if subtype == "Zombie"
        )));
    }

    #[test]
    fn copy_token_half_pt_exception_emits_dynamic_modifications() {
        let effect = try_parse_token(
            "create two tokens that are copies of that creature, except their power is half that creature's power and their toughness is half that creature's toughness. round up each time",
            "Create two tokens that are copies of that creature, except their power is half that creature's power and their toughness is half that creature's toughness. Round up each time",
            &mut ParseContext::default(),
        )
        .expect("expected CopyTokenOf");
        let Effect::CopyTokenOf {
            target,
            count,
            additional_modifications,
            ..
        } = effect
        else {
            panic!("expected CopyTokenOf, got {effect:?}");
        };
        assert_eq!(target, TargetFilter::ParentTarget);
        assert_eq!(count, QuantityExpr::Fixed { value: 2 });
        assert!(matches!(
            additional_modifications.as_slice(),
            [
                ContinuousModification::SetPowerDynamic {
                    value: QuantityExpr::DivideRounded {
                        inner,
                        divisor: 2,
                        rounding: RoundingMode::Up,
                    },
                },
                ContinuousModification::SetToughnessDynamic {
                    value: QuantityExpr::DivideRounded {
                        divisor: 2,
                        rounding: RoundingMode::Up,
                        ..
                    },
                },
            ] if matches!(
                inner.as_ref(),
                QuantityExpr::Ref {
                    qty: QuantityRef::Power {
                        scope: ObjectScope::Source, ..
                    }
                }
            )
        ));
    }

    #[test]
    fn token_count_half_x_rounding_after_token_noun_is_applied() {
        let txt = "Create half X Food tokens, rounded up.";
        let effect = try_parse_token(&txt.to_lowercase(), txt, &mut ParseContext::default())
            .expect("expected Food token effect");
        let Effect::Token { name, count, .. } = effect else {
            panic!("expected Token, got {effect:?}");
        };
        assert_eq!(name, "Food");
        match count {
            QuantityExpr::DivideRounded {
                inner,
                divisor,
                rounding,
            } => {
                assert_eq!(divisor, 2);
                assert_eq!(rounding, RoundingMode::Up);
                assert!(matches!(
                    inner.as_ref(),
                    QuantityExpr::Ref {
                        qty: QuantityRef::Variable { name }
                    } if name == "X"
                ));
            }
            other => panic!("expected DivideRounded token count, got {other:?}"),
        }
    }

    /// CR 109.4: `try_parse_token` emits the default `owner` of
    /// `TargetFilter::Controller`; a "target [player] creates" subject is
    /// lifted into `owner` later by `inject_subject_target` (issue #403).
    #[test]
    fn copy_token_emits_default_controller_owner() {
        let effect = try_parse_token(
            "create a token that's a copy of it",
            "Create a token that's a copy of it",
            &mut ParseContext::default(),
        )
        .expect("expected CopyTokenOf");
        let Effect::CopyTokenOf { owner, target, .. } = effect else {
            panic!("expected CopyTokenOf, got {effect:?}");
        };
        assert_eq!(owner, TargetFilter::Controller);
        // The copy source is left as the context ref — not overwritten.
        assert_eq!(target, TargetFilter::ParentTarget);
    }

    #[test]
    fn scope_token_for_each_stamps_scoped_player_on_their_graveyard() {
        // SUB-FIX A: a `controller: None` ObjectCount on a non-battlefield
        // zone — the shape `parse_for_each_clause_expr` returns for "creature
        // card in their graveyard" — gets ScopedPlayer stamped (CR 109.4).
        use crate::types::ability::{TypeFilter, TypedFilter};
        let parsed = QuantityExpr::Ref {
            qty: QuantityRef::ObjectCount {
                filter: TargetFilter::Typed(TypedFilter {
                    type_filters: vec![TypeFilter::Creature],
                    controller: None,
                    properties: vec![FilterProp::InZone {
                        zone: Zone::Graveyard,
                    }],
                }),
            },
        };
        let scoped = scope_token_for_each_to_iterating_player(parsed);
        let QuantityExpr::Ref {
            qty:
                QuantityRef::ObjectCount {
                    filter: TargetFilter::Typed(tf),
                },
        } = scoped
        else {
            panic!("expected a Typed ObjectCount filter");
        };
        assert_eq!(tf.controller, Some(ControllerRef::ScopedPlayer));
        assert_eq!(tf.type_filters, vec![TypeFilter::Creature]);
    }

    #[test]
    fn scope_token_for_each_leaves_controllered_and_battlefield_filters_untouched() {
        use crate::types::ability::{TypeFilter, TypedFilter};
        // Already-controllered filter: untouched.
        let already = QuantityExpr::Ref {
            qty: QuantityRef::ObjectCount {
                filter: TargetFilter::Typed(TypedFilter {
                    type_filters: vec![TypeFilter::Creature],
                    controller: Some(ControllerRef::You),
                    properties: vec![FilterProp::InZone {
                        zone: Zone::Graveyard,
                    }],
                }),
            },
        };
        assert_eq!(
            scope_token_for_each_to_iterating_player(already.clone()),
            already,
        );
        // Battlefield-zone filter: untouched (battlefield is a shared zone).
        let battlefield = QuantityExpr::Ref {
            qty: QuantityRef::ObjectCount {
                filter: TargetFilter::Typed(TypedFilter {
                    type_filters: vec![TypeFilter::Creature],
                    controller: None,
                    properties: vec![FilterProp::InZone {
                        zone: Zone::Battlefield,
                    }],
                }),
            },
        };
        assert_eq!(
            scope_token_for_each_to_iterating_player(battlefield.clone()),
            battlefield,
        );
        // Fixed quantity: passes through untouched.
        let fixed = QuantityExpr::Fixed { value: 3 };
        assert_eq!(
            scope_token_for_each_to_iterating_player(fixed.clone()),
            fixed,
        );
    }

    #[test]
    fn keyword_clause_with_trailing_comma_before_where() {
        // "with flying, where X is..." -- comma must not poison the keyword
        let kws = parse_token_keyword_clause("with flying, where X is that spell's mana value");
        assert_eq!(kws, vec![Keyword::Flying]);
    }

    #[test]
    fn keyword_clause_multiple_with_where() {
        let kws =
            parse_token_keyword_clause("with flying and haste, where X is that spell's mana value");
        assert_eq!(kws, vec![Keyword::Flying, Keyword::Haste]);
    }

    #[test]
    fn keyword_clause_no_where() {
        let kws = parse_token_keyword_clause("with flying");
        assert_eq!(kws, vec![Keyword::Flying]);
    }

    /// Issue #2854 (Broodspinner): "with flying equal to …" must not treat the
    /// count clause as part of the keyword name.
    #[test]
    fn keyword_clause_with_equal_to_count_suffix() {
        let kws = parse_token_keyword_clause(
            "with flying equal to the number of card types among cards in your graveyard",
        );
        assert_eq!(kws, vec![Keyword::Flying]);
    }

    /// "with <keyword> named <X>" (Crow Storm, The Hive, etc.): the trailing
    /// "named …" token-name clause must be truncated before keyword parsing so
    /// the keyword survives. Without the " named " marker this yields [].
    #[test]
    fn keyword_clause_with_named_suffix() {
        let kws = parse_token_keyword_clause("with flying named storm crow");
        assert_eq!(kws, vec![Keyword::Flying]);
    }

    #[test]
    fn complete_token_keyword_list_requires_every_fragment_to_parse() {
        assert_eq!(
            parse_complete_token_keyword_list("flying and haste"),
            Some(vec![Keyword::Flying, Keyword::Haste])
        );
        assert_eq!(parse_complete_token_keyword_list("flying and cards"), None);
    }

    /// CR 111.3 + CR 111.4: Crow Storm defines all of this token's
    /// characteristics, including a name distinct from its Bird subtype.
    #[test]
    fn late_named_token_clause_overrides_descriptor_name() {
        let text = "Create a 1/2 blue Bird creature token with flying named Storm Crow.";
        let effect = try_parse_token(&text.to_lowercase(), text, &mut ParseContext::default())
            .expect("Crow Storm's token clause must parse");
        let Effect::Token {
            name,
            power,
            toughness,
            types,
            colors,
            keywords,
            ..
        } = effect
        else {
            panic!("expected Token effect, got {effect:?}");
        };

        assert_eq!(name, "Storm Crow");
        assert_eq!(power, PtValue::Fixed(1));
        assert_eq!(toughness, PtValue::Fixed(2));
        assert_eq!(colors, vec![ManaColor::Blue]);
        assert!(
            types.iter().any(|token_type| token_type == "Creature")
                && types.iter().any(|token_type| token_type == "Bird"),
            "Crow Storm token must be a Bird creature, got {types:?}"
        );
        assert_eq!(keywords, vec![Keyword::Flying]);
    }

    #[test]
    fn leading_named_token_clause_keeps_keyword_suffix() {
        let text = "Create a 1/2 blue Bird creature token named Storm Crow with flying.";
        let effect = try_parse_token(&text.to_lowercase(), text, &mut ParseContext::default())
            .expect("leading named token clause must parse");
        let Effect::Token { name, keywords, .. } = effect else {
            panic!("expected Token effect, got {effect:?}");
        };

        assert_eq!(name, "Storm Crow");
        assert_eq!(keywords, vec![Keyword::Flying]);
    }

    #[test]
    fn comma_bearing_token_name_keeps_keyword_suffix_in_both_positions() {
        for text in [
            "Create a 2/2 blue Human Alien Shapeshifter creature token named Osgood, Operation Double with flying.",
            "Create a 2/2 blue Human Alien Shapeshifter creature token with flying named Osgood, Operation Double.",
        ] {
            let effect =
                try_parse_token(&text.to_lowercase(), text, &mut ParseContext::default())
                    .expect("comma-bearing named token clause must parse");
            let Effect::Token { name, keywords, .. } = effect else {
                panic!("expected Token effect, got {effect:?}");
            };

            assert_eq!(name, "Osgood, Operation Double", "in {text:?}");
            assert_eq!(keywords, vec![Keyword::Flying], "in {text:?}");
        }
    }

    /// CR 111.4 + CR 105.2: Dragonbroods' Relic — the token is named "Reliquary Dragon" and
    /// is all colors; the color clause is not part of the name.
    #[test]
    fn all_colors_clause_ends_a_token_name() {
        let text = "Create a 4/4 Dragon creature token named Reliquary Dragon that's all colors.";
        let effect = try_parse_token(&text.to_lowercase(), text, &mut ParseContext::default())
            .expect("named all-colors token must parse");
        let Effect::Token { name, colors, .. } = effect else {
            panic!("expected Token effect, got {effect:?}");
        };
        assert_eq!(name, "Reliquary Dragon");
        assert_eq!(colors, ManaColor::ALL.to_vec());
        for clause in ["that's all colors", "that is all colors"] {
            let text = format!("named Reliquary Dragon {clause}");
            let (name, suffix) = parse_token_name_clause(&text);
            assert_eq!(name.as_deref(), Some("Reliquary Dragon"), "{clause}");
            assert_eq!(suffix.as_ref(), clause);
        }
    }

    #[test]
    fn comma_where_clause_remains_a_token_suffix() {
        let (name, suffix) = parse_token_name_clause("named Example, where X is your life total");
        assert_eq!(name.as_deref(), Some("Example"));
        assert_eq!(suffix.as_ref(), ", where X is your life total");
    }

    #[test]
    fn nonstructural_named_operands_remain_in_the_token_suffix() {
        for suffix in [
            "equal to the number of other creatures you control named Hare Apparent",
            "equal to two plus the number of cards named Goblin Gathering in your graveyard",
            "and conjure a card named Blood Artist onto the battlefield",
            "equal to the number of differently named lands you control",
        ] {
            let (name, retained_suffix) = parse_token_name_clause(suffix);
            assert_eq!(name, None, "in {suffix:?}");
            assert_eq!(retained_suffix.as_ref(), suffix, "in {suffix:?}");
        }
    }

    #[test]
    fn mixed_keyword_and_nonkeyword_clause_does_not_rebind_the_token_name() {
        let text =
            "Create a 1/2 blue Bird creature token with flying and nonsense named Storm Crow.";
        let effect = try_parse_token(&text.to_lowercase(), text, &mut ParseContext::default())
            .expect("the token clause must still reach the production token parser");
        let Effect::Token { name, keywords, .. } = effect else {
            panic!("expected Token effect, got {effect:?}");
        };

        assert_eq!(keywords, vec![Keyword::Flying]);
        assert_eq!(
            name, "Bird",
            "a non-keyword clause must not rebind the name"
        );
    }

    #[test]
    fn count_and_conjure_named_operands_keep_the_descriptor_name() {
        for (text, expected_name) in [
            (
                "Create a number of 1/1 red Goblin creature tokens equal to two plus the number of cards named Goblin Gathering in your graveyard.",
                "Goblin",
            ),
            (
                "Create a Blood token and conjure a card named Blood Artist onto the battlefield.",
                "Blood",
            ),
        ] {
            let effect = try_parse_token(&text.to_lowercase(), text, &mut ParseContext::default())
                .expect("the token clause must parse");
            let Effect::Token { name, .. } = effect else {
                panic!("expected Token effect, got {effect:?}");
            };

            assert_eq!(name, expected_name, "in {text:?}");
        }
    }

    #[test]
    fn late_named_token_clause_keeps_multiple_keywords_and_attachment() {
        let text = "Create a 1/2 blue Bird creature token with flying and haste named Storm Crow attached to target creature.";
        let effect = try_parse_token(&text.to_lowercase(), text, &mut ParseContext::default())
            .expect("late named attached token clause must parse");
        let Effect::Token {
            name,
            keywords,
            attach_to,
            ..
        } = effect
        else {
            panic!("expected Token effect, got {effect:?}");
        };

        assert_eq!(name, "Storm Crow");
        assert_eq!(keywords, vec![Keyword::Flying, Keyword::Haste]);
        assert!(
            attach_to.is_some(),
            "attachment target must survive name parsing"
        );
    }

    #[test]
    fn quoted_named_text_does_not_override_token_name() {
        let text =
            r#"Create a 1/2 blue Bird creature token with flying and "This token is named Decoy.""#;
        let effect = try_parse_token(&text.to_lowercase(), text, &mut ParseContext::default())
            .expect("quoted token text must not prevent the token clause from parsing");
        let Effect::Token { name, keywords, .. } = effect else {
            panic!("expected Token effect, got {effect:?}");
        };

        assert_eq!(name, "Bird", "quoted text must not supply a token name");
        assert_eq!(keywords, vec![Keyword::Flying]);
    }

    /// Hornet Cannon: "with flying and haste named hornet" must keep BOTH.
    #[test]
    fn keyword_clause_multiple_with_named_suffix() {
        let kws = parse_token_keyword_clause("with flying and haste named hornet");
        assert!(kws.contains(&Keyword::Flying), "got {kws:?}");
        assert!(kws.contains(&Keyword::Haste), "got {kws:?}");
    }

    /// Jungle Patrol / Wall of Kelp: "with defender named wall".
    #[test]
    fn keyword_clause_defender_with_named_suffix() {
        let kws = parse_token_keyword_clause("with defender named wall");
        assert_eq!(kws, vec![Keyword::Defender]);
    }

    /// Then Dreadmaws Ate Everyone: "with trample named dreadmaw".
    #[test]
    fn keyword_clause_trample_with_named_suffix() {
        let kws = parse_token_keyword_clause("with trample named dreadmaw");
        assert_eq!(kws, vec![Keyword::Trample]);
    }

    /// No-regression: the " attached " marker must still truncate.
    #[test]
    fn keyword_clause_with_attached_suffix() {
        let kws = parse_token_keyword_clause("with flying attached to it");
        assert_eq!(kws, vec![Keyword::Flying]);
    }

    #[test]
    fn keyword_clause_keeps_numbered_keyword_before_quoted_static() {
        let kws = parse_token_keyword_clause(r#"with toxic 1 and "This token can't block.""#);
        assert_eq!(kws, vec![Keyword::Toxic(1)]);
    }

    #[test]
    fn broodspinner_insect_tokens_with_flying_equal_to_count() {
        let text = "Create a number of 1/1 black and green Insect creature tokens with flying equal to the number of card types among cards in your graveyard.";
        let effect = try_parse_token(text, text, &mut ParseContext::default())
            .expect("Broodspinner token line must parse");
        match effect {
            crate::types::ability::Effect::Token { keywords, .. } => {
                assert!(
                    keywords.contains(&Keyword::Flying),
                    "flying insect tokens must carry Flying, got {keywords:?}"
                );
            }
            other => panic!("expected Token effect, got {other:?}"),
        }
    }

    #[test]
    fn keyword_clause_keeps_keyword_before_all_colors_clause() {
        // CR 105.1/105.2 + CR 702.10: the "that's all colors" clause is stripped
        // before keyword parsing so the trailing keyword survives.
        let (suffix, is_all_colors) =
            strip_token_all_colors_suffix("with flying and haste that's all colors");
        assert!(is_all_colors, "'that's all colors' must be detected");
        assert_eq!(suffix, "with flying and haste");
        let kws = parse_token_keyword_clause(suffix);
        assert_eq!(kws, vec![Keyword::Flying, Keyword::Haste]);
    }

    #[test]
    fn all_colors_suffix_relative_pronoun_variants() {
        // CR 105.1/105.2: each relative-pronoun variant of the all-colors clause
        // is recognized; non-color "that's" clauses are left untouched.
        for clause in [
            "that's all colors",
            "with flying that's all colors",
            "with flying that is all colors",
            "with flying thats all colors",
            "with flying that are all colors",
        ] {
            let (suffix, is_all_colors) = strip_token_all_colors_suffix(clause);
            assert!(is_all_colors, "must detect all-colors in {clause:?}");
            if clause == "that's all colors" {
                assert_eq!(suffix, "");
            } else {
                assert_eq!(suffix, "with flying");
            }
        }
        let (suffix, is_all_colors) =
            strip_token_all_colors_suffix("with flying that's all colors, where X is that value");
        assert!(is_all_colors);
        assert_eq!(suffix, "with flying");
        let (suffix, is_all_colors) =
            strip_token_all_colors_suffix("with flying that's all colors and haste");
        assert!(!is_all_colors);
        assert_eq!(suffix, "with flying that's all colors and haste");
        let (suffix, is_all_colors) = strip_token_all_colors_suffix("with flying");
        assert!(!is_all_colors);
        assert_eq!(suffix, "with flying");
    }

    /// CR 105.1: the five colour words are the vocabulary; the list shapes below
    /// — single word, plain conjunction, Oxford comma, bare comma list, and the
    /// no-Oxford three-colour form — are Oracle surface conventions with no CR
    /// backing. Design invariant: each shape must set exactly its colours, leave
    /// no colour word or list separator in the type line, and keep a printed
    /// keyword rider in `keywords` rather than in `colors` or `types`.
    ///
    /// The first three clauses are printed, verbatim from the local Oracle corpus
    /// (`client/public/card-data.json`, snapshot 2026-12-08): Chishiro, the
    /// Shattered Blade (single colour, with the `with menace` rider), Cabaretti
    /// Charm (plain conjunction), Hazezon, Shaper of Sand (Oxford comma). The
    /// Oxford row is the one that pins the separator arm order: its input holds
    /// `", and "`, so `", and "` must be tried before `", "` or the conjunction
    /// is read as a bare comma and `and` strands in the type line.
    ///
    /// The last two have no printed token clause in that corpus, so each is a
    /// control named with its nearest printed card and the one invariant its own
    /// input distinguishes:
    ///
    /// - bare comma list ("red, green"): nearest printed form is Quirion Dryad,
    ///   "Whenever you cast a spell that's white, blue, black, or red" — the
    ///   bare-comma list is printed on the relative-pronoun surface, never in a
    ///   leading descriptor. The invariant: a colour word may end at a comma, so
    ///   the comma must be read as a list separator and never reach the type
    ///   line.
    /// - no-Oxford three-colour list ("red, green and white"): no printed form
    ///   anywhere in that corpus. Its input carries no `", and "`, so it cannot
    ///   pin that arm order — the printed Oxford row above does — and its `and `
    ///   arm alone is already pinned by the printed plain-conjunction row. What
    ///   this control adds is the transition: the list must continue across a run
    ///   that mixes an already-consumed `", "` with a plain `and `, so `and ` is
    ///   reachable after a comma-separated element and `and` never reaches the
    ///   type line.
    #[test]
    fn token_color_list_shapes_set_colors_and_keep_them_out_of_types() {
        struct Shape {
            clause: &'static str,
            colors: &'static [ManaColor],
            name: &'static str,
            types: &'static [&'static str],
            keywords: &'static [Keyword],
        }

        let shapes = [
            // Chishiro, the Shattered Blade — printed (mid-sentence form),
            // `with menace` rider kept whole.
            Shape {
                clause: "create a 2/2 red Spirit creature token with menace.",
                colors: &[ManaColor::Red],
                name: "Spirit",
                types: &["Creature", "Spirit"],
                keywords: &[Keyword::Menace],
            },
            // Cabaretti Charm — printed (bullet-initial form).
            Shape {
                clause: "Create two 1/1 green and white Citizen creature tokens.",
                colors: &[ManaColor::Green, ManaColor::White],
                name: "Citizen",
                types: &["Creature", "Citizen"],
                keywords: &[],
            },
            // Hazezon, Shaper of Sand — printed (mid-sentence form).
            Shape {
                clause: "create two 1/1 red, green, and white Sand Warrior creature tokens.",
                colors: &[ManaColor::Red, ManaColor::Green, ManaColor::White],
                name: "Sand Warrior",
                types: &["Creature", "Sand", "Warrior"],
                keywords: &[],
            },
            // Synthetic control: bare comma list (its own invariant: the comma
            // is a list separator).
            Shape {
                clause: "create a 1/1 red, green Soldier creature token",
                colors: &[ManaColor::Red, ManaColor::Green],
                name: "Soldier",
                types: &["Creature", "Soldier"],
                keywords: &[],
            },
            // Synthetic control: no-Oxford three-colour list (its own invariant:
            // `and ` separates after comma-terminated words).
            Shape {
                clause: "create a 1/1 red, green and white Soldier creature token",
                colors: &[ManaColor::Red, ManaColor::Green, ManaColor::White],
                name: "Soldier",
                types: &["Creature", "Soldier"],
                keywords: &[],
            },
        ];

        for shape in shapes {
            let clause = shape.clause;
            let effect =
                try_parse_token(&clause.to_lowercase(), clause, &mut ParseContext::default())
                    .unwrap_or_else(|| panic!("`{clause}` must parse as a token colour list"));
            let Effect::Token {
                name,
                colors,
                types,
                keywords,
                ..
            } = effect
            else {
                panic!("expected Token effect for `{clause}`, got {effect:?}");
            };

            assert_eq!(colors, shape.colors, "`{clause}`: the colours it names");
            assert_eq!(
                keywords, shape.keywords,
                "`{clause}`: a printed keyword rider stays a keyword — it must not \
                 be absorbed by the colour list or the type line"
            );
            assert_eq!(
                name, shape.name,
                "`{clause}`: the list must not spill into the name"
            );
            assert_eq!(
                types, shape.types,
                "`{clause}`: no colour word or joining comma may reach the type line"
            );
        }
    }

    /// CR 111.3: Godsire prints the colour list in a relative-pronoun suffix
    /// ("8/8 Beast creature token that's red, green, and white") instead of in
    /// the leading descriptor. The reader is built for the clause — the same
    /// pronoun `token_all_colors_clause` reads and the same list reader the
    /// descriptor uses — not for the card.
    #[test]
    fn relative_pronoun_color_suffix_sets_colors() {
        let clause = "create an 8/8 Beast creature token that's red, green, and white";
        let effect = try_parse_token(&clause.to_lowercase(), clause, &mut ParseContext::default())
            .expect("Godsire's token clause must parse");
        let Effect::Token {
            name,
            colors,
            types,
            power,
            toughness,
            ..
        } = effect
        else {
            panic!("expected Token effect, got {effect:?}");
        };

        assert_eq!(name, "Beast");
        assert_eq!(
            colors,
            vec![ManaColor::Red, ManaColor::Green, ManaColor::White]
        );
        assert_eq!(
            types,
            vec!["Creature".to_string(), "Beast".to_string()],
            "the colour clause must not reach the type line"
        );
        assert_eq!(power, PtValue::Fixed(8));
        assert_eq!(toughness, PtValue::Fixed(8));

        // A colour clause followed by more prose is a different clause, so the
        // suffix reader declines instead of eating Hazezon Tamar's tail.
        let prose = "that are red, green, and white at the beginning of your next upkeep";
        let (suffix, colors) = strip_token_color_suffix(prose);
        assert!(
            colors.is_empty(),
            "a colour clause followed by prose is not this clause"
        );
        assert_eq!(suffix, prose);
    }

    /// CR 111.3: the colour clause is read from the suffix in either position —
    /// alone (Godsire) or trailing a keyword clause — the printed full stop is
    /// optional, and everything the clause does not take survives verbatim.
    #[test]
    fn relative_pronoun_color_suffix_keeps_text_it_does_not_take() {
        // Godsire, with and without the printed full stop.
        let (suffix, colors) = strip_token_color_suffix("that's red, green, and white");
        assert_eq!(suffix, "", "the clause is the whole suffix");
        assert_eq!(
            colors,
            vec![ManaColor::Red, ManaColor::Green, ManaColor::White]
        );
        for clause in [
            "create an 8/8 Beast creature token that's red, green, and white",
            "create an 8/8 Beast creature token that's red, green, and white.",
        ] {
            let effect =
                try_parse_token(&clause.to_lowercase(), clause, &mut ParseContext::default())
                    .unwrap_or_else(|| panic!("`{clause}` must parse"));
            let Effect::Token { colors, .. } = effect else {
                panic!("expected Token effect, got {effect:?}");
            };
            assert_eq!(
                colors,
                vec![ManaColor::Red, ManaColor::Green, ManaColor::White],
                "`{clause}`: the list it names"
            );
        }

        // Trailing a keyword clause: the keyword text is not the clause's to
        // take. No printed card pairs a keyword clause with an explicit colour
        // list — the nearest printed forms are the keyword-plus-relative-colour
        // shape with "all colors" (Jared Carthalion's "+1: Create a 3/3 Kavu
        // creature token with trample that's all colors"; Mechtitan Core's
        // keyword list) — so this control is synthetic. The invariant it alone
        // pins: the explicit colour list is read from the suffix *after* the
        // keyword clause, and the keyword text survives for the keyword reader.
        let (suffix, colors) = strip_token_color_suffix("with flying that's red, green, and white");
        assert_eq!(suffix, "with flying");
        assert_eq!(
            colors,
            vec![ManaColor::Red, ManaColor::Green, ManaColor::White]
        );

        // A clause fused to the preceding word is not a word-boundary clause.
        let fused = "token-that's red, green, and white";
        assert_eq!(strip_token_color_suffix(fused), (fused, Vec::new()));

        // End to end: the reader runs before keyword parsing, so the clause it
        // declined to take still reaches the keyword list.
        let clause =
            "create a 1/1 green Soldier creature token with flying that's red, green, and white";
        let effect = try_parse_token(&clause.to_lowercase(), clause, &mut ParseContext::default())
            .expect("a keyword clause followed by a colour suffix must parse");
        let Effect::Token {
            colors,
            keywords,
            types,
            ..
        } = effect
        else {
            panic!("expected Token effect, got {effect:?}");
        };
        assert_eq!(
            colors,
            vec![ManaColor::Green, ManaColor::Red, ManaColor::White],
            "the prefix colour and the suffix colours merge without a duplicate"
        );
        assert_eq!(keywords, vec![Keyword::Flying]);
        assert_eq!(types, vec!["Creature".to_string(), "Soldier".to_string()]);
    }

    #[test]
    fn extract_static_cant_block_from_quoted_ability() {
        use crate::types::ability::TargetFilter;
        use crate::types::statics::StaticMode;

        let statics =
            extract_token_static_abilities(r#"with toxic 1 and "This token can't block.""#, "")
                .expect("the token body must lower");
        assert_eq!(statics.len(), 1);
        assert_eq!(statics[0].mode, StaticMode::CantBlock);
        assert_eq!(statics[0].affected, Some(TargetFilter::SelfRef));
    }

    #[test]
    fn extract_static_must_attack_from_named_token_quoted_ability() {
        use crate::types::ability::{TargetFilter, TypedFilter};
        use crate::types::statics::StaticMode;

        let statics = extract_token_static_abilities(
            r#"with flying, indestructible, and "The Void attacks each combat if able.""#,
            "The Void",
        )
        .expect("the token body must lower");
        assert_eq!(statics.len(), 1);
        assert_eq!(statics[0].mode, StaticMode::MustAttack);
        assert_eq!(statics[0].affected, Some(TargetFilter::SelfRef));

        let statics = extract_token_static_abilities(
            r#"with "Creatures you control attack each combat if able.""#,
            "Pirate",
        )
        .expect("the token body must lower");
        assert_eq!(statics.len(), 1);
        assert_eq!(statics[0].mode, StaticMode::MustAttack);
        assert_eq!(
            statics[0].affected,
            Some(TargetFilter::Typed(
                TypedFilter::creature().controller(crate::types::ability::ControllerRef::You),
            ))
        );
    }

    #[test]
    fn named_token_with_keywords_before_quoted_ability_preserves_keywords() {
        let text = r#"Create a legendary 5/5 black Horror Villain creature token named Regression Nullwatch with flying, indestructible, and "Regression Nullwatch attacks each combat if able.""#;
        let effect = try_parse_token(&text.to_lowercase(), text, &mut ParseContext::default())
            .expect("named token with quoted must-attack ability must parse");
        let Effect::Token { name, keywords, .. } = effect else {
            panic!("expected Effect::Token, got {effect:?}");
        };

        assert_eq!(name, "Regression Nullwatch");
        assert_eq!(keywords, vec![Keyword::Flying, Keyword::Indestructible]);
    }

    #[test]
    fn named_token_with_keywords_before_quoted_ability_preserves_must_attack() {
        use crate::types::ability::TargetFilter;
        use crate::types::statics::StaticMode;

        let text = r#"Create a legendary 5/5 black Horror Villain creature token named Regression Nullwatch with flying, indestructible, and "Regression Nullwatch attacks each combat if able.""#;
        let effect = try_parse_token(&text.to_lowercase(), text, &mut ParseContext::default())
            .expect("named token with quoted must-attack ability must parse");
        let Effect::Token {
            static_abilities, ..
        } = effect
        else {
            panic!("expected Effect::Token, got {effect:?}");
        };

        assert_eq!(static_abilities.len(), 1);
        assert_eq!(static_abilities[0].mode, StaticMode::MustAttack);
        assert_eq!(static_abilities[0].affected, Some(TargetFilter::SelfRef),);
    }

    #[test]
    fn extract_static_single_quoted_ability_with_apostrophe_content() {
        use crate::types::ability::TargetFilter;
        use crate::types::statics::StaticMode;

        // Anchored single-quoted span: open `'` follows `and `, close `'`
        // is the last apostrophe. The internal apostrophe in "can't" is
        // treated as content, not a delimiter.
        let statics = extract_token_static_abilities("and '~ can't block.'", "")
            .expect("the token body must lower");
        assert_eq!(statics.len(), 1);
        assert_eq!(statics[0].mode, StaticMode::CantBlock);
        assert_eq!(statics[0].affected, Some(TargetFilter::SelfRef));
    }

    #[test]
    fn extract_static_single_quoted_boost_by_count() {
        // Urza's Saga's chapter II ability: the create-token clause is itself
        // nested inside a double-quoted activated ability, so the granted
        // static uses single quotes. The Construct token must enter with the
        // +1/+1 modifier or it dies to SBAs as a 0/0 immediately.
        let statics = extract_token_static_abilities(
            "with 'This token gets +1/+1 for each artifact you control.'",
            "Construct",
        )
        .expect("the token body must lower");
        assert_eq!(
            statics.len(),
            1,
            "expected one continuous static from single-quoted ability, got {statics:?}",
        );
    }

    #[test]
    fn extract_unquoted_equip_grant_from_token_with_clause() {
        use crate::types::ability::{ContinuousModification, Effect, TargetFilter};

        let statics = extract_token_static_abilities(
            r#"with "Equipped creature gets +1/+2" and equip {2}"#,
            "Sturdy Shield",
        )
        .expect("the token body must lower");
        assert!(
            statics.iter().any(|static_def| {
                static_def.modifications.iter().any(|modification| {
                    matches!(
                        modification,
                        ContinuousModification::GrantAbility { definition }
                            if matches!(
                                *definition.effect,
                                Effect::Attach {
                                    attachment: TargetFilter::SelfRef,
                                    ..
                                }
                            )
                    )
                })
            }),
            "expected unquoted equip cost to grant an Attach activated ability, got {statics:?}",
        );
    }

    #[test]
    fn extract_static_empty_when_no_quoted_ability() {
        let statics = extract_token_static_abilities("with flying and haste", "")
            .expect("the token body must lower");
        assert!(statics.is_empty());
    }

    /// SHAPE — CR 201.5a + CR 111.4: Toggo, Goblin Weaponsmith's Rock body
    /// (verbatim). Inside the nested grant, "Sacrifice Rock" names the token as
    /// that grant's source, so it lowers to an unbound `GrantingObject` (bound to
    /// the Rock at layer 6), and the grant's description renders the token's
    /// printed name while the host reference stays `~` (CR 201.5b).
    #[test]
    fn toggo_rock_nested_grant_names_the_rock() {
        use crate::types::ability::{AbilityCost, FilterProp, TypedFilter};
        use crate::types::statics::StaticMode;

        fn sacrifice_target(cost: &AbilityCost) -> Option<&TargetFilter> {
            match cost {
                AbilityCost::Sacrifice(sac) => Some(&sac.target),
                AbilityCost::Composite { costs } | AbilityCost::OneOf { costs } => {
                    costs.iter().find_map(sacrifice_target)
                }
                _ => None,
            }
        }

        let statics = extract_token_static_abilities(
            "with \"Equipped creature has '{1}, {T}, Sacrifice Rock: This creature deals 2 damage to any target'\" and equip {1}",
            "Rock",
        )
        .expect("Toggo's Rock body must lower");
        // Reach-guard: the equipped-creature grant and the equip grant.
        assert_eq!(statics.len(), 2, "{statics:#?}");
        let grant = statics
            .iter()
            .find(|def| {
                def.affected
                    == Some(TargetFilter::Typed(
                        TypedFilter::creature().properties(vec![FilterProp::EquippedBy]),
                    ))
            })
            .expect("CR 301.5a: the equipped-creature grant static");
        assert_eq!(grant.mode, StaticMode::Continuous);
        let [ContinuousModification::GrantAbility { definition }] = grant.modifications.as_slice()
        else {
            panic!("expected one GrantAbility, got {:#?}", grant.modifications);
        };
        assert_eq!(
            definition.cost.as_ref().and_then(sacrifice_target),
            Some(&TargetFilter::GrantingObject { bound: None }),
            "CR 201.5a: Sacrifice Rock names the granting Rock, not the host"
        );
        assert_eq!(
            definition.description.as_deref(),
            Some("{1}, {T}, Sacrifice Rock: ~ deals 2 damage to any target"),
            "CR 201.5a + CR 201.5b: the cost names Rock, the effect source stays the host"
        );
        assert!(
            statics.iter().any(|def| {
                def.affected == Some(TargetFilter::SelfRef)
                    && def.modifications.iter().any(|m| {
                        matches!(
                            m,
                            ContinuousModification::GrantAbility { definition }
                                if matches!(
                                    *definition.effect,
                                    Effect::Attach { attachment: TargetFilter::SelfRef, .. }
                                )
                        )
                    })
            }),
            "CR 702.6a: the equip grant must be present"
        );
        let json = serde_json::to_string(&statics).expect("statics serialize");
        assert!(
            !json.contains(crate::parser::oracle_util::GRANTING_SELF_PLACEHOLDER),
            "the granter marker must not leak into the token's statics"
        );
    }

    #[test]
    fn token_with_quoted_trigger_and_activated_ability_grants_both() {
        let token = parse_token_description(
            "a tapped colorless artifact token named Meteorite with \"When this token enters, it deals 2 damage to any target\" and \"{T}: Add one mana of any color.\"",
        )
        .expect("expected token description");

        assert_eq!(token.name, "Meteorite");
        let modifications: Vec<_> = token
            .static_abilities
            .iter()
            .flat_map(|static_definition| static_definition.modifications.iter())
            .collect();
        assert!(
            modifications.iter().any(|modification| matches!(
                modification,
                ContinuousModification::GrantTrigger { .. }
            )),
            "expected quoted ETB ability to become a granted trigger: {modifications:?}",
        );
        assert!(
            modifications.iter().any(|modification| matches!(
                modification,
                ContinuousModification::GrantAbility { .. }
            )),
            "expected quoted tap ability to become a granted activated ability: {modifications:?}",
        );
    }

    #[test]
    fn ghalta_and_mavren_dinosaur_mode_shape() {
        // CR 508.4: leading "tapped and attacking" modifier before the P/T,
        // not the trailing "...that's tapped and attacking" form. Positive
        // reach-guard: the `Some(..)` match itself — on unfixed code
        // (missing leading-modifier arms) this returns `None` and the whole
        // clause falls back to `Effect::Unimplemented`.
        let txt = "Create a tapped and attacking X/X green Dinosaur creature token with trample, \
            where X is the greatest power among other attacking creatures.";
        let effect = try_parse_token(&txt.to_lowercase(), txt, &mut ParseContext::default())
            .expect("expected Token effect, not None (leading-modifier loop must consume the full 'tapped and attacking' phrase)");
        let Effect::Token {
            tapped,
            enters_attacking,
            power,
            toughness,
            types,
            keywords,
            ..
        } = effect
        else {
            panic!("expected Effect::Token, got {effect:?}");
        };
        assert!(
            tapped,
            "leading 'tapped and attacking' must set tapped=true"
        );
        assert!(
            enters_attacking,
            "leading 'tapped and attacking' must set enters_attacking=true"
        );
        let expected = crate::parser::oracle_quantity::parse_cda_quantity(
            "the greatest power among other attacking creatures",
        )
        .expect("greatest-power-among-other-attacking-creatures quantity must parse");
        let expected_pt = PtValue::Quantity(expected);
        assert_eq!(
            power,
            expected_pt.clone(),
            "X/X power must resolve to the greatest power among other attacking creatures"
        );
        assert_eq!(
            toughness, expected_pt,
            "X/X toughness must equal power's quantity expression"
        );
        assert!(
            types.iter().any(|t| t == "Dinosaur"),
            "types must include Dinosaur, got {types:?}"
        );
        assert!(
            keywords.contains(&Keyword::Trample),
            "token must have trample, got {keywords:?}"
        );
    }

    #[test]
    fn pugnacious_pugilist_devil_mode_shape() {
        // Pugnacious Pugilist / Maestros Diabolist share this exact
        // leading-modifier clause shape with Ghalta and Mavren's mode 1 —
        // locks in the sibling-card coverage claim (cargo coverage, run
        // separately, is the regression gate for those 2 cards by name).
        let txt = "create a tapped and attacking 1/1 red Devil creature token with \
            \"When ~ dies, it deals 1 damage to any target.\"";
        let effect = try_parse_token(&txt.to_lowercase(), txt, &mut ParseContext::default())
            .expect("expected Token effect, not None");
        let Effect::Token {
            tapped,
            enters_attacking,
            power,
            toughness,
            types,
            ..
        } = effect
        else {
            panic!("expected Effect::Token, got {effect:?}");
        };
        assert!(
            tapped,
            "leading 'tapped and attacking' must set tapped=true"
        );
        assert!(
            enters_attacking,
            "leading 'tapped and attacking' must set enters_attacking=true"
        );
        assert_eq!(power, PtValue::Fixed(1), "fixed 1/1 token power");
        assert_eq!(toughness, PtValue::Fixed(1), "fixed 1/1 token toughness");
        assert!(
            types.iter().any(|t| t == "Devil"),
            "types must include Devil, got {types:?}"
        );
    }

    #[test]
    fn leading_attacking_without_tapped_shape() {
        // Building-block test (not a single card): the bare leading
        // "attacking " arm completes the same three-way flag pair
        // `parse_copy_token_entry_modifiers` already exposes for copy tokens
        // (token.rs:192). No currently-unsupported non-copy card needs this
        // arm alone; this proves the building block itself.
        let txt = "create an attacking 4/4 green beast creature token";
        let effect = try_parse_token(&txt.to_lowercase(), txt, &mut ParseContext::default())
            .expect("expected Token effect, not None");
        let Effect::Token {
            tapped,
            enters_attacking,
            power,
            toughness,
            types,
            ..
        } = effect
        else {
            panic!("expected Effect::Token, got {effect:?}");
        };
        assert!(!tapped, "bare leading 'attacking' must NOT set tapped=true");
        assert!(
            enters_attacking,
            "bare leading 'attacking' must set enters_attacking=true"
        );
        assert_eq!(power, PtValue::Fixed(4));
        assert_eq!(toughness, PtValue::Fixed(4));
        assert!(types.iter().any(|t| t == "Beast"), "got {types:?}");
    }

    #[test]
    fn plural_that_are_tapped_and_attacking_suffix_strips() {
        // CR 508.4 + CR 506.3a: "create two 1/1 white Cat creature tokens that
        // are tapped and attacking" (Leonin Warleader) should set both
        // `tapped` and `enters_attacking` on each token.
        let effect = try_parse_token(
            &"create two 1/1 white cat creature tokens that are tapped and attacking"
                .to_lowercase(),
            "create two 1/1 white Cat creature tokens that are tapped and attacking",
            &mut ParseContext::default(),
        );
        match effect {
            Some(Effect::Token {
                tapped,
                enters_attacking,
                count,
                ..
            }) => {
                assert!(tapped, "plural 'that are' clause must set tapped=true");
                assert!(
                    enters_attacking,
                    "plural 'that are' clause must set enters_attacking=true"
                );
                assert!(matches!(count, QuantityExpr::Fixed { value: 2 }));
            }
            other => panic!("Expected Token effect, got {:?}", other),
        }
    }

    #[test]
    fn plural_that_are_attacking_suffix_strips_without_tapping() {
        // CR 508.4: Parhelion II-style tokens enter attacking without being
        // tapped unless the effect explicitly says tapped.
        let effect = try_parse_token(
            &"create two 4/4 white angel creature tokens with flying and vigilance that are attacking"
                .to_lowercase(),
            "create two 4/4 white Angel creature tokens with flying and vigilance that are attacking",
            &mut ParseContext::default(),
        );
        match effect {
            Some(Effect::Token {
                tapped,
                enters_attacking,
                count,
                keywords,
                ..
            }) => {
                assert!(!tapped, "attacking-only clause must not set tapped=true");
                assert!(
                    enters_attacking,
                    "plural 'that are attacking' clause must set enters_attacking=true"
                );
                assert!(matches!(count, QuantityExpr::Fixed { value: 2 }));
                assert_eq!(keywords, vec![Keyword::Flying, Keyword::Vigilance]);
            }
            other => panic!("Expected Token effect, got {:?}", other),
        }
    }

    /// CR 706.2: "create a number of Treasure tokens equal to the result"
    /// (Bucknard's Everfull Purse). "the result" of the die roll flows through
    /// `EventContextAmount`, not a `Variable("count")` fallback. Regression for
    /// the count→0 bug where the count was a stringly-typed Variable.
    #[test]
    fn token_count_equal_to_the_result_is_event_context_amount() {
        let effect = try_parse_token(
            "create a number of treasure tokens equal to the result",
            "Create a number of Treasure tokens equal to the result",
            &mut ParseContext::default(),
        )
        .expect("expected Token effect");
        let Effect::Token { count, .. } = effect else {
            panic!("expected Token effect, got {effect:?}");
        };
        assert_eq!(
            count,
            QuantityExpr::Ref {
                qty: QuantityRef::EventContextAmount
            },
            "die-roll result count must resolve to EventContextAmount, not Variable"
        );
    }

    /// CR 205.4a + CR 704.5j: A "legendary" (or "snow"/"basic") supertype in the
    /// inline token grammar must be captured onto `Effect::Token.supertypes`, not
    /// silently stripped. Covers the whole class of legendary tokens (Marit Lage
    /// from Dark Depths, the Pia Nalaar Construct, etc.) so the legend rule
    /// applies. Building-block-level: exercises the supertype-capture path, not a
    /// single card's full Oracle text.
    #[test]
    fn token_captures_legendary_supertype() {
        use crate::types::card_type::Supertype;

        let effect = try_parse_token(
            "create marit lage, a legendary 20/20 black avatar creature token with flying and indestructible",
            "create Marit Lage, a legendary 20/20 black Avatar creature token with flying and indestructible",
            &mut ParseContext::default(),
        )
        .expect("expected Token effect");
        let Effect::Token {
            name,
            supertypes,
            power,
            toughness,
            keywords,
            ..
        } = effect
        else {
            panic!("expected Token effect, got {effect:?}");
        };
        assert_eq!(name, "Marit Lage");
        assert_eq!(
            supertypes,
            vec![Supertype::Legendary],
            "the 'legendary' supertype must be captured, not discarded"
        );
        assert_eq!(power, PtValue::Fixed(20));
        assert_eq!(toughness, PtValue::Fixed(20));
        assert!(keywords.contains(&Keyword::Flying));
        assert!(keywords.contains(&Keyword::Indestructible));
    }

    /// CR 111.3 + CR 205.4a: Supertypes after the color descriptor belong
    /// to the created token's type line.
    ///
    /// Synthetic shape: no printed card creates a colorless legendary snow
    /// artifact token. Combining both supertypes checks that the stripper
    /// collects every supertype after the color in order, which no single
    /// printed token shows. Nearest printed witness: Svella, Ice Shaper's
    /// "colorless snow artifact token named Icy Manalith".
    #[test]
    fn named_noncreature_token_captures_supertypes_after_color() {
        let clause = "create a colorless legendary snow artifact token named Winter Relic";
        let effect = try_parse_token(&clause.to_lowercase(), clause, &mut ParseContext::default())
            .expect("expected Token effect");
        let Effect::Token {
            name,
            types,
            supertypes,
            ..
        } = effect
        else {
            panic!("expected Token effect, got {effect:?}");
        };
        assert_eq!(name, "Winter Relic");
        assert_eq!(types, ["Artifact"]);
        assert_eq!(supertypes, [Supertype::Legendary, Supertype::Snow]);
    }

    #[test]
    fn token_with_cant_block_produces_static() {
        let effect = try_parse_token(
            &"create a 1/1 colorless phyrexian mite artifact creature token with toxic 1 and \"this token can't block.\"".to_lowercase(),
            "create a 1/1 colorless Phyrexian Mite artifact creature token with toxic 1 and \"This token can't block.\"",
            &mut ParseContext::default(),
        );
        if let Some(Effect::Token {
            static_abilities, ..
        }) = effect
        {
            assert_eq!(
                static_abilities.len(),
                1,
                "Expected CantBlock static on token"
            );
            assert_eq!(
                static_abilities[0].mode,
                crate::types::statics::StaticMode::CantBlock
            );
        } else {
            panic!("Expected Token effect, got {:?}", effect);
        }
    }

    /// CR 508.4 + CR 107.3: "tokens that are tapped and attacking, where X is
    /// the number of +1/+1 counters on ~" (Anim Pakal, Thousandth Moon).
    /// The ", where X is …" clause used to defeat the eof-anchored scan and
    /// leave `tapped`/`enters_attacking` both false.
    #[test]
    fn tapped_and_attacking_with_trailing_where_x_clause() {
        use crate::types::ability::ObjectScope;
        use crate::types::counter::CounterType;

        let text = "create x 1/1 colorless gnome artifact creature tokens that are tapped and attacking, where x is the number of +1/+1 counters on ~";
        let effect = try_parse_token(
            text,
            "Create X 1/1 colorless Gnome artifact creature tokens that are tapped and attacking, where X is the number of +1/+1 counters on ~",
            &mut ParseContext::default(),
        )
        .expect("expected Token effect");
        let Effect::Token {
            tapped,
            enters_attacking,
            count,
            ..
        } = effect
        else {
            panic!("expected Token effect, got {effect:?}");
        };
        assert!(tapped, "tokens must enter tapped");
        assert!(enters_attacking, "tokens must enter attacking");
        assert!(
            matches!(
                count,
                QuantityExpr::Ref {
                    qty: QuantityRef::CountersOn {
                        scope: ObjectScope::Source,
                        counter_type: Some(CounterType::Plus1Plus1),
                    }
                }
            ),
            "X count must resolve to CountersOn(Source, P1P1), got {count:?}"
        );
    }

    /// CR 111.3 + CR 702.10 (Haste) + CR 105.1/105.2 (all five colors):
    /// Mechtitan Core's token has a "with <keywords> that's all colors" suffix
    /// where the "that's all colors" color clause trails the keyword list. The
    /// final keyword ("haste") and the all-five-colors characteristic must both
    /// survive parsing. Building-block regression for the whole class of
    /// "create <token> with <keywords> that's all colors" effects.
    #[test]
    fn token_with_keywords_then_thats_all_colors_keeps_haste_and_colors() {
        use crate::types::mana::ManaColor;

        let text = "create mechtitan, a legendary 10/10 construct artifact creature token with flying, vigilance, trample, lifelink, and haste that's all colors";
        let effect = try_parse_token(
            text,
            "Create Mechtitan, a legendary 10/10 Construct artifact creature token with flying, vigilance, trample, lifelink, and haste that's all colors",
            &mut ParseContext::default(),
        )
        .expect("expected Token effect");
        let Effect::Token {
            keywords, colors, ..
        } = effect
        else {
            panic!("expected Token effect, got {effect:?}");
        };
        assert!(
            keywords.contains(&Keyword::Haste),
            "the trailing keyword before \"that's all colors\" must survive: {keywords:?}",
        );
        for keyword in [
            Keyword::Flying,
            Keyword::Vigilance,
            Keyword::Trample,
            Keyword::Lifelink,
        ] {
            assert!(
                keywords.contains(&keyword),
                "{keyword:?} must be present: {keywords:?}",
            );
        }
        for color in ManaColor::ALL {
            assert!(
                colors.contains(&color),
                "\"that's all colors\" must set {color:?}: {colors:?}",
            );
        }
        assert_eq!(
            colors.len(),
            5,
            "all-colors must be exactly the five WUBRG colors: {colors:?}",
        );
    }

    /// CR 111.3 + CR 105.1/105.2: the all-colors clause may be the whole token
    /// suffix, without a preceding `with <keyword>` list.
    #[test]
    fn token_thats_all_colors_without_keywords_sets_colors() {
        use crate::types::mana::ManaColor;

        let text = "create a 2/2 elemental creature token that's all colors";
        let effect = try_parse_token(
            text,
            "Create a 2/2 Elemental creature token that's all colors",
            &mut ParseContext::default(),
        )
        .expect("expected Token effect");
        let Effect::Token {
            colors, keywords, ..
        } = effect
        else {
            panic!("expected Token effect, got {effect:?}");
        };
        assert!(keywords.is_empty());
        assert_eq!(colors, ManaColor::ALL.to_vec());
    }

    /// CR 105.1/105.2 + CR 107.3: stripping the all-colors suffix must not drop
    /// the trailing `where X is ...` binding for variable token counts.
    #[test]
    fn token_all_colors_where_clause_keeps_x_binding() {
        use crate::types::mana::ManaColor;

        let text = "Create X 1/1 Stained Glass artifact creature tokens that are all colors, where X is the number of creatures you control";
        let effect = try_parse_token(&text.to_lowercase(), text, &mut ParseContext::default())
            .expect("expected Token effect");
        let Effect::Token { colors, count, .. } = effect else {
            panic!("expected Token effect, got {effect:?}");
        };
        assert_eq!(colors, ManaColor::ALL.to_vec());
        let QuantityExpr::Ref {
            qty:
                QuantityRef::ObjectCount {
                    filter: TargetFilter::Typed(tf),
                },
        } = count
        else {
            panic!("expected where-clause to bind X to an ObjectCount, got {count:?}");
        };
        assert_eq!(tf.controller, Some(ControllerRef::You));
        assert!(
            tf.type_filters.contains(&TypeFilter::Creature),
            "X must count controlled creatures, got {:?}",
            tf.type_filters
        );
    }

    /// CR 508.4 + CR 506.3a: Adeline, Resplendent Cathar — "for each opponent,
    /// create … token that's tapped and attacking that player or a planeswalker
    /// they control." The trailing defender phrase must not defeat the inline
    /// modifier (issue #3303).
    #[test]
    fn token_thats_tapped_and_attacking_that_player_suffix_sets_flags() {
        let text = "create a 1/1 white human creature token that's tapped and attacking that player or a planeswalker they control";
        let effect = try_parse_token(&text.to_lowercase(), text, &mut ParseContext::default())
            .expect("expected Token effect");
        let Effect::Token {
            tapped,
            enters_attacking,
            attack_destination,
            ..
        } = effect
        else {
            panic!("expected Token effect");
        };
        assert!(tapped, "Human token must enter tapped");
        assert!(
            enters_attacking,
            "Human token must enter attacking despite trailing defender phrase"
        );
        assert_eq!(
            attack_destination,
            TokenAttackDestination::Player {
                player: ControllerRef::DefendingPlayer {
                    reading: AttackRelationReading::Current
                },
                scope: NamedDefenderScope::PlayerOrPlaneswalker,
            },
            "the trailing defender phrase names the destination"
        );
    }

    /// CR 508.4: the destination phrase after "attacking" names the defending
    /// player (optionally "or a planeswalker they control") and must end the
    /// clause; any other continuation is not a destination.
    #[test]
    fn token_attack_destination_phrase_ends_the_clause() {
        let player = |scope| TokenAttackDestination::Player {
            player: ControllerRef::DefendingPlayer {
                reading: AttackRelationReading::Current,
            },
            scope,
        };
        for (input, scope) in [
            (" that player", NamedDefenderScope::Player),
            (" that opponent", NamedDefenderScope::Player),
            (" that player.", NamedDefenderScope::Player),
            (
                " that player or a planeswalker they control",
                NamedDefenderScope::PlayerOrPlaneswalker,
            ),
            (" that player, where X is 2", NamedDefenderScope::Player),
        ] {
            let (_, destination) = parse_token_attack_destination(input)
                .unwrap_or_else(|error| panic!("{input:?} must parse: {error:?}"));
            assert_eq!(destination, player(scope), "{input:?}");
        }
        for input in [
            " that player's planeswalker",
            " that player and",
            " that creature",
            " attacking",
        ] {
            assert!(
                parse_token_attack_destination(input).is_err(),
                "{input:?} is not a destination"
            );
        }
    }

    /// CR 508.4: the leading "tapped and attacking" modifier names no defender.
    #[test]
    fn leading_tapped_and_attacking_modifier_names_no_destination() {
        let text = "Create a tapped and attacking X/X green Dinosaur creature token with trample, where X is the greatest power among other attacking creatures.";
        let effect = try_parse_token(&text.to_lowercase(), text, &mut ParseContext::default())
            .expect("expected Token effect");
        let Effect::Token {
            enters_attacking,
            attack_destination,
            ..
        } = effect
        else {
            panic!("expected Token effect");
        };
        assert!(
            enters_attacking,
            "reach guard: the leading modifier applied"
        );
        assert_eq!(
            attack_destination,
            TokenAttackDestination::ControllerChooses
        );
    }

    /// CR 111.4 + CR 111.1: A registry-defined named token (here the Mutavault
    /// land token) parses to a complete `Effect::Token` sourced from the
    /// predefined-token catalog, instead of dropping to `Effect::Unimplemented`.
    /// Verifies the registry building block (`known_token_body_by_name`) covers
    /// the whole class of catalog named tokens, not a hardcoded allowlist.
    #[test]
    fn registry_named_land_token_parses_with_tapped() {
        let text = "Create a tapped Mutavault token.";
        let effect = try_parse_token(&text.to_lowercase(), text, &mut ParseContext::default())
            .expect("registry named token must parse, not Unimplemented");
        let Effect::Token {
            name,
            types,
            power,
            toughness,
            tapped,
            count,
            ..
        } = effect
        else {
            panic!("expected Token effect, got {effect:?}");
        };
        assert_eq!(name, "Mutavault");
        assert_eq!(types, vec!["Land".to_string()]);
        // CR 110.5b + CR 603.6d: the leading "tapped " word still flows through.
        assert!(tapped, "leading 'tapped' must set tapped=true");
        // CR 208.3: a noncreature (Land) token has no power/toughness; the
        // create-token default of 0/0 applies.
        assert_eq!(power, PtValue::Fixed(0));
        assert_eq!(toughness, PtValue::Fixed(0));
        assert!(matches!(count, QuantityExpr::Fixed { value: 1 }));
    }

    /// CR 111.4 + CR 111.1 + CR 208.1: A registry-defined named *creature* token
    /// (Ajani's Pridemate) fills its catalog power/toughness, color, and types
    /// from the registry body when the Oracle text omits them. Previously the
    /// missing P/T forced the parse to bail (a creature with no P/T returns
    /// None) and the card dropped to Unimplemented.
    #[test]
    fn registry_named_creature_token_fills_body_from_catalog() {
        use crate::types::mana::ManaColor;

        let text = "Create an Ajani's Pridemate token.";
        let effect = try_parse_token(&text.to_lowercase(), text, &mut ParseContext::default())
            .expect("registry named creature token must parse, not Unimplemented");
        let Effect::Token {
            name,
            types,
            power,
            toughness,
            colors,
            ..
        } = effect
        else {
            panic!("expected Token effect, got {effect:?}");
        };
        assert_eq!(name, "Ajani's Pridemate");
        assert!(
            types.iter().any(|t| t == "Creature")
                && types.iter().any(|t| t == "Cat")
                && types.iter().any(|t| t == "Soldier"),
            "catalog core type + subtypes must flow through, got {types:?}"
        );
        // CR 111.10: catalog characteristics fill in for text the effect omitted.
        assert_eq!(power, PtValue::Fixed(2));
        assert_eq!(toughness, PtValue::Fixed(2));
        assert_eq!(colors, vec![ManaColor::White]);
    }

    /// CR 111.4 + CR 111.1 + CR 111.11 (F1): a registry-defined named token
    /// whose catalog display name carries MTGJSON's trailing " Token" suffix
    /// ("Gingerbrute Token") still parses to the bare Oracle descriptor
    /// ("Gingerbrute") — the CR 111.11 card name the effect named — while
    /// types, P/T, and keywords keep filling from the catalog body.
    #[test]
    fn registry_named_token_with_suffixed_display_name_keeps_oracle_name() {
        use crate::types::keywords::Keyword;

        let text = "Create a Gingerbrute token.";
        let mut ctx = ParseContext {
            card_name: Some("Ginger, Queen of Sweets".to_string()),
            ..ParseContext::default()
        };
        let effect = try_parse_token(&text.to_lowercase(), text, &mut ctx)
            .expect("suffixed-display-name registry token must parse, not Unimplemented");
        let Effect::Token {
            name,
            types,
            power,
            toughness,
            colors,
            keywords,
            ..
        } = effect
        else {
            panic!("expected Effect::Token, got {effect:?}");
        };
        // THE DISCRIMINATOR. Reverting the F1 parser edit returns the catalog
        // display name ("Gingerbrute Token") and this fails.
        assert_eq!(name, "Gingerbrute");
        // Reach-guards: the catalog body still flows through, proving the
        // registry lookup fired rather than a bare-name fallback.
        assert!(
            types.iter().any(|t| t == "Creature")
                && types.iter().any(|token_type| token_type == "Food")
                && types.iter().any(|token_type| token_type == "Golem"),
            "catalog core type + subtypes must flow through, got {types:?}"
        );
        assert_eq!(power, PtValue::Fixed(1));
        assert_eq!(toughness, PtValue::Fixed(1));
        assert!(
            colors.is_empty(),
            "Gingerbrute is colorless, got {colors:?}"
        );
        assert!(
            keywords.contains(&Keyword::Haste),
            "catalog haste must flow through, got {keywords:?}"
        );
    }

    #[test]
    fn source_defined_named_creature_token_lookup_does_not_invent_fixed_pt() {
        use crate::types::mana::ManaColor;

        let text = "Create a 7/7 Ooze token.";
        let mut ctx = ParseContext {
            card_name: Some("Slime Molding".to_string()),
            ..ParseContext::default()
        };
        let effect = try_parse_token(&text.to_lowercase(), text, &mut ctx)
            .expect("source-defined named Ooze token must parse, not Unimplemented");
        let Effect::Token {
            name,
            types,
            power,
            toughness,
            colors,
            ..
        } = effect
        else {
            panic!("expected Effect::Token, got {effect:?}");
        };

        assert_eq!(name, "Ooze");
        assert!(types.iter().any(|t| t == "Creature"));
        assert!(types.iter().any(|t| t == "Ooze"));
        assert_eq!(colors, vec![ManaColor::Green]);
        assert_eq!(power, PtValue::Fixed(7));
        assert_eq!(toughness, PtValue::Fixed(7));
    }

    #[test]
    fn fixed_source_scoped_named_creature_token_still_fills_omitted_pt() {
        use crate::types::mana::ManaColor;

        let text = "Create an Ooze token.";
        let mut ctx = ParseContext {
            card_name: Some("Rot Like the Scum You Are".to_string()),
            ..ParseContext::default()
        };
        let effect = try_parse_token(&text.to_lowercase(), text, &mut ctx)
            .expect("fixed source-scoped Ooze token must parse, not Unimplemented");
        let Effect::Token {
            name,
            types,
            power,
            toughness,
            colors,
            ..
        } = effect
        else {
            panic!("expected Effect::Token, got {effect:?}");
        };

        assert_eq!(name, "Ooze");
        assert!(types.iter().any(|t| t == "Creature"));
        assert!(types.iter().any(|t| t == "Ooze"));
        assert_eq!(colors, vec![ManaColor::Green]);
        assert_eq!(power, PtValue::Fixed(2));
        assert_eq!(toughness, PtValue::Fixed(2));
    }

    /// CR 111.1 + CR 111.4 + CR 208.1: ordinary subtype display names are not
    /// token identities when the registry has multiple distinct bodies for the
    /// same name. The Oracle text must supply the missing body characteristics
    /// ("2/2 green Bear creature", "4/4 white Angel creature with flying", etc.)
    /// instead of inheriting whichever catalog entry appears first.
    #[test]
    fn ambiguous_registry_subtype_name_does_not_guess_body() {
        use crate::types::mana::ManaColor;

        assert!(
            crate::types::token_presets::known_token_body_by_name("Bear").is_none(),
            "Bear has multiple catalog bodies and must not pick the first one"
        );

        let text = "Create a Bear token.";
        assert!(
            try_parse_token(&text.to_lowercase(), text, &mut ParseContext::default()).is_none(),
            "a bare ambiguous subtype name must remain unsupported until Oracle text supplies P/T"
        );

        let mut ctx = ParseContext {
            card_name: Some("The Earth King".to_string()),
            ..ParseContext::default()
        };
        let effect = try_parse_token(&text.to_lowercase(), text, &mut ctx)
            .expect("source-scoped Bear token must resolve through the catalog");
        let Effect::Token {
            name,
            types,
            power,
            toughness,
            colors,
            ..
        } = effect
        else {
            panic!("expected Token effect, got {effect:?}");
        };
        assert_eq!(name, "Bear");
        assert_eq!(types, vec!["Creature".to_string(), "Bear".to_string()]);
        assert_eq!(power, PtValue::Fixed(4));
        assert_eq!(toughness, PtValue::Fixed(4));
        assert_eq!(colors, vec![ManaColor::Green]);
    }

    /// CR 111.10: The hardcoded predefined-subtype tokens (Treasure, Food, …)
    /// must keep resolving to their canonical artifact identity even though the
    /// registry fallthrough was added — no regression for the existing class.
    #[test]
    fn predefined_subtype_tokens_still_resolve() {
        for (descriptor, expected) in [
            (
                "Treasure",
                vec!["Artifact".to_string(), "Treasure".to_string()],
            ),
            ("Food", vec!["Artifact".to_string(), "Food".to_string()]),
            ("Clue", vec!["Artifact".to_string(), "Clue".to_string()]),
        ] {
            let (name, types) = known_named_token_identity(descriptor, None)
                .expect("predefined subtype must resolve");
            assert_eq!(name, descriptor);
            assert_eq!(types, expected);
        }
    }

    /// CR 111.10e: Shard tokens fall through to `known_registry_token_identity`
    /// (`known-tokens.toml`) rather than the inline artifact match, so both
    /// direct identity lookup and end-to-end token clause parsing (Niko, Light
    /// of Hope, Niko Aris, Niko, Spark of Victory, and source-less unique-body
    /// fallback) emit Enchantment — Shard rather than Artifact — Shard.
    #[test]
    fn shard_token_clause_parses_as_enchantment() {
        for source in [
            None,
            Some("Niko, Light of Hope"),
            Some("Niko Aris"),
            Some("Niko, Spark of Victory"),
        ] {
            let (identity_name, identity_types) = known_named_token_identity("Shard", source)
                .expect("Shard must resolve via registry");
            assert_eq!(identity_name, "Shard");
            assert_eq!(
                identity_types,
                vec!["Enchantment".to_string(), "Shard".to_string()],
                "CR 111.10e: Shard must resolve as Enchantment — Shard for source {source:?}"
            );
        }

        let clause = "Create two Shard tokens.";
        let effect = try_parse_token(&clause.to_lowercase(), clause, &mut ParseContext::default())
            .expect("Shard token clause must parse");
        let Effect::Token { name, types, .. } = effect else {
            panic!("expected Effect::Token, got {effect:?}");
        };
        assert_eq!(name, "Shard");
        assert_eq!(types, vec!["Enchantment".to_string(), "Shard".to_string()]);

        let spark_clause =
            "Create X Shard tokens, where X is the number of other creatures you control.";
        let mut spark_ctx = ParseContext {
            card_name: Some("Niko, Spark of Victory".to_string()),
            ..ParseContext::default()
        };
        let spark_effect =
            try_parse_token(&spark_clause.to_lowercase(), spark_clause, &mut spark_ctx)
                .expect("Niko, Spark of Victory Shard token clause must parse");
        let Effect::Token {
            name: spark_name,
            types: spark_types,
            ..
        } = spark_effect
        else {
            panic!("expected Effect::Token, got {spark_effect:?}");
        };
        assert_eq!(spark_name, "Shard");
        assert_eq!(
            spark_types,
            vec!["Enchantment".to_string(), "Shard".to_string()]
        );
    }
}

#[cfg(test)]
mod kazar_token_landfall_tests {
    use super::*;
    use crate::types::ability::ContinuousModification;

    /// Ka-Zar of the Savage Land's Zabu token: the granted ability text carries
    /// an italicized "Landfall —" ability-word prefix (CR 207.2c) before the
    /// trigger keyword. The token-ability classifier must strip the ability word
    /// and recognize the inner trigger (CR 603.1 / CR 603.6a) as a `GrantTrigger`
    /// static modification — not the `GrantAbility(Unimplemented[landfall])`
    /// catch-all produced before the fix.
    #[test]
    fn zabu_token_landfall_trigger_parses_as_grant_trigger() {
        let txt = "Create Zabu, a legendary 2/2 green Cat creature token with \"Landfall — Whenever a land you control enters, put a +1/+1 counter on Zabu.\"";
        let effect = try_parse_token(&txt.to_lowercase(), txt, &mut ParseContext::default())
            .expect("Zabu token line must parse");
        let Effect::Token {
            name,
            supertypes,
            static_abilities,
            ..
        } = effect
        else {
            panic!("expected Effect::Token, got {effect:?}");
        };
        assert_eq!(name, "Zabu");
        assert!(
            supertypes.contains(&Supertype::Legendary),
            "Zabu must be legendary, got {supertypes:?}"
        );
        let grant_trigger = static_abilities
            .iter()
            .flat_map(|def| def.modifications.iter())
            .find_map(|m| match m {
                ContinuousModification::GrantTrigger { trigger } => Some(trigger),
                _ => None,
            });
        let trigger = grant_trigger.unwrap_or_else(|| {
            panic!("landfall trigger must classify as GrantTrigger, got {static_abilities:#?}")
        });
        // CR 603.6a: the inner trigger is a zone-change (ETB) trigger.
        assert_eq!(
            trigger.mode,
            crate::types::triggers::TriggerMode::ChangesZone
        );
        // No residual Unimplemented landfall effect anywhere in the parsed token.
        assert!(
            // allow-noncombinator: test assertion scanning debug output, not parsing dispatch.
            !format!("{static_abilities:?}").contains("Unimplemented"),
            "token ability must have no residual Unimplemented effect"
        );
    }

    /// The catalog-token path (`inject_catalog_token_abilities`) re-parses the
    /// preset `rules_text` through `classify_quoted_inner`. The Zabu preset's
    /// rules_text begins with the "Landfall —" ability word; the same strip must
    /// apply so the runtime injection yields a `GrantTrigger`, not a
    /// `GrantAbility(Unimplemented)`.
    #[test]
    fn catalog_landfall_rules_text_classifies_as_grant_trigger() {
        // Mirror the runtime path (`catalog_rules_text_abilities`), which
        // normalizes the token's name to `~` before classification (CR 201.5).
        let rules_text = crate::parser::oracle_util::normalize_card_name_refs(
            "Landfall — Whenever a land you control enters, put a +1/+1 counter on Zabu.",
            "Zabu",
        );
        let mods = crate::parser::oracle_static::classify_quoted_inner(&rules_text);
        assert!(
            mods.iter()
                .any(|m| matches!(m, ContinuousModification::GrantTrigger { .. })),
            "catalog rules_text must classify as GrantTrigger, got {mods:?}"
        );
        assert!(
            // allow-noncombinator: test assertion scanning debug output, not parsing dispatch.
            !format!("{mods:?}").contains("Unimplemented"),
            "catalog classification must have no residual Unimplemented effect"
        );
    }

    /// Full-card parse: Ka-Zar's three lines (look at top, play lands from top,
    /// ETB token with landfall) must produce zero residual `Unimplemented`
    /// effects after the ability-word strip fix.
    #[test]
    fn kazar_full_card_no_residual_unimplemented() {
        let oracle = "You may look at the top card of your library any time.\n\
            You may play lands from the top of your library.\n\
            When Ka-Zar of the Savage Land enters, create Zabu, a legendary 2/2 green Cat creature token with \"Landfall — Whenever a land you control enters, put a +1/+1 counter on Zabu.\"";
        let parsed = crate::parser::oracle::parse_oracle_text(
            oracle,
            "Ka-Zar of the Savage Land",
            &[],
            &["Legendary".to_string(), "Creature".to_string()],
            &["Human".to_string(), "Warrior".to_string()],
        );
        let debug = format!("{parsed:?}");
        assert!(
            // allow-noncombinator: test assertion scanning debug output, not parsing dispatch.
            !debug.contains("Unimplemented"),
            "Ka-Zar must parse to zero residual Unimplemented, got: {debug}"
        );
    }
}

#[cfg(test)]
mod granted_activated_pump_tests {
    use super::*;
    use crate::types::ability::{AbilityCost, AbilityKind, Duration};
    use crate::types::mana::{ManaCost, ManaCostShard};

    const DRAGON_EGG_TOKEN_CLAUSE: &str = "Create a 2/2 red Dragon creature token with flying and \"{R}: This token gets +1/+0 until end of turn.\"";
    /// Nesting Dragon's nested single-quoted binding, masked as one span by
    /// `strip_quoted_segments` (verbatim Oracle text).
    const NESTING_DRAGON: &str = "Flying\nLandfall — Whenever a land you control enters, create a 0/2 red Dragon Egg creature token with defender and \"When this token dies, create a 2/2 red Dragon creature token with flying and '{R}: This token gets +1/+0 until end of turn.'\"";
    /// Brood Keeper is the in-corpus control: the same granted ability reaching a
    /// token through the `It has \"…\"` path, which already carried the guard one
    /// level down (`parse_quoted_rule_static_modifications`).
    const BROOD_KEEPER: &str = "Whenever an Aura becomes attached to this creature, create a 2/2 red Dragon creature token with flying. It has \"{R}: This creature gets +1/+0 until end of turn.\"";

    /// CR 602.1 + CR 602.1a + CR 604.1 + CR 611.2a: the token's granted ability is
    /// an ACTIVATED `{R}` pump +1/+0 on the recipient lasting until end of turn.
    ///
    /// Revert-failing at every assertion past the first: before the static-line
    /// guard, `push_parsed_statics` took the `parse_static_line_multi` early return
    /// and emitted `Continuous { SelfRef, [AddPower 1, AddToughness 0] }` — no
    /// granted ability at all, cost and duration dropped outright.
    ///
    /// Asserted as a SHAPE, never byte equality: Brood Keeper's wrapper is built by
    /// the `It has "…"` path and carries a `description`, while Dragon Egg's is built
    /// by `push_parsed_statics`' `classify_quoted_inner` fallback and carries none.
    fn assert_granted_red_pump(statics: &[StaticDefinition], token: &str) {
        assert_eq!(
            statics.len(),
            1,
            "{token}: expected exactly one static definition, got {statics:#?}"
        );
        let def = &statics[0];
        assert_eq!(
            def.affected,
            Some(TargetFilter::SelfRef),
            "{token}: the recipient must be the token itself"
        );
        assert_eq!(
            def.modifications.len(),
            1,
            "{token}: a bare AddPower/AddToughness would show up here — got {:#?}",
            def.modifications
        );
        let ContinuousModification::GrantAbility { definition } = &def.modifications[0] else {
            panic!(
                "{token}: expected GrantAbility, got {:#?}",
                def.modifications[0]
            );
        };
        assert_eq!(definition.kind, AbilityKind::Activated, "{token}");
        assert_eq!(
            definition.cost,
            Some(AbilityCost::Mana {
                cost: ManaCost::Cost {
                    shards: vec![ManaCostShard::Red],
                    generic: 0,
                },
            }),
            "{token}: the {{R}} activation cost must be carried, not dropped"
        );
        let Effect::Pump {
            power,
            toughness,
            target,
        } = &*definition.effect
        else {
            panic!("{token}: expected Pump, got {:?}", definition.effect);
        };
        assert_eq!(
            (power, toughness),
            (&PtValue::Fixed(1), &PtValue::Fixed(0)),
            "{token}: expected +1/+0"
        );
        assert_eq!(target, &TargetFilter::SelfRef, "{token}");
        assert_eq!(
            definition.duration,
            Some(Duration::UntilEndOfTurn),
            "{token}: the duration must be carried, not dropped"
        );
    }

    /// Reach guard: the unit parsed through to a real payload instead of tripping
    /// the `Effect::Unimplemented` short-circuit that would make every absence
    /// assertion below vacuous.
    fn assert_no_unimplemented(debugged: &impl std::fmt::Debug, what: &str) {
        assert!(
            // allow-noncombinator: test assertion scanning debug output, not parsing dispatch.
            !format!("{debugged:?}").contains("Unimplemented"),
            "{what} must have no residual Unimplemented effect"
        );
    }

    /// Dragon Egg's token clause at the seam the defect was reached through:
    /// `try_parse_token` → `push_parsed_statics`.
    #[test]
    fn dragon_egg_token_clause_grants_an_activated_pump() {
        let effect = try_parse_token(
            &DRAGON_EGG_TOKEN_CLAUSE.to_lowercase(),
            DRAGON_EGG_TOKEN_CLAUSE,
            &mut ParseContext::default(),
        )
        .expect("Dragon Egg's token clause must parse");
        assert_no_unimplemented(&effect, "Dragon Egg's token clause");
        let Effect::Token {
            static_abilities, ..
        } = &effect
        else {
            panic!("expected Effect::Token, got {effect:?}");
        };
        assert_granted_red_pump(static_abilities, "Dragon Egg");
    }

    /// Nesting Dragon: the same granted ability, one token nesting deeper — the
    /// Dragon Egg token's dies trigger creates the Dragon token whose quoted grant
    /// is the defect site.
    #[test]
    fn nesting_dragon_inner_token_grants_an_activated_pump() {
        let parsed = crate::parser::oracle::parse_oracle_text(
            NESTING_DRAGON,
            "Nesting Dragon",
            &["Flying".to_string()],
            &["Creature".to_string()],
            &[],
        );
        let execute = parsed
            .triggers
            .first()
            .expect("Nesting Dragon's Landfall trigger must parse")
            .execute
            .as_deref()
            .expect("Landfall trigger must have an execute chain");
        let Effect::Token {
            static_abilities, ..
        } = &*execute.effect
        else {
            panic!("expected the outer Effect::Token, got {:?}", execute.effect);
        };
        let inner_trigger = static_abilities
            .iter()
            .flat_map(|def| def.modifications.iter())
            .find_map(|modification| match modification {
                ContinuousModification::GrantTrigger { trigger } => Some(trigger),
                _ => None,
            })
            .expect("the Dragon Egg token must carry a granted dies trigger");
        let inner_execute = inner_trigger
            .execute
            .as_deref()
            .expect("the granted dies trigger must have an execute chain");
        assert_no_unimplemented(inner_execute, "Nesting Dragon's inner trigger");
        let Effect::Token {
            static_abilities, ..
        } = &*inner_execute.effect
        else {
            panic!(
                "expected the inner Effect::Token, got {:?}",
                inner_execute.effect
            );
        };
        assert_granted_red_pump(static_abilities, "Nesting Dragon's inner Dragon token");
    }

    /// Brood Keeper parity: a different host path (`It has "…"`) must reach the
    /// identical shape, so the two are asserted by the same helper rather than by
    /// two independently drifting expectations.
    #[test]
    fn brood_keeper_token_grant_has_the_same_shape() {
        let parsed = crate::parser::oracle::parse_oracle_text(
            BROOD_KEEPER,
            "Brood Keeper",
            &[],
            &["Creature".to_string()],
            &[],
        );
        let execute = parsed
            .triggers
            .first()
            .expect("Brood Keeper's Aura trigger must parse")
            .execute
            .as_deref()
            .expect("the Aura trigger must have an execute chain");
        let Effect::Token {
            static_abilities, ..
        } = &*execute.effect
        else {
            panic!("expected Effect::Token, got {:?}", execute.effect);
        };
        assert_no_unimplemented(static_abilities, "Brood Keeper's token");
        assert_granted_red_pump(static_abilities, "Brood Keeper");
    }
}

#[test]
fn copy_token_non_saga_token_you_control_issue_3294() {
    use crate::types::ability::{ControllerRef, FilterProp, TypeFilter};

    let effect = try_parse_token(
        "create a token that's a copy of a non-saga token you control",
        "Create a token that's a copy of a non-Saga token you control.",
        &mut ParseContext::default(),
    )
    .expect("expected CopyTokenOf");
    let Effect::CopyTokenOf {
        target,
        source_filter,
        ..
    } = effect
    else {
        panic!("expected CopyTokenOf, got {effect:?}");
    };
    assert!(source_filter.is_none());
    let TargetFilter::Typed(tf) = target else {
        panic!("expected Typed copy source, got {target:?}");
    };
    assert!(
        tf.type_filters
            .contains(&TypeFilter::Non(Box::new(TypeFilter::Subtype(
                "Saga".to_string()
            )))),
        "expected Non(Saga), got {:?}",
        tf.type_filters
    );
    assert!(tf.properties.contains(&FilterProp::Token));
    assert_eq!(tf.controller, Some(ControllerRef::You));
}

#[cfg(test)]
mod token_attachment_connector_tests {
    use super::*;

    /// CR 303.4 + CR 303.4i: Oracle prints one relation two ways inside a
    /// create-token instruction — as a STATE ("…token attached to target
    /// creature") and as an ACTION ("…token and attach it to target creature").
    /// Both must bind `attach_to`; the action surface used to drop it, leaving a
    /// hostless Aura token that CR 303.4i says is not created at all
    /// (Questing Cosplayer, #7302).
    ///
    /// Table-driven over both surfaces plus the counter-direction: a token line
    /// with no attachment clause must keep `attach_to` at `None`.
    #[test]
    fn both_printed_attachment_surfaces_bind_the_host() {
        let cases: &[(&str, bool)] = &[
            (
                "create a Questing Role token and attach it to target creature",
                true,
            ),
            (
                "create a Cursed Role token attached to target creature",
                true,
            ),
            ("create a 1/1 white Soldier creature token", false),
        ];
        for (text, expects_host) in cases {
            let effect = try_parse_token(&text.to_lowercase(), text, &mut ParseContext::default())
                .unwrap_or_else(|| panic!("{text:?} must parse as a token line"));
            let Effect::Token { attach_to, .. } = effect else {
                panic!("{text:?} must lower to Effect::Token");
            };
            assert_eq!(
                attach_to.is_some(),
                *expects_host,
                "{text:?} host binding mismatch, got {attach_to:?}"
            );
        }
    }
}

#[cfg(test)]
mod quoted_token_static_trailing_comma_tests {
    use super::*;
    use crate::parser::oracle_effect::StaticMode;

    fn assert_dynamic_for_each_count(statics: &[StaticDefinition], token: &str) {
        let modifications: Vec<_> = statics
            .iter()
            .flat_map(|def| def.modifications.iter())
            .collect();
        assert!(
            modifications.iter().any(|modification| matches!(
                modification,
                ContinuousModification::AddDynamicPower { .. }
            )),
            "{token}: expected dynamic power, got {modifications:?}"
        );
        assert!(
            modifications.iter().any(|modification| matches!(
                modification,
                ContinuousModification::AddDynamicToughness { .. }
            )),
            "{token}: expected dynamic toughness, got {modifications:?}"
        );
        assert!(
            !modifications.iter().any(|modification| matches!(
                modification,
                ContinuousModification::AddPower { .. }
                    | ContinuousModification::AddToughness { .. }
            )),
            "{token}: the quoted +1/+1 must not fall back to fixed modifiers: {modifications:?}"
        );
    }

    fn assert_grants_trigger(statics: &[StaticDefinition], token: &str) {
        assert!(
            statics
                .iter()
                .flat_map(|def| def.modifications.iter())
                .any(|m| matches!(m, ContinuousModification::GrantTrigger { .. })),
            "{token}: expected a GrantTrigger modification, got {statics:?}"
        );
    }

    fn assert_cant_block(statics: &[StaticDefinition], token: &str) {
        assert!(
            statics.iter().any(|def| def.mode == StaticMode::CantBlock),
            "{token}: expected a CantBlock static, got {statics:?}"
        );
    }

    fn token_statics(clause: &str) -> Vec<StaticDefinition> {
        let effect = try_parse_token(&clause.to_lowercase(), clause, &mut ParseContext::default())
            .unwrap_or_else(|| panic!("token clause must parse: {clause}"));
        let Effect::Token {
            static_abilities, ..
        } = effect
        else {
            panic!("expected Effect::Token for {clause}");
        };
        static_abilities
    }

    /// CR 111.3 + CR 613.4c: Oracle prints a token's quoted ability followed by a
    /// sentence comma that sits INSIDE the closing quote ("... you control,"). The
    /// comma is clause punctuation, not part of the ability, so `push_parsed_statics`
    /// must yield the same result with and without it. Each row is the verbatim
    /// printed token clause (Scryfall Oracle text) of one card:
    /// - Vren, the Relentless, The Bear Force Pilot and The Bear Force Pilot Runner:
    ///   a for-each `+1/+1` static body ending the quote.
    /// - The Mycotyrant: a keyword-like restriction static body ("This token can't
    ///   block,"), including its "where X is ..." rider and reminder text.
    /// - Tend the Pests: a granted triggered ability ("When this token dies, you gain
    ///   1 life,"), which reaches the `classify_quoted_inner` fallback fed by the same
    ///   comma strip.
    ///
    /// Tangled Colony is excluded: its "where X is the amount of damage dealt to it
    /// this turn" rider is unsupported, so production never sends its quoted body to
    /// `push_parsed_statics`.
    #[test]
    fn quoted_token_static_ignores_trailing_sentence_comma() {
        type Check = fn(&[StaticDefinition], &str);
        // (token, clause prefix up to the opening quote, quoted body, clause suffix, check)
        let rows: [(&str, &str, &str, &str, Check); 5] = [
            (
                "Vren, the Relentless",
                "Create X 1/1 black Rat creature tokens with ",
                "This token gets +1/+1 for each other Rat you control",
                " where X is the number of creatures that were exiled under your opponents' control this turn.",
                assert_dynamic_for_each_count,
            ),
            (
                "The Bear Force Pilot",
                "Create a 0/0 colorless artifact Vehicle token with flying, ",
                "This creature gets +1/+1 for each Bear you control",
                " and crew 2.",
                assert_dynamic_for_each_count,
            ),
            (
                "The Bear Force Pilot Runner",
                "Create a 0/0 colorless Vehicle artifact token with flying, ",
                "This creature gets +1/+1 for each Bear you control",
                " and crew 2.",
                assert_dynamic_for_each_count,
            ),
            (
                "The Mycotyrant",
                "create X 1/1 black Fungus creature tokens with ",
                "This token can't block",
                " where X is the number of times you descended this turn. (You descend each time a permanent card is put into your graveyard from anywhere.)",
                assert_cant_block,
            ),
            (
                "Tend the Pests",
                "Create X 1/1 black and green Pest creature tokens with ",
                "When this token dies, you gain 1 life",
                " where X is the sacrificed creature's power.",
                assert_grants_trigger,
            ),
        ];
        for (token, prefix, body, suffix, check) in rows {
            let printed = token_statics(&format!("{prefix}\"{body},\"{suffix}"));
            let bare = token_statics(&format!("{prefix}\"{body}\"{suffix}"));
            assert!(
                !printed.is_empty(),
                "{token}: reach guard, no statics parsed"
            );
            assert_eq!(
                printed, bare,
                "{token}: the trailing sentence comma changed the parse"
            );
            check(&printed, token);
        }
    }

    fn token_keywords(clause: &str) -> Vec<Keyword> {
        let effect = try_parse_token(&clause.to_lowercase(), clause, &mut ParseContext::default())
            .unwrap_or_else(|| panic!("token clause must parse: {clause}"));
        let Effect::Token { keywords, .. } = effect else {
            panic!("expected Effect::Token for {clause}");
        };
        keywords
    }

    /// CR 702.122a + CR 111.3: keywords printed AFTER a token's quoted ability are
    /// still part of the token's keyword list (The Bear Force Pilot and its Runner
    /// print `with flying, "...," and crew 2`).
    #[test]
    fn token_keywords_survive_a_quoted_ability_in_the_middle() {
        for clause in [
            "Create a 0/0 colorless artifact Vehicle token with flying, \"This creature gets +1/+1 for each Bear you control,\" and crew 2.",
            "Create a 0/0 colorless Vehicle artifact token with flying, \"This creature gets +1/+1 for each Bear you control,\" and crew 2.",
        ] {
            assert_eq!(
                token_keywords(clause),
                vec![
                    Keyword::Flying,
                    Keyword::Crew {
                        power: 2,
                        once_per_turn: None
                    }
                ],
                "{clause}"
            );
            assert!(!token_statics(clause).is_empty(), "{clause}: static kept");
        }
    }

    /// Negative control: Into the Fae Court's printed clause ENDS in a quoted
    /// ability and keeps only the keywords before it.
    #[test]
    fn token_keyword_clause_ending_in_quote_is_unchanged() {
        assert_eq!(
            parse_token_keyword_clause(
                "with flying and \"This token can block only creatures with flying.\""
            ),
            vec![Keyword::Flying]
        );
    }
}
