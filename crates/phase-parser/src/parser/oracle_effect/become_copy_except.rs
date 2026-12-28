//! Shared parser for the `, except <body>` clause that may follow any
//! "becomes a copy of <X>" / "enter as a copy of <X>" phrase. The clause
//! contributes typed [`ContinuousModification`] entries that downstream
//! `Effect::BecomeCopy` resolution applies at Layer 1 (CR 707.9 + CR 613.1a).
//!
//! # Why a shared module?
//!
//! Two grammatically distinct paths produce a `BecomeCopy` effect:
//!
//! 1. **Replacement (ETB) form** — `oracle_replacement.rs::parse_clone_replacement`
//!    handles "you may have ~ enter as a copy of …" / "as ~ enters, you may
//!    have it become a copy of …".
//! 2. **Triggered / spell-effect form** — `oracle_effect/subject.rs::build_become_clause`
//!    handles "<subject> becomes a copy of …" inside a triggered ability or
//!    instant/sorcery body (Irma Part-Time Mutant, Cryptoplasm, Mirror Mockery,
//!    Cytoshape, Sakashima the Impostor, …).
//!
//! Both paths consume the same `, except <body>` grammar. To honour the
//! "build for the class, not the card" rule, the clause parser lives here
//! and is invoked from both sites.
//!
//! # Recognised body shapes
//!
//! Each comma-anded body produces zero or more typed modifications:
//!
//! - `<possessive> name is ~`
//!   → [`ContinuousModification::SetName`] keyed to the source card's name.
//!   Possessive accepts `his` / `her` / `its` (CR 707.9b + CR 707.2).
//! - `<subject pronoun>'s N/M {type list} in addition to its other
//!   [colors and ]types`, or `<subject pronoun>'s N/M {color word} in
//!   addition to its other colors` (no trailing "types")
//!   → [`ContinuousModification::SetPower`] + [`ContinuousModification::SetToughness`]
//!   plus an `AddType` / `AddSubtype` / `AddColor` per word in the type list,
//!   with color replacing (`SetColor`) vs adding (`AddColor`) driven by which
//!   carve-out is present (CR 707.9b + CR 613.1d + CR 105.3).
//! - `<subject><copula> N/M` → [`ContinuousModification::SetPower`] +
//!   [`ContinuousModification::SetToughness`] (CR 707.9b), with no
//!   characteristic list.
//! - `it's a(n) {descriptor word list} in addition to its other
//!   [colors and ]types` (and the elided-subject form `is a(n) {descriptor
//!   word list} in addition to its other …` for non-leading bodies in a
//!   comma-anded list)
//!   → one modification per descriptor word: a supertype word →
//!   [`ContinuousModification::AddSupertype`], a core type word →
//!   [`ContinuousModification::AddType`], a color word →
//!   [`ContinuousModification::AddColor`] when the carve-out marker names
//!   "colors and types" or [`ContinuousModification::SetColor`] (replacing
//!   the copied colors) when it names only "types" (CR 105.3 + CR 707.9d),
//!   an embedded `N/M` → [`ContinuousModification::SetPower`] +
//!   [`ContinuousModification::SetToughness`] (CR 707.9b), and any other
//!   word → [`ContinuousModification::AddSubtype`].
//! - `it's a(n) {core_type}`
//!   → [`ContinuousModification::SetCardTypes`] with that single core type.
//! - `<subject><copula> a(n) {descriptor word list}` naming a core type, with
//!   no P/T and no carve-out → the same per-word modifications, with the named
//!   card types replacing the copied ones
//!   ([`ContinuousModification::SetCardTypes`], CR 205.1a; the CR 205.1b
//!   "artifact creature" form stays additive) and "colorless" →
//!   [`ContinuousModification::SetColor`] with no colors (CR 105.2c).
//! - `<subject><copula> a(n) {descriptor word list}[ token] instead of a(n)
//!   {core type}` → the same replacement of card types, and the named
//!   noncreature subtypes replace the copied ones of their set (CR 205.1a).
//! - `<possessive> power|toughness is equal to <quantity>`
//!   → [`ContinuousModification::SetPowerDynamic`] /
//!   [`ContinuousModification::SetToughnessDynamic`] (CR 707.9b).
//! - `<copy subject> has/have {keyword[, keyword, ...]}` (and the subject-elided `has` /
//!   `have` form)
//!   → [`ContinuousModification::AddKeyword`] per recognised keyword; a list
//!   member `this ability` ("it has flying and this ability", "and has this
//!   ability") yields the same retain modification as the pronoun form below
//!   (CR 707.9a).
//! - `<subject pronoun> has this ability`
//!   → [`ContinuousModification::RetainPrintedTriggerFromSource`] when
//!   `current_trigger_index` is set (triggered abilities), or
//!   [`ContinuousModification::RetainPrintedAbilityFromSource`] when
//!   `current_ability_index` is set (activated abilities). Both reference
//!   the ability containing the BecomeCopy effect (CR 707.9a). The subject
//!   pronoun accepts `he`/`she`/`it` so cards from any gender print route
//!   through the same arm. When neither index is set, the arm declines (no
//!   modification produced) so the rest of the except clause still parses.
//! - `<possessive> starting loyalty is N`
//!   → [`ContinuousModification::SetStartingLoyalty`] so planeswalker-copy
//!   exceptions seed loyalty counters from the overridden value.
//!
//! # Fail-soft semantics
//!
//! Any unrecognised body fragment is silently skipped (we jump to the next
//! `" and "` and try again). This preserves correctness for cards whose except
//! clause includes a not-yet-supported shape (e.g. Vesuvan Doppelganger's
//! "doesn't copy that creature's color"): the recognised modifications still
//! flow through, and the unrecognised fragment is ignored at parse time. The
//! parser is total over the input. A caller that may only act on a fully read
//! exception uses [`parse_except_clause_exact`], which declines instead.
//!
//! # Self-reference normalisation
//!
//! All inputs to this module must already have card-name self-references
//! rewritten to `~`. The replacement and effect-chain entry points both run
//! `normalize_card_name_refs` upstream, so this is satisfied automatically
//! when the parser is reached via `parse_oracle_text`.

use std::str::FromStr;

use crate::parser::oracle_nom::error::{OracleError, OracleResult};
use nom::branch::alt;
use nom::bytes::complete::{is_not, tag, take_until};
use nom::character::complete::{char, space1};
use nom::combinator::{all_consuming, eof, opt, peek, recognize, value};
use nom::sequence::{preceded, terminated};
use nom::Parser;

use super::super::oracle_keyword::parse_granted_keyword_fragment;
use super::super::oracle_nom::bridge::{nom_on_lower, split_once_on_lower};
use super::super::oracle_nom::primitives as nom_primitives;
use super::super::oracle_nom::quantity as oracle_quantity;
use super::super::oracle_static::{parse_quoted_ability_modifications, split_keyword_list};
use super::super::oracle_util::{canonicalize_subtype_name, is_subtype_word};
use super::animation::{core_type_from_animation_word, split_in_addition_tail};
use crate::parser::oracle_ir::context::ParseContext;
use crate::types::ability::{
    ContinuousModification, ObjectScope, QuantityExpr, QuantityRef, RoundingMode,
};
use crate::types::card_type::{noncreature_subtype_set, CoreType, SubtypeSet, Supertype};
use crate::types::keywords::Keyword;
use crate::types::mana::ManaCost;

/// CR 707.9a: Split a mixed-case `"<head>[,] except <body>"` clause into its
/// head and the typed modifications the except body declares.
///
/// [`parse_except_clause`] is the single authority for the body grammar but
/// requires a lowercased input already positioned at the `except` tag. Callers
/// that hold a mixed-case clause and also need the *head* back — the copy-spell
/// imperative (`"copy it, except the copy isn't legendary"`) — go through this
/// boundary helper instead of re-deriving the split. `oracle_effect/token.rs`
/// keeps its own boundary because it additionally peels a literal `named <X>`
/// rename off the body before delegating here.
///
/// `lower` must be the pre-lowercased `text` (same byte length), matching the
/// `(text, lower)` threading convention the effect parsers already use — this
/// is why the boundary maps through
/// [`split_once_on_lower`](super::super::oracle_nom::bridge::split_once_on_lower),
/// the shared authority for "split mixed-case text at a lowercase separator",
/// rather than re-deriving byte offsets here.
///
/// Returns `None` when the clause carries no except tail, **or when the tail's
/// body grammar read nothing** — see the non-empty guard below. Callers leave
/// their original text untouched in both cases.
pub(crate) fn split_except_clause<'a>(
    text: &'a str,
    lower: &str,
    card_name: &str,
    ctx: &ParseContext,
) -> Option<(&'a str, Vec<ContinuousModification>)> {
    // Probe the comma'd separator first: both forms end in "except ", so the
    // bare form would otherwise match one byte later inside the comma'd one and
    // leave a stray "," on the head. Same ordering as the sibling boundary in
    // `token.rs::parse_token_except_boundary`.
    let (head, _) = [", except ", " except "]
        .into_iter()
        .find_map(|sep| split_once_on_lower(text, lower, sep))?;
    // `parse_except_clause` owns the body grammar and expects its input to still
    // carry the leading separator, so hand it the lowercase tail measured from
    // the boundary rather than the post-separator remainder.
    let (_, modifications) = parse_except_clause(lower.get(head.len()..)?, card_name, ctx)?;
    // CR 707.9a: `parse_except_clause` is fail-soft by contract — it skips a body
    // it cannot read and still returns `Some`, so an unreadable body yields an
    // EMPTY vec rather than `None`. Splitting on that would hand the caller a
    // shortened head and silently discard the tail, converting an honest parser
    // gap into an invisible one (no `Effect::unimplemented` marker is emitted on
    // this path). Decline instead, so the caller keeps its original text and the
    // gap stays exactly as visible as it was before this seam existed.
    //
    // Fork ("Copy target instant or sorcery spell, except that the copy is red")
    // is the live case: `that the copy is red` matches no body arm, so consuming
    // the tail would change the text `parse_target` sees and silently alter
    // Fork's legal-target filter as a ride-along.
    if modifications.is_empty() {
        return None;
    }
    Some((head, modifications))
}

/// CR 707.9a: "[,] except {except_body} [and {except_body}]*[.]"
///
/// Each `except_body` independently contributes typed modifications. Bodies
/// that don't match a known shape are silently skipped so we still keep the
/// ones that do. The trailing '.' is optional and non-load-bearing.
///
/// The remainder returned is the span after any sentence-terminating `.` so
/// callers can continue parsing trailing clauses (e.g. "When you do, ...").
///
/// # Pre-conditions
/// - `input` must be lowercased text with self-references already normalised
///   to `~` (`oracle_util::normalize_card_name_refs`).
/// - `card_name` is the *original* card name spelling, used to populate
///   `ContinuousModification::SetName` so the override matches printed casing.
///
/// Returns `None` only when the leading except tag is absent.
pub(crate) fn parse_except_clause<'a>(
    input: &'a str,
    card_name: &str,
    ctx: &ParseContext,
) -> Option<(&'a str, Vec<ContinuousModification>)> {
    parse_except_bodies(input, card_name, ctx, UnreadBody::Skip)
}

/// CR 707.9: [`parse_except_clause`] for a caller that may only act on a
/// fully read exception: declines when any body is unreadable, instead of
/// skipping it.
pub(crate) fn parse_except_clause_exact<'a>(
    input: &'a str,
    card_name: &str,
    ctx: &ParseContext,
) -> Option<(&'a str, Vec<ContinuousModification>)> {
    parse_except_bodies(input, card_name, ctx, UnreadBody::Decline)
}

/// What the except-clause loop does with a body no arm reads.
#[derive(Clone, Copy, PartialEq, Eq)]
enum UnreadBody {
    /// Skip to the next conjunction and keep the bodies around it.
    Skip,
    /// Decline the whole clause.
    Decline,
}

fn parse_except_bodies<'a>(
    input: &'a str,
    card_name: &str,
    ctx: &ParseContext,
    unread: UnreadBody,
) -> Option<(&'a str, Vec<ContinuousModification>)> {
    // "[,] except " — if missing, there are no modifications to extract.
    let (mut rest, _) = alt((tag::<_, _, OracleError<'_>>(", except "), tag(" except ")))
        .parse(input)
        .ok()?;
    let mut modifications = Vec::new();

    loop {
        let before = rest;
        if let Some((after, mods)) = parse_except_body(rest, card_name, ctx) {
            modifications.extend(mods);
            rest = after;
        } else if unread == UnreadBody::Decline {
            return None;
        } else {
            // Unknown body — jump to the next " and " so recognised bodies
            // that follow are not lost. If none exists, we're done.
            rest = skip_to_next_conjunction(rest);
        }

        // Bodies are joined by ", and ", " and ", or just ", " (Spark Double's
        // three-clause "X, Y, and Z" pattern uses comma between bodies and
        // ", and " before the last). Consume the longest match so the next
        // body starts cleanly.
        if let Ok((after, _)) = alt((
            tag::<_, _, OracleError<'_>>(", and "),
            tag(" and "),
            tag(", "),
        ))
        .parse(rest)
        {
            rest = after;
        } else {
            break;
        }

        // Safety: if nothing was consumed this iteration, stop.
        if rest == before {
            break;
        }
    }

    let (rest, _) = opt(char::<_, OracleError<'_>>('.')).parse(rest).ok()?;
    Some((rest, modifications))
}

/// Parse a single "except ..." body, producing zero or more modifications.
///
/// Recognised shapes (priority order):
///   - `<possessive> name is ~`                                → SetName(card_name)
///   - `<subject>'s N/M {type list} in addition to its other types`
///     → SetPower + SetToughness + AddType/AddSubtype per word
///   - `<subject><copula> N/M`                                    → SetPower + SetToughness
///   - `<subject> power/toughness is half <copy source> power/toughness`
///     → SetPowerDynamic + SetToughnessDynamic using copied source values
///   - `<possessive> power|toughness is equal to <quantity>`
///     → SetPowerDynamic | SetToughnessDynamic
///   - `<subject pronoun> has this ability`
///     → RetainPrintedTriggerFromSource or RetainPrintedAbilityFromSource
///     (when ctx provides the trigger or activated-ability index)
///   - `<subject pronoun> has ~'s other abilities`              → RetainAllOtherAbilitiesFromSource
///   - `it's a(n) {descriptor word list} in addition to its other [colors and ]types`
///     → AddType/AddSubtype/AddSupertype per descriptor word, AddColor (marker
///     names "colors and types") or SetColor (marker names only "types"),
///     SetPower + SetToughness for an embedded N/M
///   - `is a(n) {descriptor word list} in addition to its other types`
///     (elided-subject form for non-leading bodies)            → same outputs
///   - `<subject><copula> a(n) {descriptor word list}` naming a core type,
///     with no P/T and no carve-out                            → SetCardTypes /
///     SetColor / subtype replacement per the type-list helper
///   - `<subject><copula> a(n) {descriptor word list}[ token] instead of a(n)
///     {core type}`                                            → same outputs, plus
///     RemoveAllSubtypes for each named noncreature subtype's set
///   - `<possessive> starting loyalty is N`                    → SetStartingLoyalty
///   - `<pronoun> has/have [keywords and] "<ability>"`        → GrantTrigger/GrantAbility/etc.
///   - `[copy subject] has/have {keyword[, keyword, ...]}`    → AddKeyword per kw, and the
///     retain modification for a `this ability` list member (CR 707.9a)
pub(crate) fn parse_except_body<'a>(
    input: &'a str,
    card_name: &str,
    ctx: &ParseContext,
) -> Option<(&'a str, Vec<ContinuousModification>)> {
    if let Some((rest, name_mod)) = parse_name_override(input, card_name) {
        return Some((rest, vec![name_mod]));
    }
    if let Some((rest, mods)) = parse_half_pt_override(input) {
        return Some((rest, mods));
    }
    if let Some((rest, mods)) = parse_theyre_pt_and_types(input) {
        return Some((rest, mods));
    }
    if let Some((rest, mods)) = parse_subject_pt_and_types(input) {
        return Some((rest, mods));
    }
    if let Some((rest, mods)) = parse_subject_pt_only(input) {
        return Some((rest, mods));
    }
    if let Some((rest, mods)) = parse_pt_equal_to_quantity(input, ctx) {
        return Some((rest, mods));
    }
    if let Some((rest, modification)) = parse_has_source_other_abilities(input) {
        return Some((rest, vec![modification]));
    }
    if let Some((rest, modification)) = parse_has_this_ability(input, ctx) {
        return Some((rest, vec![modification]));
    }
    if let Some((rest, modification)) = parse_is_supertype_in_addition(input) {
        return Some((rest, vec![modification]));
    }
    if let Some((rest, modification)) = parse_is_supertype(input) {
        return Some((rest, vec![modification]));
    }
    if let Some((rest, modification)) = parse_isnt_supertype(input) {
        return Some((rest, vec![modification]));
    }
    if let Some((rest, modification)) = parse_enters_with_additional_counter(input) {
        return Some((rest, vec![modification]));
    }
    if let Some((rest, modification)) = parse_starting_loyalty_override(input) {
        return Some((rest, vec![modification]));
    }
    // CR 707.9d: the replacement form ("… and loses all other card types")
    // must be tried before the additive form, which would otherwise leave the
    // "and loses all other card types" tail unconsumed.
    if let Some((rest, modifications)) = parse_its_a_type_loses_others(input) {
        return Some((rest, modifications));
    }
    if let Some((rest, modifications)) = parse_its_a_single_core_type(input, card_name, ctx) {
        return Some((rest, modifications));
    }
    if let Some((rest, modifications)) = parse_its_a_type_in_addition(input) {
        return Some((rest, modifications));
    }
    if let Some((rest, modifications)) = parse_subject_types_only(input) {
        return Some((rest, modifications));
    }
    if let Some((rest, modifications)) = parse_types_instead_of_core_type(input) {
        return Some((rest, modifications));
    }
    if let Some((rest, modifications)) = parse_it_has_quoted_ability(input) {
        return Some((rest, modifications));
    }
    if let Some((rest, modifications)) = parse_it_has_keywords_then_quoted_ability(input, ctx) {
        return Some((rest, modifications));
    }
    if let Some((rest, keywords)) = parse_it_has_keywords(input, ctx) {
        return Some((rest, keywords));
    }
    if let Some((rest, keywords)) = parse_has_keywords(input, ctx) {
        return Some((rest, keywords));
    }
    None
}

/// CR 707.9a: "except … and has defender" — keyword grant without an explicit
/// copy subject (Wall of Stolen Identity). [`parse_it_has_keywords`] handles
/// the corresponding form with a subject.
///
/// The plural agreement "have" (Gut, Zealous Fanatic: "except they're 2/2 and
/// have haste") is the same subject-less continuation one number over: once
/// [`parse_theyre_pt_and_types`] declines a bare P/T plural body and
/// [`parse_subject_pt_only`] claims the P/T override, the trailing " and have
/// haste" conjunct re-enters this dispatch chain with the plural subject
/// ("they") already consumed by the prior body — exactly the shape this arm
/// exists for, just with "have" instead of "has".
///
/// The list members are read by [`has_list_modifications`], so a subject-elided
/// "and has this ability" (Mimeoplasm, Revered One: "except it's 0/0 and has
/// this ability") retains the enclosing printed ability (CR 707.9a).
fn parse_has_keywords<'a>(
    input: &'a str,
    ctx: &ParseContext,
) -> Option<(&'a str, Vec<ContinuousModification>)> {
    let (rest, _) = alt((tag::<_, _, OracleError<'_>>("has "), tag("have ")))
        .parse(input)
        .ok()?;
    let (kw_text, remainder) = split_at_body_boundary(rest);
    let modifications = has_list_modifications(kw_text, ctx);
    if modifications.is_empty() {
        return None;
    }
    Some((remainder, modifications))
}

/// CR 707.9a: read each member of a copy exception's "has/have" grant list.
/// A keyword member becomes [`ContinuousModification::AddKeyword`]; the member
/// "this ability" names the printed ability that contains the copy effect
/// (CR 603.1 / CR 602.1) and becomes its retain modification through
/// [`parse_this_ability_retain`], so it is part of the copy's copiable values
/// alongside the granted keywords. Class: Likeness Looter ("it has flying and
/// this ability"), Hulkling, Young Avenger ("he has flying and this ability"),
/// Kimahri, Valiant Guardian ("it has vigilance and this ability"), Lazav,
/// Dimir Mastermind ("it has hexproof and this ability"), and Mimeoplasm,
/// Revered One's subject-elided "and has this ability".
///
/// A member that is neither is skipped (the module's fail-soft semantics); a
/// "this ability" member with no ability index in `ctx` is skipped the same
/// way, exactly as the pronoun arm [`parse_has_this_ability`] declines.
fn has_list_modifications(list_text: &str, ctx: &ParseContext) -> Vec<ContinuousModification> {
    split_keyword_list(list_text)
        .iter()
        .filter_map(|part| {
            let part = part.trim();
            parse_this_ability_retain(part, ctx)
                .filter(|(rest, _)| rest.is_empty())
                .map(|(_, retain)| retain)
                .or_else(|| {
                    parse_granted_keyword_fragment(part)
                        .map(|keyword| ContinuousModification::AddKeyword { keyword })
                })
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CopyNamePossessive {
    Its,
    Her,
    His,
    Their,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CopyNameBoundary {
    ContinuationAfterConnector(usize),
    PunctuationOrEof,
}

pub(super) fn parse_copy_name_is_prefix(
    input: &str,
) -> crate::parser::oracle_nom::error::OracleResult<'_, CopyNamePossessive> {
    alt((
        value(CopyNamePossessive::Its, tag("its name is ")),
        value(CopyNamePossessive::Her, tag("her name is ")),
        value(CopyNamePossessive::His, tag("his name is ")),
        value(CopyNamePossessive::Their, tag("their name is ")),
    ))
    .parse(input)
}

fn parse_bare_pronoun_boundary(
    input: &str,
) -> crate::parser::oracle_nom::error::OracleResult<'_, ()> {
    value(
        (),
        alt((
            value((), space1),
            value((), tag(",")),
            value((), tag(".")),
            value((), eof),
        )),
    )
    .parse(input)
}

fn parse_copy_name_continuation_subject(
    input: &str,
    possessive: CopyNamePossessive,
) -> crate::parser::oracle_nom::error::OracleResult<'_, ()> {
    match possessive {
        CopyNamePossessive::Its => value(
            (),
            alt((
                value((), tag("it's")),
                value((), tag("it\u{2019}s")),
                value((), (tag("it"), peek(parse_bare_pronoun_boundary))),
            )),
        )
        .parse(input),
        CopyNamePossessive::Her => value(
            (),
            alt((
                value((), tag("she's")),
                value((), tag("she\u{2019}s")),
                value((), (tag("she"), peek(parse_bare_pronoun_boundary))),
            )),
        )
        .parse(input),
        CopyNamePossessive::His => value(
            (),
            alt((
                value((), tag("he's")),
                value((), tag("he\u{2019}s")),
                value((), (tag("he"), peek(parse_bare_pronoun_boundary))),
            )),
        )
        .parse(input),
        CopyNamePossessive::Their => value(
            (),
            alt((
                value((), tag("they're")),
                value((), tag("they\u{2019}re")),
                value((), tag("they are")),
                value((), (tag("they"), peek(parse_bare_pronoun_boundary))),
            )),
        )
        .parse(input),
    }
}

pub(super) fn parse_copy_name_continuation_boundary(
    input: &str,
    possessive: CopyNamePossessive,
) -> crate::parser::oracle_nom::error::OracleResult<'_, CopyNameBoundary> {
    alt((
        value(
            CopyNameBoundary::ContinuationAfterConnector(5),
            (
                tag(" and "),
                peek(|i| parse_copy_name_continuation_subject(i, possessive)),
            ),
        ),
        value(
            CopyNameBoundary::ContinuationAfterConnector(2),
            (
                tag(", "),
                peek(|i| parse_copy_name_continuation_subject(i, possessive)),
            ),
        ),
        value(
            CopyNameBoundary::PunctuationOrEof,
            peek(alt((
                value((), tag(",")),
                value((), tag(".")),
                value((), eof),
            ))),
        ),
    ))
    .parse(input)
}

/// CR 707.9b + CR 707.2: "his/her/its/their name is ~" — emit a `SetName` override
/// keyed to the original card name. The `~` here is the self-ref sentinel
/// inserted by `normalize_card_name_refs`; we don't need to peel the card's
/// literal name because the suffix text was produced from the already-
/// normalised Oracle line.
///
/// When `card_name` is empty (the caller had no card name available — e.g.
/// a chain-parser test that didn't set `ctx.card_name`), this arm declines
/// rather than emitting `SetName { name: "" }`. An empty `SetName` would
/// silently set `obj.name = ""` at Layer 1 application, which is strictly
/// worse than dropping the override entirely (CR 707.9b is opt-in: the
/// override either applies a meaningful name or it doesn't apply at all).
fn parse_name_override<'a>(
    input: &'a str,
    card_name: &str,
) -> Option<(&'a str, ContinuousModification)> {
    if card_name.is_empty() {
        return None;
    }
    let (rest, possessive) = parse_copy_name_is_prefix(input).ok()?;
    // Accept "~" (normalised self-ref) as the name target. This keeps the
    // parser strict — "except its name is Whatever" should only emit SetName
    // when the name is the card's own (which is what normalisation produces).
    let (rest, _) = tag::<_, _, OracleError<'_>>("~").parse(rest).ok()?;
    parse_copy_name_continuation_boundary(rest, possessive).ok()?;
    Some((
        rest,
        ContinuousModification::SetName {
            name: card_name.to_string(),
        },
    ))
}

/// CR 707.9b + CR 107.1a: "their power is half that creature's power and
/// their toughness is half that creature's toughness" — Saw in Half class.
///
/// `ObjectScope::Source` in a copy exception names the DONOR ("that
/// creature's power", Saw Oracle): at the stamp the evaluator binds it via
/// `CopyTokenSpec.donor` and reads the donor live, else its LKI (CR 608.2h;
/// Saw ruling: "Use the power and toughness of the creature from when it was
/// last on the battlefield"), never the token's own copied base.
fn parse_half_pt_override(input: &str) -> Option<(&str, Vec<ContinuousModification>)> {
    let (rest, _) = parse_possessive_subject(input).ok()?;
    let (rest, _) = tag::<_, _, OracleError<'_>>(" power is half ")
        .parse(rest)
        .ok()?;
    let (rest, _) = parse_copy_source_power_reference(rest).ok()?;
    let (rest, _) = tag::<_, _, OracleError<'_>>(" and ").parse(rest).ok()?;
    let (rest, _) = parse_possessive_subject(rest).ok()?;
    let (rest, _) = tag::<_, _, OracleError<'_>>(" toughness is half ")
        .parse(rest)
        .ok()?;
    let (rest, _) = parse_copy_source_toughness_reference(rest).ok()?;

    let (rest, rounding) = parse_rounding_sentence(rest).unwrap_or((rest, RoundingMode::Up));
    let power = QuantityExpr::DivideRounded {
        inner: Box::new(QuantityExpr::Ref {
            qty: QuantityRef::Power {
                scope: ObjectScope::Source,
                target_slot: crate::types::ability::PowerTargetSlot::Derived,
            },
        }),
        divisor: 2,
        rounding,
    };
    let toughness = QuantityExpr::DivideRounded {
        inner: Box::new(QuantityExpr::Ref {
            qty: QuantityRef::Toughness {
                scope: ObjectScope::Source,
            },
        }),
        divisor: 2,
        rounding,
    };

    Some((
        rest,
        vec![
            ContinuousModification::SetPowerDynamic { value: power },
            ContinuousModification::SetToughnessDynamic { value: toughness },
        ],
    ))
}

/// CR 707.9b + CR 608.2h: "<possessive> power is equal to <quantity>" /
/// "<possessive> toughness is equal to <quantity>" — one copy exception body
/// per characteristic (Benthic Anomaly: "except its power is equal to the total
/// power of those creatures, its toughness is equal to the total toughness of
/// those creatures, …"). The quantity is read once when the copy is made and
/// becomes the copy's copiable power or toughness; the token-copy resolver
/// settles the dynamic value against the copy's donor
/// (`resolve_copy_token_modification`).
///
/// A demonstrative population ("those creatures") reads the chain's chosen set
/// only when `ctx.chosen_set_population` proves that antecedent; otherwise the
/// quantity goes through the context-free grammar. The quantity must end the
/// body: a separator, a sentence terminator or end of input follows it, so a
/// quantity the grammar reads only partly declines.
fn parse_pt_equal_to_quantity<'a>(
    input: &'a str,
    ctx: &ParseContext,
) -> Option<(&'a str, Vec<ContinuousModification>)> {
    type Build = fn(QuantityExpr) -> ContinuousModification;
    let (rest, _) = parse_possessive_subject(input).ok()?;
    let (rest, build) = alt((
        value(
            (|value| ContinuousModification::SetPowerDynamic { value }) as Build,
            tag::<_, _, OracleError<'_>>(" power is equal to "),
        ),
        value(
            (|value| ContinuousModification::SetToughnessDynamic { value }) as Build,
            tag(" toughness is equal to "),
        ),
    ))
    .parse(rest)
    .ok()?;
    let restated = ctx.chosen_set_population.as_ref().and_then(|population| {
        oracle_quantity::parse_restated_population_aggregate_ref(rest, population)
            .ok()
            .map(|(rest, qty)| (rest, QuantityExpr::Ref { qty }))
    });
    let (rest, quantity) = match restated {
        Some(parsed) => parsed,
        None => oracle_quantity::parse_quantity(rest).ok()?,
    };
    let (_, ()) = peek(parse_body_end).parse(rest).ok()?;
    Some((rest, vec![build(quantity)]))
}

/// The end of one copy exception body: a body separator, a sentence
/// terminator, or end of input. Consumes nothing the clause loop needs.
fn parse_body_end(input: &str) -> OracleResult<'_, ()> {
    value(
        (),
        alt((
            value((), eof),
            value((), char('.')),
            value((), char(',')),
            value((), tag(" and ")),
        )),
    )
    .parse(input)
}

/// CR 707.9b + CR 205.1a: "<copy subject><copula> a(n) <descriptor list>" with
/// no P/T and no "in addition to its other types" carve-out — the exception
/// supplies the copy's colors and types outright (Benthic Anomaly: "and it's a
/// colorless Eldrazi creature").
///
/// The list must name a core type and consist only of descriptor words
/// (colors, "colorless", supertypes, core types, subtypes) before any keyword
/// rider, so a body such as "it's a legendary Alien named Prisoner Zero" or
/// "it's an Equipment artifact token instead of a creature" declines rather
/// than turning its other words into subtypes. The single-core-type form ("it's
/// an artifact") has its own arm, which runs first, and the "instead of" form
/// has [`parse_types_instead_of_core_type`].
fn parse_subject_types_only(input: &str) -> Option<(&str, Vec<ContinuousModification>)> {
    let (rest, ()) = parse_copy_subject_and_copula(input).ok()?;
    let (rest, ()) = nom_primitives::parse_article(rest).ok()?;
    let (type_text, rest) = split_at_body_boundary(rest);
    let (descriptors, _) = split_keyword_rider(type_text);
    let words: Vec<&str> = descriptors.split_whitespace().collect();
    if !words
        .iter()
        .any(|word| descriptor_core_type(word).is_some())
        || !words.iter().all(|word| is_descriptor_word(word))
    {
        return None;
    }
    let mut mods = Vec::new();
    append_color_and_type_modifications(type_text.trim(), true, true, &mut mods);
    Some((rest, mods))
}

/// CR 707.9b + CR 205.1a: "<copy subject><copula> a(n) <descriptor list>[ token]
/// instead of a(n) <core type>" — the exception supplies the copy's card types
/// and subtypes outright (The Miniaturizer: "except it's an Equipment artifact
/// token instead of a creature").
///
/// The card has no ruling. The documented reading is CR 205.1a's default: the
/// named card types replace every copied card type, because the text has none of
/// CR 205.1b's "in addition to its other types" or "still a" wording. Creature
/// types go with the creature type, a named artifact type replaces the copied
/// artifact types, and supertypes, color, power and toughness are still copied.
pub(crate) fn parse_types_instead_of_core_type(
    input: &str,
) -> Option<(&str, Vec<ContinuousModification>)> {
    let (rest, ()) = parse_copy_subject_and_copula(input).ok()?;
    let (rest, ()) = nom_primitives::parse_article(rest).ok()?;
    let (body, rest) = split_at_body_boundary(rest);
    let (replaced, type_text) = terminated(
        take_until::<_, _, OracleError<'_>>(" instead of "),
        tag(" instead of "),
    )
    .parse(body)
    .ok()?;
    let (replaced, ()) = nom_primitives::parse_article(replaced).ok()?;
    descriptor_core_type(replaced)?;
    // "token" restates what the instruction creates and changes no characteristic.
    let type_text = nom_primitives::split_once_on(type_text, " token")
        .ok()
        .filter(|(_, (_, after))| after.is_empty())
        .map_or(type_text, |(_, (before, _))| before);
    let words: Vec<&str> = type_text.split_whitespace().collect();
    if !words
        .iter()
        .any(|word| descriptor_core_type(word).is_some())
        || !words.iter().all(|word| is_descriptor_word(word))
    {
        return None;
    }
    // CR 205.1a: a named subtype replaces the copied subtypes of its own set.
    let mut replaced_sets: Vec<SubtypeSet> = Vec::new();
    for set in words
        .iter()
        .filter_map(|word| noncreature_subtype_set(&canonicalize_subtype_name(word)))
    {
        if !replaced_sets.contains(&set) {
            replaced_sets.push(set);
        }
    }
    let mut mods: Vec<ContinuousModification> = replaced_sets
        .into_iter()
        .map(|set| ContinuousModification::RemoveAllSubtypes { set })
        .collect();
    append_color_and_type_modifications(type_text, true, true, &mut mods);
    Some((rest, mods))
}

/// CR 707.9a + CR 707.9b: a whole sentence (or its ", and" conjunct) that goes on
/// defining a token copy after the copy instruction's own `except` clause:
///
/// - "its equip cost is equal to its mana cost" → the token has equip, and the
///   cost reads the token's own mana cost (CR 702.6a), which is unpayable when
///   it has none (CR 118.6).
/// - "it has \"<ability>\"" → the quoted ability.
///
/// Both state what the token *is*, like the `except` clause before them, so they
/// are part of the copying process and of the token's copiable values. The
/// Miniaturizer is the only printed card of this shape and has no ruling.
///
/// `text` keeps its printed case, so a quoted ability keeps its description.
pub(super) fn parse_copy_exception_sentence(text: &str) -> Option<Vec<ContinuousModification>> {
    let text = text.trim();
    let lower = text.to_lowercase();
    if all_consuming((
        parse_possessive_subject,
        tag::<_, _, OracleError<'_>>(" equip cost is equal to its mana cost"),
        opt(char('.')),
    ))
    .parse(lower.as_str())
    .is_ok()
    {
        return Some(vec![ContinuousModification::AddKeyword {
            keyword: Keyword::Equip(ManaCost::SelfManaCost),
        }]);
    }
    let ((), quoted) = nom_on_lower(text, &lower, |input| value((), tag("it has ")).parse(input))?;
    let (quoted, rest) = split_single_quoted_ability(quoted)?;
    all_consuming(opt(char::<_, OracleError<'_>>('.')))
        .parse(rest)
        .ok()?;
    let modifications = parse_quoted_ability_modifications(quoted);
    (!modifications.is_empty()).then_some(modifications)
}

/// CR 205.2a: the core type a descriptor word names, singular or plural.
fn descriptor_core_type(word: &str) -> Option<CoreType> {
    core_type_from_animation_word(word)
        .or_else(|| CoreType::from_str(&canonicalize_subtype_name(word)).ok())
}

/// CR 105.1 + CR 105.2c + CR 205.2a + CR 205.3 + CR 205.4: is `word` one a
/// copy exception's descriptor list can hold — a color, "colorless", a
/// supertype, a core type or a subtype?
fn is_descriptor_word(word: &str) -> bool {
    word == "colorless"
        || nom_primitives::parse_color(word).is_ok_and(|(rest, _)| rest.is_empty())
        || parse_supertype_word(word).is_some_and(|(rest, _)| rest.is_empty())
        || descriptor_core_type(word).is_some()
        || is_subtype_word(word)
}

fn parse_possessive_subject(input: &str) -> Result<(&str, ()), nom::Err<OracleError<'_>>> {
    value(
        (),
        alt((
            tag::<_, _, OracleError<'_>>("its"),
            tag("their"),
            tag("his"),
            tag("her"),
        )),
    )
    .parse(input)
}

fn parse_copy_source_power_reference(input: &str) -> Result<(&str, ()), nom::Err<OracleError<'_>>> {
    value(
        (),
        alt((
            tag::<_, _, OracleError<'_>>("that creature's power"),
            tag("that card's power"),
            tag("its power"),
            tag("their power"),
        )),
    )
    .parse(input)
}

fn parse_copy_source_toughness_reference(
    input: &str,
) -> Result<(&str, ()), nom::Err<OracleError<'_>>> {
    value(
        (),
        alt((
            tag::<_, _, OracleError<'_>>("that creature's toughness"),
            tag("that card's toughness"),
            tag("its toughness"),
            tag("their toughness"),
        )),
    )
    .parse(input)
}

fn parse_rounding_sentence(input: &str) -> Option<(&str, RoundingMode)> {
    let (rest, rounding) = opt((
        alt((
            tag::<_, _, OracleError<'_>>(". round "),
            tag(", rounded "),
            tag(" rounded "),
        )),
        alt((
            value(RoundingMode::Up, tag::<_, _, OracleError<'_>>("up")),
            value(RoundingMode::Down, tag("down")),
        )),
        opt(tag(" each time")),
    ))
    .parse(input)
    .ok()?;
    rounding.map(|(_, rounding, _)| (rest, rounding))
}

/// CR 707.9d: which characteristic carve-out a copy exception declares. Drives
/// whether color and/or creature subtypes REPLACE the copied values (no carve-out)
/// or are ADDED. The "in addition to its other types" carve-out covers ONLY card
/// type/supertype/subtype — color is NOT carved out, so color still replaces there.
///
/// [`Colors`](AdditiveSuffix::Colors) represents the "colors"-only carve-out (a
/// carve-out that adds color but still replaces creature subtypes: "it's a 4/4
/// blue in addition to its other colors" — a synthetic class input; no printed
/// card currently pairs a colors-only carve-out with a P/T copy-exception
/// body — Higher Level Zone Monster's colors-only exception has no "a N/M"
/// head). A prior draft of this fix widened [`split_in_addition_tail`]'s shared marker
/// (`animation.rs`) to also match "in addition to its other colors" (no
/// trailing "types") so this arm could represent that carve-out — but that
/// marker is the single authority `has_in_addition_to_other_types`/
/// `locate_in_addition_other_types_marker` also use from several OTHER
/// unrelated call sites (`oracle_static/type_change.rs`, `oracle_effect/
/// subject.rs`, `oracle_replacement.rs`, `oracle_classifier.rs`). Widening it
/// flipped Opulent Clomper's "it becomes a random color that it isn't in
/// addition to its other colors" from an honest `Effect::Unimplemented` (red
/// coverage) to a wrong green parse that fabricated
/// `AddSubtype{"Random"|"Color"|"That"|"It"}` — measured with a
/// verbatim-Oracle-text probe across the four colors-only-marker faces
/// (Higher Level Zone Monster, Indigo Faerie, Opulent Clomper, Painter's
/// Servant) plus the existing `split_in_addition_tail` consumer anchors, both
/// before and after the widening. Reverted for that reason: repairing the
/// shared marker requires first making every marker consumer (not just this
/// file's three carve-out sites) derive its own "colors"/"types" axis from the
/// matched marker — `oracle_static/type_change.rs`'s two `has_in_addition_
/// to_other_types` branches and `oracle_effect/subject.rs`'s three
/// `is_additive` call sites in particular — which is a cross-cutting change
/// spanning files outside this fix's scope, not a contained one.
///
/// Instead, [`parse_colors_only_in_addition_tail`] is a FILE-LOCAL combinator
/// (reached only through [`split_carve_out_tail`]'s fallback below) that
/// recognises exactly the "colors"-only marker without touching the shared
/// `animation.rs` authority or its other consumers.
enum AdditiveSuffix {
    None,
    Types,
    Colors,
    ColorsAndTypes,
}

/// CR 105.3 + CR 707.9d: file-local carve-out marker for "in addition to
/// {its|their|his|her} other colors" with NO trailing "types" — the one
/// carve-out shape [`split_in_addition_tail`]'s shared marker cannot
/// represent, because that marker requires a trailing "types" tag (see the
/// doc comment on [`AdditiveSuffix`] for why the shared marker is not widened
/// to cover this case). Composed from `tag`/`alt` only, matching the
/// possessive-pronoun axis the shared marker already covers.
///
/// Returns `(prefix, matched_marker)` exactly like [`split_in_addition_tail`]
/// so callers can reuse the same `after_prefix`/`after_marker` remainder
/// arithmetic. Only called after [`split_in_addition_tail`] has already
/// declined — a body with a trailing "types" (including "colors and types")
/// is claimed by that marker first, so this combinator never double-matches
/// the "colors and types" carve-out.
fn parse_colors_only_in_addition_tail(input: &str) -> Option<(&str, &str)> {
    type VE<'a> = OracleError<'a>;
    let (_, prefix) = take_until::<_, _, VE<'_>>(" in addition to ")(input).ok()?;
    let pos = prefix.len();
    let rest = input[pos..].trim_start();
    let (_, matched) = parse_colors_only_in_addition_marker(rest).ok()?;
    Some((prefix, matched))
}

/// CR 105.3: "in addition to {its|their|his|her} other colors", terminated by
/// a body boundary (sentence end, comma, or " and ") so a colors-only carve-out
/// is never mistaken for the prefix of some longer, unrecognised suffix.
fn parse_colors_only_in_addition_marker(input: &str) -> OracleResult<'_, &str> {
    let (rest, matched) = recognize((
        tag("in addition to "),
        alt((tag("its"), tag("their"), tag("his"), tag("her"))),
        tag(" other colors"),
    ))
    .parse(input)?;
    peek(alt((
        value((), eof),
        value((), tag(".")),
        value((), tag(",")),
        value((), tag(" and ")),
    )))
    .parse(rest)?;
    Ok((rest, matched))
}

/// CR 105.3 + CR 707.9d: shared file-local authority for the two-step
/// carve-out probe every arm below needs — try the shared
/// [`split_in_addition_tail`] marker (`animation.rs`) first, then fall back
/// to the file-local [`parse_colors_only_in_addition_tail`] for the
/// "colors"-only carve-out that marker cannot represent (see the doc comment
/// on [`AdditiveSuffix`] for why it stays file-local). Returns the type word
/// list, the remainder immediately after whichever marker matched, and the
/// carve-out that marker declares. `None` means neither marker matched, so
/// callers fall back to [`split_at_body_boundary`] with `AdditiveSuffix::None`.
fn split_carve_out_tail(rest: &str) -> Option<(&str, &str, AdditiveSuffix)> {
    if let Some((type_text, marker)) = split_in_addition_tail(rest) {
        // `marker` is the matched marker slice; the clause continues
        // immediately after it. Recover that position — prefix length, then
        // skip the separating whitespace — so the remainder is exact.
        let after_prefix = rest[type_text.len()..].trim_start();
        let after_marker = &after_prefix[marker.len()..];
        // CR 105.3: the marker itself carries the color axis when it reads
        // "in addition to {its|their|his|her} other colors and types". Read
        // it off the MATCHED MARKER, not off the whole body — a descriptor
        // whose own words read "colors and" must not flip the axis.
        let suffix = if nom_primitives::scan_contains(marker, "colors and ") {
            AdditiveSuffix::ColorsAndTypes
        } else {
            AdditiveSuffix::Types
        };
        return Some((type_text, after_marker, suffix));
    }
    let (type_text, marker) = parse_colors_only_in_addition_tail(rest)?;
    let after_prefix = rest[type_text.len()..].trim_start();
    let after_marker = &after_prefix[marker.len()..];
    Some((type_text, after_marker, AdditiveSuffix::Colors))
}

/// CR 707.9b: "<subject> N/M {type list} [in addition to {its|his|her} other
/// [colors and] types]" where the subject is a pronoun-contraction ("he's" /
/// "she's" / "it's" with either straight or curly apostrophes). Produces
/// `SetPower` + `SetToughness` (overriding the copied P/T per CR 707.9b) plus
/// color and type modifications.
///
/// CR 707.9d: a copy exception with no "in addition to its other types"
/// carve-out (The Scarab God: "it's a 4/4 black Zombie") REPLACES color and
/// creature subtypes — the copied object's color and creature-type CDAs are not
/// copied. A carve-out limited to "types" still replaces color (color is not
/// carved out); a carve-out naming "colors and types" adds both.
///
/// Layer placement is automatic from the variants' own `layer()` methods:
/// SetPT at layer 7b, color at layer 5 (CR 613.1e), type additions and
/// subtype removal at layer 4 (CR 613.1d).
fn parse_subject_pt_and_types(input: &str) -> Option<(&str, Vec<ContinuousModification>)> {
    // CR 707.9b: "<copy subject> is a N/M …". The subject and copula come from
    // the shared axes so this arm covers the contracted pronoun forms ("it's a
    // 4/4 black Zombie") and the spelled-out nominal subject (Donal, Herald of
    // Wings: "the copy is a 1/1 Spirit in addition to its other types") without
    // enumerating their product.
    let (rest, ()) = parse_copy_subject_and_copula(input).ok()?;
    let (rest, _) = tag::<_, _, OracleError<'_>>("a ").parse(rest).ok()?;

    // Parse "N/M " — both components are positive integers.
    let (rest, (power, toughness)) = parse_pt_pair(rest)?;
    let (rest, _) = tag::<_, _, OracleError<'_>>(" ").parse(rest).ok()?;

    // CR 205.1b: recognise the type list and which carve-out (if any) follows
    // it through [`split_carve_out_tail`], the shared file-local authority
    // that first tries the `split_in_addition_tail` marker (`animation.rs`)
    // — the single authority [`parse_theyre_pt_and_types`] (the plural
    // sibling) also delegates to — instead of a third bespoke spelling of
    // the "in addition to {its|his|her|their} other [colors and ][creature
    // ]types" carve-out, then falls back to the file-local
    // [`parse_colors_only_in_addition_tail`] for the "colors"-only carve-out
    // (a synthetic class input: "it's a 4/4 blue in addition to its other
    // colors."; no printed card is known to pair this carve-out with a P/T
    // copy-exception body — see the doc comment on [`AdditiveSuffix`] for
    // why) that the shared marker cannot represent. Only after BOTH decline
    // does the body fall through to the plain P/T-with-type-list boundary,
    // which correctly has no carve-out.
    let (type_text, rest, suffix) = match split_carve_out_tail(rest) {
        Some((type_text, after_marker, suffix)) => (type_text, after_marker, suffix),
        None => {
            let (type_text, rest) = split_at_body_boundary(rest);
            (type_text, rest, AdditiveSuffix::None)
        }
    };

    // CR 707.9d: derive the replace-vs-add axes from the carve-out. No carve-out
    // replaces both; a "types"-only carve-out still replaces color; a "colors"
    // carve-out still replaces creature subtypes; "colors and types" adds both.
    let (replace_color, replace_types) = match suffix {
        AdditiveSuffix::None => (true, true),
        AdditiveSuffix::Types => (true, false),
        AdditiveSuffix::Colors => (false, true),
        AdditiveSuffix::ColorsAndTypes => (false, false),
    };

    let mut mods = vec![
        ContinuousModification::SetPower { value: power },
        ContinuousModification::SetToughness { value: toughness },
    ];

    append_color_and_type_modifications(type_text.trim(), replace_color, replace_types, &mut mods);

    Some((rest, mods))
}

/// CR 707.9b: `"<copy subject><copula> N/M"` — a copy exception whose body
/// declares ONLY a power/toughness override, with no characteristic list
/// (Quicksilver Gargantuan: "except it's 7/7"; Endless Evil: "except the token
/// is 1/1"; Volrath, the Shapestealer: "except it's 7/5 and it has this
/// ability"). CR 707.9b makes the overridden P/T part of the copy's COPIABLE
/// values, which is why it belongs in `additional_modifications` and not in a
/// later-layer pump.
///
/// The singular sibling [`parse_subject_pt_and_types`] requires the `"a "`
/// article that introduces a characteristic list, so a bare `"it's 7/7"` body
/// declined there and — before this arm existed — fell through the whole
/// priority chain into `parse_except_clause`'s fail-soft skip, silently
/// dropping the override on 14 printed faces that are coverage-green today.
///
/// Registered AFTER `parse_subject_pt_and_types` in [`parse_except_body`] so a
/// body that DOES carry a type list (Lazotep Convert: "except it's a 4/4 black
/// Zombie in addition to its other colors and types") is still claimed with its
/// types. The two arms are independently disjoint as well: the with-types arm
/// consumes `"a "` before the pair, which this arm never does.
///
/// CR 707.9a: the boundary `peek` is what keeps the arms disjoint in the other
/// direction. An article-less type list ("it's 4/4 black Zombie") is REFUSED
/// here rather than accepted with its type words silently discarded — the body
/// must end at a body separator, a sentence terminator, or end of input.
/// Subject and copula come from the shared axes, so `it`/`he`/`she`/`they`/
/// `the token`/`the copy` and every apostrophe spelling are covered without
/// enumerating their product.
///
/// CR 707.9b: the article is OPTIONAL (`opt(nom_primitives::parse_article)`,
/// the file's existing "a "/"an " combinator). Welcome to Valley prints the
/// article-bearing bare-P/T body ("except it's a 1/1."); Quicksilver
/// Gargantuan prints the article-less one ("except it's 7/7"). Both reduce to
/// the same output — the article carries no semantic content once the type
/// list is empty — so admitting it costs nothing and the terminator `peek`
/// still keeps this arm disjoint from [`parse_subject_pt_and_types`], which
/// requires the article AND a following type list.
fn parse_subject_pt_only(input: &str) -> Option<(&str, Vec<ContinuousModification>)> {
    let (rest, ()) = parse_copy_subject_and_copula(input).ok()?;
    let (rest, _) = opt(nom_primitives::parse_article).parse(rest).ok()?;
    let (rest, (power, toughness)) = parse_pt_pair(rest)?;
    peek(alt((
        value((), eof),
        value((), tag::<_, _, OracleError<'_>>(",")),
        value((), tag(".")),
        value((), tag(" and ")),
    )))
    .parse(rest)
    .ok()?;
    Some((
        rest,
        vec![
            ContinuousModification::SetPower { value: power },
            ContinuousModification::SetToughness { value: toughness },
        ],
    ))
}

/// CR 707.9b + CR 205.1b: Plural token-copy exception — "they're N/M {types}
/// creature[s] in addition to their other types" (Astral Dragon, Project Image,
/// Rebuild the City). Mirrors [`parse_subject_pt_and_types`], which is the
/// singular sibling and the model for all three corrections below.
///
/// Three things this must get right, none of which it previously did:
///
/// * **The type text keeps its "creature(s)" head.** It used to be consumed as
///   a delimiter and discarded, so `AddType{Creature}` was emitted only as a
///   side effect of the `replace_types && has_exact_creature_subtype` re-add in
///   [`append_color_and_type_modifications`]. That branch cannot fire for a
///   token with no creature subtype (Rebuild the City), leaving those tokens
///   non-creatures entirely.
/// * **The CR 205.1b carve-out is matched by the shared authority.** The old
///   phrase lists each began with a space that the `"creatures "` split had
///   already consumed, so every carve-out branch was unreachable and
///   `replace_color` / `replace_types` were permanently `true`. That emitted
///   `RemoveAllSubtypes{Creature}` for a card whose text says "in addition to
///   their other types" — a CR 205.1b retention violation (Astral Dragon).
///   `split_in_addition_tail` (`animation.rs`, `pub(crate)` for sharing per its
///   own doc comment) is the single authority for that marker and brings all
///   four possessive pronouns and the CR 105.3 "colors and " axis with it.
///   A "colors"-only carve-out has no plural spelling in that marker class; it
///   was equally unreachable before, so nothing regresses by omitting it.
/// * **The remainder is the text AFTER the clause.** The old code kept the
///   `before` half of [`split_at_body_boundary`] (the singular sibling
///   correctly takes `after`), orphaning the trailing conjunct instead of
///   returning it to [`parse_except_clause`]'s loop — which is how "and they
///   have vigilance and menace" was lost.
fn parse_theyre_pt_and_types(input: &str) -> Option<(&str, Vec<ContinuousModification>)> {
    let (rest, _) = alt((tag::<_, _, OracleError<'_>>("they're "), tag("they are ")))
        .parse(input)
        .ok()?;

    let (rest, (power, toughness)) = parse_pt_pair(rest)?;

    // CR 707.9b: a bare plural P/T body with no type list ("they're 2/2 and
    // have haste", Gut, Zealous Fanatic) must decline HERE rather than
    // swallow the remainder as a bogus type list — `append_color_and_type_
    // modifications` would otherwise fabricate subtypes out of ordinary
    // words ("have"/"haste") or an inverted supertype ("they aren't
    // legendary"). Declining lets `parse_subject_pt_only` (the sibling that
    // already covers every pronoun via the shared subject/copula axes,
    // including `they're`) claim the P/T override and return the trailing
    // " and …" conjunct to `parse_except_clause`'s loop, where the plural
    // keyword/supertype arms parse it on the next iteration. Same terminator
    // set as `parse_subject_pt_only`'s boundary peek, checked BEFORE the
    // following space is consumed so `" and "` still matches with its
    // leading space intact.
    if peek(alt((
        value((), eof),
        value((), tag::<_, _, OracleError<'_>>(",")),
        value((), tag(".")),
        value((), tag(" and ")),
    )))
    .parse(rest)
    .is_ok()
    {
        return None;
    }

    let (rest, _) = tag::<_, _, OracleError<'_>>(" ").parse(rest).ok()?;

    // CR 105.3: [`split_carve_out_tail`] is the shared file-local authority
    // for the two-step marker probe — the `split_in_addition_tail` marker
    // first, then the file-local colors-only carve-out marker (see
    // [`AdditiveSuffix`] doc comment) — before conceding no carve-out at all.
    // Same two-step fallback as the singular sibling.
    let (type_text, rest, suffix) = match split_carve_out_tail(rest) {
        Some((type_text, after_marker, suffix)) => (type_text, after_marker, suffix),
        None => {
            let (type_text, rest) = split_at_body_boundary(rest);
            (type_text, rest, AdditiveSuffix::None)
        }
    };

    let (replace_color, replace_types) = match suffix {
        AdditiveSuffix::None => (true, true),
        AdditiveSuffix::Types => (true, false),
        AdditiveSuffix::Colors => (false, true),
        AdditiveSuffix::ColorsAndTypes => (false, false),
    };

    let mut mods = vec![
        ContinuousModification::SetPower { value: power },
        ContinuousModification::SetToughness { value: toughness },
    ];
    append_color_and_type_modifications(type_text.trim(), replace_color, replace_types, &mut mods);

    Some((rest, mods))
}

/// CR 707.9b + CR 707.9d: append the color and type modifications declared by a
/// copy exception's type list. `replace_color` selects `SetColor` (no carve-out
/// for color) vs per-color `AddColor`; `replace_types` selects whether an exact
/// creature subtype replaces the copied creature types (via `RemoveAllSubtypes`)
/// or is merely added. The descriptor must name a card type to change it.
/// Under CR 613.2a and CR 707.9b, these exceptions modify the token’s
/// copiable values as part of the copy effect. A `N/M` token
/// inside the list (Absorbing Man: "a legendary 4/4 Human Villain creature in
/// addition to his other types") is a CR 707.9b power/toughness override, not
/// a type word — classified before the type/subtype arms below so it never
/// reaches the subtype fallback.
/// CR 707.9a: a trailing "with <keywords>" on a copy exception's
/// characteristic list grants those keywords as part of the exception (Sauron,
/// the Necromancer: "it's a 3/3 black Wraith with menace"; Dino DNA: "a 6/6
/// green Dinosaur creature with trample"). Returns the type list before the
/// rider and the keyword grants, or the text unchanged when no word-boundary
/// "with " is followed by a list made only of keywords.
fn split_keyword_rider(type_text: &str) -> (&str, Vec<ContinuousModification>) {
    let rider = nom_primitives::scan_at_word_boundaries_with_offset(type_text, |input| {
        tag::<_, _, OracleError<'_>>("with ").parse(input)
    });
    let Some((offset, _, keyword_text)) = rider else {
        return (type_text, Vec::new());
    };
    let keywords: Option<Vec<_>> = split_keyword_list(keyword_text)
        .into_iter()
        .map(|part| parse_granted_keyword_fragment(part.trim()))
        .collect();
    match keywords {
        Some(keywords) if !keywords.is_empty() => (
            type_text[..offset].trim_end(),
            keywords
                .into_iter()
                .map(|keyword| ContinuousModification::AddKeyword { keyword })
                .collect(),
        ),
        _ => (type_text, Vec::new()),
    }
}

fn append_color_and_type_modifications(
    type_text: &str,
    replace_color: bool,
    replace_types: bool,
    mods: &mut Vec<ContinuousModification>,
) {
    let (type_text, keyword_grants) = split_keyword_rider(type_text);
    let mut colors = Vec::new();
    let mut colorless = false;
    let mut core_types = Vec::new();
    let mut type_mods = Vec::new();
    let mut has_exact_creature_subtype = false;
    for word in type_text.split_whitespace() {
        if word.is_empty() || word == "and" || word == "token" {
            continue;
        }
        // CR 105.2c: "colorless" names the absence of color, not a type.
        if word == "colorless" {
            colorless = true;
            continue;
        }
        if let Ok((rest, color)) = nom_primitives::parse_color(word) {
            if rest.is_empty() {
                if !colors.contains(&color) {
                    colors.push(color);
                }
                continue;
            }
        }
        // CR 707.9b: a `N/M` token inside the descriptor list is a
        // power/toughness override, not a type word (Absorbing Man: "he's a
        // legendary 4/4 Human Villain creature in addition to his other
        // types"). CR 707.9b makes the overridden values part of the copy's
        // copiable values, exactly like the P/T the sibling arms parse out of
        // the `<subject> is a N/M …` head, so the two paths emit the same
        // variants. Mirror the `parse_color` arm's `rest.is_empty()` guard so a
        // word that merely CONTAINS a slash is not claimed here and still
        // reaches the subtype classifier below.
        if let Some((rest, (power, toughness))) = parse_pt_pair(word) {
            if rest.is_empty() {
                mods.push(ContinuousModification::SetPower { value: power });
                mods.push(ContinuousModification::SetToughness { value: toughness });
                continue;
            }
        }
        if let Some((_, supertype)) = parse_supertype_word(word) {
            type_mods.push(ContinuousModification::AddSupertype { supertype });
            continue;
        }
        // CR 205.2a: recognize the core type through the crate's plural-tolerant
        // recognizer FIRST. `CoreType::from_str` matches the singular literals
        // only, so a plural head word ("they're 3/3 creatures in addition to
        // their other types") would fall through and be emitted as a fabricated
        // `AddSubtype{"Creatures"}` — the tokens would never become creatures.
        if let Some(core_type) = core_type_from_animation_word(word) {
            core_types.push(core_type);
            type_mods.push(ContinuousModification::AddType { core_type });
            continue;
        }
        let canonical = canonicalize_subtype_name(word);
        if let Ok(core_type) = CoreType::from_str(&canonical) {
            core_types.push(core_type);
            type_mods.push(ContinuousModification::AddType { core_type });
        } else {
            if noncreature_subtype_set(&canonical).is_none() {
                has_exact_creature_subtype = true;
            }
            type_mods.push(ContinuousModification::AddSubtype { subtype: canonical });
        }
    }
    if !colors.is_empty() {
        // CR 613.1e: color-changing modifications apply at layer 5.
        if replace_color {
            mods.push(ContinuousModification::SetColor { colors });
        } else {
            for color in colors {
                mods.push(ContinuousModification::AddColor { color });
            }
        }
    } else if colorless && replace_color {
        // CR 105.2c: a colorless copy has no color; adding no color to the
        // copied ones (a "colors" carve-out) changes nothing.
        mods.push(ContinuousModification::SetColor { colors: Vec::new() });
    }
    // CR 205.1a: with no carve-out, the named card types replace the copied
    // ones. CR 205.1b: "[creature types] artifact creature" keeps every prior
    // card type, so that form stays additive.
    let sets_card_types =
        replace_types && !core_types.is_empty() && !retains_prior_card_types(&core_types);
    if sets_card_types {
        type_mods
            .retain(|modification| !matches!(modification, ContinuousModification::AddType { .. }));
        mods.push(ContinuousModification::SetCardTypes { core_types });
    }
    if replace_types && has_exact_creature_subtype {
        // CR 205.1a + CR 205.3d + CR 707.9b: the specified creature subtypes
        // replace the copied creature subtypes. Subtype replacement preserves
        // the card types supplied by the source and any explicit type overrides.
        mods.push(ContinuousModification::RemoveAllSubtypes {
            set: SubtypeSet::Creature,
        });
    }
    mods.extend(type_mods);
    mods.extend(keyword_grants);
}

/// CR 205.1b: an effect that makes an object an "artifact creature" (with or
/// without creature types) lets it keep its prior card types.
fn retains_prior_card_types(core_types: &[CoreType]) -> bool {
    matches!(core_types, [CoreType::Artifact, CoreType::Creature])
}

/// CR 707.9a: "<subject pronoun> has ~'s other abilities" — the source's
/// entire OTHER ability surface (activated abilities, triggers, statics,
/// keywords) becomes part of the copy's copiable values, unbounded by a
/// single indexed ability (Sakashima of a Thousand Faces: "except it has
/// Sakashima's other abilities" — normalized to "it has ~'s other
/// abilities" by `normalize_card_name_refs`).
///
/// Distinct from `parse_has_this_ability`, which retains exactly ONE
/// indexed ability (the one containing the BecomeCopy effect) and requires
/// `ctx.current_trigger_index`/`current_ability_index` to be set. This arm
/// needs no such index — the retained set is "everything else the source
/// has printed" — so it works for the replacement-form clone (Sakashima's
/// `AsPermanentEnters` framing), which parses with `ParseContext::default()`.
///
/// Subject pronouns accepted: `he`, `she`, `it` (and `they` for plural).
fn parse_has_source_other_abilities(input: &str) -> Option<(&str, ContinuousModification)> {
    let (rest, _) = alt((
        tag::<_, _, OracleError<'_>>("he has ~'s other abilities"),
        tag("she has ~'s other abilities"),
        tag("it has ~'s other abilities"),
        tag("they have ~'s other abilities"),
    ))
    .parse(input)
    .ok()?;
    Some((
        rest,
        ContinuousModification::RetainAllOtherAbilitiesFromSource,
    ))
}

/// CR 707.9a + CR 603.1 / CR 602.1: "this ability" inside a copy exception's
/// grant — emit a retain modification keyed to the printed ability that
/// contains the `BecomeCopy` effect.
///
/// "this ability" inside a triggered ability's body refers to that very
/// trigger (CR 603.1); inside an activated ability it refers to that activated
/// ability (CR 602.1). For the copy to retain it, the runtime must reach back
/// into the *source* object's printed triggers or abilities (by index) at
/// Layer 1 and push a clone onto the copied object — `GrantTrigger` /
/// `GrantAbility` would require a pre-built definition, which we cannot
/// construct mid-parse without a forward reference to the partial ability.
///
/// The single producer of the retain for "this ability": reached from the
/// pronoun arm [`parse_has_this_ability`] ("it has this ability") and from the
/// has-list member reader [`has_list_modifications`] ("it has flying and this
/// ability", "and has this ability").
///
/// When neither `ctx.current_trigger_index` nor `ctx.current_ability_index`
/// is set (e.g. parsing inside a replacement effect), the producer declines so
/// the surrounding except clause continues parsing. The trigger index takes
/// precedence when both are set.
fn parse_this_ability_retain<'a>(
    input: &'a str,
    ctx: &ParseContext,
) -> Option<(&'a str, ContinuousModification)> {
    let (rest, _) = tag::<_, _, OracleError<'_>>("this ability")
        .parse(input)
        .ok()?;
    if let Some(source_trigger_index) = ctx.current_trigger_index {
        return Some((
            rest,
            ContinuousModification::RetainPrintedTriggerFromSource {
                source_trigger_index,
            },
        ));
    }
    let source_ability_index = ctx.current_ability_index?;
    Some((
        rest,
        ContinuousModification::RetainPrintedAbilityFromSource {
            source_ability_index,
        },
    ))
}

/// CR 707.9a: "<subject pronoun> has this ability" — the pronoun form of the
/// "this ability" retain. Consumes the subject and delegates to
/// [`parse_this_ability_retain`], which selects the retained printed trigger or
/// activated ability from `ctx` and declines when neither index is set.
///
/// Subject pronouns accepted: `he`, `she`, `it` (and `they` for plural). All
/// are treated identically — this clause is a self-reference to the ability
/// containing it.
fn parse_has_this_ability<'a>(
    input: &'a str,
    ctx: &ParseContext,
) -> Option<(&'a str, ContinuousModification)> {
    let (rest, ()) = parse_copy_pronoun_and_has(input).ok()?;
    parse_this_ability_retain(rest, ctx)
}

/// CR 707.9b + CR 205.1b: "it's a(n) {type word list} in addition to its
/// other [colors and ][creature ]types", plus the elided-subject form "is
/// a(n) {type word list} in addition to its other types" used for
/// non-leading bodies in a comma-anded copy-except list (the pronoun "it" is
/// dropped and "'s" decontracts to "is").
///
/// The type text is a WORD LIST (Synth Infiltrator: "a synth artifact
/// creature"; Olag, Ludevic's Hubris: "a legendary blue and black zombie"),
/// classified per word by [`append_color_and_type_modifications`] — the same
/// shared classifier [`parse_theyre_pt_and_types`] uses — rather than folded
/// into one fabricated multi-word subtype. Delegating the carve-out marker to
/// [`split_in_addition_tail`] (the single authority [`parse_theyre_pt_and_types`]
/// already uses) brings the CR 105.3 "colors and " axis in for the first time
/// on this arm; the file's prior narrower `split_in_addition_type_suffix` did
/// enumerate all four possessives, but did not know the colors axis.
fn parse_its_a_type_in_addition(input: &str) -> Option<(&str, Vec<ContinuousModification>)> {
    // CR 707.9b + CR 205.1b: "<copy subject> is a(n) <type word list> in
    // addition to its other types". The subject/copula axes are shared, so
    // this covers the leading contracted pronoun ("it's an artifact"), the
    // spelled-out nominal subject (Tawnos, the Toymaker: "the copy is an
    // artifact in addition to its other types"), and the elided-subject form
    // used by non-leading bodies in a comma-anded list ("it isn't legendary,
    // is an artifact in addition to its other types, and has myriad" —
    // Auton Soldier on the BecomeCopy path, The Apprentice's Folly on the
    // CopyTokenOf path).
    //
    // Reached only after `parse_its_a_type_loses_others` (parse_except_body)
    // declines, so the "and loses all other card types" replacement form is
    // never mis-routed here for the leading-subject "it's" contraction.
    // NOTE: the loses-others arm matches only the "it's"-contraction; a future
    // card using the elided form WITH "and loses all other card types" would
    // incorrectly land here as an AddType — no such card exists today.
    let (rest, ()) = parse_copy_subject_and_copula(input).ok()?;
    let (rest, _) = alt((tag::<_, _, OracleError<'_>>("an "), tag("a ")))
        .parse(rest)
        .ok()?;
    // CR 205.1b: [`split_carve_out_tail`] is the shared file-local authority
    // for the "in addition to {its|their|his|her} other [colors and ]
    // [creature ]types" carve-out marker (tried first) and the file-local
    // colors-only marker (tried as fallback). `parse_theyre_pt_and_types`
    // already delegates to the same shared helper; routing this arm through
    // it is what brings the CR 105.3 colors axis in (the retired
    // `split_in_addition_type_suffix` already covered all four possessives),
    // and retires this file's second, narrower spelling of the same marker.
    //
    // This arm only accepts a types-bearing marker: a colors-only result (no
    // type list to add types from) or no match at all both decline the whole
    // arm, exactly as before this helper existed — `split_in_addition_tail`
    // alone was the only marker this arm ever tried.
    let (type_text, after_marker, suffix) = split_carve_out_tail(rest)?;
    let type_text = type_text.trim();
    if type_text.is_empty() {
        return None;
    }
    // CR 707.9d: derive the replace-vs-add axes from the carve-out. The
    // marker's presence is itself the CR 205.1b type carve-out, so
    // `replace_types` is never true on this arm; the color axis is the one
    // the marker decides.
    let (replace_color, replace_types) = match suffix {
        AdditiveSuffix::Types => (true, false),
        AdditiveSuffix::ColorsAndTypes => (false, false),
        AdditiveSuffix::None | AdditiveSuffix::Colors => return None,
    };
    let mut mods = Vec::new();
    append_color_and_type_modifications(type_text, replace_color, replace_types, &mut mods);
    // CR 707.9a: a descriptor that produced nothing is not a body this arm can
    // claim — decline so the fail-soft contract and the later arms still apply.
    if mods.is_empty() {
        return None;
    }
    Some((after_marker, mods))
}

/// CR 205.1a + CR 613.1d + CR 707.9d: "it's a(n) {type words} [with
/// "<ability>"] and [it] loses all other card types" — REPLACES the copied
/// card's core card-type set with the named core type(s), ADDS any named
/// subtypes, and optionally grants a quoted ability. The "loses all other card
/// types" suffix is the replacement signal (distinct from
/// `parse_its_a_type_in_addition`, which keeps the copied types).
///
/// Generalizes the single-core-type case (Myrkul, Lord of Bones: "it's an
/// enchantment and loses all other card types") to the multi-word "Food token"
/// shape:
/// - Espers to Magicite: "it's an artifact and it loses all other card types"
/// - Shelob, Child of Ungoliant: "it's a Food artifact with "{2}, {T},
///   Sacrifice ~: You gain 3 life," and it loses all other card types"
///
/// Each space-delimited type word is classified as a core type (added to the
/// `SetCardTypes` replacement set) or a subtype (emitted as `AddSubtype`).
/// `SetCardTypes` names only the replacement core types; supertype retention
/// and CR 205.1a subtype correlation are applied downstream when the
/// modification resolves. The optional `with "<ability>"` clause is granted via
/// the shared quoted-ability parser, mirroring `parse_it_has_quoted_ability`.
pub(super) fn parse_its_a_type_loses_others(
    input: &str,
) -> Option<(&str, Vec<ContinuousModification>)> {
    let (after_article, _) = alt((
        tag::<_, _, OracleError<'_>>("it's an "),
        tag("it's a "),
        tag("it\u{2019}s an "),
        tag("it\u{2019}s a "),
    ))
    .parse(input)
    .ok()?;
    // CR 707.9d: the replacement signal. Accept the subject-repeated "and it
    // loses" variant (Espers to Magicite, Shelob) longest-first so it is not
    // split as the elided "and loses" variant (Myrkul) with a dangling "it".
    let (head, rest) =
        nom_primitives::split_once_on(after_article, " and it loses all other card types")
            .or_else(|_| {
                nom_primitives::split_once_on(after_article, " and loses all other card types")
            })
            .ok()
            .map(|(_, pair)| pair)?;
    // CR 707.9a: peel an optional `with <…>` clause off the head before the
    // type list so its text is never mistaken for type words. Only the quoted
    // form (Shelob's Food sacrifice ability) is granted: `split_single_quoted_ability`
    // trims leading whitespace and requires a leading `"`, returning `None` for a
    // non-quoted `with` clause (Imposter Mech's "with crew 3"), which is then
    // dropped fail-soft via `unwrap_or_default` rather than parsed as bogus subtypes.
    let (type_text, ability_mods) = match nom_primitives::split_once_on(head, " with ") {
        Ok((_, (types, after_with))) => {
            let mods = split_single_quoted_ability(after_with)
                .map(|(quoted_text, _)| parse_quoted_ability_modifications(quoted_text))
                .unwrap_or_default();
            (types, mods)
        }
        Err(_) => (head, Vec::new()),
    };
    // CR 205.1b + CR 707.9d: classify each type word. Core types form the
    // replacement set; subtypes are added. "loses all other card types" is a
    // card-type statement, so a clause naming no recognised core type has
    // nothing to replace the set with — decline rather than guess.
    let mut core_types = Vec::new();
    let mut modifications = Vec::new();
    for word in type_text.split_whitespace() {
        let canonical = canonicalize_subtype_name(word);
        if let Ok(core_type) = CoreType::from_str(&canonical) {
            core_types.push(core_type);
        } else {
            modifications.push(ContinuousModification::AddSubtype { subtype: canonical });
        }
    }
    if core_types.is_empty() {
        return None;
    }
    let mut result = vec![ContinuousModification::SetCardTypes { core_types }];
    result.append(&mut modifications);
    result.extend(ability_mods);
    Some((rest, result))
}

/// CR 205.1a + CR 613.1d + CR 707.9b: an `except it's a(n) <card type>`
/// copy exception sets the copied object's card types to the named type. The
/// boundary is deliberately structural: it permits a complete body or the
/// start of a subsequent exception body, but not a second type word. Thus
/// `it's an artifact creature` and `it's an artifact and creature` decline
/// rather than silently treating their first word as a complete exception.
fn parse_its_a_single_core_type<'a>(
    input: &'a str,
    card_name: &str,
    ctx: &ParseContext,
) -> Option<(&'a str, Vec<ContinuousModification>)> {
    let (rest, ()) = parse_copy_subject_and_copula(input).ok()?;
    let (rest, _) = alt((tag::<_, _, OracleError<'_>>("an "), tag("a ")))
        .parse(rest)
        .ok()?;
    let (rest, core_type) = nom_primitives::parse_core_type(rest).ok()?;
    let (_, ()) = peek(|remainder| parse_single_core_type_boundary(remainder, card_name, ctx))
        .parse(rest)
        .ok()?;
    Some((
        rest,
        vec![ContinuousModification::SetCardTypes {
            core_types: vec![core_type],
        }],
    ))
}

/// Boundary after a standalone core card type in a copy exception. Keeping
/// this as an `OracleResult` gives the constituent nom combinators the shared
/// parser error type while ensuring callers do not consume the next body.
fn parse_single_core_type_boundary<'a>(
    input: &'a str,
    card_name: &str,
    ctx: &ParseContext,
) -> OracleResult<'a, ()> {
    value(
        (),
        alt((
            value((), eof),
            value((), char('.')),
            value(
                (),
                preceded(tag(", and "), |remainder| {
                    parse_independent_except_body_start(remainder, card_name, ctx)
                }),
            ),
            value(
                (),
                preceded(tag(", "), |remainder| {
                    parse_independent_except_body_start(remainder, card_name, ctx)
                }),
            ),
            value(
                (),
                preceded(tag(" and "), |remainder| {
                    parse_independent_except_body_start(remainder, card_name, ctx)
                }),
            ),
        )),
    )
    .parse(input)
}

/// Recognize the start of an independently parseable copy-exception body
/// after the comma in an `X, Y, and Z` list. This is deliberately narrower
/// than the outer clause loop's generic comma separator: a bare `, creature`
/// is a second type word, not another body, and must not let the singleton
/// card-type arm silently emit only `Artifact`.
fn parse_independent_except_body_start<'a>(
    input: &'a str,
    card_name: &str,
    ctx: &ParseContext,
) -> OracleResult<'a, ()> {
    parse_except_body(input, card_name, ctx)
        .filter(|(_, modifications)| !modifications.is_empty())
        .map(|_| (input, ()))
        .ok_or_else(|| nom::Err::Error(OracleError::new(input, nom::error::ErrorKind::Tag)))
}

/// CR 205.1a + CR 613.1d + CR 613.1f + CR 613.8a: "<article> <type words> [with
/// \"<ability>\"] and loses all other card types and abilities" — the
/// full-replacement animation used by "<subject> becomes …" effects that both
/// replace the card-type set AND wipe every ability.
///
/// Vraska, Betrayal's Sting [-2] is the canonical member: "Target creature
/// becomes a Treasure artifact with \"{T}, Sacrifice this artifact: Add one mana
/// of any color\" and loses all other card types and abilities." (`build_become_clause`
/// strips the "becomes " verb, so this receives "a Treasure artifact with …".)
///
/// Distinct from [`parse_its_a_type_loses_others`] (the copy-except form): that
/// path uses the "it's a" contraction and loses only *card types*; this path is
/// reached from the become-animation dispatch and also loses *abilities*, so it
/// emits a `RemoveAllAbilities` before the granted ability.
///
/// The produced modification set is ordered per CR 613.7a (a single effect's
/// modifications apply in written order):
///   1. `SetCardTypes[named core types]` — Layer 4 (CR 613.1d + CR 205.1a):
///      replaces the core card-type set, satisfying "loses all other card
///      types", and drops the correlated subtypes of removed types.
///   2. `RemoveAllSubtypes{Creature}` + `RemoveAllSubtypes{Artifact}` — clear a
///      pre-existing Artifact Creature's creature and artifact subtypes so only
///      the newly added subtype survives. MUST precede the `AddSubtype` (removals
///      after the add would wipe it).
///   3. `AddSubtype` per named subtype (e.g. Treasure).
///   4. `RemoveAllAbilities` — Layer 6 (CR 613.1f): "loses all abilities".
///   5. Granted ability modifications from the quoted `with "…"` clause, ordered
///      AFTER the removal (CR 613.8a: the grant depends on the removal, so the
///      removal is applied first and the grant survives).
///
/// Returns `None` unless the "and loses all other card types and abilities"
/// signal is present, terminates the sentence, and at least one core type is
/// named.
/// Consume a leading "a "/"an " article. Named (not an inline closure) so the
/// `nom_on_lower` bridge's higher-ranked lifetime bound is satisfied.
fn parse_leading_article(input: &str) -> OracleResult<'_, ()> {
    value((), alt((tag("a "), tag("an ")))).parse(input)
}

pub(super) fn parse_becomes_type_loses_all(
    become_text: &str,
) -> Option<Vec<ContinuousModification>> {
    // Oracle text after normalization is ASCII, so the lowercase view is
    // byte-length aligned with the original — safe for the bridge split helpers,
    // and the original case is preserved for the quoted-ability parse.
    let lower = become_text.to_lowercase();

    // Leading article "a "/"an ".
    let (_, after_article) = nom_on_lower(become_text, &lower, parse_leading_article)?;
    let after_article_lower = &lower[become_text.len() - after_article.len()..];

    // CR 205.1a + CR 613.1f: the replacement signal. The head before it is the
    // "<type words> [with \"<ability>\"]" phrase.
    let signal = " and loses all other card types and abilities";
    let (head, tail) = split_once_on_lower(after_article, after_article_lower, signal)?;
    // The signal must terminate the sentence (only a trailing period may follow).
    if !tail.trim().trim_end_matches('.').is_empty() {
        return None;
    }

    // CR 707.9a: peel an optional `with "<ability>"` clause off the head before
    // the type list so its text is never mistaken for type words. Only the
    // quoted form is granted; a non-quoted `with` clause yields no ability mods.
    let head_lower = head.to_lowercase();
    let (type_text, ability_mods) = match split_once_on_lower(head, &head_lower, " with ") {
        Some((types, after_with)) => (types, parse_quoted_ability_modifications(after_with)),
        None => (head, Vec::new()),
    };

    // CR 205.1b: classify each type word. Core types form the replacement set;
    // everything else is an added subtype.
    let mut core_types = Vec::new();
    let mut subtype_mods = Vec::new();
    for word in type_text.split_whitespace() {
        let canonical = canonicalize_subtype_name(word);
        if let Ok(core_type) = CoreType::from_str(&canonical) {
            core_types.push(core_type);
        } else {
            subtype_mods.push(ContinuousModification::AddSubtype { subtype: canonical });
        }
    }
    // "loses all other card types" is a card-type statement — with no named core
    // type there is nothing to replace the set with.
    if core_types.is_empty() {
        return None;
    }

    // CR 613.7a: modifications from one effect apply in written order; removals
    // MUST precede AddSubtype so the added subtype survives.
    let mut result = vec![ContinuousModification::SetCardTypes { core_types }];
    result.push(ContinuousModification::RemoveAllSubtypes {
        set: SubtypeSet::Creature,
    });
    result.push(ContinuousModification::RemoveAllSubtypes {
        set: SubtypeSet::Artifact,
    });
    result.append(&mut subtype_mods);
    // CR 613.1f + CR 613.8a: "loses all abilities" ordered before the grant.
    result.push(ContinuousModification::RemoveAllAbilities);
    result.extend(ability_mods);
    Some(result)
}

/// CR 707.9a: for an explicit subject, [`has_list_modifications`] reads each
/// keyword as `AddKeyword` and "this ability" as a retain modification
/// (Likeness Looter's "it has flying and this ability").
/// Terminates at the next body separator (" and it ", end-of-string, or '.').
///
/// CR 702.63a: a numeric grant carrying a trailing condition (Flesh Duplicate's
/// "vanishing 3 if that creature doesn't have vanishing") is emitted as an
/// UNCONDITIONAL `AddKeyword { Vanishing(3) }`. `ContinuousModification` has no
/// conditional-on-source-keywords wrapper, so the "if the source lacks vanishing"
/// predicate is intentionally dropped. This is correct whenever the copy source
/// lacks vanishing (the common case).
/// CR 702.63c: Multiple vanishing instances each work separately, so in the rare
/// copy-a-vanishing-creature case we only over-grant a redundant, benign
/// instance rather than producing wrong behavior.
fn parse_it_has_keywords<'a>(
    input: &'a str,
    ctx: &ParseContext,
) -> Option<(&'a str, Vec<ContinuousModification>)> {
    let (rest, ()) = parse_copy_subject_and_has(input).ok()?;
    // CR 707.9b: leave a separate characteristic change ("and it isn't
    // legendary") for the next body, as on Irenicus's Vile Duplication.
    let (kw_text, remainder) = split_at_body_boundary(rest);
    // A declined quoted grant must not fall through as a partial keyword list.
    let (_, kw_text) = all_consuming(is_not::<_, _, OracleError<'_>>("\""))
        .parse(kw_text)
        .ok()?;
    let modifications = has_list_modifications(kw_text, ctx);
    if modifications.is_empty() {
        return None;
    }
    Some((remainder, modifications))
}

/// CR 707.9a: `"except it has \"<ability>\""` makes the quoted ability part
/// of the copy effect's exception. Reuse the shared quoted-ability parser so
/// trigger text becomes `GrantTrigger` and activated/static text follows the
/// same path as other Oracle ability grants.
fn parse_it_has_quoted_ability(input: &str) -> Option<(&str, Vec<ContinuousModification>)> {
    let (rest, ()) = parse_copy_pronoun_and_has(input).ok()?;
    let (quoted_text, remainder) = split_single_quoted_ability(rest)?;
    let modifications = parse_quoted_ability_modifications(quoted_text);
    if modifications.is_empty() {
        None
    } else {
        Some((remainder, modifications))
    }
}

/// CR 707.9a + CR 707.2: `"except it has <keyword>[, <keyword>…] and
/// \"<quoted ability>\""` — a copy exception that grants one or more keywords
/// AND a quoted ability joined by " and ". Chandra, Flameshaper is the canonical
/// case ("…except it has haste and \"At the beginning of the end step, sacrifice
/// this token.\"") and the same shape recurs across "haste-and-end-step-sac"
/// token-copy effects (Choreographed Sparks' creature-copy mode, Twinflame
/// Strike class). Split at ` and "` to keep both parts of the grant.
fn parse_it_has_keywords_then_quoted_ability<'a>(
    input: &'a str,
    ctx: &ParseContext,
) -> Option<(&'a str, Vec<ContinuousModification>)> {
    let (rest, ()) = parse_copy_pronoun_and_has(input).ok()?;
    // Split the keyword segment from the trailing ` and "<quoted>"` suffix.
    // `take_until(" and \"")` anchors the boundary on the quoted-ability join
    // (a bare ` and ` could appear inside a keyword phrase such as protection
    // "from white and from blue"), then `tag(" and ")` consumes only the join
    // words — leaving the opening quote at the head of the remainder so
    // `quoted_region` is a well-formed `"…"` token with no index math.
    let (quoted_region, keyword_text) =
        (take_until(" and \""), tag::<_, _, OracleError<'_>>(" and "))
            .map(|(keywords, _)| keywords)
            .parse(rest)
            .ok()?;
    let (quoted_text, remainder) = split_single_quoted_ability(quoted_region)?;

    let mut modifications = has_list_modifications(keyword_text, ctx);
    modifications.extend(parse_quoted_ability_modifications(quoted_text));
    if modifications.is_empty() {
        return None;
    }
    Some((remainder, modifications))
}

fn split_single_quoted_ability(input: &str) -> Option<(&str, &str)> {
    let trimmed = input.trim_start();
    let leading_ws = input.len() - trimmed.len();
    let mut chars = trimmed.char_indices();
    let (_, first) = chars.next()?;
    if first != '"' {
        return None;
    }
    for (idx, ch) in chars {
        if ch == '"' {
            let start = leading_ws;
            let end = leading_ws + idx + 1;
            return Some((&input[start..end], &input[end..]));
        }
    }
    None
}

/// Grammatical number selects the agreeing copula or grant verb.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CopySubjectNumber {
    Singular,
    Plural,
}

fn parse_copy_pronoun(input: &str) -> OracleResult<'_, CopySubjectNumber> {
    alt((
        value(CopySubjectNumber::Plural, tag("they")),
        value(
            CopySubjectNumber::Singular,
            alt((tag("it"), tag("he"), tag("she"))),
        ),
    ))
    .parse(input)
}

/// CR 707.9a: The subject slot of a copy-exception body — the anaphor naming
/// the copy the exception modifies.
///
/// Copulas and unquoted keyword lists admit both classes of subjects:
/// * **Definite noun phrases** — `the token(s)` (Miirym, The Notary Hobbits),
///   `the copy`/`the copies` (Iron Man Bleeding Edge, Donal Herald of Wings,
///   Jackal Genius Geneticist, Storm of Saruman, The Clone Saga, The Sixth
///   Doctor, Tawnos the Toymaker, The Water Maro).
/// * **Pronouns** — `it` / `he` / `she` / `they`, so cards from any gender
///   print route through the same arm.
///
/// Try plural nouns first so the singular prefix cannot consume part of a plural.
fn parse_copy_subject(input: &str) -> OracleResult<'_, CopySubjectNumber> {
    alt((
        value(
            CopySubjectNumber::Plural,
            tag::<_, _, OracleError<'_>>("the tokens"),
        ),
        value(CopySubjectNumber::Plural, tag("the copies")),
        value(CopySubjectNumber::Singular, tag("the token")),
        value(CopySubjectNumber::Singular, tag("the copy")),
        parse_copy_pronoun,
    ))
    .parse(input)
}

/// CR 707.9a: The negated copula following a copy-exception subject, in the
/// spelling that agrees with `number`.
///
/// Covers the full orthographic spread the corpus prints: the contracted form
/// (`isn't` / `aren't`), its apostrophe-free variant, the expanded form
/// (`is not` / `are not`), and the subject-contracted form (`'s not` /
/// `'re not`) with both ASCII and curly apostrophes. Splitting this from
/// [`parse_copy_subject`] turns what was a 23-arm hand-written product into
/// two composable axes.
fn parse_negated_copula(input: &str, number: CopySubjectNumber) -> OracleResult<'_, ()> {
    match number {
        CopySubjectNumber::Singular => value(
            (),
            alt((
                tag::<_, _, OracleError<'_>>(" isn't "),
                tag(" isnt "),
                tag(" is not "),
                tag("'s not "),
                tag("\u{2019}s not "),
            )),
        )
        .parse(input),
        CopySubjectNumber::Plural => value(
            (),
            alt((
                tag::<_, _, OracleError<'_>>(" aren't "),
                tag(" arent "),
                tag(" are not "),
                tag("'re not "),
                tag("\u{2019}re not "),
            )),
        )
        .parse(input),
    }
}

/// CR 707.9a: The affirmative copula joining a copy-exception subject to a
/// predicate, in the spelling that agrees with `number`.
///
/// The subject is *optional* in this position: inside a comma-anded body list
/// the subject is elided and `'s` decontracts to a bare `is` ("it isn't
/// legendary, is an artifact in addition to its other types"). The three
/// spellings therefore differ only by what precedes them:
/// * `" is "` — after a spelled-out subject ("the copy is an artifact").
/// * `"'s "` / `"\u{2019}s "` — after a contracted pronoun ("it's a 4/4").
/// * `"is "` — subject elided, at body start.
fn parse_affirmative_copula(input: &str, number: CopySubjectNumber) -> OracleResult<'_, ()> {
    match number {
        CopySubjectNumber::Singular => value(
            (),
            alt((
                tag::<_, _, OracleError<'_>>(" is "),
                tag("'s "),
                tag("\u{2019}s "),
                tag("is "),
            )),
        )
        .parse(input),
        CopySubjectNumber::Plural => value(
            (),
            alt((
                tag::<_, _, OracleError<'_>>(" are "),
                tag("'re "),
                tag("\u{2019}re "),
                tag("are "),
            )),
        )
        .parse(input),
    }
}

/// CR 707.9a: Consume `"<optional copy subject> <affirmative copula> "`, the
/// shared opening of every predicative copy-exception body ("it's a 4/4
/// black Zombie", "the copy is an artifact in addition to its other types",
/// "is a Reflection in addition to its other types").
///
/// Elision is expressed as `opt(parse_copy_subject)` rather than a separate
/// bare-`is` arm, so the subject axis and the copula axis stay orthogonal.
/// When the subject is absent the number defaults to singular, which is the
/// only number the elided form prints.
fn parse_copy_subject_and_copula(input: &str) -> OracleResult<'_, ()> {
    let (rest, number) = opt(parse_copy_subject).parse(input)?;
    parse_affirmative_copula(rest, number.unwrap_or(CopySubjectNumber::Singular))
}

fn parse_grant_verb(input: &str, number: CopySubjectNumber) -> OracleResult<'_, ()> {
    let verb = match number {
        CopySubjectNumber::Singular => " has ",
        CopySubjectNumber::Plural => " have ",
    };
    value((), tag(verb)).parse(input)
}

fn parse_copy_subject_and_has(input: &str) -> OracleResult<'_, ()> {
    let (rest, number) = parse_copy_subject(input)?;
    parse_grant_verb(rest, number)
}

/// Keep quoted grants limited to pronouns. The noun form on Mythos of Illuna
/// would install a trigger without its intervening condition (CR 603.4).
fn parse_copy_pronoun_and_has(input: &str) -> OracleResult<'_, ()> {
    let (rest, number) = parse_copy_pronoun(input)?;
    parse_grant_verb(rest, number)
}

/// CR 205.4 + CR 707.9b: Match `"<copy subject> isn't <supertype>"` (and every
/// number/orthography variant [`parse_copy_subject`] and
/// [`parse_negated_copula`] admit between them).
/// Emits [`ContinuousModification::RemoveSupertype`].
///
/// Miirym, Sentinel Wyrm: `"create a token that's a copy of it, except the
/// token isn't legendary"` is the canonical case. The arm is permissive about
/// subject phrasing because the forms are spread across token-copy,
/// spell-copy, and replacement-copy texts: Spark Double prints `"and it isn't
/// legendary"`, Iron Man, Bleeding Edge prints `"except the copy isn't
/// legendary"`, and Delina, Wild Mage prints the contracted `"it's not
/// legendary"`.
///
/// Plural axis: The Notary Hobbits creates TWO copy tokens in one effect
/// ("create two tokens that are copies of them, except the tokens aren't
/// legendary"), so the exception's subject is plural. Both apply
/// `RemoveSupertype` per-copy through the same `additional_modifications`
/// channel (CR 707.9b) — the count axis is orthogonal to the subject-phrasing
/// axis, so no separate modification variant is needed.
fn parse_isnt_supertype(input: &str) -> Option<(&str, ContinuousModification)> {
    let (rest, number) = parse_copy_subject(input).ok()?;
    let (rest, ()) = parse_negated_copula(rest, number).ok()?;
    parse_supertype_word(rest)
        .map(|(rest, supertype)| (rest, ContinuousModification::RemoveSupertype { supertype }))
}

/// CR 205.4 + CR 707.9d: Match `"<subject pronoun>'s <supertype> in addition
/// to {its|their|his|her} other [colors and ][creature ]types"`. Mirrors
/// [`parse_subject_pt_and_types`]'s pronoun dispatch for the subject; the
/// trailing carve-out marker delegates to [`split_in_addition_tail`], so
/// "their"/"colors and "/"creature " are recognised here too even though no
/// corpus card combines them with a bare supertype body today. Emits
/// [`ContinuousModification::AddSupertype`].
///
/// Sarkhan, Soul Aflame: `"… except its name is ~ and it's legendary in
/// addition to its other types"` is the canonical case.
///
/// Adagia, Windswept Bastion: `"… except it's legendary"` (no "in addition"
/// suffix) is handled by [`parse_is_supertype`] instead.
fn parse_is_supertype_in_addition(input: &str) -> Option<(&str, ContinuousModification)> {
    let (rest, _) = alt((
        tag::<_, _, OracleError<'_>>("it's "),
        tag("it\u{2019}s "),
        tag("he's "),
        tag("he\u{2019}s "),
        tag("she's "),
        tag("she\u{2019}s "),
    ))
    .parse(input)
    .ok()?;
    let (rest, supertype) = parse_supertype_word(rest)?;
    // CR 205.1b: delegate the "in addition to {its|their|his|her} other
    // [colors and ][creature ]types" carve-out marker to `split_in_addition_tail`
    // (`animation.rs`) — the single authority [`parse_subject_pt_and_types`] and
    // [`parse_theyre_pt_and_types`] already delegate to — instead of this arm's
    // own narrower three-literal-tag spelling (no "their", no "colors and ", no
    // "creature "). A supertype-only body has nothing between the supertype word
    // and the marker, so a non-empty prefix means the marker belongs to a
    // different clause further along and this arm must decline.
    let (type_text, marker) = split_in_addition_tail(rest)?;
    if !type_text.trim().is_empty() {
        return None;
    }
    let after_prefix = rest[type_text.len()..].trim_start();
    let after_marker = &after_prefix[marker.len()..];
    Some((
        after_marker,
        ContinuousModification::AddSupertype { supertype },
    ))
}

/// CR 205.4 + CR 707.9d: Match `"<subject>'s <supertype>"` without the Sarkhan
/// "in addition to its other types" suffix. Emits [`ContinuousModification::AddSupertype`].
///
/// Adagia, Windswept Bastion: `"create a token that's a copy of target artifact
/// or enchantment you control, except it's legendary"`.
fn parse_is_supertype(input: &str) -> Option<(&str, ContinuousModification)> {
    let (rest, _) = alt((
        tag::<_, _, OracleError<'_>>("it's "),
        tag("it\u{2019}s "),
        tag("he's "),
        tag("he\u{2019}s "),
        tag("she's "),
        tag("she\u{2019}s "),
    ))
    .parse(input)
    .ok()?;
    let (rest, supertype) = parse_supertype_word(rest)?;
    Some((rest, ContinuousModification::AddSupertype { supertype }))
}

/// CR 205.4: Match a supertype word and return the typed [`Supertype`].
/// Uses [`alt`] over the five CR-defined supertypes (CR 205.4a) so callers
/// don't have to remember the casing rules of [`Supertype::from_str`].
fn parse_supertype_word(input: &str) -> Option<(&str, Supertype)> {
    let (rest, word) = alt((
        tag::<_, _, OracleError<'_>>("legendary"),
        tag("basic"),
        tag("snow"),
        tag("world"),
        tag("ongoing"),
    ))
    .parse(input)
    .ok()?;
    // Uppercase first character so `Supertype::from_str` (which expects
    // titlecase) accepts the lowercase Oracle form.
    let mut canonical = String::with_capacity(word.len());
    let mut chars = word.chars();
    if let Some(c) = chars.next() {
        canonical.extend(c.to_uppercase());
    }
    canonical.extend(chars);
    let supertype = Supertype::from_str(&canonical).ok()?;
    Some((rest, supertype))
}

/// CR 122.1 + CR 614.1c: Match `"it enters with an additional <N> <counter>
/// counter[s] on it [if it's a <type>]"`. Emits
/// [`ContinuousModification::AddCounterOnEnter`] with optional `if_type` gate
/// derived from the trailing conditional.
///
/// Spark Double: `"… except it enters with an additional +1/+1 counter on
/// it if it's a creature, it enters with an additional loyalty counter on
/// it if it's a planeswalker, and it isn't legendary"` is the canonical
/// case. The clause is parsed body-by-body; this arm handles a single
/// counter clause and the parent `parse_except_clause` loop chains across
/// `" and "` for the multi-clause sequence.
fn parse_enters_with_additional_counter(input: &str) -> Option<(&str, ContinuousModification)> {
    let (rest, _) = tag::<_, _, OracleError<'_>>("it enters with ")
        .parse(input)
        .ok()?;
    // CR 122.1: "an additional N counter[s]" — N defaults to 1 for "an
    // additional <counter>". Try the explicit-N form first, fall back to
    // the implicit-1 form.
    let (rest, count) = parse_additional_count(rest)?;
    // Counter type token: `+1/+1`, `loyalty`, etc. The counter-type word may
    // be hyphenated/numeric, so consume everything up to ` counter ` or
    // ` counters `. Use `nom_primitives::split_once_on` for the structural
    // boundary; the token-text is then re-parsed by the canonical
    // `types::counter::parse_counter_type`.
    let (counter_text, after_counter) = match nom_primitives::split_once_on(rest, " counters on it")
    {
        Ok((_, pair)) => pair,
        Err(_) => match nom_primitives::split_once_on(rest, " counter on it") {
            Ok((_, pair)) => pair,
            Err(_) => return None,
        },
    };
    if counter_text.is_empty() {
        return None;
    }
    let counter_type = crate::types::counter::parse_counter_type(counter_text);
    // Optional `" if it's a <core_type>"` tail. Multiple Oracle variants:
    // "if it's a", "if it's an", "if it is a", smart quotes.
    let (rest, if_type) = parse_optional_if_type(after_counter);
    Some((
        rest,
        ContinuousModification::AddCounterOnEnter {
            counter_type,
            count: QuantityExpr::Fixed { value: count },
            if_type,
        },
    ))
}

/// Parse `"an additional N "` / `"an additional "` (implicit N=1) leading the
/// counter clause. Returns the count and remainder positioned at the start of
/// the counter-type word.
fn parse_additional_count(input: &str) -> Option<(&str, i32)> {
    let (rest, _) = tag::<_, _, OracleError<'_>>("an additional ")
        .parse(input)
        .ok()?;
    // Try a leading number first (covers Spark Double's "an additional +1/+1
    // counter" — there is no number, so we fall through to the default of 1).
    // For texts like "an additional 2 +1/+1 counters" the explicit-N branch
    // grabs the count.
    use nom::character::complete::digit1;
    let digit_parser = |i| -> nom::IResult<&str, &str, OracleError<'_>> {
        let (i, n) = digit1(i)?;
        let (i, _) = tag::<_, _, OracleError<'_>>(" ").parse(i)?;
        Ok((i, n))
    };
    if let Ok((rest, n)) = digit_parser(rest) {
        let count: i32 = n.parse().ok()?;
        return Some((rest, count));
    }
    Some((rest, 1))
}

/// CR 707.9b + CR 306.5b/c: Match "`its/their starting loyalty is N`" copy
/// exceptions. Jace, Mirror Mage is the canonical token-copy form; the grammar
/// is shared with BecomeCopy exceptions so future planeswalker-copy effects use
/// the same resolution-time override.
fn parse_starting_loyalty_override(input: &str) -> Option<(&str, ContinuousModification)> {
    let (rest, _) = preceded(
        alt((
            tag::<_, _, OracleError<'_>>("its"),
            tag("his"),
            tag("her"),
            tag("their"),
            tag("it's"),
            tag("it\u{2019}s"),
        )),
        tag(" starting loyalty is "),
    )
    .parse(input)
    .ok()?;
    let (rest, value) = nom_primitives::parse_number(rest).ok()?;
    Some((rest, ContinuousModification::SetStartingLoyalty { value }))
}

/// Parse the optional `" if it's a <core_type>"` tail trailing a counter
/// clause and return the typed [`CoreType`] if present. Falls through to
/// `(input, None)` when no conditional is present, so callers don't have to
/// guard the absence case.
fn parse_optional_if_type(input: &str) -> (&str, Option<CoreType>) {
    let prefix = match alt((
        tag::<_, _, OracleError<'_>>(" if it's a "),
        tag(" if it\u{2019}s a "),
        tag(" if it's an "),
        tag(" if it\u{2019}s an "),
        tag(" if it is a "),
        tag(" if it is an "),
    ))
    .parse(input)
    {
        Ok((rest, _)) => rest,
        Err(_) => return (input, None),
    };
    // Type word ends at a body boundary — comma, period, " and ", or end of
    // string. Spark Double's three-clause `it enters ... if it's a creature,
    // it enters ... if it's a planeswalker, and it isn't legendary` uses a
    // bare comma as the clause separator, so the boundary set here must
    // include `,` (which `split_at_body_boundary` deliberately does NOT —
    // keyword lists like "flying, vigilance, and trample" need commas
    // *inside* a body).
    let (type_word, remainder) = split_at_if_type_boundary(prefix);
    let canonical = canonicalize_subtype_name(type_word.trim());
    if let Ok(core_type) = CoreType::from_str(&canonical) {
        (remainder, Some(core_type))
    } else {
        // Unknown type word — back out so the surrounding except-clause loop
        // can recover by jumping to the next conjunction.
        (input, None)
    }
}

/// Body-boundary splitter for the `if_type` arm, matching at the next
/// comma, period, or `" and "` — preserving the structural conjunction
/// grammar for the surrounding except-clause loop. Distinct from
/// [`split_at_body_boundary`] because keyword bodies (`it has X, Y, and Z`)
/// must be allowed to contain commas internally; the if-type tail does
/// not have that flexibility.
fn split_at_if_type_boundary(text: &str) -> (&str, &str) {
    let candidates = [",", ".", " and "];
    let mut best: Option<usize> = None;
    for pat in candidates {
        if let Ok((_, (before, _))) = nom_primitives::split_once_on(text, pat) {
            let pos = before.len();
            best = Some(best.map_or(pos, |b| b.min(pos)));
        }
    }
    match best {
        Some(i) => (&text[..i], &text[i..]),
        None => (text, ""),
    }
}

/// Parse "N/M" where N and M are positive integers. Input is already lowercase.
/// Returns the remainder positioned immediately after "N/M" (caller peels the
/// following space) and the `(power, toughness)` pair.
fn parse_pt_pair(input: &str) -> Option<(&str, (i32, i32))> {
    use nom::character::complete::digit1;
    let parser = |i| -> nom::IResult<&str, (&str, &str), OracleError<'_>> {
        let (i, p) = digit1(i)?;
        let (i, _) = char('/')(i)?;
        let (i, t) = digit1(i)?;
        Ok((i, (p, t)))
    };
    let (rest, (p, t)) = parser(input).ok()?;
    let power: i32 = p.parse().ok()?;
    let toughness: i32 = t.parse().ok()?;
    Some((rest, (power, toughness)))
}

/// Return `(body, remainder)` where `body` is the text up to the next
/// body-level boundary (`" and it "`, `" and it's "`, or `"."`) and
/// `remainder` still contains that boundary. Delegates to `split_once_on`
/// (a nom-built primitive) for every boundary candidate and keeps the
/// earliest match — purely structural position lookup, no dispatch logic.
fn split_at_body_boundary(text: &str) -> (&str, &str) {
    let candidates = [" and it ", " and it\u{2019}s ", " and it's ", "."];
    let mut best: Option<usize> = None;
    for pat in candidates {
        if let Ok((_, (before, _))) = nom_primitives::split_once_on(text, pat) {
            let pos = before.len();
            best = Some(best.map_or(pos, |b| b.min(pos)));
        }
    }
    match best {
        Some(i) => (&text[..i], &text[i..]),
        None => (text, ""),
    }
}

/// Advance past the next " and " that starts a fresh body. Used to skip an
/// unrecognised body so the rest of the except clause can still be parsed.
/// `split_once_on` is a nom-built primitive — structural position lookup only.
fn skip_to_next_conjunction(text: &str) -> &str {
    match nom_primitives::split_once_on(text, " and ") {
        Ok((_, (_, after))) => {
            // Return the span starting at " and " so the caller can consume it.
            &text[text.len() - after.len() - " and ".len()..]
        }
        Err(_) => "",
    }
}

/// CR 702.153a: Extract casualty spell-copy rider phrases from full Oracle text.
///
/// Synthesis stamps these onto the intrinsic `CopySpell` trigger when a card
/// carries the Casualty keyword. Scans at word boundaries via nom combinators
/// rather than raw substring matching.
pub fn parse_casualty_copy_riders_from_oracle(oracle: &str) -> (Vec<ContinuousModification>, bool) {
    let lower = oracle.to_lowercase();
    let mut modifications = Vec::new();
    if nom_primitives::scan_contains(&lower, "the copy isn't legendary")
        || nom_primitives::scan_contains(&lower, "the copy is not legendary")
    {
        modifications.push(ContinuousModification::RemoveSupertype {
            supertype: Supertype::Legendary,
        });
    }
    let starting_loyalty = nom_primitives::scan_contains(&lower, "has starting loyalty");
    (modifications, starting_loyalty)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::oracle::parse_oracle_text;
    use crate::types::ability::{
        AbilityCondition, AbilityKind, ControllerRef, Effect, ObjectScope, QuantityRef,
        RoundingMode, SpentColor, TargetFilter, TypedFilter,
    };
    use crate::types::keywords::Keyword;
    use crate::types::mana::ManaColor;
    use crate::types::triggers::TriggerMode;
    use crate::types::zones::Zone;

    #[test]
    fn shape_copy_token_named_subject_grants_and_removes() {
        let name = "Irenicus's Vile Duplication";
        let parsed = parse_oracle_text(
            "Create a token that's a copy of target creature you control, except the token has \
             flying and it isn't legendary.",
            name,
            &[],
            &["Sorcery".into()],
            &[],
        );
        let [spell] = parsed.abilities.as_slice() else {
            panic!("expected a single copy spell");
        };
        assert_eq!(spell.kind, AbilityKind::Spell);
        assert!(spell.sub_ability.is_none());
        // CR 115.1a + CR 109.5: the caster targets a creature they control.
        // CR 701.7a: that player creates one token.
        let Effect::CopyTokenOf {
            target,
            owner: TargetFilter::Controller,
            source_filter: None,
            count: QuantityExpr::Fixed { value: 1 },
            extra_keywords,
            additional_modifications,
            ..
        } = spell.effect.as_ref()
        else {
            panic!("expected one targeted copy, got {:?}", spell.effect);
        };
        assert_eq!(
            *target,
            TargetFilter::Typed(TypedFilter::creature().controller(ControllerRef::You))
        );

        // CR 707.9a + CR 707.9b: the ability grant and the supertype change
        // are separate parts of the copy's copiable values.
        let remove = ContinuousModification::RemoveSupertype {
            supertype: Supertype::Legendary,
        };
        assert_eq!(extra_keywords.as_slice(), [Keyword::Flying]);
        assert_eq!(
            additional_modifications.as_slice(),
            std::slice::from_ref(&remove)
        );
        let (rest, modifications) = parse_except_clause_exact(
            ", except the token has flying and it isn't legendary.",
            name,
            &ParseContext::default(),
        )
        .expect("both exception bodies must be readable without skipping");
        assert_eq!(rest, "");
        assert_eq!(
            modifications,
            [
                ContinuousModification::AddKeyword {
                    keyword: Keyword::Flying
                },
                remove
            ]
        );
    }

    #[test]
    fn shape_copy_token_named_subject_omits_unsupported_quoted_grant() {
        let parsed = parse_oracle_text(
            "Create a token that's a copy of target permanent. If {R}{G} was spent to cast this \
             spell, instead create a token that's a copy of that permanent, except the token has \
             \"When this token enters, if it's a creature, it fights up to one target creature you don't control.\"",
            "Mythos of Illuna",
            &[],
            &["Sorcery".into()],
            &[],
        );
        let [spell] = parsed.abilities.as_slice() else {
            panic!("expected a single copy spell");
        };
        assert_eq!(spell.kind, AbilityKind::Spell);
        // CR 608.2c + CR 107.4a: spending both red and green replaces
        // the ordinary copy instruction while keeping its chosen permanent.
        let Effect::CopyTokenOf {
            target,
            count: QuantityExpr::Fixed { value: 1 },
            extra_keywords,
            additional_modifications,
            ..
        } = spell.effect.as_ref()
        else {
            panic!("expected an ordinary copy");
        };
        assert_eq!(*target, TargetFilter::Typed(TypedFilter::permanent()));
        assert!(extra_keywords.is_empty());
        assert!(additional_modifications.is_empty());
        let alternative = spell.sub_ability.as_deref().expect("instead branch");
        let spent = |color| AbilityCondition::ManaColorSpent {
            color: SpentColor::ManaSymbol { color },
            minimum: 1,
        };
        assert_eq!(
            alternative.condition,
            Some(AbilityCondition::ConditionInstead {
                inner: Box::new(AbilityCondition::And {
                    conditions: vec![spent(ManaColor::Red), spent(ManaColor::Green)],
                }),
            })
        );
        let Effect::CopyTokenOf {
            target: TargetFilter::ParentTarget,
            count: QuantityExpr::Fixed { value: 1 },
            extra_keywords,
            additional_modifications,
            ..
        } = alternative.effect.as_ref()
        else {
            panic!("expected a copy of the same permanent");
        };
        // CR 603.4: an unsupported fight body cannot prevent an unguarded
        // trigger from firing. Leave the whole grant unsupported.
        assert!(additional_modifications.is_empty());
        assert!(extra_keywords.is_empty());
        assert!(alternative.sub_ability.is_none());
        assert!(parsed.triggers.is_empty());
    }

    #[test]
    fn shape_copy_token_plural_pronoun_grants_fight_trigger() {
        let parsed = parse_oracle_text(
            "Create X tokens that are copies of target creature you control, except they have \
             \"When this token enters, it fights up to one target creature you don't control.\"",
            "Aggressive Biomancy",
            &[],
            &["Sorcery".into()],
            &[],
        );
        let [spell] = parsed.abilities.as_slice() else {
            panic!("expected a single copy spell");
        };
        let Effect::CopyTokenOf {
            additional_modifications,
            ..
        } = spell.effect.as_ref()
        else {
            panic!("expected a copy spell");
        };
        // CR 707.9a + CR 603.6a: each copy has its own unconditional entry trigger.
        let [ContinuousModification::GrantTrigger { trigger }] =
            additional_modifications.as_slice()
        else {
            panic!("expected the quoted trigger on the copies");
        };
        assert!(parsed.triggers.is_empty());
        assert_eq!(trigger.mode, TriggerMode::ChangesZone);
        assert_eq!(trigger.valid_card, Some(TargetFilter::SelfRef));
        assert_eq!(trigger.destination, Some(Zone::Battlefield));
        assert!(trigger.condition.is_none());
        let execute = trigger.execute.as_deref().expect("trigger body");
        assert!(matches!(execute.effect.as_ref(), Effect::Fight { .. }));
    }

    #[test]
    fn shape_copy_grant_subject_agreement() {
        // No printed plural noun grant in this class. Exercise the grammar
        // directly so the singular prefix of "the tokens" cannot shadow it.
        for (subjects, verb, wrong) in [
            (
                &["it", "he", "she", "the token", "the copy"][..],
                "has",
                "have",
            ),
            (&["they", "the tokens", "the copies"][..], "have", "has"),
        ] {
            for subject in subjects {
                let input = format!("{subject} {verb} flying");
                assert_eq!(parse_copy_subject_and_has(&input).unwrap(), ("flying", ()));
                assert!(parse_copy_subject_and_has(&format!("{subject} {wrong} flying")).is_err());
            }
        }
        assert!(parse_copy_subject_and_has("has flying").is_err());
        let ctx = ParseContext::default();
        let name = "Irenicus's Vile Duplication";
        assert!(parse_except_body("the token has flying", name, &ctx).is_some());
        assert!(parse_except_body("the token has ", name, &ctx).is_none());
        assert!(parse_except_body("the token has unknown", name, &ctx).is_none());
        assert!(parse_except_body(
            "the token has \"when this token enters, if it's a creature, it fights up to one target creature you don't control.\"",
            "Mythos of Illuna",
            &ctx,
        ).is_none());

        // No printed mixed grant uses a noun subject. Vary only the subject
        // of Electroduplicate's grant to test the keyword fallback boundary.
        let mixed = "has haste and \"at the beginning of the end step, sacrifice this token.\"";
        assert!(parse_except_body(&format!("it {mixed}"), "Electroduplicate", &ctx).is_some());
        assert!(
            parse_except_body(&format!("the token {mixed}"), "Electroduplicate", &ctx).is_none()
        );

        // CR 707.9a + CR 603.2b: an explicit pronoun can introduce both
        // a keyword and a quoted end-step trigger in one grant.
        let parsed = parse_oracle_text(
            "Create a token that's a copy of target creature you control, except it has haste \
             and \"At the beginning of the end step, sacrifice this token.\"\n\
             Flashback {2}{R}{R} (You may cast this card from your graveyard for its flashback \
             cost. Then exile it.)",
            "Electroduplicate",
            &["Flashback".into()],
            &["Sorcery".into()],
            &[],
        );
        let Effect::CopyTokenOf {
            extra_keywords,
            additional_modifications,
            ..
        } = parsed.abilities[0].effect.as_ref()
        else {
            panic!("expected a copy spell");
        };
        assert_eq!(extra_keywords.as_slice(), [Keyword::Haste]);
        assert!(
            matches!(additional_modifications.as_slice(), [ContinuousModification::GrantTrigger { trigger }] if trigger.mode == TriggerMode::Phase)
        );
    }

    #[test]
    fn name_override_emits_set_name() {
        let (rest, mods) = parse_except_clause(
            ", except her name is ~",
            "Irma, Part-Time Mutant",
            &ParseContext::default(),
        )
        .unwrap();
        assert_eq!(rest, "");
        assert_eq!(
            mods,
            vec![ContinuousModification::SetName {
                name: "Irma, Part-Time Mutant".to_string(),
            }]
        );
    }

    /// CR 702.63a: Vanishing N.
    /// CR 707.9a: Copy effects can add abilities to copiable values.
    ///
    /// Flesh Duplicate's except-clause path must carry the count 3 through
    /// `parse_granted_keyword_fragment` into an `AddKeyword { Vanishing(3) }`, not
    /// lose it to the FromStr fallback (0).
    #[test]
    fn except_it_has_vanishing_with_trailing_condition_keeps_count() {
        let (_, mods) = parse_except_clause(
            ", except it has vanishing 3 if that creature doesn't have vanishing",
            "Flesh Duplicate",
            &ParseContext::default(),
        )
        .unwrap();
        assert!(
            mods.contains(&ContinuousModification::AddKeyword {
                keyword: Keyword::Vanishing(3),
            }),
            "expected AddKeyword{{Vanishing(3)}}, got {mods:?}"
        );
    }

    /// CR 707.9a + CR 603.1 + CR 707.2: "except it has <keyword> and
    /// \"<quoted triggered ability>\"" (Chandra, Flameshaper [+1]) must emit BOTH
    /// the keyword grant and the quoted-ability modification. Before the
    /// `parse_it_has_keywords_then_quoted_ability` arm, the keyword list parser
    /// consumed the whole tail and the quoted ability was silently dropped.
    #[test]
    fn except_it_has_keyword_and_quoted_ability_emits_both() {
        let (_, mods) = parse_except_clause(
            ", except it has haste and \"at the beginning of the end step, sacrifice ~.\"",
            "Chandra, Flameshaper",
            &ParseContext::default(),
        )
        .unwrap();
        assert!(
            mods.contains(&ContinuousModification::AddKeyword {
                keyword: Keyword::Haste,
            }),
            "expected AddKeyword{{Haste}}, got {mods:?}"
        );
        assert!(
            mods.iter()
                .any(|m| matches!(m, ContinuousModification::GrantTrigger { .. })),
            "expected a GrantTrigger for the quoted sacrifice ability, got {mods:?}"
        );
    }

    #[test]
    fn his_name_override_emits_set_name() {
        let (_, mods) = parse_except_clause(
            ", except his name is ~",
            "Test Card",
            &ParseContext::default(),
        )
        .unwrap();
        assert_eq!(
            mods,
            vec![ContinuousModification::SetName {
                name: "Test Card".to_string(),
            }]
        );
    }

    #[test]
    fn their_name_override_emits_set_name() {
        let (_, mods) = parse_except_clause(
            ", except their name is ~",
            "Mirror Pair",
            &ParseContext::default(),
        )
        .unwrap();
        assert_eq!(
            mods,
            vec![ContinuousModification::SetName {
                name: "Mirror Pair".to_string(),
            }]
        );
    }

    #[test]
    fn name_override_boundaries_keep_pronoun_continuations() {
        let mut ctx = ParseContext {
            current_trigger_index: Some(7),
            ..Default::default()
        };
        for (text, card_name) in [
            (", except its name is ~ and it has this ability", "Its Card"),
            (
                ", except her name is ~ and she has this ability",
                "Her Card",
            ),
            (", except his name is ~ and he has this ability", "His Card"),
            (
                ", except their name is ~ and they have this ability",
                "Their Card",
            ),
        ] {
            let (_, mods) = parse_except_clause(text, card_name, &ctx).unwrap();
            assert!(
                mods.iter().any(|m| matches!(
                    m,
                    ContinuousModification::SetName { name } if name == card_name
                )),
                "missing SetName for {text}; got {mods:?}"
            );
            assert!(
                mods.iter().any(|m| matches!(
                    m,
                    ContinuousModification::RetainPrintedTriggerFromSource {
                        source_trigger_index: 7
                    }
                )),
                "missing retain-this-ability for {text}; got {mods:?}"
            );
        }
        ctx.current_trigger_index = None;
    }

    #[test]
    fn name_override_accepts_punctuation_and_eof_boundaries() {
        for text in [", except its name is ~.", ", except its name is ~"] {
            let (_, mods) =
                parse_except_clause(text, "Boundary Card", &ParseContext::default()).unwrap();
            assert_eq!(
                mods,
                vec![ContinuousModification::SetName {
                    name: "Boundary Card".to_string(),
                }],
                "unexpected mods for {text}"
            );
        }
    }

    #[test]
    fn name_override_rejects_short_self_suffix_without_boundary() {
        let (_, mods) = parse_except_clause(
            ", except its name is ~'s Warform and it's a 4/4 Construct artifact creature in addition to its other types",
            "Mishra, Eminent One",
            &ParseContext::default(),
        )
        .unwrap();
        assert!(
            !mods.iter().any(|m| matches!(
                m,
                ContinuousModification::SetName { name } if name == "Mishra, Eminent One"
            )),
            "short-self suffix must not be accepted as exact self-name override; got {mods:?}"
        );
        assert!(
            mods.iter()
                .any(|m| matches!(m, ContinuousModification::SetPower { value: 4 })),
            "trailing copy exception body should still parse after rejecting name override; got {mods:?}"
        );
    }

    #[test]
    fn half_power_toughness_override_emits_dynamic_setters() {
        let (rest, mods) = parse_except_clause(
            ", except their power is half that creature's power and their toughness is half that creature's toughness. round up each time",
            "",
            &ParseContext::default(),
        )
        .unwrap();
        assert_eq!(rest, "");
        assert!(matches!(
            mods.as_slice(),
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

    // CR 707.9b: An empty `card_name` (no card name threaded through the
    // parse context) MUST NOT produce `SetName { name: "" }`. Such a
    // modification would silently set `obj.name = ""` at Layer 1, which is
    // strictly worse than dropping the override entirely. The arm declines
    // — the caller still gets every other recognised body modification.
    #[test]
    fn empty_card_name_skips_set_name() {
        let (_, mods) =
            parse_except_clause(", except her name is ~", "", &ParseContext::default()).unwrap();
        assert!(
            mods.is_empty(),
            "empty card_name must not emit SetName; got {mods:?}"
        );
    }

    // CR 707.9b: A SetName-bearing body co-located with another recognised
    // body must still emit the *non-name* modifications when card_name is
    // empty — only the SetName arm declines, the rest of the except clause
    // continues to flow.
    #[test]
    fn empty_card_name_skips_set_name_but_keeps_other_mods() {
        let ctx = ParseContext {
            current_trigger_index: Some(0),
            ..Default::default()
        };
        let (_, mods) =
            parse_except_clause(", except her name is ~ and she has this ability", "", &ctx)
                .unwrap();
        assert!(
            !mods
                .iter()
                .any(|m| matches!(m, ContinuousModification::SetName { .. })),
            "no SetName when card_name is empty; got {mods:?}"
        );
        assert!(
            mods.iter().any(|m| matches!(
                m,
                ContinuousModification::RetainPrintedTriggerFromSource {
                    source_trigger_index: 0
                }
            )),
            "other recognised body (has this ability) must still flow through; got {mods:?}"
        );
    }

    #[test]
    fn it_has_this_ability_with_index_emits_retain() {
        let ctx = ParseContext {
            current_trigger_index: Some(0),
            ..Default::default()
        };
        let (rest, mods) =
            parse_except_clause(", except it has this ability", "Card", &ctx).unwrap();
        assert_eq!(rest, "");
        assert_eq!(
            mods,
            vec![ContinuousModification::RetainPrintedTriggerFromSource {
                source_trigger_index: 0,
            }]
        );
    }

    #[test]
    fn it_has_quoted_trigger_emits_grant_trigger() {
        let (rest, mods) = parse_except_clause(
            ", except it has \"When ~ enters, destroy up to one other target creature with the same name as ~.\"",
            "Callidus Assassin",
            &ParseContext::default(),
        )
        .unwrap();
        assert_eq!(rest, "");
        let [ContinuousModification::GrantTrigger { trigger }] = mods.as_slice() else {
            panic!("expected GrantTrigger, got {mods:?}");
        };
        assert_eq!(
            trigger.mode,
            crate::types::triggers::TriggerMode::ChangesZone
        );
        let execute = trigger.execute.as_ref().expect("trigger must execute");
        let crate::types::ability::Effect::Destroy { target, .. } = &*execute.effect else {
            panic!("expected Destroy effect, got {:?}", execute.effect);
        };
        let crate::types::ability::TargetFilter::Typed(filter) = target else {
            panic!("expected typed target, got {target:?}");
        };
        assert!(filter
            .properties
            .contains(&crate::types::ability::FilterProp::Another));
        assert!(filter
            .properties
            .contains(&crate::types::ability::FilterProp::SameName));
    }

    #[test]
    fn she_has_this_ability_with_index_emits_retain() {
        let ctx = ParseContext {
            current_trigger_index: Some(2),
            ..Default::default()
        };
        let (_, mods) = parse_except_clause(", except she has this ability", "Card", &ctx).unwrap();
        assert_eq!(
            mods,
            vec![ContinuousModification::RetainPrintedTriggerFromSource {
                source_trigger_index: 2,
            }]
        );
    }

    #[test]
    fn he_has_this_ability_with_index_emits_retain() {
        let ctx = ParseContext {
            current_trigger_index: Some(1),
            ..Default::default()
        };
        let (_, mods) = parse_except_clause(", except he has this ability", "Card", &ctx).unwrap();
        assert_eq!(
            mods,
            vec![ContinuousModification::RetainPrintedTriggerFromSource {
                source_trigger_index: 1,
            }]
        );
    }

    #[test]
    fn they_have_this_ability_with_index_emits_retain() {
        let ctx = ParseContext {
            current_trigger_index: Some(3),
            ..Default::default()
        };
        let (_, mods) =
            parse_except_clause(", except they have this ability", "Card", &ctx).unwrap();
        assert_eq!(
            mods,
            vec![ContinuousModification::RetainPrintedTriggerFromSource {
                source_trigger_index: 3,
            }]
        );
    }

    #[test]
    fn has_this_ability_without_index_declines_gracefully() {
        // No trigger index in context — the arm declines, but other recognised
        // bodies in the same clause still flow through. Here the entire except
        // body is "she has this ability", so the unrecognised body is silently
        // skipped and `mods` ends up empty.
        let (_, mods) = parse_except_clause(
            ", except she has this ability",
            "Card",
            &ParseContext::default(),
        )
        .unwrap();
        assert!(mods.is_empty());
    }

    #[test]
    fn it_has_this_ability_with_ability_index_emits_retain_ability() {
        let ctx = ParseContext {
            current_ability_index: Some(1),
            ..Default::default()
        };
        let (_, mods) =
            parse_except_clause(", except it has this ability", "Thespian's Stage", &ctx).unwrap();
        assert_eq!(
            mods,
            vec![ContinuousModification::RetainPrintedAbilityFromSource {
                source_ability_index: 1,
            }]
        );
    }

    #[test]
    fn trigger_index_takes_precedence_over_ability_index() {
        let ctx = ParseContext {
            current_trigger_index: Some(0),
            current_ability_index: Some(1),
            ..Default::default()
        };
        let (_, mods) = parse_except_clause(", except it has this ability", "Card", &ctx).unwrap();
        assert_eq!(
            mods,
            vec![ContinuousModification::RetainPrintedTriggerFromSource {
                source_trigger_index: 0,
            }]
        );
    }

    #[test]
    fn name_and_has_this_ability_compose() {
        let ctx = ParseContext {
            current_trigger_index: Some(0),
            ..Default::default()
        };
        let (_, mods) = parse_except_clause(
            ", except her name is ~ and she has this ability",
            "Irma, Part-Time Mutant",
            &ctx,
        )
        .unwrap();
        // SetName first (parsed first), then RetainPrintedTriggerFromSource.
        assert_eq!(mods.len(), 2);
        assert!(mods.iter().any(|m| matches!(
            m,
            ContinuousModification::SetName { name } if name == "Irma, Part-Time Mutant"
        )));
        assert!(mods.iter().any(|m| matches!(
            m,
            ContinuousModification::RetainPrintedTriggerFromSource {
                source_trigger_index: 0
            }
        )));
    }

    /// CR 707.9a + CR 602.1: Likeness Looter — "{X}: This creature becomes a
    /// copy of target creature card in your graveyard with mana value X, except
    /// it has flying and this ability." The has-list carries a keyword AND
    /// "this ability"; both are part of the copy's copiable values. Base:
    /// `[AddKeyword(Flying)]` — the "this ability" member was dropped by the
    /// keyword-only list reader.
    #[test]
    fn has_list_keyword_and_this_ability_retains_activated_ability() {
        let ctx = ParseContext {
            current_ability_index: Some(1),
            ..Default::default()
        };
        let (rest, mods) = parse_except_clause(
            ", except it has flying and this ability.",
            "Likeness Looter",
            &ctx,
        )
        .unwrap();
        assert_eq!(rest, "");
        assert_eq!(
            mods,
            vec![
                ContinuousModification::AddKeyword {
                    keyword: Keyword::Flying
                },
                ContinuousModification::RetainPrintedAbilityFromSource {
                    source_ability_index: 1,
                },
            ]
        );
    }

    /// CR 707.9a + CR 707.9b + CR 603.1: Kimahri, Valiant Guardian — "…you may
    /// have Kimahri become a copy of that creature, except its name is Kimahri,
    /// Valiant Guardian and it has vigilance and this ability." Inside a
    /// triggered ability "this ability" is the trigger itself.
    #[test]
    fn has_list_after_name_override_retains_trigger() {
        let ctx = ParseContext {
            current_trigger_index: Some(0),
            ..Default::default()
        };
        let (rest, mods) = parse_except_clause(
            ", except its name is ~ and it has vigilance and this ability.",
            "Kimahri, Valiant Guardian",
            &ctx,
        )
        .unwrap();
        assert_eq!(rest, "");
        assert_eq!(
            mods,
            vec![
                ContinuousModification::SetName {
                    name: "Kimahri, Valiant Guardian".to_string()
                },
                ContinuousModification::AddKeyword {
                    keyword: Keyword::Vigilance
                },
                ContinuousModification::RetainPrintedTriggerFromSource {
                    source_trigger_index: 0,
                },
            ]
        );
    }

    /// CR 707.9a + CR 707.9b + CR 603.1: Lazav, Dimir Mastermind — "…except its
    /// name is Lazav, Dimir Mastermind, it's legendary in addition to its other
    /// types, and it has hexproof and this ability." The comma-separated body
    /// list reaches the has-list last; SetName and AddSupertype ahead of it are
    /// the reach-guard that the earlier bodies were read.
    #[test]
    fn has_list_after_comma_bodies_retains_trigger() {
        let ctx = ParseContext {
            current_trigger_index: Some(0),
            ..Default::default()
        };
        let (rest, mods) = parse_except_clause(
            ", except its name is ~, it's legendary in addition to its other types, and it has hexproof and this ability.",
            "Lazav, Dimir Mastermind",
            &ctx,
        )
        .unwrap();
        assert_eq!(rest, "");
        assert_eq!(
            mods,
            vec![
                ContinuousModification::SetName {
                    name: "Lazav, Dimir Mastermind".to_string()
                },
                ContinuousModification::AddSupertype {
                    supertype: Supertype::Legendary
                },
                ContinuousModification::AddKeyword {
                    keyword: Keyword::Hexproof
                },
                ContinuousModification::RetainPrintedTriggerFromSource {
                    source_trigger_index: 0,
                },
            ]
        );
    }

    /// CR 707.9a + CR 707.9b + CR 602.1: Mimeoplasm, Revered One — "{2}:
    /// Mimeoplasm becomes a copy of target creature card exiled with it, except
    /// it's 0/0 and has this ability." The subject is elided before "has", so
    /// the pronoun arm cannot see the member; the subject-less has-list reader
    /// must. Base: `[SetPower(0), SetToughness(0)]`.
    #[test]
    fn subject_elided_has_this_ability_retains_activated_ability() {
        let ctx = ParseContext {
            current_ability_index: Some(0),
            ..Default::default()
        };
        let (rest, mods) = parse_except_clause(
            ", except it's 0/0 and has this ability.",
            "Mimeoplasm, Revered One",
            &ctx,
        )
        .unwrap();
        assert_eq!(rest, "");
        assert_eq!(
            mods,
            vec![
                ContinuousModification::SetPower { value: 0 },
                ContinuousModification::SetToughness { value: 0 },
                ContinuousModification::RetainPrintedAbilityFromSource {
                    source_ability_index: 0,
                },
            ]
        );
    }

    #[test]
    fn it_has_keywords_extracts_each_keyword() {
        let (_, mods) = parse_except_clause(
            ", except it has flying, vigilance, and trample",
            "Card",
            &ParseContext::default(),
        )
        .unwrap();
        assert!(mods.iter().any(|m| matches!(
            m,
            ContinuousModification::AddKeyword {
                keyword: Keyword::Flying
            }
        )));
        assert!(mods.iter().any(|m| matches!(
            m,
            ContinuousModification::AddKeyword {
                keyword: Keyword::Vigilance
            }
        )));
        assert!(mods.iter().any(|m| matches!(
            m,
            ContinuousModification::AddKeyword {
                keyword: Keyword::Trample
            }
        )));
    }

    #[test]
    fn its_a_subtype_emits_add_subtype() {
        let (_, mods) = parse_except_clause(
            ", except it's a Spider in addition to its other types",
            "Card",
            &ParseContext::default(),
        )
        .unwrap();
        assert!(mods.iter().any(|m| matches!(
            m,
            ContinuousModification::AddSubtype { subtype } if subtype == "Spider"
        )));
    }

    /// CR 707.9b: Sakashima's Student — "it's a Ninja in addition to its other
    /// creature types" uses the creature-type-specific suffix.
    #[test]
    fn its_a_ninja_in_addition_to_other_creature_types_emits_add_subtype() {
        let (_, mods) = parse_except_clause(
            ", except it's a Ninja in addition to its other creature types",
            "Sakashima's Student",
            &ParseContext::default(),
        )
        .unwrap();
        assert_eq!(
            mods,
            vec![ContinuousModification::AddSubtype {
                subtype: "Ninja".to_string(),
            }]
        );
    }

    /// CR 205.1a + CR 613.1d + CR 707.9d: Myrkul, Lord of Bones — "it's an
    /// enchantment and loses all other card types" REPLACES the copied core
    /// card-type set (set-replacement), distinct from the additive "in addition
    /// to its other types" form. Emits `SetCardTypes`, not `AddType`.
    #[test]
    fn its_an_enchantment_loses_others_emits_set_card_types() {
        let (_, mods) = parse_except_clause(
            ", except it's an enchantment and loses all other card types",
            "Card",
            &ParseContext::default(),
        )
        .unwrap();
        assert_eq!(
            mods,
            vec![ContinuousModification::SetCardTypes {
                core_types: vec![CoreType::Enchantment],
            }]
        );
    }

    /// CR 707.9d: Espers to Magicite — the subject-repeated "and it loses all
    /// other card types" variant (vs Myrkul's elided "and loses") must also be
    /// recognised as the replacement signal.
    #[test]
    fn its_an_artifact_and_it_loses_others_emits_set_card_types() {
        let (_, mods) = parse_except_clause(
            ", except it's an artifact and it loses all other card types",
            "Card",
            &ParseContext::default(),
        )
        .unwrap();
        assert_eq!(
            mods,
            vec![ContinuousModification::SetCardTypes {
                core_types: vec![CoreType::Artifact],
            }]
        );
    }

    /// CR 205.1b + CR 707.9a + CR 707.9d: Shelob, Child of Ungoliant — the "Food
    /// token" shape. "it's a Food artifact with \"<ability>\" and it loses all
    /// other card types" must REPLACE the core types with the named core type
    /// (Artifact), ADD the named subtype (Food), and GRANT the quoted ability.
    #[test]
    fn its_a_food_artifact_with_ability_loses_others_emits_full_food_token() {
        let (_, mods) = parse_except_clause(
            ", except it's a food artifact with \"{2}, {t}, sacrifice ~: you gain 3 life,\" and it loses all other card types",
            "Card",
            &ParseContext::default(),
        )
        .unwrap();
        assert!(
            mods.contains(&ContinuousModification::SetCardTypes {
                core_types: vec![CoreType::Artifact],
            }),
            "must replace core types with Artifact: {mods:?}"
        );
        assert!(
            mods.contains(&ContinuousModification::AddSubtype {
                subtype: "Food".to_string(),
            }),
            "must add the Food subtype: {mods:?}"
        );
        assert!(
            mods.iter()
                .any(|m| matches!(m, ContinuousModification::GrantAbility { .. })),
            "must grant the quoted sacrifice-for-life ability: {mods:?}"
        );
    }

    /// CR 707.9a: a non-quoted `with <…>` clause (Imposter Mech: "it's a Vehicle
    /// artifact with crew 3 and it loses all other card types") must still yield
    /// the clean type modifications — Vehicle subtype + Artifact replacement —
    /// and must NOT emit bogus subtypes ("With"/"Crew"/"3") from the dropped,
    /// not-yet-supported keyword clause.
    #[test]
    fn its_a_vehicle_artifact_with_crew_drops_keyword_clause_cleanly() {
        let (_, mods) = parse_except_clause(
            ", except it's a vehicle artifact with crew 3 and it loses all other card types",
            "Card",
            &ParseContext::default(),
        )
        .unwrap();
        assert!(
            mods.contains(&ContinuousModification::SetCardTypes {
                core_types: vec![CoreType::Artifact],
            }),
            "must replace core types with Artifact: {mods:?}"
        );
        assert!(
            mods.contains(&ContinuousModification::AddSubtype {
                subtype: "Vehicle".to_string(),
            }),
            "must add the Vehicle subtype: {mods:?}"
        );
        assert!(
            !mods.iter().any(|m| matches!(
                m,
                ContinuousModification::AddSubtype { subtype } if subtype != "Vehicle"
            )),
            "must not emit bogus subtypes from the 'with crew 3' clause: {mods:?}"
        );
    }

    /// CR 205.1a + CR 613.1d + CR 707.9b: Machine God's Effigy keeps only
    /// Artifact after copying a creature, while its separate quoted mana
    /// ability remains a copiable exception.
    #[test]
    fn its_an_artifact_sets_types_and_keeps_quoted_mana_ability() {
        let (_, mods) = parse_except_clause(
            ", except it's an artifact and it has \"{T}: Add {U}.\"",
            "Machine God's Effigy",
            &ParseContext::default(),
        )
        .unwrap();
        assert!(mods.contains(&ContinuousModification::SetCardTypes {
            core_types: vec![CoreType::Artifact],
        }));
        let granted = mods
            .iter()
            .find_map(|modification| match modification {
                ContinuousModification::GrantAbility { definition } => Some(definition),
                _ => None,
            })
            .expect("the quoted blue mana ability must be granted");
        assert!(matches!(granted.effect.as_ref(), Effect::Mana { .. }));
        assert!(
            !matches!(granted.effect.as_ref(), Effect::Unimplemented { .. }),
            "the quoted mana ability must not become an unsupported residual: {mods:?}"
        );
    }

    #[test]
    fn multiple_core_types_do_not_emit_a_partial_set_card_types() {
        for body in [
            ", except it's an artifact creature",
            ", except it's an artifact and creature",
            ", except it's an artifact, creature",
        ] {
            let (_, mods) = parse_except_clause(body, "Card", &ParseContext::default()).unwrap();
            assert!(
                !mods.iter().any(|modification| matches!(
                    modification,
                    ContinuousModification::SetCardTypes { core_types }
                        if core_types == &vec![CoreType::Artifact]
                )),
                "{body:?} must not silently emit a partial Artifact replacement: {mods:?}"
            );
        }
    }

    /// The additive "in addition to its other types" form must still emit
    /// `AddType` — the new replacement arm must not steal it.
    #[test]
    fn its_an_artifact_in_addition_still_emits_add_type() {
        let (_, mods) = parse_except_clause(
            ", except it's an artifact in addition to its other types",
            "Card",
            &ParseContext::default(),
        )
        .unwrap();
        assert_eq!(
            mods,
            vec![ContinuousModification::AddType {
                core_type: CoreType::Artifact,
            }]
        );
    }

    /// CR 707.9b + CR 205.1b: elided-subject "is an artifact in addition to its
    /// other types" (Auton Soldier class). In a comma-anded copy-except list the
    /// subject pronoun "it" is dropped and "'s" decontracts to "is", so the body
    /// reads "is an …". The arm must restore `AddType(Artifact)` without
    /// disturbing the surrounding `isn't legendary` / `has myriad` bodies.
    /// Auton Soldier's replacement (BecomeCopy) clause is NOT truncated, so the
    /// trailing `has myriad` is present and must survive.
    #[test]
    fn elided_subject_is_an_core_type_in_addition_emits_add_type() {
        let (_, mods) = parse_except_clause(
            ", except it isn't legendary, is an artifact in addition to its other types, and has myriad",
            "Auton Soldier",
            &ParseContext::default(),
        )
        .unwrap();
        assert!(
            mods.iter().any(|m| matches!(
                m,
                ContinuousModification::AddType {
                    core_type: CoreType::Artifact
                }
            )),
            "missing AddType(Artifact) from elided 'is an artifact'; got {mods:?}"
        );
        // The elided arm must not disturb the surrounding bodies: the leading
        // `isn't legendary` and the trailing `has myriad` both still parse.
        assert!(mods.iter().any(|m| matches!(
            m,
            ContinuousModification::RemoveSupertype {
                supertype: Supertype::Legendary
            }
        )));
        assert!(mods.iter().any(|m| matches!(
            m,
            ContinuousModification::AddKeyword {
                keyword: Keyword::Myriad
            }
        )));
    }

    /// CR 707.9b + CR 205.1b: elided-subject "is a Reflection in addition to its
    /// other types" (The Apprentice's Folly class — the restored modification is
    /// `AddSubtype`). NOTE: on the shipped card the saga sentence-splitter
    /// truncates the chapter at ", and ", diverting "has haste" into a separate
    /// SequentialSibling Unimplemented sub-ability BEFORE the token effect runs.
    /// So the real text the token-copy except parser receives ends at "...its
    /// other types" — there is no trailing "and has haste" here. This test uses
    /// exactly that truncated form. (The dropped-Haste sentence-split is a
    /// separate latent saga bug, out of scope for this type fix.)
    #[test]
    fn elided_subject_is_a_subtype_in_addition_emits_add_subtype() {
        let (_, mods) = parse_except_clause(
            ", except it isn't legendary, is a Reflection in addition to its other types",
            "The Apprentice's Folly",
            &ParseContext::default(),
        )
        .unwrap();
        assert!(
            mods.iter().any(|m| matches!(
                m,
                ContinuousModification::AddSubtype { subtype } if subtype == "Reflection"
            )),
            "missing AddSubtype(Reflection) from elided 'is a Reflection'; got {mods:?}"
        );
        assert!(
            mods.iter().any(|m| matches!(
                m,
                ContinuousModification::RemoveSupertype {
                    supertype: Supertype::Legendary
                }
            )),
            "leading 'isn't legendary' must still parse; got {mods:?}"
        );
    }

    #[test]
    fn missing_leading_comma_except_returns_none() {
        let result = parse_except_clause("her name is ~", "Card", &ParseContext::default());
        assert!(result.is_none());
    }

    #[test]
    fn parse_pt_pair_handles_single_and_double_digit_values() {
        // Sanity: the 4/4 used by Superior Spider-Man works, as does a
        // two-digit "12/12" (hypothetical future card).
        let (rest, (p, t)) = parse_pt_pair("4/4 spider").unwrap();
        assert_eq!((p, t), (4, 4));
        assert_eq!(rest, " spider");
        let (rest, (p, t)) = parse_pt_pair("12/12 giant").unwrap();
        assert_eq!((p, t), (12, 12));
        assert_eq!(rest, " giant");
    }

    #[test]
    fn parse_pt_pair_rejects_non_numeric_halves() {
        assert!(parse_pt_pair("a/4").is_none());
        assert!(parse_pt_pair("4/").is_none());
    }

    #[test]
    fn unrecognised_body_does_not_block_others() {
        // First body is unrecognised, second is a valid name override.
        let (_, mods) = parse_except_clause(
            ", except its color is blue and her name is ~",
            "Test",
            &ParseContext::default(),
        )
        .unwrap();
        // Unrecognised body skipped; name override still extracted.
        assert!(mods
            .iter()
            .any(|m| matches!(m, ContinuousModification::SetName { name } if name == "Test")));
    }

    #[test]
    fn casualty_copy_riders_detect_legendary_strip_and_starting_loyalty() {
        use crate::types::card_type::Supertype;
        let (mods, starting_loyalty) = parse_casualty_copy_riders_from_oracle(
            "Casualty X. The copy isn't legendary and has starting loyalty X. \
             (As you cast this spell, you may sacrifice a creature with power X.)",
        );
        assert!(
            mods.contains(&ContinuousModification::RemoveSupertype {
                supertype: Supertype::Legendary,
            }),
            "expected RemoveSupertype(Legendary), got {mods:?}"
        );
        assert!(starting_loyalty);
    }

    #[test]
    fn casualty_copy_riders_reject_unrelated_oracle_text() {
        let (mods, starting_loyalty) =
            parse_casualty_copy_riders_from_oracle("Copy target creature spell.");
        assert!(mods.is_empty());
        assert!(!starting_loyalty);
    }

    /// CR 205.4 + CR 707.9b: "the token isn't legendary" / "it isn't legendary"
    /// (Miirym, Sentinel Wyrm; Spark Double's terminal clause). Both subject
    /// phrasings emit `RemoveSupertype(Legendary)` so the same building block
    /// covers token-copy and replacement-copy texts.
    #[test]
    fn token_isnt_legendary_emits_remove_supertype() {
        let (_, mods) = parse_except_clause(
            ", except the token isn't legendary",
            "Card",
            &ParseContext::default(),
        )
        .unwrap();
        assert_eq!(
            mods,
            vec![ContinuousModification::RemoveSupertype {
                supertype: Supertype::Legendary,
            }]
        );
    }

    #[test]
    fn it_isnt_legendary_emits_remove_supertype() {
        let (_, mods) = parse_except_clause(
            ", except it isn't legendary",
            "Card",
            &ParseContext::default(),
        )
        .unwrap();
        assert_eq!(
            mods,
            vec![ContinuousModification::RemoveSupertype {
                supertype: Supertype::Legendary,
            }]
        );
    }

    /// CR 205.4 + CR 707.9b: contracted negated-copula form "it's not
    /// legendary" (Delina, Wild Mage; Ratadrabik of Urborg; Jace, Mirror Mage;
    /// etc.). Issue #685: previously fell through, leaving the token Legendary
    /// and triggering the legend rule (CR 704.5j) against the original.
    #[test]
    fn it_is_not_legendary_contracted_emits_remove_supertype() {
        let (_, mods) = parse_except_clause(
            ", except it's not legendary",
            "Card",
            &ParseContext::default(),
        )
        .unwrap();
        assert_eq!(
            mods,
            vec![ContinuousModification::RemoveSupertype {
                supertype: Supertype::Legendary,
            }]
        );
    }

    /// CR 205.4 + CR 707.9b: curly-apostrophe variant of the contracted
    /// negated-copula form. Mirrors the apostrophe-pair parity used by
    /// `parse_subject_pt_and_types` and `parse_is_supertype_in_addition`.
    #[test]
    fn its_not_legendary_curly_apostrophe_emits_remove_supertype() {
        let (_, mods) = parse_except_clause(
            ", except it\u{2019}s not legendary",
            "Card",
            &ParseContext::default(),
        )
        .unwrap();
        assert_eq!(
            mods,
            vec![ContinuousModification::RemoveSupertype {
                supertype: Supertype::Legendary,
            }]
        );
    }

    /// CR 707.9a + CR 707.9b: Delina, Wild Mage's full token-copy except clause
    /// chains the contracted "it's not legendary" with a quoted triggered
    /// ability. Both modifications must flow through together; previously the
    /// contracted form was dropped, leaving the token Legendary. The granted
    /// ability variant (GrantTrigger vs GrantAbility) depends on whether the
    /// quoted body's trigger condition is recognised — either is acceptable
    /// here; the assertion is that *some* granted-ability modification
    /// accompanies the RemoveSupertype, not that the contracted form blocks
    /// the trailing " and " conjunction.
    #[test]
    fn token_compound_clause_strips_legendary_and_grants_ability() {
        let (_, mods) = parse_except_clause(
            ", except it's not legendary and it has \"when ~ enters, draw a card.\"",
            "Card",
            &ParseContext::default(),
        )
        .unwrap();
        assert_eq!(
            mods.len(),
            2,
            "expected RemoveSupertype + a granted ability; got {mods:?}"
        );
        assert!(
            mods.iter().any(|m| matches!(
                m,
                ContinuousModification::RemoveSupertype {
                    supertype: Supertype::Legendary
                }
            )),
            "missing RemoveSupertype(Legendary); got {mods:?}"
        );
        assert!(
            mods.iter().any(|m| matches!(
                m,
                ContinuousModification::GrantTrigger { .. }
                    | ContinuousModification::GrantAbility { .. }
            )),
            "missing granted ability (GrantTrigger or GrantAbility); got {mods:?}"
        );
    }

    /// CR 707.9b + CR 707.9d: The Scarab God — "except it's a 4/4 black Zombie"
    /// (no "in addition to its other types" suffix). With no carve-out, color
    /// and creature subtypes replace the copied values via `SetColor`,
    /// `RemoveAllSubtypes { Creature }`, and `AddSubtype("Zombie")`.
    #[test]
    fn scarab_god_copy_token_except_sets_pt_color_and_zombie() {
        let (_, mods) = parse_except_clause(
            ", except it's a 4/4 black Zombie",
            "The Scarab God",
            &ParseContext::default(),
        )
        .unwrap();
        assert!(
            mods.iter()
                .any(|m| matches!(m, ContinuousModification::SetPower { value: 4 })),
            "missing SetPower(4); got {mods:?}"
        );
        assert!(
            mods.iter()
                .any(|m| matches!(m, ContinuousModification::SetToughness { value: 4 })),
            "missing SetToughness(4); got {mods:?}"
        );
        assert!(
            mods.iter().any(|m| matches!(
                m,
                ContinuousModification::SetColor { colors } if colors == &vec![ManaColor::Black]
            )),
            "missing SetColor([Black]); got {mods:?}"
        );
        assert!(
            !mods
                .iter()
                .any(|m| matches!(m, ContinuousModification::AddColor { .. })),
            "Scarab class must REPLACE color, not add; got {mods:?}"
        );
        assert!(
            mods.iter().any(|m| matches!(
                m,
                ContinuousModification::RemoveAllSubtypes {
                    set: SubtypeSet::Creature
                }
            )),
            "missing RemoveAllSubtypes(Creature); got {mods:?}"
        );
        assert!(
            !mods.iter().any(|m| matches!(
                m,
                ContinuousModification::AddType {
                    core_type: CoreType::Creature
                }
            )),
            "the Zombie exception preserves copied card types; got {mods:?}"
        );
        assert!(
            mods.iter().any(|m| matches!(
                m,
                ContinuousModification::AddSubtype { subtype } if subtype == "Zombie"
            )),
            "missing AddSubtype(Zombie); got {mods:?}"
        );
    }

    /// CR 707.9b + CR 707.9d: additive "...black zombie in addition to its
    /// other colors and types" — both color and creature subtypes are ADDED,
    /// not replaced. `AddColor` (not `SetColor`), `AddSubtype("Zombie")`, and no
    /// `RemoveAllSubtypes`.
    #[test]
    fn additive_colors_and_types_suffix_adds_color_and_subtype() {
        let (_, mods) = parse_except_clause(
            ", except it's a 4/4 black zombie in addition to its other colors and types",
            "Card",
            &ParseContext::default(),
        )
        .unwrap();
        assert!(
            mods.iter()
                .any(|m| matches!(m, ContinuousModification::SetPower { value: 4 })),
            "missing SetPower(4); got {mods:?}"
        );
        assert!(
            mods.iter()
                .any(|m| matches!(m, ContinuousModification::SetToughness { value: 4 })),
            "missing SetToughness(4); got {mods:?}"
        );
        assert!(
            mods.iter().any(|m| matches!(
                m,
                ContinuousModification::AddColor {
                    color: ManaColor::Black
                }
            )),
            "missing AddColor(Black); got {mods:?}"
        );
        assert!(
            !mods
                .iter()
                .any(|m| matches!(m, ContinuousModification::SetColor { .. })),
            "additive class must ADD color, not replace; got {mods:?}"
        );
        assert!(
            mods.iter().any(|m| matches!(
                m,
                ContinuousModification::AddSubtype { subtype } if subtype == "Zombie"
            )),
            "missing AddSubtype(Zombie); got {mods:?}"
        );
        assert!(
            !mods
                .iter()
                .any(|m| matches!(m, ContinuousModification::RemoveAllSubtypes { .. })),
            "additive class must NOT wipe subtypes; got {mods:?}"
        );
        // No suffix word leaked into the type list as a garbage subtype.
        let garbage = [
            "In", "Addition", "To", "Its", "Other", "Colors", "Types", "And", "Token",
        ];
        assert!(
            !mods.iter().any(|m| matches!(
                m,
                ContinuousModification::AddSubtype { subtype } if garbage.contains(&subtype.as_str())
            )),
            "suffix word leaked as AddSubtype; got {mods:?}"
        );
    }

    /// CR 707.9d: "...black spider in addition to its other types" — the
    /// carve-out covers only card type/supertype/subtype, NOT color. So the
    /// creature subtype is ADDED (no `RemoveAllSubtypes`) while color still
    /// REPLACES (`SetColor`, not `AddColor`).
    #[test]
    fn additive_types_suffix_adds_subtype_but_replaces_color() {
        let (_, mods) = parse_except_clause(
            ", except it's a 4/4 black spider in addition to its other types",
            "Card",
            &ParseContext::default(),
        )
        .unwrap();
        assert!(
            mods.iter().any(|m| matches!(
                m,
                ContinuousModification::AddSubtype { subtype } if subtype == "Spider"
            )),
            "missing AddSubtype(Spider); got {mods:?}"
        );
        assert!(
            !mods
                .iter()
                .any(|m| matches!(m, ContinuousModification::RemoveAllSubtypes { .. })),
            "types-only carve-out must NOT wipe subtypes; got {mods:?}"
        );
        assert!(
            mods.iter().any(|m| matches!(
                m,
                ContinuousModification::SetColor { colors } if colors == &vec![ManaColor::Black]
            )),
            "color must REPLACE under the types-only carve-out; got {mods:?}"
        );
    }

    /// CR 707.9b + CR 105.3 + CR 707.9d: synthetic class form — "except it's a
    /// 4/4 blue in addition to its other colors." (NO trailing "types", so
    /// `split_in_addition_tail`'s shared marker declines and this exercises
    /// the file-local [`parse_colors_only_in_addition_tail`] fallback). No
    /// printed card currently pairs a colors-only carve-out with a P/T
    /// copy-exception body — Higher Level Zone Monster's colors-only
    /// exception has no "a N/M" head. Color is ADDED (`AddColor`, not
    /// `SetColor`) per CR 105.3 "in addition"; creature subtypes still
    /// REPLACE (there are none named here, so no `RemoveAllSubtypes`/
    /// `AddSubtype` at all — the body names only a color word, never a type
    /// word). Before this fix, the "in addition to its other colors" tail
    /// fell to `split_at_body_boundary` with `AdditiveSuffix::None` and was
    /// fed word-by-word into `append_color_and_type_modifications`,
    /// fabricating `AddSubtype{"In"|"Addition"|"To"|"Its"|"Other"|"Colors"}`.
    #[test]
    fn colors_only_suffix_adds_color_with_no_fabricated_subtypes() {
        let mods = mods_of(
            ", except it's a 4/4 blue in addition to its other colors.",
            "Card",
        );
        assert_eq!(
            mods,
            vec![
                ContinuousModification::SetPower { value: 4 },
                ContinuousModification::SetToughness { value: 4 },
                ContinuousModification::AddColor {
                    color: ManaColor::Blue
                },
            ]
        );
        let garbage = ["In", "Addition", "To", "Its", "Other", "Colors", "Token"];
        assert!(
            !mods.iter().any(|m| matches!(
                m,
                ContinuousModification::AddSubtype { subtype } if garbage.contains(&subtype.as_str())
            )),
            "colors-only suffix leaked a marker word as AddSubtype; got {mods:?}"
        );
    }

    /// Plural sibling of `colors_only_suffix_adds_color_with_no_fabricated_subtypes`:
    /// exercises `parse_theyre_pt_and_types`'s colors-only fallback (no
    /// trailing "types", so `split_in_addition_tail`'s shared marker declines
    /// and the file-local [`parse_colors_only_in_addition_tail`] combinator
    /// claims the tail instead). Synthetic class form pinning the grammar
    /// axis in parity with the singular arm.
    #[test]
    fn theyre_colors_only_suffix_adds_color_with_no_fabricated_subtypes() {
        let mods = mods_of(
            ", except they're 1/1 blue in addition to their other colors.",
            "Card",
        );
        assert_eq!(
            mods,
            vec![
                ContinuousModification::SetPower { value: 1 },
                ContinuousModification::SetToughness { value: 1 },
                ContinuousModification::AddColor {
                    color: ManaColor::Blue
                },
            ]
        );
        assert!(
            !mods
                .iter()
                .any(|m| matches!(m, ContinuousModification::AddSubtype { .. })),
            "colors-only suffix must not fabricate an AddSubtype; got {mods:?}"
        );
    }

    /// CR 707.9a: a trailing "with <keywords>" on the characteristic list is a
    /// keyword grant, not a run of subtypes. Covers the printed class: Sauron,
    /// the Necromancer (replacing types), Dino DNA (core type plus keyword), and
    /// Kaya, Intangible Slayer and Will of the Temur (keyword before the "in
    /// addition" carve-out).
    #[test]
    fn copy_exception_with_keyword_rider_grants_the_keyword() {
        use crate::types::keywords::Keyword;
        for (text, keyword) in [
            (", except it's a 3/3 black Wraith with menace.", Keyword::Menace),
            (
                ", except it's a 6/6 green Dinosaur creature with trample.",
                Keyword::Trample,
            ),
            (
                ", except it's a 1/1 white Spirit creature with flying in addition to its other types.",
                Keyword::Flying,
            ),
            (
                ", except it's a 4/4 Dragon creature with flying in addition to its other types.",
                Keyword::Flying,
            ),
        ] {
            let mods = mods_of(text, "Card");
            assert!(
                mods.contains(&ContinuousModification::AddKeyword {
                    keyword: keyword.clone()
                }),
                "{text}: expected the keyword grant, got {mods:?}"
            );
            assert!(
                !mods.iter().any(|m| matches!(
                    m,
                    ContinuousModification::AddSubtype { subtype }
                        if subtype.eq_ignore_ascii_case("with")
                            || subtype.eq_ignore_ascii_case(&format!("{keyword:?}"))
                )),
                "{text}: no keyword or 'with' may become a subtype, got {mods:?}"
            );
        }
        let sauron = mods_of(", except it's a 3/3 black Wraith with menace.", "Card");
        assert!(sauron.contains(&ContinuousModification::AddSubtype {
            subtype: "Wraith".to_string()
        }));
    }

    /// The rider split needs every word after "with" to be a keyword: a
    /// non-keyword tail stays part of the type list untouched.
    #[test]
    fn copy_exception_with_non_keyword_tail_is_not_a_rider() {
        let (types, grants) = split_keyword_rider("black Zombie with no mana cost");
        assert_eq!(types, "black Zombie with no mana cost");
        assert!(grants.is_empty());
    }

    /// Paired sibling of `colors_only_suffix_adds_color_with_no_fabricated_subtypes`:
    /// the "colors and types" form (Lazotep Convert: "except it's a 4/4 black
    /// Zombie in addition to its other colors and types") must be unaffected
    /// by the new colors-only fallback — `split_in_addition_tail`'s shared
    /// marker still claims it FIRST (it has a trailing "types"), so the
    /// file-local fallback never runs for this body. Both color and the
    /// creature subtype are ADDED.
    #[test]
    fn lazotep_convert_colors_and_types_suffix_still_adds_both() {
        let mods = mods_of(
            ", except it's a 4/4 black Zombie in addition to its other colors and types.",
            "Lazotep Convert",
        );
        assert_eq!(
            mods,
            vec![
                ContinuousModification::SetPower { value: 4 },
                ContinuousModification::SetToughness { value: 4 },
                ContinuousModification::AddColor {
                    color: ManaColor::Black
                },
                ContinuousModification::AddSubtype {
                    subtype: "Zombie".to_string()
                },
            ]
        );
    }

    /// Paired sibling proving a types-only form still REPLACES color exactly
    /// as before this fix (see `scarab_god_copy_token_except_sets_pt_color_and_zombie`
    /// above for the full no-carve-out case; this one exercises the "in
    /// addition to its other types" carve-out, which the shared marker
    /// matches directly, not the new colors-only fallback).
    #[test]
    fn types_only_suffix_still_replaces_color() {
        let mods = mods_of(
            ", except it's a 4/4 black spider in addition to its other types.",
            "Card",
        );
        assert!(
            mods.iter().any(|m| matches!(
                m,
                ContinuousModification::SetColor { colors } if colors == &vec![ManaColor::Black]
            )),
            "types-only carve-out must still REPLACE color; got {mods:?}"
        );
        assert!(
            !mods
                .iter()
                .any(|m| matches!(m, ContinuousModification::AddColor { .. })),
            "types-only carve-out must NOT add color; got {mods:?}"
        );
    }

    /// Small local helper so the eight tests below read as one vector
    /// assertion each rather than repeating the `parse_except_clause(...)
    /// .unwrap().1` boilerplate.
    /// CR 707.9b + CR 105.2c + CR 205.1a: Benthic Anomaly's three bodies. Each
    /// P/T body is a dynamic override over the quantity it names, and the
    /// colorless type list sets the card types outright.
    #[test]
    fn benthic_anomaly_bodies_set_summed_pt_colorless_and_card_types() {
        let ctx = ParseContext {
            chosen_set_population: Some(crate::types::ability::TypeFilter::Creature),
            ..ParseContext::default()
        };
        let input = ", except its power is equal to the total power of those creatures, its toughness is equal to the total toughness of those creatures, and it's a colorless eldrazi creature.";
        let (_, mods) = parse_except_clause_exact(input, "Benthic Anomaly", &ctx).unwrap();
        assert!(
            parse_except_clause_exact(input, "Benthic Anomaly", &ParseContext::default()).is_none(),
            "without a proven antecedent, \"those creatures\" stays unread"
        );
        let [ContinuousModification::SetPowerDynamic { value: power }, ContinuousModification::SetToughnessDynamic { value: toughness }, rest @ ..] =
            mods.as_slice()
        else {
            panic!("summed P/T bodies first: {mods:?}");
        };
        for (value, property) in [
            (power, crate::types::ability::ObjectProperty::Power),
            (toughness, crate::types::ability::ObjectProperty::Toughness),
        ] {
            let QuantityExpr::Ref {
                qty: QuantityRef::PropertyAggregate(aggregate),
            } = value
            else {
                panic!("a summed property: {value:?}");
            };
            assert_eq!(
                aggregate.function(),
                crate::types::ability::AggregateFunction::Sum
            );
            assert_eq!(aggregate.property(), property);
        }
        assert_eq!(
            rest,
            [
                ContinuousModification::SetColor { colors: vec![] },
                ContinuousModification::SetCardTypes {
                    core_types: vec![CoreType::Creature],
                },
                ContinuousModification::RemoveAllSubtypes {
                    set: SubtypeSet::Creature,
                },
                ContinuousModification::AddSubtype {
                    subtype: "Eldrazi".to_string(),
                },
            ]
        );
    }

    /// The P/T-equal body must end where its quantity ends: an unread tail
    /// declines the body instead of dropping text.
    /// Synthetic inputs: no printed card has these exact clauses. Nearest printed
    /// card: Benthic Anomaly.
    #[test]
    fn pt_equal_to_quantity_requires_a_body_end() {
        let ctx = ParseContext::default();
        assert!(parse_pt_equal_to_quantity(
            "its power is equal to the number of cards in your hand",
            &ctx
        )
        .is_some());
        assert!(parse_pt_equal_to_quantity(
            "its power is equal to the number of cards in your hand plus a dragon",
            &ctx
        )
        .is_none());
        let artifacts = ParseContext {
            chosen_set_population: Some(crate::types::ability::TypeFilter::Artifact),
            ..ParseContext::default()
        };
        assert!(
            parse_pt_equal_to_quantity(
                "its power is equal to the total power of those creatures",
                &artifacts
            )
            .is_none(),
            "a noun restating another population declines"
        );
    }

    /// CR 205.1a: with no carve-out, named card types replace the copied ones;
    /// creature subtypes stay when Creature remains (Fear of Ridicule).
    #[test]
    fn named_card_types_without_carve_out_replace_the_copied_ones() {
        assert_eq!(
            mods_of(
                ", except it's a 1/1 enchantment creature.",
                "Fear of Ridicule"
            ),
            vec![
                ContinuousModification::SetPower { value: 1 },
                ContinuousModification::SetToughness { value: 1 },
                ContinuousModification::SetCardTypes {
                    core_types: vec![CoreType::Enchantment, CoreType::Creature],
                },
            ]
        );
    }

    /// CR 205.1b: "[creature types] artifact creature" keeps the prior card
    /// types and replaces only the creature types (Brilliance Unleashed's
    /// wording).
    #[test]
    fn artifact_creature_form_keeps_prior_card_types() {
        let mods = mods_of(
            ", except it's a 3/3 robot artifact creature with flying.",
            "Test",
        );
        assert!(!mods
            .iter()
            .any(|m| matches!(m, ContinuousModification::SetCardTypes { .. })));
        for core_type in [CoreType::Artifact, CoreType::Creature] {
            assert!(mods.contains(&ContinuousModification::AddType { core_type }));
        }
        assert!(mods.contains(&ContinuousModification::RemoveAllSubtypes {
            set: SubtypeSet::Creature,
        }));
    }

    /// CR 205.1a: "instead of a <core type>" replaces the copied card types, and a
    /// named noncreature subtype replaces its own set.
    /// Only The Miniaturizer prints the form; the other bodies are synthetic and
    /// vary its type words.
    #[test]
    fn types_instead_of_a_core_type_replace_the_copied_ones() {
        assert_eq!(
            mods_of(
                ", except it's an equipment artifact token instead of a creature.",
                "Test"
            ),
            vec![
                ContinuousModification::RemoveAllSubtypes {
                    set: SubtypeSet::Artifact,
                },
                ContinuousModification::SetCardTypes {
                    core_types: vec![CoreType::Artifact],
                },
                ContinuousModification::AddSubtype {
                    subtype: "Equipment".to_string(),
                },
            ]
        );
        assert_eq!(
            mods_of(
                ", except it's an enchantment instead of an artifact.",
                "Test"
            ),
            vec![ContinuousModification::SetCardTypes {
                core_types: vec![CoreType::Enchantment],
            }]
        );
        for body in [
            "it's an equipment artifact instead of a copy",
            "it's a mysterious artifact instead of a creature",
            "it's an equipment token instead of a creature",
        ] {
            assert!(parse_types_instead_of_core_type(body).is_none(), "{body}");
        }
    }

    /// CR 707.9a + CR 707.9b: the sentences that keep defining a token copy, and the
    /// ones that are separate instructions.
    /// The first two are The Miniaturizer's; Loose in the Park prints "It's still
    /// a land." and Transcantation "Its controller may choose new targets for it."
    #[test]
    fn copy_exception_sentences_define_the_token() {
        assert_eq!(
            parse_copy_exception_sentence("Its equip cost is equal to its mana cost"),
            Some(vec![ContinuousModification::AddKeyword {
                keyword: Keyword::Equip(ManaCost::SelfManaCost),
            }])
        );
        assert!(matches!(
            parse_copy_exception_sentence(
                "it has \"Equipped creature gets +X/+X, where X is this card's power.\""
            )
            .as_deref(),
            Some([ContinuousModification::GrantStaticAbility { .. }])
        ));
        for sentence in [
            "It's still a land.",
            "Its controller may choose new targets for it.",
            "its equip cost is equal to its mana cost plus {1}",
            "it has \"{T}: Draw a card.\" until end of turn",
        ] {
            assert_eq!(parse_copy_exception_sentence(sentence), None, "{sentence}");
        }
    }

    /// The P/T-less type list declines words that aren't descriptors, so they
    /// never become subtypes (The Eleventh Hour, The Miniaturizer, whose "instead
    /// of" body has its own arm).
    #[test]
    fn types_only_body_declines_non_descriptor_words() {
        for body in [
            "it's a legendary alien named prisoner zero",
            "it's an equipment artifact token instead of a creature",
            "it's a food artifact with \"{2}, {t}, sacrifice this artifact: you gain 3 life.\"",
        ] {
            assert!(parse_subject_types_only(body).is_none(), "{body}");
        }
        assert!(parse_subject_types_only("it's a colorless eldrazi creature").is_some());
    }

    /// The exact clause parse declines a clause with any unreadable body, where
    /// the fail-soft parse keeps the readable ones.
    /// Synthetic inputs: no printed card has these exact clauses. Nearest printed
    /// card: Benthic Anomaly.
    #[test]
    fn exact_except_clause_declines_an_unreadable_body() {
        let input = ", except its color is blue and her name is ~";
        assert!(parse_except_clause_exact(input, "Test", &ParseContext::default()).is_none());
        assert_eq!(mods_of(input, "Test").len(), 1);
        assert!(parse_except_clause_exact(
            ", except it's a colorless eldrazi creature.",
            "Test",
            &ParseContext::default()
        )
        .is_some());
    }

    fn mods_of(input: &str, card_name: &str) -> Vec<ContinuousModification> {
        parse_except_clause(input, card_name, &ParseContext::default())
            .unwrap()
            .1
    }

    /// CR 707.9b: `parse_subject_pt_only` — Quicksilver Gargantuan's bare P/T
    /// body, with no characteristic list. Base: the field is absent entirely
    /// (`[]`); this arm is what lands it.
    #[test]
    fn except_bare_pt_body_sets_pt() {
        assert_eq!(
            mods_of(", except it's 7/7.", "Quicksilver Gargantuan"),
            vec![
                ContinuousModification::SetPower { value: 7 },
                ContinuousModification::SetToughness { value: 7 },
            ]
        );
    }

    /// CR 707.9b + CR 707.9d + CR 205.1b: a bare P/T body followed by an
    /// ADDITIVE descriptor body (Nightmare Shepherd: "except it's 1/1 and it's
    /// a Nightmare in addition to its other types."). Both bodies must land:
    /// the P/T override (CR 707.9b) and the subtype addition (CR 707.9d), and
    /// the "in addition to its other types" carve-out must emit NO removal
    /// modification, so the copied creature keeps its types (CR 205.1b).
    /// Building-block coverage for the bare-P/T-then-descriptor class rather
    /// than the single card. Base: the P/T override is dropped because the
    /// bare body falls through the priority chain into the fail-soft skip.
    #[test]
    fn except_bare_pt_body_then_additive_descriptor_body() {
        let mods = mods_of(
            ", except it's 1/1 and it's a Nightmare in addition to its other types.",
            "Nightmare Shepherd",
        );
        assert_eq!(
            mods,
            vec![
                ContinuousModification::SetPower { value: 1 },
                ContinuousModification::SetToughness { value: 1 },
                ContinuousModification::AddSubtype {
                    subtype: "Nightmare".to_string()
                },
            ]
        );
        assert!(
            !mods.iter().any(|m| matches!(
                m,
                ContinuousModification::RemoveAllSubtypes { .. }
                    | ContinuousModification::RemoveSubtype { .. }
                    | ContinuousModification::SetCardTypes { .. }
                    | ContinuousModification::RemoveType { .. }
            )),
            "the additive carve-out must retain the copied types (CR 205.1b), got {mods:?}"
        );
    }

    /// CR 707.9a + CR 707.9b: Hulkling, Young Avenger — "Whenever you cast a
    /// noncreature spell, Hulkling becomes a copy of up to one other target
    /// creature until end of turn, except his name is Hulkling, Young Avenger,
    /// he's 4/4, and he has flying and this ability." Parsed under the
    /// trigger's index (CR 603.1: "this ability" is the trigger). The name
    /// (SetName) and the bare P/T (SetPower + SetToughness) are modified
    /// characteristics (CR 707.9b); flying and this ability are gained as part
    /// of the copying process (CR 707.9a). `parse_subject_pt_only`'s remainder
    /// proof: SetPower/SetToughness followed by the has-list mods show the bare
    /// P/T body handed the trailing ", and he has flying and this ability."
    /// conjunct back to `parse_except_clause`'s loop rather than swallowing it.
    #[test]
    fn except_bare_pt_body_leaves_following_conjunct_to_the_loop() {
        let ctx = ParseContext {
            current_trigger_index: Some(0),
            ..Default::default()
        };
        let (_, mods) = parse_except_clause(
            ", except his name is ~, he's 4/4, and he has flying and this ability.",
            "Hulkling, Young Avenger",
            &ctx,
        )
        .unwrap();
        assert_eq!(
            mods,
            vec![
                ContinuousModification::SetName {
                    name: "Hulkling, Young Avenger".to_string()
                },
                ContinuousModification::SetPower { value: 4 },
                ContinuousModification::SetToughness { value: 4 },
                ContinuousModification::AddKeyword {
                    keyword: Keyword::Flying
                },
                ContinuousModification::RetainPrintedTriggerFromSource {
                    source_trigger_index: 0,
                },
            ]
        );
    }

    /// CR 707.9a: `parse_subject_pt_only`'s boundary `peek` declines an
    /// article-less type list ("it's 4/4 black zombie") rather than accepting
    /// it with the type words silently discarded — the with-types arms need
    /// the `"a "` article. Paired positive: the bare `"it's 4/4"` body in the
    /// same test still fires, so the negative cannot pass vacuously.
    #[test]
    fn except_bare_pt_body_declines_an_article_less_type_list() {
        assert!(mods_of(", except it's 4/4 black zombie", "Card").is_empty());
        assert_eq!(
            mods_of(", except it's 4/4", "Card"),
            vec![
                ContinuousModification::SetPower { value: 4 },
                ContinuousModification::SetToughness { value: 4 },
            ]
        );
    }

    /// CR 707.9b + CR 105.3 + CR 205.1b: Olag, Ludevic's Hubris — all three
    /// `except` riders (name, P/T, and the "colors and types" descriptor
    /// list) landed in order, with **no** `SetColor` (CR 105.3: the "colors
    /// and" marker makes color additive). This is the test that binds Unit 1
    /// and Unit 2 together. Base: the whole line is `Effect::Unimplemented`.
    #[test]
    fn except_multiword_descriptor_with_colors_and_types_axis() {
        let mods = mods_of(
            ", except its name is ~, it's 4/4, and it's a legendary blue and black zombie in addition to its other colors and types.",
            "Olag, Ludevic's Hubris",
        );
        assert_eq!(
            mods,
            vec![
                ContinuousModification::SetName {
                    name: "Olag, Ludevic's Hubris".to_string()
                },
                ContinuousModification::SetPower { value: 4 },
                ContinuousModification::SetToughness { value: 4 },
                ContinuousModification::AddColor {
                    color: ManaColor::Blue
                },
                ContinuousModification::AddColor {
                    color: ManaColor::Black
                },
                ContinuousModification::AddSupertype {
                    supertype: Supertype::Legendary
                },
                ContinuousModification::AddSubtype {
                    subtype: "Zombie".to_string()
                },
            ]
        );
        assert!(
            !mods
                .iter()
                .any(|m| matches!(m, ContinuousModification::SetColor { .. })),
            "colors-and-types carve-out must ADD color, not replace; got {mods:?}"
        );
    }

    /// CR 707.9b + CR 205.1b: `parse_its_a_type_in_addition`, generalized —
    /// Synth Infiltrator's multi-word descriptor list splits into its core
    /// types and subtype rather than collapsing into one fabricated subtype.
    /// Base: `[AddSubtype("Synth Artifact Creature")]`.
    #[test]
    fn except_multiword_descriptor_splits_core_types_from_subtypes() {
        assert_eq!(
            mods_of(
                ", except it's a synth artifact creature in addition to its other types.",
                "Synth Infiltrator"
            ),
            vec![
                ContinuousModification::AddSubtype {
                    subtype: "Synth".to_string()
                },
                ContinuousModification::AddType {
                    core_type: CoreType::Artifact
                },
                ContinuousModification::AddType {
                    core_type: CoreType::Creature
                },
            ]
        );
    }

    /// CR 707.9d: the opposite pole of the colors axis, on the same arm as
    /// `except_multiword_descriptor_with_colors_and_types_axis` — a
    /// types-only carve-out still REPLACES color (`SetColor`, no `AddColor`),
    /// agreeing with the with-P/T sibling's
    /// `additive_types_suffix_adds_subtype_but_replaces_color`. SHAPE test:
    /// no printed card pairs a no-P/T body with a types-only carve-out and a
    /// color word today; this pins the grammar axis in parity with its
    /// measured siblings. Paired positive: this test's own
    /// colors-and-types sibling asserts `AddColor` on the other side of the
    /// same axis.
    #[test]
    fn except_multiword_descriptor_types_only_axis_replaces_color() {
        let mods = mods_of(
            ", except it's a blue zombie in addition to its other types",
            "Card",
        );
        assert_eq!(
            mods,
            vec![
                ContinuousModification::SetColor {
                    colors: vec![ManaColor::Blue]
                },
                ContinuousModification::AddSubtype {
                    subtype: "Zombie".to_string()
                },
            ]
        );
        assert!(
            !mods
                .iter()
                .any(|m| matches!(m, ContinuousModification::AddColor { .. })),
            "types-only carve-out must REPLACE color, not add; got {mods:?}"
        );
    }

    /// CR 707.9b: Absorbing Man — a supertype word appears BEFORE a P/T
    /// inside the descriptor list, and the `4/4` token must be classified as
    /// a power/toughness override (the new word class in
    /// `append_color_and_type_modifications`), not folded into a fabricated
    /// subtype. Paired positive in the same clause: `SetName` and
    /// `AddKeyword(Vigilance)` still parse from the surrounding bodies, so
    /// the new word class cannot pass by eating the whole clause. Base:
    /// `[SetName, AddSubtype("Legendary 4/4 Human Villain Creature"),
    /// AddKeyword(Vigilance)]`.
    #[test]
    fn except_descriptor_list_with_embedded_pt() {
        assert_eq!(
            mods_of(
                ", except his name is ~, he's a legendary 4/4 human villain creature in addition to his other types, and he has vigilance.",
                "Absorbing Man",
            ),
            vec![
                ContinuousModification::SetName {
                    name: "Absorbing Man".to_string()
                },
                ContinuousModification::SetPower { value: 4 },
                ContinuousModification::SetToughness { value: 4 },
                ContinuousModification::AddSupertype {
                    supertype: Supertype::Legendary
                },
                ContinuousModification::AddSubtype {
                    subtype: "Human".to_string()
                },
                ContinuousModification::AddSubtype {
                    subtype: "Villain".to_string()
                },
                ContinuousModification::AddType {
                    core_type: CoreType::Creature
                },
                ContinuousModification::AddKeyword {
                    keyword: Keyword::Vigilance
                },
            ]
        );
    }

    /// CR 707.9a: the Matrix-row-10 fail-soft guard — Unit 2 must NOT widen
    /// the claimed body set. Vesuvan Doppelganger's unreadable body is still
    /// skipped (empty mods) rather than claimed; Fork's is still declined by
    /// `split_except_clause`'s non-empty guard so `parse_target` never sees a
    /// truncated head. Passes at base by design; complements (does not
    /// replace) `unrecognised_body_does_not_block_others` and
    /// `split_except_clause_declines_unreadable_body_but_accepts_readable_one`.
    #[test]
    fn except_unreadable_body_still_falls_through_fail_soft() {
        assert!(mods_of(
            ", except it doesn't copy that creature's color",
            "Vesuvan Doppelganger"
        )
        .is_empty());
        assert!(split_except_clause(
            "Copy target instant or sorcery spell, except that the copy is red",
            "copy target instant or sorcery spell, except that the copy is red",
            "Fork",
            &ParseContext::default()
        )
        .is_none());

        // REACH GUARD for the negative directly above: the same head and the
        // same `", except "` separator with a body the grammar CAN read must
        // still split. Without it, `is_none()` would also be satisfied by a
        // separator probe that never found the tail at all, making the
        // fail-soft claim vacuous.
        let readable = "Copy target instant or sorcery spell, except the copy isn't legendary";
        let (head, mods) = split_except_clause(
            readable,
            &readable.to_lowercase(),
            "Card",
            &ParseContext::default(),
        )
        .expect("reach-guard: a readable body at the same separator must still split");
        assert_eq!(head, "Copy target instant or sorcery spell");
        assert_eq!(
            mods,
            vec![ContinuousModification::RemoveSupertype {
                supertype: Supertype::Legendary,
            }]
        );
    }

    /// CR 707.9b: Ember Island Production's first-mode body chains the
    /// contracted "it's not legendary" with a P/T+subtype override. Both
    /// halves are characteristic modifications (RemoveSupertype + SetPower +
    /// SetToughness + AddSubtype), so 707.9b covers the full clause. Confirms
    /// the contracted negated-copula does not block the
    /// `parse_subject_pt_and_types` arm that follows the " and " conjunction.
    #[test]
    fn token_compound_clause_strips_legendary_and_sets_pt_subtype() {
        let (_, mods) = parse_except_clause(
            ", except it's not legendary and it's a 4/4 hero in addition to its other types",
            "Card",
            &ParseContext::default(),
        )
        .unwrap();
        assert!(
            mods.iter().any(|m| matches!(
                m,
                ContinuousModification::RemoveSupertype {
                    supertype: Supertype::Legendary
                }
            )),
            "missing RemoveSupertype(Legendary); got {mods:?}"
        );
        assert!(
            mods.iter()
                .any(|m| matches!(m, ContinuousModification::SetPower { value: 4 })),
            "missing SetPower(4); got {mods:?}"
        );
        assert!(
            mods.iter()
                .any(|m| matches!(m, ContinuousModification::SetToughness { value: 4 })),
            "missing SetToughness(4); got {mods:?}"
        );
        assert!(
            mods.iter().any(|m| matches!(
                m,
                ContinuousModification::AddSubtype { subtype } if subtype == "Hero"
            )),
            "missing AddSubtype(Hero); got {mods:?}"
        );
    }

    /// CR 205.4 + CR 707.9d: "<pronoun>'s legendary in addition to its other
    /// types" (Sarkhan, Soul Aflame). Apostrophe-contraction follows the same
    /// pronoun grammar as `parse_subject_pt_and_types`.
    #[test]
    fn its_legendary_in_addition_emits_add_supertype() {
        let (_, mods) = parse_except_clause(
            ", except it's legendary in addition to its other types",
            "Card",
            &ParseContext::default(),
        )
        .unwrap();
        assert_eq!(
            mods,
            vec![ContinuousModification::AddSupertype {
                supertype: Supertype::Legendary,
            }]
        );
    }

    /// CR 205.4 + CR 707.9d: bare "except it's legendary" (Adagia, Windswept Bastion).
    #[test]
    fn its_legendary_emits_add_supertype() {
        let (_, mods) = parse_except_clause(
            ", except it's legendary",
            "Adagia, Windswept Bastion",
            &ParseContext::default(),
        )
        .unwrap();
        assert_eq!(
            mods,
            vec![ContinuousModification::AddSupertype {
                supertype: Supertype::Legendary,
            }]
        );
    }

    /// CR 707.9a: Wall of Stolen Identity — "and has defender" without "it has ".
    #[test]
    fn except_and_has_defender_shorthand() {
        let (_, mods) = parse_except_clause(
            ", except it's a Wall in addition to its other types and has defender. \
             When you do, tap the copied creature.",
            "Wall of Stolen Identity",
            &ParseContext::default(),
        )
        .unwrap();
        use crate::types::keywords::Keyword;
        assert!(
            mods.iter().any(
                |m| matches!(m, ContinuousModification::AddSubtype { subtype } if subtype == "Wall")
            ),
            "expected AddSubtype Wall, got {mods:?}"
        );
        assert!(
            mods.iter().any(|m| matches!(
                m,
                ContinuousModification::AddKeyword {
                    keyword: Keyword::Defender
                }
            )),
            "expected AddKeyword Defender, got {mods:?}"
        );
    }

    /// CR 122.1 + CR 614.1c: Spark Double-class conditional counter clause.
    /// "it enters with an additional +1/+1 counter on it if it's a creature"
    /// → AddCounterOnEnter { P1P1, 1, Some(Creature) }.
    #[test]
    fn enters_with_additional_counter_creature_branch() {
        let (_, mods) = parse_except_clause(
            ", except it enters with an additional +1/+1 counter on it if it's a creature",
            "Card",
            &ParseContext::default(),
        )
        .unwrap();
        assert_eq!(mods.len(), 1);
        match &mods[0] {
            ContinuousModification::AddCounterOnEnter {
                counter_type,
                count,
                if_type,
            } => {
                assert_eq!(
                    counter_type,
                    &crate::types::counter::CounterType::Plus1Plus1
                );
                assert_eq!(*count, QuantityExpr::Fixed { value: 1 });
                assert_eq!(*if_type, Some(CoreType::Creature));
            }
            other => panic!("expected AddCounterOnEnter, got {other:?}"),
        }
    }

    /// CR 707.9b + CR 306.5b/c: Jace, Mirror Mage's token-copy exception
    /// changes the copy's starting loyalty instead of merely adding counters.
    #[test]
    fn starting_loyalty_exception_emits_override() {
        let (_, mods) = parse_except_clause(
            ", except it's not legendary and its starting loyalty is 1",
            "Jace, Mirror Mage",
            &ParseContext::default(),
        )
        .unwrap();
        assert!(mods.iter().any(|m| matches!(
            m,
            ContinuousModification::RemoveSupertype {
                supertype: Supertype::Legendary
            }
        )));
        assert!(mods
            .iter()
            .any(|m| matches!(m, ContinuousModification::SetStartingLoyalty { value: 1 })));
    }

    /// CR 122.1 + CR 614.1c: Spark Double's three-clause body — bare comma
    /// separator between bodies plus ", and " before the last.
    #[test]
    fn spark_double_three_clause_chain() {
        let (_, mods) = parse_except_clause(
            ", except it enters with an additional +1/+1 counter on it if it's a creature, it enters with an additional loyalty counter on it if it's a planeswalker, and it isn't legendary",
            "Card",
            &ParseContext::default(),
        )
        .unwrap();
        assert_eq!(mods.len(), 3);
        assert!(mods.iter().any(|m| matches!(
            m,
            ContinuousModification::AddCounterOnEnter {
                if_type: Some(CoreType::Creature),
                counter_type,
                ..
            } if *counter_type == crate::types::counter::CounterType::Plus1Plus1
        )));
        assert!(mods.iter().any(|m| matches!(
            m,
            ContinuousModification::AddCounterOnEnter {
                if_type: Some(CoreType::Planeswalker),
                counter_type,
                ..
            } if *counter_type == crate::types::counter::CounterType::Loyalty
        )));
        assert!(mods.iter().any(|m| matches!(
            m,
            ContinuousModification::RemoveSupertype {
                supertype: Supertype::Legendary
            }
        )));
    }

    /// CR 707.9b: Astral Dragon plural token-copy exception.
    #[test]
    fn theyre_pt_and_dragon_creature_types_in_addition() {
        let (_, mods) = parse_except_clause(
            ", except they're 3/3 Dragon creatures in addition to their other types, and they have flying",
            "Card",
            &ParseContext::default(),
        )
        .unwrap();
        assert!(
            mods.iter()
                .any(|m| matches!(m, ContinuousModification::SetPower { value: 3 })),
            "missing SetPower(3); got {mods:?}"
        );
        assert!(
            mods.iter()
                .any(|m| matches!(m, ContinuousModification::SetToughness { value: 3 })),
            "missing SetToughness(3); got {mods:?}"
        );
        assert!(
            mods.iter().any(|m| matches!(
                m,
                ContinuousModification::AddSubtype { subtype } if subtype == "Dragon"
            )),
            "missing AddSubtype(Dragon); got {mods:?}"
        );
        assert!(
            mods.iter().any(|m| matches!(
                m,
                ContinuousModification::AddType {
                    core_type: CoreType::Creature
                }
            )),
            "missing AddType(Creature); got {mods:?}"
        );
    }

    /// V11 (issue #8395; CR 707.9b + CR 205.1b): Rebuild the City — "Create three
    /// tokens that are copies of it, except they're 3/3 creatures in addition to
    /// their other types and they have vigilance and menace."
    ///
    /// Three defects had to be corrected together before this card works: the
    /// `"creatures"` head word was consumed as a delimiter and discarded (so no
    /// `AddType`), the carve-out markers were unreachable behind a leading space
    /// the delimiter split had already eaten, and `split_at_body_boundary`'s
    /// BEFORE half was kept — orphaning the trailing conjunct instead of
    /// returning it to `parse_except_clause`'s loop.
    #[test]
    fn rebuild_the_city_tokens_are_creatures_with_both_keywords() {
        let (_, mods) = parse_except_clause(
            ", except they're 3/3 creatures in addition to their other types and they have vigilance and menace",
            "Rebuild the City",
            &ParseContext::default(),
        )
        .unwrap();
        assert!(
            mods.contains(&ContinuousModification::SetPower { value: 3 })
                && mods.contains(&ContinuousModification::SetToughness { value: 3 }),
            "CR 707.9b: the copy exception sets base 3/3; got {mods:?}"
        );
        assert!(
            mods.contains(&ContinuousModification::AddType {
                core_type: CoreType::Creature,
            }),
            "the \"creatures\" head word must yield AddType(Creature) — it used to be consumed \
             as a delimiter and thrown away, leaving the tokens non-creatures; got {mods:?}"
        );
        for keyword in [Keyword::Vigilance, Keyword::Menace] {
            assert!(
                mods.contains(&ContinuousModification::AddKeyword {
                    keyword: keyword.clone(),
                }),
                "the trailing conjunct's {keyword:?} must survive; got {mods:?}"
            );
        }
        assert!(
            !mods
                .iter()
                .any(|m| matches!(m, ContinuousModification::RemoveAllSubtypes { .. })),
            "CR 205.1b: \"in addition to their other types\" retains the copied types; \
             got {mods:?}"
        );
    }

    /// V11 companion — defect 4 in ISOLATION. The bare plural keyword conjunct
    /// must be consumed on its own.
    ///
    /// Before the plural alternation was added to `parse_it_has_keywords`,
    /// `parse_except_clause`'s loop fell through to `skip_to_next_conjunction`
    /// and both keywords were lost, which would have made the orphaned-remainder
    /// fix inert for the very card it exists to repair. Asserting it separately
    /// is what proves the test above cannot pass on its P/T half alone.
    #[test]
    fn plural_they_have_keyword_conjunct_is_consumed() {
        let (_, mods) = parse_except_clause(
            ", except they have vigilance and menace",
            "Rebuild the City",
            &ParseContext::default(),
        )
        .unwrap();
        for keyword in [Keyword::Vigilance, Keyword::Menace] {
            assert!(
                mods.contains(&ContinuousModification::AddKeyword {
                    keyword: keyword.clone(),
                }),
                "the plural \"they have\" arm must grant {keyword:?}; got {mods:?}"
            );
        }
    }

    /// V12 (CR 205.1b is the retention authority; CR 707.9d's CDA carve-out is
    /// why the clause is written at all): Astral Dragon — "…create two tokens
    /// that are copies of target noncreature permanent, except they're 3/3
    /// Dragon creatures in addition to their other types, and they have flying."
    ///
    /// The card says "in addition to their other types", so the copied types are
    /// RETAINED. The plural arm nonetheless emitted `RemoveAllSubtypes{Creature}`
    /// because its carve-out markers were unreachable, leaving `replace_types`
    /// permanently true.
    ///
    /// REACH-GUARD: this is the canonical bare-negative hazard — an absence
    /// assertion alone would pass if the arm simply declined and emitted
    /// nothing. The paired positives are what make it a test.
    #[test]
    fn astral_dragon_retains_copied_types_without_subtype_wipe() {
        let (_, mods) = parse_except_clause(
            ", except they're 3/3 dragon creatures in addition to their other types, and they have flying",
            "Astral Dragon",
            &ParseContext::default(),
        )
        .unwrap();
        assert!(
            mods.contains(&ContinuousModification::AddSubtype {
                subtype: "Dragon".to_string(),
            }),
            "reach-guard: the Dragon subtype must still be added; got {mods:?}"
        );
        assert!(
            mods.contains(&ContinuousModification::AddType {
                core_type: CoreType::Creature,
            }),
            "reach-guard: the tokens must still become creatures; got {mods:?}"
        );
        assert!(
            !mods
                .iter()
                .any(|m| matches!(m, ContinuousModification::RemoveAllSubtypes { .. })),
            "CR 205.1b: an \"in addition to their other types\" carve-out must NOT wipe the \
             copied creature types; got {mods:?}"
        );
    }

    /// Final review round 1, [MED] finding 1 (CR 707.9b): Welcome to Valley —
    /// "except it's a 1/1." The article-bearing bare-P/T body was dropped
    /// entirely (base: `additional_modifications` is empty) because
    /// `parse_subject_pt_only` required the P/T pair to follow the copula
    /// directly, with no article, while `parse_subject_pt_and_types` requires
    /// the article AND a following type list — so "a 1/1." satisfied neither
    /// arm and fell through to the fail-soft skip.
    #[test]
    fn welcome_to_valley_article_bearing_bare_pt_sets_pt() {
        assert_eq!(
            mods_of(", except it's a 1/1.", "Card"),
            vec![
                ContinuousModification::SetPower { value: 1 },
                ContinuousModification::SetToughness { value: 1 },
            ]
        );
    }

    /// Final review round 1, [MED] finding 2 (CR 707.9b): Gut, Zealous Fanatic
    /// — "except they're 2/2 and have haste". Base: `parse_theyre_pt_and_types`
    /// claimed the whole remainder as a bogus type list and fabricated
    /// `AddSubtype{"Have"}` / `AddSubtype{"Haste"}` (plus a spurious
    /// `RemoveAllSubtypes{Creature}` + `AddType{Creature}` pair) instead of
    /// `AddKeyword{Haste}`. The fix makes `parse_theyre_pt_and_types` decline a
    /// bare plural P/T body so `parse_subject_pt_only` claims the override and
    /// hands the trailing " and have haste" conjunct back to
    /// `parse_except_clause`'s loop, where the plural, subject-less
    /// `parse_has_keywords` arm (widened to accept "have" as well as "has")
    /// parses it.
    #[test]
    fn gut_zealous_fanatic_bare_plural_pt_and_have_haste() {
        assert_eq!(
            mods_of(
                ", except they're 2/2 and have haste",
                "Gut, Zealous Fanatic"
            ),
            vec![
                ContinuousModification::SetPower { value: 2 },
                ContinuousModification::SetToughness { value: 2 },
                ContinuousModification::AddKeyword {
                    keyword: Keyword::Haste
                },
            ]
        );
    }

    /// Final review round 1, [MED] finding 2 (CR 707.9b + CR 205.4): Uugguu,
    /// the Omniplasm — "except they're 2/2 and they aren't legendary". Base:
    /// the same bogus-type-list swallow fabricated `AddSubtype{"They"}` /
    /// `AddSubtype{"Aren't"}` and, worse, an INVERTED `AddSupertype{Legendary}`
    /// instead of `RemoveSupertype{Legendary}` — the exact opposite of what the
    /// card says. Once the bare-P/T body declines in `parse_theyre_pt_and_types`
    /// and `parse_subject_pt_only` claims it, the repeated-subject continuation
    /// "they aren't legendary" reaches the existing `parse_isnt_supertype` arm
    /// unmodified (it already accepts the plural "they" subject).
    #[test]
    fn uugguu_omniplasm_bare_plural_pt_and_arent_legendary() {
        assert_eq!(
            mods_of(
                ", except they're 2/2 and they aren't legendary",
                "Uugguu, the Omniplasm"
            ),
            vec![
                ContinuousModification::SetPower { value: 2 },
                ContinuousModification::SetToughness { value: 2 },
                ContinuousModification::RemoveSupertype {
                    supertype: Supertype::Legendary,
                },
            ]
        );
    }

    /// Issue #7724 (CR 205.4 + CR 707.9b): "the copy isn't legendary" — the
    /// nominal copy subject, as distinct from the "the token" / "it" spellings
    /// that were already recognised.
    ///
    /// Six printed cards phrase the exception this way (Iron Man, Bleeding
    /// Edge; Jackal, Genius Geneticist; Storm of Saruman; The Clone Saga; The
    /// Sixth Doctor; The Water Maro). Because the subject word was missing from
    /// the subject axis, every one of them silently dropped the exception and
    /// the copy stayed legendary — tripping the legend rule (CR 704.5j) against
    /// the original.
    #[test]
    fn the_copy_isnt_legendary_emits_remove_supertype() {
        let (_, mods) = parse_except_clause(
            ", except the copy isn't legendary",
            "Iron Man, Bleeding Edge",
            &ParseContext::default(),
        )
        .unwrap();
        assert_eq!(
            mods,
            vec![ContinuousModification::RemoveSupertype {
                supertype: Supertype::Legendary,
            }],
            "CR 707.9b: \"the copy\" is a copy-exception subject like \"the token\"/\"it\""
        );
    }

    /// CR 205.4 + CR 707.9b: the plural nominal subject. `parse_copy_subject`
    /// must prefer "the copies" over the "the copy" prefix, and the plural
    /// copula must agree — otherwise the singular arm consumes "the copy" and
    /// the stray "ies aren't …" fails the copula parse.
    #[test]
    fn the_copies_arent_legendary_emits_remove_supertype() {
        let (_, mods) = parse_except_clause(
            ", except the copies aren't legendary",
            "Card",
            &ParseContext::default(),
        )
        .unwrap();
        assert_eq!(
            mods,
            vec![ContinuousModification::RemoveSupertype {
                supertype: Supertype::Legendary,
            }]
        );
    }

    /// Issue #7724 (CR 707.9b + CR 205.1b): Tawnos, the Toymaker — "except the
    /// copy is an artifact in addition to its other types". Exercises the
    /// nominal subject against the AFFIRMATIVE copula, which is a different
    /// composition path than the negated-copula test above.
    #[test]
    fn the_copy_is_a_type_in_addition_emits_add_type() {
        let (_, mods) = parse_except_clause(
            ", except the copy is an artifact in addition to its other types",
            "Tawnos, the Toymaker",
            &ParseContext::default(),
        )
        .unwrap();
        assert_eq!(
            mods,
            vec![ContinuousModification::AddType {
                core_type: CoreType::Artifact,
            }]
        );
    }

    /// Issue #7724 (CR 707.9b): Donal, Herald of Wings — "except the copy is a
    /// 1/1 Spirit in addition to its other types". The nominal subject must
    /// reach the P/T-and-types body shape too, not just the bare type shape.
    #[test]
    fn the_copy_is_pt_and_types_sets_pt_and_adds_subtype() {
        let (_, mods) = parse_except_clause(
            ", except the copy is a 1/1 spirit in addition to its other types",
            "Donal, Herald of Wings",
            &ParseContext::default(),
        )
        .unwrap();
        assert!(
            mods.contains(&ContinuousModification::SetPower { value: 1 })
                && mods.contains(&ContinuousModification::SetToughness { value: 1 }),
            "CR 707.9b: the exception sets the copy's base P/T to 1/1; got {mods:?}"
        );
        assert!(
            mods.contains(&ContinuousModification::AddSubtype {
                subtype: "Spirit".to_string(),
            }),
            "the Spirit subtype must be added; got {mods:?}"
        );
        assert!(
            !mods
                .iter()
                .any(|m| matches!(m, ContinuousModification::RemoveAllSubtypes { .. })),
            "CR 205.1b: \"in addition to its other types\" retains the copied creature types; \
             got {mods:?}"
        );
    }

    /// CR 707.9a: `split_except_clause` is the mixed-case boundary helper the
    /// copy-spell imperative uses. It must return the head verbatim (original
    /// casing preserved) alongside the parsed modifications.
    #[test]
    fn split_except_clause_returns_head_and_modifications() {
        let text = "it, except the copy isn't legendary";
        let (head, mods) = split_except_clause(
            text,
            &text.to_lowercase(),
            "Iron Man, Bleeding Edge",
            &ParseContext::default(),
        )
        .expect("clause carries an except tail");
        assert_eq!(head, "it");
        assert_eq!(
            mods,
            vec![ContinuousModification::RemoveSupertype {
                supertype: Supertype::Legendary,
            }]
        );
    }

    /// CR 707.9a: the comma'd separator must win over the bare one — both end
    /// in "except ", so probing " except " first would split one byte later and
    /// leave a stray "," on the head.
    #[test]
    fn split_except_clause_head_excludes_the_separator_comma() {
        let text = "that spell, except the copy isn't legendary";
        let (head, _) =
            split_except_clause(text, &text.to_lowercase(), "Card", &ParseContext::default())
                .expect("clause carries an except tail");
        assert_eq!(
            head, "that spell",
            "the head must not retain the separator's comma"
        );
    }

    /// `split_except_clause` must decline (not panic, not truncate) when the
    /// clause has no except tail, so the caller keeps its text unchanged.
    #[test]
    fn split_except_clause_declines_without_except_tail() {
        let text = "target instant spell";
        assert!(
            split_except_clause(text, &text.to_lowercase(), "Card", &ParseContext::default())
                .is_none()
        );
    }

    /// CR 707.9a: an except tail whose body the grammar cannot read must be
    /// DECLINED, not consumed. `parse_except_clause` is fail-soft by contract
    /// (it skips unreadable bodies and still returns `Some`), so without the
    /// non-empty guard this helper would hand the caller a shortened head and
    /// discard the tail with no `Effect::unimplemented` marker — converting a
    /// visible parser gap into a silent one.
    ///
    /// Fork is the live case: `"except that the copy is red"` uses a `that `
    /// subject that matches no body arm. Consuming it would change the text
    /// `parse_target` receives and silently alter Fork's legal-target filter as
    /// a ride-along in an unrelated PR. (Fork's own `SetColor { Red }` exception
    /// stays unimplemented on purpose — `", except that"` appears on exactly one
    /// card in the corpus, so a `that`-prefix arm would be a special case.)
    ///
    /// REACH-GUARD: the paired positive proves the decline comes from the
    /// empty-body guard and not from the separator probe failing to find the
    /// tail at all — same head, same separator, a body the grammar CAN read.
    #[test]
    fn split_except_clause_declines_unreadable_body_but_accepts_readable_one() {
        let unreadable = "target instant or sorcery spell, except that the copy is red";
        assert!(
            split_except_clause(
                unreadable,
                &unreadable.to_lowercase(),
                "Fork",
                &ParseContext::default()
            )
            .is_none(),
            "an unreadable except body must leave the caller's text intact"
        );

        let readable = "target instant or sorcery spell, except the copy isn't legendary";
        let (head, mods) = split_except_clause(
            readable,
            &readable.to_lowercase(),
            "Card",
            &ParseContext::default(),
        )
        .expect("reach-guard: a readable body at the same separator must still split");
        assert_eq!(head, "target instant or sorcery spell");
        assert_eq!(
            mods,
            vec![ContinuousModification::RemoveSupertype {
                supertype: Supertype::Legendary,
            }]
        );
    }
}
