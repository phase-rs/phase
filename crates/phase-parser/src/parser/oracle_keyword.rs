use std::borrow::Cow;

use crate::parser::oracle_nom::error::{OracleError, OracleResult};
use nom::branch::alt;
use nom::bytes::complete::{tag, tag_no_case, take_till, take_until};
use nom::character::complete::{alpha1, alphanumeric1, space0, space1};
use nom::combinator::{all_consuming, eof, map, map_opt, not, opt, peek, recognize, value, verify};
use nom::sequence::{preceded, terminated};
use nom::Parser;

use super::oracle_cost::{
    parse_blight_head, parse_discard_cost_body, parse_fixed_energy_amount, parse_oracle_cost,
    parse_single_cost,
};
use super::oracle_modal::split_short_label_prefix;
use super::oracle_nom::primitives as nom_primitives;
use super::oracle_nom::primitives::{scan_at_word_boundaries, scan_contains, split_once_on};
use super::oracle_nom::target::parse_type_filter_word;
use super::oracle_quantity::parse_cda_quantity;
use super::oracle_target::parse_type_phrase_folding;
use super::oracle_util::{canonicalize_subtype_name, strip_reminder_text, strip_where_x_is_clause};
use crate::types::ability::{
    AbilityCost, ActivationRestriction, AdditionalCost, BlightCount, ControllerRef,
    CostObjectCount, CostReduction, DiscardSelfScope, Effect, EffectScope, FilterProp,
    QuantityExpr, SacrificeRequirement, TapCreaturesRequirement, TapStateChange, TargetFilter,
    TypeFilter, TypedFilter,
};
use crate::types::keywords::{
    normalize_bands_with_other_quality, BloodthirstValue, BuybackCost, CompanionCondition,
    CyclingCost, DisguiseCost, EmbalmCost, EmergeCost, EntwineCost, EscapeCost, EternalizeCost,
    FlashbackCost, Keyword, ProtectionTarget, ReplicateCost, ReplicateEnergy, SuspendCount,
    WardCost,
};
use crate::types::mana::{ManaCost, ManaCostShard};
use crate::types::statics::{targeting_source_quality, ProhibitionScope, StaticMode};
use crate::types::text_grammar::{
    craft_materials_from_typed_filter, parse_companion_creature_restriction, parse_dash_separator,
    parse_typecycling_card_type_phrase,
};

/// CR 702.16 + CR 702.11f: Expand compound "X from A and from B" keyword lines.
/// Handles both "protection from X and from Y" and "hexproof from X and from Y"
/// by splitting into individual keyword entries. Also expands the
/// "from each color" / "from all colors" shorthand (CR 105.2) into one entry
/// per WUBRG color so the runtime gets typed `Color(ManaColor)` variants
/// instead of an opaque string. Bare "each color"/"all colors" only — phrases
/// like "each color that's not in your commander's color identity" (Commander's
/// Plate, typed by `parse_protection_target` as `ProtectionTarget::EachColor` and
/// expanded at grant time by `game::keywords::resolve_granted_protection`) or
/// "each color with the most votes" (Council Guardian) carry additional
/// qualifiers and pass through unexpanded.
///
/// CR 702.16i: also expands a bare comma-list continuation — after a
/// "protection from A" prefix, subsequent list members that are neither
/// "from …"-prefixed continuations nor genuine trailing keywords (e.g. Tinfoil
/// Helm's "protection from aliens, birds, …, and hybrid mana", or a color list
/// "protection from white, blue, red") each become their own protection entry.
/// A genuine trailing keyword (Akroma's "vigilance") resets the prefix and
/// passes through unexpanded.
fn protection_prefix(i: &str) -> nom::IResult<&str, &'static str, OracleError<'_>> {
    // (prefix_with_space, emit_prefix_no_space) — strip the prefix+space,
    // emit the prefix without space. Shared by the prefix branch and the
    // fast-path guard so both recognize the same set.
    alt((
        value("protection from", tag("protection from ")),
        value("hexproof from", tag("hexproof from ")),
    ))
    .parse(i)
}

pub fn expand_protection_parts<'a>(parts: &[&'a str]) -> Vec<Cow<'a, str>> {
    // Fast path: skip allocation when no expansion is needed
    if !parts.iter().any(|p| {
        let l = p.to_ascii_lowercase();
        scan_contains(&l, "and from ")
            || contains_each_or_all_colors_phrase(&l)
            || tag::<_, _, OracleError<'_>>("from ")
                .parse(l.as_str())
                .is_ok()
            || tag::<_, _, OracleError<'_>>("and from ")
                .parse(l.as_str())
                .is_ok()
    }) && !(parts.len() > 1
        && parts
            .iter()
            .any(|p| protection_prefix(&p.to_ascii_lowercase()).is_ok()))
    {
        return parts.iter().map(|&p| Cow::Borrowed(p)).collect();
    }

    let mut expanded: Vec<Cow<'a, str>> = Vec::new();
    // Track which keyword prefix we're expanding (None, "protection", or "hexproof")
    let mut active_prefix: Option<&'static str> = None;

    for &part in parts {
        let lower = part.to_ascii_lowercase();

        // Check for "protection from X and from Y" or "hexproof from X and from Y"
        let prefix_match: Option<&str> = protection_prefix(lower.as_str()).ok().map(|(_, v)| v);

        if let Some(prefix) = prefix_match {
            // Strip "protection from " or "hexproof from " (prefix + space)
            let after = &lower[prefix.len() + 1..]; // +1 for the trailing space
                                                    // CR 702.11f / CR 702.16: split on " and from "
            let mut remainder = after;
            while let Ok((_, (before, rest))) = split_once_on(remainder, " and from ") {
                push_quality_entry(&mut expanded, prefix, before);
                remainder = rest;
            }
            push_quality_entry(&mut expanded, prefix, remainder);
            active_prefix = Some(prefix);
        } else if let Some(pfx) = active_prefix {
            if let Ok((rest, _)) =
                alt((tag::<_, _, OracleError<'_>>("and from "), tag("from "))).parse(lower.as_str())
            {
                // CR 702.16g: ", and from Zombies" or ", from Werewolves" —
                // an explicit "from"-prefixed continuation of the prior prefix.
                push_quality_entry(&mut expanded, pfx, rest);
            } else if let Ok((rest, _)) = tag::<_, _, OracleError<'_>>("and ").parse(lower.as_str())
            {
                if is_bare_protection_quality(rest) {
                    // Final Oxford-comma list member: Nevinyrral, Urborg
                    // Tyrant's printed "Hexproof from artifacts, creatures, and
                    // enchantments" lists one quality per entry. The entry
                    // continues the prior prefix as a separate ability and
                    // closes the list. CR 702.11d: each resulting "hexproof
                    // from [quality]" is a hexproof ability.
                    push_quality_entry(&mut expanded, pfx, rest);
                    active_prefix = None;
                } else {
                    active_prefix = None;
                    expanded.push(Cow::Borrowed(part));
                }
            } else if is_bare_protection_quality(&lower) {
                // CR 702.16i: bare comma-list member — a simple subtype/color/
                // quality noun phrase that continues the shorthand list
                // ("protection from aliens, birds, …" or "protection from white,
                // blue, red"). Each such member behaves as its own separate
                // protection ability.
                push_quality_entry(&mut expanded, pfx, &lower);
            } else {
                // Anything that is NOT a bare quality — a genuine trailing
                // keyword (Akroma's "vigilance"), a verb-clause restriction rider
                // ("and can't be blocked by …"), or a leaked relative clause from
                // a stripped trailing sentence ("equipment you control that are
                // already attached to it") — ends the protection list and passes
                // through unexpanded for the downstream clause splitter.
                active_prefix = None;
                expanded.push(Cow::Borrowed(part));
            }
        } else {
            expanded.push(Cow::Borrowed(part));
        }
    }
    expanded
}

/// CR 702.16i + CR 702.16a: Positive gate for a bare protection-list
/// continuation member. Per CR 702.16i a "protection from each [set]" member is
/// a *characteristic, quality, or player* — in practice a color ("white"), a
/// single subtype/type word ("birds", "aliens"), or a short bounded noun phrase
/// ("hybrid mana"). It is NEVER:
///   - a genuine non-protection keyword (Akroma's trailing "vigilance") —
///     these must reset the list;
///   - a verb-clause restriction rider ("can't be blocked by …") from a
///     compound grant line — these must reset so the downstream clause
///     splitter handles them;
///   - a leaked relative clause from a stripped trailing sentence
///     ("equipment you control that are already attached to it").
///
/// So a member qualifies as a bare quality iff it is a short (1–2 word) noun
/// phrase, contains no clause-connective/relative markers, and is either a
/// recognized creature/type subtype OR does not map to a concrete non-protection
/// keyword. A recognized subtype ALWAYS qualifies (subtype precedence), so a
/// token that happens to be both a subtype and a keyword name still continues
/// the list rather than resetting it. WUBRG colors and Tinfoil subtypes
/// (aliens/birds/eldrazi/lizards/mutants/robots/yetis) satisfy this; "hybrid
/// mana" (2 words) also qualifies; the failing riders/leaks above do not.
fn is_bare_protection_quality(word: &str) -> bool {
    let trimmed = word.trim().trim_end_matches(['.', ',', ';']).trim();
    if trimmed.is_empty() {
        return false;
    }
    // At most a two-word noun phrase. Longer phrases are qualified clauses /
    // leaked prose, not bare qualities (CR 702.16i members are atomic).
    let word_count = trimmed.split_whitespace().count();
    if word_count > 2 {
        return false;
    }
    // Clause-connective / relative / possessive markers never appear in a bare
    // quality — their presence signals a leaked clause, not a quality.
    if trimmed.split_whitespace().any(|w| {
        matches!(
            w,
            "that" | "which" | "who" | "you" | "your" | "with" | "of" | "this" | "already" | "and"
        )
    }) {
        return false;
    }
    // CR 702.16i + CR 205.3 (205.3m creature / 205.3g artifact / ... subtypes):
    // a recognized subtype is always a protection
    // *quality*, even when the token happens to collide with a keyword name.
    // Some tokens are simultaneously a keyword and a subtype (a shifting overlap
    // as MTGJSON's card-type vocabulary and the keyword set both grow — e.g. a
    // creature type that shares a spelling with a keyword ability). Protection
    // "from <subtype>" is the intended reading, so the subtype classification
    // must take precedence over the keyword-reset check below; otherwise a bare
    // list like "protection from white, <subtype>, …" would wrongly reset and
    // drop the subtype member. `is_subtype_word` is the canonical single-token
    // subtype recognizer (the same vocabulary `game::keywords`'s
    // `source_subtype_matches_protection_quality` resolves against); it only
    // accepts atomic tokens, so gate on the single-word case and let the
    // multi-word "hybrid mana" quality fall through to the keyword guard.
    if word_count == 1 && crate::parser::oracle_util::is_subtype_word(trimmed) {
        return true;
    }
    // A concrete non-protection keyword (Akroma's "vigilance", "first strike",
    // "flying") resets the list. `map_keyword` maps unrecognized words to `None`,
    // so colors and subtypes (which are not keywords) pass this guard.
    !matches!(
        super::oracle_static::map_keyword(trimmed),
        Some(kw) if !matches!(kw, Keyword::Unknown(_)) && !is_protection_or_hexproof(&kw)
    )
}

/// CR 702.16 / CR 702.11: Recognize a protection- or hexproof-family keyword.
/// A protection/hexproof result must NOT reset the active protection list.
fn is_protection_or_hexproof(kw: &Keyword) -> bool {
    matches!(
        kw,
        Keyword::Protection(_) | Keyword::Hexproof | Keyword::HexproofFrom(_)
    )
}

/// Push one "<prefix> <quality>" entry — or 5 WUBRG entries when the quality
/// is the bare "each color" / "all colors" shorthand. CR 702.16 + CR 105.2:
/// "protection from each color" means protection from W, U, B, R, AND G
/// simultaneously (Akroma's Will reminder text on Spectra Ward confirms
/// this enumeration). Equivalent reasoning applies to "hexproof from each
/// color" under CR 702.11d. The normalized lookup tolerates trailing
/// punctuation (period/comma/semicolon) in case an upstream caller hasn't
/// stripped it; the emitted non-shorthand entry preserves the original
/// quality slice to avoid changing behavior for cards with qualifier text.
fn push_quality_entry<'a>(out: &mut Vec<Cow<'a, str>>, prefix: &str, quality: &str) {
    let q = quality.trim();
    let normalized = q.trim_end_matches(['.', ',', ';']).to_ascii_lowercase();
    if normalized == "each color" || normalized == "all colors" {
        for color in ["white", "blue", "black", "red", "green"] {
            out.push(Cow::Owned(format!("{prefix} {color}")));
        }
    } else {
        out.push(Cow::Owned(format!("{prefix} {q}")));
    }
}

/// CR 105.2: Word-boundary-aware check for "from each color" / "from all
/// colors" — distinguishes the bare WUBRG shorthand from longer color-stem
/// words like "from each colored permanent". The trailing `peek(not(alpha1))`
/// guard requires the match to end at a non-alphabetic boundary, so
/// `scan_contains` overmatches like "from each colored ..." are rejected
/// at the fast-path stage. Correctness is preserved either way (the slow
/// path's `push_quality_entry` exact-match guard refuses to expand qualified
/// phrases), but this keeps the fast-path optimization sound under future
/// Oracle text.
fn contains_each_or_all_colors_phrase(text: &str) -> bool {
    scan_at_word_boundaries(text, |i| {
        let (rest, _) = alt((
            tag::<_, _, OracleError<'_>>("from each color"),
            tag::<_, _, OracleError<'_>>("from all colors"),
        ))
        .parse(i)?;
        peek(not(alpha1::<_, OracleError<'_>>)).parse(rest)?;
        Ok((rest, ()))
    })
    .is_some()
}

/// CR 702.33a-c: Parse a kicker or multikicker keyword line into the casting
/// cost declaration used by the engine. This lives with keyword parsing because
/// Oracle prints kicker as a keyword line, while runtime casting consumes it as
/// `AdditionalCost`.
pub(crate) fn parse_kicker_additional_cost_line(raw: &str, lower: &str) -> Option<AdditionalCost> {
    let (lower_after_prefix, repeatable) = alt((
        value(
            true,
            alt((
                tag::<_, _, OracleError<'_>>("multikicker "),
                tag("multikicker—"),
            )),
        ),
        value(false, alt((tag("kicker "), tag("kicker—")))),
    ))
    .parse(lower)
    .ok()?;

    let raw_after_prefix = &raw[raw.len() - lower_after_prefix.len()..];

    if repeatable {
        return Some(AdditionalCost::Kicker {
            costs: vec![parse_kicker_cost_payload(raw_after_prefix)?],
            repeatability: crate::types::ability::AdditionalCostRepeatability::Repeatable,
        });
    }

    let costs = if let Ok((_, (lower_first, lower_second))) =
        split_once_on(lower_after_prefix, " and/or ")
    {
        let separator_len = " and/or ".len();
        let raw_first = &raw_after_prefix[..lower_first.len()];
        let raw_second = &raw_after_prefix[lower_first.len() + separator_len..];
        debug_assert_eq!(lower_second.len(), raw_second.len());
        vec![
            parse_kicker_cost_payload(raw_first)?,
            parse_kicker_cost_payload(raw_second)?,
        ]
    } else {
        vec![parse_kicker_cost_payload(raw_after_prefix)?]
    };

    Some(AdditionalCost::Kicker {
        costs,
        repeatability: crate::types::ability::AdditionalCostRepeatability::Once,
    })
}

/// `parse_oracle_cost` NEVER fails — it hands back `AbilityCost::Unimplemented`
/// for text it cannot type. So "the cost parser returned" is not evidence the cost
/// parsed. Without the `ability_cost_is_fully_typed` guard, a kicker line with a
/// semantic tail ("Kicker {2} if you control an artifact") yields a `Some(_)` cost
/// built from the untyped remainder, and the priority-8f router then consumes the
/// line AND fabricates a cost — strictly worse than declining, because the card
/// renders as supported. Declining lets the line fall through to an honest,
/// exact-unit `Effect::Unimplemented`.
fn parse_kicker_cost_payload(input: &str) -> Option<AbilityCost> {
    let stripped = strip_reminder_text(input);
    let cost_text = stripped.trim().trim_end_matches('.').trim();
    if cost_text.is_empty() {
        return None;
    }
    let cost = parse_oracle_cost(cost_text);
    ability_cost_is_fully_typed(&cost).then_some(cost)
}

/// Which keyword-parse contract a keyword-LIST consumer needs for each part.
///
/// This is the list-level counterpart of the `parse_granted_keyword_fragment` /
/// `parse_router_keyword_line` split, expressed as a typed axis rather than two
/// near-duplicate list walks. The list semantics (comma parts, MTGJSON validation,
/// protection expansion, `instances_function_separately`) are identical in both
/// modes; only the per-part remainder contract differs, so THAT is the parameter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KeywordRemainderPolicy {
    /// EMBEDDED GRANT. The trailing clause belongs to the ENCLOSING sentence
    /// ("… gains vanishing 3 if that creature doesn't have vanishing"), so the
    /// part parser must take the leading keyword and leave the rest alone.
    /// Discarding the remainder is CORRECT here.
    DiscardRemainder,
    /// ROUTER. The line IS the unit. Any unconsumed semantic prose means the
    /// router may not consume the line — it must fall through to ordinary
    /// parsing and become an honest, exact-unit `Effect::Unimplemented` rather
    /// than vanishing with no keyword and no diagnostic.
    RequireAllConsuming,
}

impl KeywordRemainderPolicy {
    /// The single place the policy turns into an actual per-part parse.
    fn parse_part(self, lower: &str) -> Option<Keyword> {
        match self {
            Self::DiscardRemainder => parse_granted_keyword_fragment(lower),
            Self::RequireAllConsuming => parse_router_keyword_fragment(lower),
        }
    }
}

/// PERMISSIVE keyword-list extraction — see [`KeywordRemainderPolicy::DiscardRemainder`].
///
/// Valid ONLY in embedded grant contexts (static/token/vote/class-level payloads).
/// A router that consumes a line on this result silently swallows whatever the
/// keyword did not explain. Routers must call [`parse_router_keyword_list`].
pub fn extract_granted_keyword_list(
    line: &str,
    mtgjson_keyword_names: &[String],
) -> Option<Vec<Keyword>> {
    parse_keyword_list_with_policy(
        line,
        mtgjson_keyword_names,
        KeywordRemainderPolicy::DiscardRemainder,
    )
}

/// STRICT keyword-list extraction — see [`KeywordRemainderPolicy::RequireAllConsuming`].
///
/// The list-level sibling of [`parse_router_keyword_line`], and the ONLY keyword-list
/// surface a router or a routing classifier may use. Every comma part must parse to a
/// typed keyword with an all-consuming permitted (`P`/`R`/`M`) tail; one part carrying
/// a semantic clause declines the WHOLE line.
///
/// `parse_router_keyword_line` cannot serve this role: it parses a single keyword and
/// takes no MTGJSON names, so it cannot see a bare-keyword line ("Flying, vigilance")
/// or the MTGJSON-authoritative parts that carry no Oracle parameter.
pub(crate) fn parse_router_keyword_list(
    line: &str,
    mtgjson_keyword_names: &[String],
) -> Option<Vec<Keyword>> {
    parse_keyword_list_with_policy(
        line,
        mtgjson_keyword_names,
        KeywordRemainderPolicy::RequireAllConsuming,
    )
}

/// Try to extract keywords from a keyword-only line (comma-separated).
/// Returns `Some(keywords)` if the entire line consists of recognizable keywords
/// AND at least one part matches an MTGJSON keyword name (preventing false positives
/// from standalone ability lines like "Equip {1}").
///
/// Returns only keywords not already covered by MTGJSON names — these are typically
/// parameterized keywords where MTGJSON lists the name (e.g. "Protection") but
/// Oracle text has the full form (e.g. "Protection from multicolored").
///
/// `policy` decides the per-part remainder contract — the ONE axis on which the
/// grant and router surfaces differ.
fn parse_keyword_list_with_policy(
    line: &str,
    mtgjson_keyword_names: &[String],
    policy: KeywordRemainderPolicy,
) -> Option<Vec<Keyword>> {
    let line_without_reminder = strip_reminder_text(line);
    let line = strip_keyword_activation_cost_prefix(line_without_reminder.trim());

    // A Replicate cost occupies the entire declaration. Give its cost grammar
    // the compound-cost delimiter before the generic comma-list splitter runs.
    if matches_keyword_prefix_at_word_boundary(&line.to_ascii_lowercase(), "replicate") {
        return parse_router_keyword_line(line).map(|routed| routed.keyword.into_iter().collect());
    }

    // CR 702.139a: Commas inside a creature subtype condition belong to the
    // Companion declaration. Other condition grammars use the existing route.
    if let Ok((condition, _)) = (
        tag_no_case::<_, _, OracleError<'_>>("companion"),
        space0,
        alt((tag("—"), tag("–"), tag("-"))),
        space0,
    )
        .parse(line)
    {
        match parse_companion_creature_restriction(condition) {
            Ok((_, subtypes)) => {
                return Some(vec![Keyword::Companion(
                    CompanionCondition::CreatureTypeRestriction(subtypes),
                )]);
            }
            Err(nom::Err::Failure(_) | nom::Err::Incomplete(_)) => return None,
            Err(nom::Err::Error(_)) => {}
        }
    }

    if mtgjson_keyword_names.is_empty() {
        return parse_mtgjson_missing_standalone_keyword_line(line, policy);
    }

    if mtgjson_keyword_names.iter().any(|n| n == "mobilize") {
        if let Some(kw) = parse_mobilize_keyword_line(line) {
            return Some(vec![kw]);
        }
    }

    if mtgjson_keyword_names.iter().any(|n| n == "firebending") {
        if let Some(kw) = parse_firebending_keyword_line(line) {
            return Some(vec![kw]);
        }
    }

    if mtgjson_keyword_names.iter().any(|n| n == "bloodthirst") {
        if let Some(kw) = parse_bloodthirst_keyword_line(line) {
            if kw == Keyword::Bloodthirst(BloodthirstValue::Fixed(1)) {
                return Some(Vec::new());
            }
            return Some(vec![kw]);
        }
    }

    if mtgjson_keyword_names.iter().any(|n| n == "disguise") {
        if let Some(kw) = parse_disguise_keyword_line(line) {
            return Some(vec![kw]);
        }
    }

    // CR 303.4a: "Enchant A, B, [and/or] C" — multi-type enchant restriction.
    // The comma-separated list is a single keyword (one TargetFilter::Or), not
    // multiple comma-separated keywords. Detect and handle before the generic
    // comma-split path which would treat "land" and "or planeswalker" as
    // unrecognized keyword parts and reject the line. Gated on MTGJSON reporting
    // "Enchant" so non-enchant "X, Y, or Z" lines are unaffected.
    if mtgjson_keyword_names.iter().any(|n| n == "enchant") {
        if let Some(kw) = try_parse_multi_type_enchant(line) {
            return Some(vec![kw]);
        }
    }

    let raw_parts: Vec<&str> = line.split(',').map(|s| s.trim()).collect();
    if raw_parts.is_empty() {
        return None;
    }

    // CR 702.16: Expand "protection from X and from Y" into individual parts
    let parts = expand_protection_parts(&raw_parts);

    let mut any_mtgjson_match = false;
    let mut new_keywords = Vec::new();

    for part in &parts {
        let lower = part.to_lowercase();

        // Check if this part matches or extends an MTGJSON keyword name.
        // Exact match: "flying" == "flying"
        // Prefix match: "protection from multicolored" starts with "protection"
        let mtgjson_match = mtgjson_keyword_names.iter().any(|name| {
            lower == *name
                || lower.strip_prefix(name.as_str()).is_some_and(|rest| {
                    alt((tag::<_, _, OracleError<'_>>(" "), tag("\u{2014}")))
                        .parse(rest)
                        .is_ok()
                })
        });

        if mtgjson_match {
            any_mtgjson_match = true;

            // Exact name match means MTGJSON already carries one parsed copy.
            if mtgjson_keyword_names.contains(&lower) {
                // CR 702.85c / CR 702.40b: keywords whose instances each trigger
                // separately are printed as repeated bare words ("Cascade, cascade"),
                // but MTGJSON's keywords array dedupes them. The Oracle line is the only
                // place printed multiplicity survives — emit one Keyword per occurrence
                // so the runtime's per-instance trigger loop fires correctly. Synthesis
                // reconciles the deduped MTGJSON copy against these.
                if let Some(kw) = policy.parse_part(&lower) {
                    if kw.instances_function_separately() {
                        new_keywords.push(kw);
                    }
                }
                continue;
            }

            // Prefix match: Oracle text has more detail (e.g. "protection from red").
            // Extract the full parameterized keyword.
            if let Some(kw) = policy.parse_part(&lower) {
                new_keywords.push(kw);
                continue;
            }
        }

        // Not an MTGJSON match — try parsing as any keyword (for keyword-only line validation)
        if let Some(kw) = policy.parse_part(&lower) {
            if !matches!(kw, Keyword::Unknown(_)) {
                // Keywords not in MTGJSON (e.g., firebending) must be extracted here.
                // They also validate the line as a keyword line.
                any_mtgjson_match = true;
                new_keywords.push(kw);
                continue;
            }
        }

        // Unrecognized part — not a keyword line
        return None;
    }

    if any_mtgjson_match {
        Some(new_keywords)
    } else {
        None
    }
}

fn strip_keyword_activation_cost_prefix(line: &str) -> &str {
    if let Some(keyword_text) = strip_mana_activation_cost_prefix(line) {
        return keyword_text;
    }
    strip_ticket_activation_cost_prefix(line).unwrap_or(line)
}

fn strip_mana_activation_cost_prefix(line: &str) -> Option<&str> {
    let Ok((rest, _cost)) = nom_primitives::parse_mana_cost.parse(line) else {
        return None;
    };
    strip_activation_cost_dash(rest)
}

fn strip_ticket_activation_cost_prefix(line: &str) -> Option<&str> {
    let lower = line.to_ascii_lowercase();
    let mut rest = lower.as_str();
    let mut consumed = 0;
    let mut matched = false;

    while let Ok((next, _)) = tag::<_, _, OracleError<'_>>("{tk}").parse(rest) {
        matched = true;
        consumed = lower.len() - next.len();
        rest = next;
    }

    matched
        .then(|| &line[consumed..])
        .and_then(strip_activation_cost_dash)
}

fn strip_activation_cost_dash(rest: &str) -> Option<&str> {
    preceded(
        space0,
        alt((
            tag::<_, _, OracleError<'_>>("\u{2014}"),
            tag("\u{2013}"),
            tag("-"),
        )),
    )
    .parse(rest)
    .ok()
    .map(|(keyword_text, _)| keyword_text.trim_start())
}

fn parse_mtgjson_missing_standalone_keyword_line(
    line: &str,
    policy: KeywordRemainderPolicy,
) -> Option<Vec<Keyword>> {
    let lower = line.to_lowercase();
    let keyword = policy.parse_part(&lower)?;
    match keyword {
        Keyword::ForMirrodin => Some(vec![keyword]),
        // CR 702.89a: Umbra armor (printed as "umbra armor"/"totem armor") is a
        // standalone keyword line MTGJSON does not surface in its `keywords` array,
        // so it must be recovered from the Oracle line here.
        Keyword::TotemArmor => Some(vec![keyword]),
        // CR 702.22: "Bands with other [quality]" carries the quality in Oracle
        // text; MTGJSON's keyword list has no typed payload to preserve it.
        Keyword::BandsWithOther(_) => Some(vec![keyword]),
        // CR 702.14a: the landwalk qualifier is carried inside the printed word
        // ("islandwalk", "desertwalk"), and MTGJSON may report only the generic
        // "Landwalk" parent. The typed qualifier therefore survives solely on
        // the Oracle line, so a standalone landwalk line is recovered here.
        Keyword::Landwalk(_) => Some(vec![keyword]),
        _ => None,
    }
}

// CR 702.181a: "Mobilize N" creates N tapped and attacking Warrior tokens.
fn parse_mobilize_keyword_line(line: &str) -> Option<Keyword> {
    let lower = line.trim().trim_end_matches('.').to_ascii_lowercase();
    let (rest, _) = tag::<_, _, OracleError<'_>>("mobilize ")
        .parse(lower.as_str())
        .ok()?;
    let rest = rest.trim();

    if let Ok((remaining, value)) = nom_primitives::parse_number.parse(rest) {
        if remaining.trim().is_empty() {
            return Some(Keyword::Mobilize(QuantityExpr::Fixed {
                value: value as i32,
            }));
        }
    }

    let (rest, _) = tag::<_, _, OracleError<'_>>("x").parse(rest).ok()?;
    let quantity_text = strip_where_x_is_clause(rest)?;
    parse_cda_quantity(quantity_text).map(Keyword::Mobilize)
}

fn parse_firebending_keyword_line(line: &str) -> Option<Keyword> {
    let lower = line.trim().trim_end_matches('.').to_ascii_lowercase();
    let (rest, _) = tag::<_, _, OracleError<'_>>("firebending ")
        .parse(lower.as_str())
        .ok()?;
    let rest = rest.trim();

    if let Ok((remaining, value)) = nom_primitives::parse_number.parse(rest) {
        if remaining.trim().is_empty() {
            return Some(Keyword::Firebending(QuantityExpr::Fixed {
                value: value as i32,
            }));
        }
    }

    let (rest, _) = tag::<_, _, OracleError<'_>>("x").parse(rest).ok()?;
    let quantity_text = strip_where_x_is_clause(rest)?;
    parse_cda_quantity(quantity_text).map(Keyword::Firebending)
}

// Enchant combinators moved to `parser/oracle_nom/enchant.rs` so the MTGJSON
// `FromStr` path (`types/keywords.rs::parse_enchant_target`) and this Oracle-
// line parser compose against the same atoms.
use super::oracle_nom::enchant::{parse_enchant_controller_suffix, parse_enchant_type_list};

/// CR 303.4a + CR 702.5: Parse the Aura's "Enchant [types]" line into a single
/// `Keyword::Enchant(TargetFilter)`. Multi-type lists ("Enchant creature, land,
/// or planeswalker") produce a `TargetFilter::Or` of typed filters so the Aura
/// can legally target any permanent matching any listed type. Single-type
/// lines are left to the legacy `parse_enchant_target` path — this helper only
/// claims the multi-type union the generic path cannot represent. An optional
/// trailing controller clause ("you control" / "an opponent controls") applies
/// uniformly to every leg.
fn try_parse_multi_type_enchant(line: &str) -> Option<Keyword> {
    let lower = line.trim().trim_end_matches('.').to_ascii_lowercase();

    // `enchant ` + list + optional controller + terminator.
    let (rest, _) = tag::<_, _, OracleError<'_>>("enchant ")
        .parse(lower.as_str())
        .ok()?;
    let (rest, legs) = parse_enchant_type_list(rest).ok()?;
    let (rest, controller) = opt(parse_enchant_controller_suffix).parse(rest).ok()?;
    if !rest.is_empty() {
        return None;
    }

    // Multi-type union only — single-type lines fall through to the legacy
    // FromStr path so Pacifism / Rancor / Enchanted-Evening class cards
    // continue to emit plain `Keyword::Enchant(Typed)` instead of `Or{[Typed]}`.
    if legs.len() < 2 {
        return None;
    }

    let filters: Vec<TargetFilter> = legs
        .into_iter()
        .map(|mut leg| {
            if let Some(ref c) = controller {
                leg = leg.controller(c.clone());
            }
            TargetFilter::Typed(leg)
        })
        .collect();

    Some(Keyword::Enchant(TargetFilter::Or { filters }))
}

/// CR 702.21a: Parse a non-mana ward cost from the em-dash remainder.
/// Handles "pay N life", "discard a card", "sacrifice a permanent/creature/etc."
/// Also handles compound costs like "{2}, Pay 2 life" → Compound([Mana, PayLife]).
fn parse_ward_cost(cost_text: &str) -> Option<Keyword> {
    let lower = cost_text.trim().trim_end_matches('.').to_lowercase();

    // CR 702.21a + CR 205.2a: a discard cost's noun phrase can itself be a
    // comma-separated card-type list ("an enchantment, instant, or sorcery
    // card"), so a discard-led ward cost is read whole by the discard grammar
    // before the compound splitter sees its commas. A discard-led cost the
    // grammar does not fully consume fails closed (never the mana fallback).
    if let Ok((_, cost)) = parse_discard_ward_cost(&lower) {
        return cost.map(Keyword::Ward);
    }

    // CR 702.21a: Detect compound costs — comma-separated sub-costs.
    // Only split on ", " that is NOT inside mana braces {}.
    // Example: "{2}, Pay 2 life" → ["{2}", "Pay 2 life"]
    if lower.contains(", ") {
        let parts = split_outside_braces(&lower);
        if parts.len() > 1 {
            // CR 702.21a + CR 118.3: a ward cost is paid in full or not at all,
            // so every comma-separated leg is part of the one cost; a leg the
            // grammar declines leaves the cost unmodeled — decline rather than
            // re-read the whole text as one leg.
            let legs = parts
                .iter()
                .map(|part| parse_ward_cost_single(part.trim()))
                .collect::<Option<Vec<WardCost>>>()?;
            // CR 702.21a + CR 616.1: only standalone Blight can resume its
            // payment after a counter placement replacement choice.
            if legs.iter().any(|leg| matches!(leg, WardCost::Blight(_))) {
                return None;
            }
            return Some(Keyword::Ward(WardCost::Compound(legs)));
        }
    }

    // Single cost
    let cost = parse_ward_cost_single(&lower)?;
    Some(Keyword::Ward(cost))
}

/// CR 702.21a + CR 122.1 + CR 104.3d: "get N <kind> counter(s)" / "get a/an
/// <kind> counter" — the single grammatical authority for this ward-cost
/// family. Composes the count/article, kind, and singular/plural axes as
/// independent nom combinators (this repo's mandated style) rather than
/// enumerating their product as ad-hoc string dispatch.
fn parse_get_player_counters_ward_cost(input: &str) -> OracleResult<'_, WardCost> {
    all_consuming(|i| {
        let (rest, _) = tag::<_, _, OracleError<'_>>("get ").parse(i)?;
        let (rest, count) = alt((
            nom_primitives::parse_number,
            value(1u32, nom_primitives::parse_article),
        ))
        .parse(rest)?;
        let (rest, _) = space0.parse(rest)?;
        let (rest, counter_kind) = nom_primitives::parse_player_counter_kind.parse(rest)?;
        let (rest, _) = tag(" counter").parse(rest)?;
        let (rest, _) = opt(tag("s")).parse(rest)?;
        Ok((
            rest,
            WardCost::GetPlayerCounters {
                counter_kind,
                count,
            },
        ))
    })
    .parse(input)
}

/// CR 702.21a + CR 701.9a + CR 701.9b: a discard ward cost ("discard a card",
/// "discard a card at random", "discard an enchantment, instant, or sorcery
/// card"), read whole by the shared hand-discard cost grammar.
///
/// Three outcomes:
/// - `Err`: the text does not start with the discard verb, so it is not a
///   discard leg.
/// - `Ok((_, None))`: discard-led but unmodeled (bare verb, inflected verb,
///   unreadable or unsupported body). The caller declines the whole cost.
/// - `Ok((_, Some(cost)))`: modeled.
///
/// The verb is recognized independently of its body and carries no trailing
/// word boundary: "discards a card" and "discarded" are claimed here (and
/// declined) rather than leaving the discard grammar. Only whitespace followed
/// by a fully consumed body can model a cost.
fn parse_discard_ward_cost(lower: &str) -> OracleResult<'_, Option<WardCost>> {
    let (rest, _) = tag::<_, _, OracleError<'_>>("discard").parse(lower)?;
    let (rest, body) = opt(preceded(
        space1::<_, OracleError<'_>>,
        nom::combinator::rest,
    ))
    .parse(rest)?;
    Ok((
        rest,
        body.and_then(|body| ward_discard_from_ability_cost(parse_discard_cost_body(lower, body))),
    ))
}

/// CR 702.21a: project a parsed hand-discard `AbilityCost` onto the ward cost
/// shape. Ward discards are always paid from the payer's hand with a printed,
/// fixed, positive count; anything else (an unmodeled typed random discard, the
/// "discard this card" self-scope, a dynamic count such as "your hand") is
/// unmodeled and yields `None`.
fn ward_discard_from_ability_cost(cost: Option<AbilityCost>) -> Option<WardCost> {
    let Some(AbilityCost::Discard {
        count: QuantityExpr::Fixed { value },
        filter,
        selection,
        self_scope: DiscardSelfScope::FromHand,
    }) = cost
    else {
        return None;
    };
    let count = u32::try_from(value).ok().filter(|n| *n > 0)?;
    Some(WardCost::Discard {
        count,
        filter,
        selection,
    })
}

/// CR 702.21a: a ward leg is a mana cost only when written wholly in mana symbols.
fn parse_ward_mana_leg(text: &str) -> Option<ManaCost> {
    let upper = text.trim().to_ascii_uppercase();
    let parsed = all_consuming(nom_primitives::parse_mana_cost).parse(&upper);
    parsed.ok().map(|(_, cost)| cost)
}

/// Parse a single ward cost component (not compound).
fn parse_ward_cost_single(lower: &str) -> Option<WardCost> {
    // CR 702.21a + CR 701.68a: Auntie Ool's Ward uses the same fixed Blight cost
    // grammar as a spell cost. An unrecognized Blight leg remains unsupported.
    if parse_blight_head(lower).is_ok() {
        return match parse_single_cost(lower) {
            AbilityCost::Blight {
                count: BlightCount::Fixed(count),
            } => Some(WardCost::Blight(count)),
            AbilityCost::Blight {
                count: BlightCount::AnnouncedX { .. },
            }
            | AbilityCost::Composite { .. }
            | AbilityCost::Mana { .. }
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
            | AbilityCost::Reveal { .. }
            | AbilityCost::Behold { .. }
            | AbilityCost::OneOf { .. }
            | AbilityCost::Waterbend { .. }
            | AbilityCost::NinjutsuFamily { .. }
            | AbilityCost::EffectCost { .. }
            | AbilityCost::PerCounter { .. }
            | AbilityCost::KeywordCostOfCastSpell { .. }
            | AbilityCost::GetPlayerCounters { .. }
            | AbilityCost::Unimplemented { .. } => None,
        };
    }

    // CR 702.21a + CR 608.2h + CR 113.7a: Ward's life cost reads the source's
    // current power on resolution, or its last known information if it left its
    // expected public zone.
    if all_consuming(preceded(
        tag::<_, _, OracleError<'_>>("pay life equal to "),
        alt((tag("this creature's power"), tag("~'s power"))),
    ))
    .parse(lower)
    .is_ok()
    {
        return Some(WardCost::PayLifeEqualToPower);
    }

    // "pay N life"
    if let Ok((rest, _)) = tag::<_, _, OracleError<'_>>("pay ").parse(lower) {
        if let Some(life_str) = rest.strip_suffix(" life") {
            if let Ok(n) = life_str.trim().parse::<i32>() {
                return Some(WardCost::PayLife(n));
            }
        }
    }

    // "discard a card" / "discard two cards" etc. A discard leg the grammar does
    // not fully consume declines (`None`) instead of reaching the mana fallback.
    if let Ok((_, cost)) = parse_discard_ward_cost(lower) {
        return cost;
    }

    // "sacrifice [N] permanent(s)/creature(s)/etc." — extract count and filter
    if let Ok((rest, _)) = tag::<_, _, OracleError<'_>>("sacrifice ").parse(lower) {
        let (count, after_count) = nom_primitives::parse_number
            .parse(rest)
            .map(|(rem, n)| (n, rem.trim_start()))
            .unwrap_or((
                1,
                rest.strip_prefix("a ")
                    .or(rest.strip_prefix("an "))
                    .unwrap_or(rest),
            ));
        let (filter, rest) = parse_type_phrase_folding(after_count);
        // CR 702.21a: unread qualifier text would make the cost cheaper than printed; decline.
        if !rest.trim().is_empty() {
            return None;
        }
        return Some(WardCost::Sacrifice { count, filter });
    }

    // CR 702.21a + CR 701.67: "waterbend {N}" — ward cost paid via waterbend mechanic.
    if let Ok((rest, _)) = tag::<_, _, OracleError<'_>>("waterbend").parse(lower) {
        return parse_ward_mana_leg(rest).map(WardCost::Waterbend);
    }

    // CR 702.21a + CR 122.1 + CR 104.3d: "get N <kind> counter(s)" — a
    // player-counter ward cost (The Serpent Society: "Ward—Get five poison
    // counters.").
    //
    // One grammatical authority over the count/article, kind, and
    // singular/plural axes — composed nom combinators, not string-suffix
    // dispatch — so this parser family has a single production to extend
    // rather than ad-hoc per-branch string handling.
    if tag::<_, _, OracleError<'_>>("get ").parse(lower).is_ok() {
        return match parse_get_player_counters_ward_cost(lower) {
            Ok((_, cost)) => Some(cost),
            // CR 702.21a: recognized as counter-shaped ("get ...") but the
            // count, kind, or "counter(s)" tail didn't parse in full — fail
            // closed.
            Err(_) => None,
        };
    }

    parse_ward_mana_leg(lower).map(WardCost::Mana)
}

/// Split a string on ", " but only when the comma is outside mana braces {}.
fn split_outside_braces(text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0u32;
    let mut start = 0;
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'{' => depth += 1,
            b'}' => depth = depth.saturating_sub(1),
            b',' if depth == 0 => {
                parts.push(text[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    parts.push(text[start..].trim());
    parts
}

/// CR 702.34a: Parse a flashback cost following the em-dash separator.
/// Handles every shape the Oracle prints after `Flashback—`:
///   - Pure mana                     (degenerate: `Flashback—{2}{R}` is rare; standard "Flashback {cost}" goes through FromStr)
///   - Single non-mana cost          ("tap N untapped white creatures you control", "sacrifice a creature")
///   - Compound (mana + non-mana)    ("{1}{U}, Pay 3 life", "{R}{R}, Discard X cards")
///   - Compound (multiple non-mana)  (none in current data, but composes naturally)
///
/// Delegates to `parse_oracle_cost`, which already splits comma-separated parts into
/// `AbilityCost::Composite`. Dispatches into `FlashbackCost::Mana` only when the result
/// is a single `Mana` sub-cost; otherwise wraps the whole `AbilityCost` in `NonMana`,
/// letting the runtime split (see `split_flashback_cost` in casting.rs) extract the
/// mana sub-cost from a Composite for normal mana payment while routing the residual
/// non-mana sub-costs through `pay_additional_cost`.
fn parse_flashback_cost(cost_text: &str) -> Option<FlashbackCost> {
    let trimmed = cost_text.trim().trim_end_matches('.').trim_end_matches(')');
    // Strip reminder text in parentheses: take everything before the first " (".
    let clean = opt(take_until::<_, _, OracleError<'_>>(" ("))
        .parse(trimmed)
        .map(|(_, before)| before.unwrap_or(trimmed))
        .unwrap_or(trimmed)
        .trim();
    if clean.is_empty() {
        return None;
    }
    let cost = super::oracle_cost::parse_oracle_cost(clean);
    match cost {
        AbilityCost::Mana { cost: mana_cost } => Some(FlashbackCost::Mana(mana_cost)),
        // Filter out parse failures: parse_oracle_cost returns AbilityCost::Unimplemented
        // for unrecognized text. Don't manufacture a meaningless flashback ability.
        AbilityCost::Unimplemented { .. } => None,
        other => Some(FlashbackCost::NonMana(other)),
    }
}

/// CR 702.29a: Parse a cycling cost that appears after the em-dash
/// (e.g., "cycling—pay 2 life" → `CyclingCost::NonMana(PayLife { life: 2 })`).
///
/// Mirrors `parse_flashback_cost` exactly: delegates to `parse_oracle_cost`
/// so compound comma-separated costs compose into `AbilityCost::Composite`,
/// which the synthesis in `database::synthesis::synthesize_cycling` splices
/// alongside the mandatory "discard this card" sub-cost.
/// CR 702.27a: Parse a buyback cost following the em-dash separator
/// (e.g., "buyback—sacrifice a land" on Constant Mists). Mirrors
/// `parse_flashback_cost`: delegates to `parse_oracle_cost` so comma-separated
/// parts compose into `AbilityCost::Composite`, and wraps the result in
/// `BuybackCost::Mana` when it's a pure mana cost or `BuybackCost::NonMana`
/// otherwise.
fn parse_buyback_cost(cost_text: &str) -> Option<BuybackCost> {
    let trimmed = cost_text.trim().trim_end_matches('.').trim_end_matches(')');
    let clean = opt(take_until::<_, _, OracleError<'_>>(" ("))
        .parse(trimmed)
        .map(|(_, before)| before.unwrap_or(trimmed))
        .unwrap_or(trimmed)
        .trim();
    if clean.is_empty() {
        return None;
    }
    let cost = super::oracle_cost::parse_oracle_cost(clean);
    match cost {
        AbilityCost::Mana { cost: mana_cost } => Some(BuybackCost::Mana(mana_cost)),
        AbilityCost::Unimplemented { .. } => None,
        other => Some(BuybackCost::NonMana(other)),
    }
}

/// CR 702.74a: Parse an evoke cost following the em-dash separator
/// (e.g., "evoke—exile a white card from your hand" on Solitude). Mirrors
/// `parse_flashback_cost` / `parse_buyback_cost`: delegates to
/// `parse_oracle_cost` so comma-separated parts compose into
/// `AbilityCost::Composite`, and wraps the result in `EvokeCost::Mana` when
/// it's a pure mana cost or `EvokeCost::NonMana` otherwise.
fn parse_evoke_cost(cost_text: &str) -> Option<crate::types::keywords::EvokeCost> {
    use crate::types::keywords::EvokeCost;
    let trimmed = cost_text.trim().trim_end_matches('.').trim_end_matches(')');
    let clean = opt(take_until::<_, _, OracleError<'_>>(" ("))
        .parse(trimmed)
        .map(|(_, before)| before.unwrap_or(trimmed))
        .unwrap_or(trimmed)
        .trim();
    if clean.is_empty() {
        return None;
    }
    let cost = super::oracle_cost::parse_oracle_cost(clean);
    match cost {
        AbilityCost::Mana { cost: mana_cost } => Some(EvokeCost::Mana(mana_cost)),
        AbilityCost::Unimplemented { .. } => None,
        other => Some(EvokeCost::NonMana(other)),
    }
}

/// CR 702.103a + CR 118.9: Parse a bestow cost following the em-dash separator.
/// Classic Theros bestow ("Bestow {3}{G}{G}") is a pure mana cost delivered via
/// MTGJSON's keywords array (the `FromStr` path). The em-dash form carries a
/// compound cost — "Bestow—{R}, Collect evidence 6." on Detective's Phoenix —
/// where the mana sub-cost is paid normally and the residual non-mana sub-cost
/// (Collect evidence) is paid via `pay_additional_cost`. Mirrors
/// `parse_flashback_cost` / `parse_evoke_cost`: delegates to `parse_oracle_cost`
/// so comma-separated parts compose into `AbilityCost::Composite`, and wraps the
/// result in `BestowCost::Mana` when it's a pure mana cost or `BestowCost::NonMana`
/// otherwise (the runtime split via `split_bestow_cost_components` extracts the
/// mana sub-cost from a Composite for normal payment).
fn parse_bestow_cost(cost_text: &str) -> Option<crate::types::keywords::BestowCost> {
    use crate::types::keywords::BestowCost;
    let trimmed = cost_text.trim().trim_end_matches('.').trim_end_matches(')');
    let clean = opt(take_until::<_, _, OracleError<'_>>(" ("))
        .parse(trimmed)
        .map(|(_, before)| before.unwrap_or(trimmed))
        .unwrap_or(trimmed)
        .trim();
    if clean.is_empty() {
        return None;
    }
    let cost = super::oracle_cost::parse_oracle_cost(clean);
    match cost {
        AbilityCost::Mana { cost: mana_cost } => Some(BestowCost::Mana(mana_cost)),
        AbilityCost::Unimplemented { .. } => None,
        other => Some(BestowCost::NonMana(other)),
    }
}

/// CR 702.152a + CR 118.9: Parse a blitz cost following the em-dash separator.
/// The Streets of New Capenna cycle prints a pure mana cost ("Blitz {1}{R}" on
/// Caldaia Guardian), which arrives via MTGJSON's keywords array (the `FromStr`
/// path). The em-dash form carries a compound cost — "Blitz—{2}{R}{R}, Discard a
/// card." (Sabin, Master Monk) and "Blitz—{2}{B}{B}, Pay 2 life." (Tenacious
/// Underdog) — where the mana sub-cost is paid normally (CR 601.2g) and the
/// residual non-mana sub-cost is paid via `pay_additional_cost` (CR 601.2h).
/// Mirrors `parse_bestow_cost` / `parse_flashback_cost`: delegates to
/// `parse_oracle_cost` so comma-separated parts compose into
/// `AbilityCost::Composite`, and wraps the result in `BlitzCost::Mana` when it's
/// a pure mana cost or `BlitzCost::NonMana` otherwise (the runtime split via
/// `split_blitz_cost_components` extracts the mana sub-cost for normal payment).
fn parse_blitz_cost(cost_text: &str) -> Option<crate::types::keywords::BlitzCost> {
    use crate::types::keywords::BlitzCost;
    let trimmed = cost_text.trim().trim_end_matches('.').trim_end_matches(')');
    let clean = opt(take_until::<_, _, OracleError<'_>>(" ("))
        .parse(trimmed)
        .map(|(_, before)| before.unwrap_or(trimmed))
        .unwrap_or(trimmed)
        .trim();
    if clean.is_empty() {
        return None;
    }
    match super::oracle_cost::parse_oracle_cost(clean) {
        AbilityCost::Mana { cost: mana_cost } => Some(BlitzCost::Mana(mana_cost)),
        AbilityCost::Unimplemented { .. } => None,
        other => Some(BlitzCost::NonMana(other)),
    }
}

/// CR 702.37a + CR 702.37e: Parse a morph cost following the em-dash separator
/// (e.g., "morph—return two islands you control to their owner's hand" on Fathom Seer).
/// Mirrors `parse_echo_cost`: delegates to `parse_oracle_cost` so comma-separated
/// parts compose into `AbilityCost::Composite`, and wraps the result in `MorphCost::Mana`
/// when it's a pure mana cost or `MorphCost::NonMana` otherwise.
fn parse_morph_cost(cost_text: &str) -> Option<crate::types::keywords::MorphCost> {
    use crate::types::keywords::MorphCost;
    let trimmed = cost_text.trim().trim_end_matches('.').trim_end_matches(')');
    let clean = opt(take_until::<_, _, OracleError<'_>>(" ("))
        .parse(trimmed)
        .map(|(_, before)| before.unwrap_or(trimmed))
        .unwrap_or(trimmed)
        .trim();
    if clean.is_empty() {
        return None;
    }
    let cost = super::oracle_cost::parse_oracle_cost(clean);
    if !crate::types::keywords::is_ability_cost_supported_for_morph(&cost) {
        return None;
    }
    match cost {
        AbilityCost::Mana { cost: mana_cost } => Some(MorphCost::Mana(mana_cost)),
        other => Some(MorphCost::NonMana(other)),
    }
}

/// CR 702.30a: Parse an echo cost following the em-dash separator
/// (e.g., "echo—discard a card" on Rakdos Headliner / Deepcavern Imp).
/// Mirrors `parse_evoke_cost`: delegates to `parse_oracle_cost` so
/// comma-separated parts compose into `AbilityCost::Composite`, and wraps the
/// result in `EchoCost::Mana` when it's a pure mana cost or `EchoCost::NonMana`
/// otherwise.
fn parse_echo_cost(cost_text: &str) -> Option<crate::types::keywords::EchoCost> {
    use crate::types::keywords::EchoCost;
    let trimmed = cost_text.trim().trim_end_matches('.').trim_end_matches(')');
    let clean = opt(take_until::<_, _, OracleError<'_>>(" ("))
        .parse(trimmed)
        .map(|(_, before)| before.unwrap_or(trimmed))
        .unwrap_or(trimmed)
        .trim();
    if clean.is_empty() {
        return None;
    }
    let cost = super::oracle_cost::parse_oracle_cost(clean);
    match cost {
        AbilityCost::Mana { cost: mana_cost } => Some(EchoCost::Mana(mana_cost)),
        AbilityCost::Unimplemented { .. } => None,
        other => Some(EchoCost::NonMana(other)),
    }
}

fn ability_cost_contains_one_of(cost: &AbilityCost) -> bool {
    match cost {
        AbilityCost::OneOf { .. } => true,
        AbilityCost::Composite { costs, .. } => costs.iter().any(ability_cost_contains_one_of),
        _ => false,
    }
}

/// CR 702.42a: Parse an Entwine em-dash cost ("entwine—sacrifice two lands" or
/// "entwine {2}{G}"). Mirrors `parse_echo_cost`: reminder-strip, delegate to
/// `parse_oracle_cost`, wrap a single `Mana` cost in `Mana`, anything
/// composite/non-mana in `NonMana`, and reject `Unimplemented` and unsupported `OneOf` choices.
fn parse_entwine_cost(cost_text: &str) -> Option<EntwineCost> {
    let trimmed = cost_text.trim().trim_end_matches('.').trim_end_matches(')');
    let clean = opt(take_until::<_, _, OracleError<'_>>(" ("))
        .parse(trimmed)
        .map(|(_, before)| before.unwrap_or(trimmed))
        .unwrap_or(trimmed)
        .trim();
    if clean.is_empty() {
        return None;
    }
    let cost = super::oracle_cost::parse_oracle_cost(clean);
    match cost {
        AbilityCost::Mana { cost: mana_cost } => Some(EntwineCost::Mana(mana_cost)),
        AbilityCost::Unimplemented { .. } => None,
        other if ability_cost_is_fully_typed(&other) && !ability_cost_contains_one_of(&other) => {
            Some(EntwineCost::NonMana(other))
        }
        _ => None,
    }
}

fn parse_cycling_cost(cost_text: &str) -> Option<CyclingCost> {
    let trimmed = cost_text.trim().trim_end_matches('.').trim_end_matches(')');
    // Strip reminder text in parentheses: take everything before the first " (".
    let clean = opt(take_until::<_, _, OracleError<'_>>(" ("))
        .parse(trimmed)
        .map(|(_, before)| before.unwrap_or(trimmed))
        .unwrap_or(trimmed)
        .trim();
    if clean.is_empty() {
        return None;
    }
    let cost = super::oracle_cost::parse_oracle_cost(clean);
    match cost {
        AbilityCost::Mana { cost: mana_cost } => Some(CyclingCost::Mana(mana_cost)),
        AbilityCost::Unimplemented { .. } => None,
        other => Some(CyclingCost::NonMana(other)),
    }
}

/// CR 702.128a + CR 602.1a: Parse an Embalm em-dash cost ("embalm—{2}{W}{W},
/// discard a card" → `EmbalmCost::NonMana(Composite[..])`). Mirrors
/// `parse_cycling_cost`: reminder-strip, delegate to `parse_oracle_cost`, wrap a
/// single `Mana` cost in `Mana`, anything composite/non-mana in `NonMana`, and
/// reject `Unimplemented`.
fn parse_embalm_cost(cost_text: &str) -> Option<EmbalmCost> {
    let trimmed = cost_text.trim().trim_end_matches('.').trim_end_matches(')');
    let clean = opt(take_until::<_, _, OracleError<'_>>(" ("))
        .parse(trimmed)
        .map(|(_, before)| before.unwrap_or(trimmed))
        .unwrap_or(trimmed)
        .trim();
    if clean.is_empty() {
        return None;
    }
    match super::oracle_cost::parse_oracle_cost(clean) {
        AbilityCost::Mana { cost: mana_cost } => Some(EmbalmCost::Mana(mana_cost)),
        AbilityCost::Unimplemented { .. } => None,
        other => Some(EmbalmCost::NonMana(other)),
    }
}

/// CR 702.129a + CR 602.1a: Parse an Eternalize em-dash cost
/// ("eternalize—{3}{U}{U}, discard a card" → `EternalizeCost::NonMana(..)`,
/// Champion of Wits family). Mirrors `parse_embalm_cost`/`parse_cycling_cost`.
fn parse_eternalize_cost(cost_text: &str) -> Option<EternalizeCost> {
    let trimmed = cost_text.trim().trim_end_matches('.').trim_end_matches(')');
    let clean = opt(take_until::<_, _, OracleError<'_>>(" ("))
        .parse(trimmed)
        .map(|(_, before)| before.unwrap_or(trimmed))
        .unwrap_or(trimmed)
        .trim();
    if clean.is_empty() {
        return None;
    }
    match super::oracle_cost::parse_oracle_cost(clean) {
        AbilityCost::Mana { cost: mana_cost } => Some(EternalizeCost::Mana(mana_cost)),
        AbilityCost::Unimplemented { .. } => None,
        other => Some(EternalizeCost::NonMana(other)),
    }
}

fn parse_bloodthirst_keyword_line(line: &str) -> Option<Keyword> {
    let lower = line.to_ascii_lowercase();
    let stripped = strip_reminder_text(&lower);
    let text = stripped.trim().trim_end_matches('.');
    let (rest, _) = tag::<_, _, OracleError<'_>>("bloodthirst ")
        .parse(text)
        .ok()?;
    let value_text = rest.trim();
    if value_text == "x" {
        return Some(Keyword::Bloodthirst(BloodthirstValue::X));
    }
    let (rem, n) = nom_primitives::parse_number.parse(value_text).ok()?;
    if rem.is_empty() {
        Some(Keyword::Bloodthirst(BloodthirstValue::Fixed(n)))
    } else {
        None
    }
}

/// CR 702.48a: Offering — "<Subtype> offering (reminder text)". The leading word
/// is the creature/permanent type a player may sacrifice to cast this spell for
/// its alternative cost (e.g. "Goblin offering", "Artifact offering"). MTGJSON
/// sends only the bare "Offering" keyword name with no quality, so without this
/// the line carrying the quality is never turned into `Keyword::Offering(quality)`
/// and the cast path (which keys on that quality) is unreachable.
fn parse_offering_keyword_line(line: &str) -> Option<Keyword> {
    let stripped = strip_reminder_text(line);
    let text = stripped.trim().trim_end_matches('.').trim();
    // Input is lowercased; the whole line must be "<single word> offering".
    let (_, (quality, _)) = all_consuming((alpha1, tag::<_, _, OracleError<'_>>(" offering")))
        .parse(text)
        .ok()?;
    // Canonicalize to subtype casing ("goblin" -> "Goblin") so the runtime cost
    // path (`effective_offering_quality`) matches the printed subtype.
    let mut chars = quality.chars();
    let capitalized = chars.next()?.to_ascii_uppercase().to_string() + chars.as_str();
    Some(Keyword::Offering(capitalized))
}

fn craft_materials_from_filter(filter: TargetFilter) -> Option<TargetFilter> {
    match filter {
        TargetFilter::Typed(typed) => Some(craft_materials_from_typed_filter(typed)),
        TargetFilter::Or { filters } => Some(TargetFilter::Or {
            filters: filters
                .into_iter()
                .map(craft_materials_from_filter)
                .collect::<Option<Vec<_>>>()?,
        }),
        _ => None,
    }
}

fn craft_materials_any() -> TargetFilter {
    craft_materials_from_typed_filter(TypedFilter::default())
}

/// CR 702.167a/b: Parse a "craft with [materials] [cost]" Oracle line into a
/// `Keyword::Craft`. Craft owns the count prefix and the CR 702.167b dual-zone
/// lowering; the material class itself delegates to the shared type-phrase
/// parser so colors, type disjunctions, and subtypes stay on the project-wide
/// target-filter grammar instead of a Craft-only tag list.
fn parse_craft_keyword_line(text: &str) -> Option<(Keyword, &str)> {
    let (rest, _) = tag::<_, _, OracleError<'_>>("craft with ")
        .parse(text)
        .ok()?;
    let (rest, (materials, count)) = parse_craft_materials(rest)?;
    let (cost, remainder) = parse_leading_mana_cost(rest.trim())?;
    Some((
        Keyword::Craft {
            cost,
            materials,
            count,
        },
        remainder,
    ))
}

/// CR 702.167b: Parse the materials clause of a craft line into
/// `(filter, count, remainder)`. The remainder is the trailing mana-cost text.
fn parse_craft_materials(input: &str) -> Option<(&str, (TargetFilter, CostObjectCount))> {
    let (cost_text, materials_text) = take_until::<_, _, OracleError<'_>>("{").parse(input).ok()?;
    let materials_text = materials_text.trim();
    if parse_craft_unmodeled_material_clause(materials_text).is_ok() {
        return None;
    }
    let (materials_text, count) = parse_craft_material_count(materials_text)?;
    let materials_text = materials_text.trim();
    let materials = if materials_text.is_empty() {
        craft_materials_any()
    } else if parse_craft_relative_material_clause(materials_text).is_ok()
        || take_until::<_, _, OracleError<'_>>(",")
            .parse(materials_text)
            .is_ok()
    {
        return None;
    } else {
        let (filter, rest) = parse_type_phrase_folding(materials_text);
        if !rest.trim().is_empty() {
            return None;
        }
        craft_materials_from_filter(filter)?
    };
    Some((cost_text, (materials, count)))
}

fn parse_craft_relative_material_clause(input: &str) -> nom::IResult<&str, (), OracleError<'_>> {
    let (rest, _) = tag("that").parse(input)?;
    let (rest, _) = alt((value((), space1), value((), eof))).parse(rest)?;
    Ok((rest, ()))
}

fn parse_craft_unmodeled_material_clause(input: &str) -> nom::IResult<&str, (), OracleError<'_>> {
    alt((
        parse_craft_relative_material_clause,
        value(
            (),
            (
                nom_primitives::parse_number,
                space1,
                parse_craft_relative_material_clause,
            ),
        ),
    ))
    .parse(input)
}

fn parse_craft_material_count(input: &str) -> Option<(&str, CostObjectCount)> {
    if input == "one or more" {
        return Some(("", CostObjectCount::at_least(1)));
    }
    if let Ok((rest, _)) = tag::<_, _, OracleError<'_>>("one or more ").parse(input) {
        return Some((rest, CostObjectCount::at_least(1)));
    }
    if let Ok((rest, count)) = nom_primitives::parse_number.parse(input) {
        if rest == " or more" {
            return Some(("", CostObjectCount::at_least(count)));
        }
        if let Ok((rest, _)) = tag::<_, _, OracleError<'_>>(" or more ").parse(rest) {
            return Some((rest, CostObjectCount::at_least(count)));
        }
        if let Ok((rest, _)) = space1::<_, OracleError<'_>>.parse(rest) {
            return Some((rest, CostObjectCount::exactly(count)));
        }
    }
    Some((input, CostObjectCount::exactly(1)))
}

/// CR 702.18a / 702.11a: the CR keyword that a descriptive "can't be the target
/// [of ...]" prohibition corresponds to. These phrasings ARE Shroud / Hexproof
/// (CR 702.18a: "Shroud" means "can't be the target of spells or abilities";
/// CR 702.11a: Hexproof restricts only opponents' spells/abilities), so callers
/// map them onto the existing keyword targeting checks rather than a bespoke rule
/// static, getting the correct controller scope for free.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CantBeTargetedScope {
    /// CR 702.18a: blanket — can't be targeted by ANY player (Shroud).
    AnyPlayer,
    /// CR 702.11a: only spells/abilities an opponent controls (Hexproof).
    OpponentsOnly,
}

/// How a "can't be the target[ed]" prohibition's source qualifier reads.
#[derive(Debug, Clone)]
enum CantBeTargetedShape {
    /// The prohibition covers every spell and ability, optionally limited to those
    /// an opponent controls.
    Supported(CantBeTargetedScope),
    /// The prohibition names one source quality `StaticMode::CantBeTargeted::by`
    /// can carry ("of abilities from artifact sources", Artifact Ward).
    SourceQuality(TargetFilter),
    /// The prohibition carries any other source qualifier ("of spells", "of
    /// abilities", "of black or red spells your opponents control"). Modeling it
    /// would over-block (CR 115.1a spells vs. CR 115.1c activated abilities); the
    /// caller must decline instead.
    SourceQualified,
}

/// A targeting prohibition as the static routes read it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum TargetingProhibition {
    /// The finished `StaticMode::CantBeTargeted`.
    Modeled(Box<StaticMode>),
    /// A qualifier the engine cannot model; the caller must build a gap.
    Unmodeled,
}

/// CR 109.5: "your opponents control" anchors to the controller of the prohibited
/// spell, ability or source.
fn parse_opponents_control(input: &str) -> OracleResult<'_, Option<ControllerRef>> {
    opt(value(
        ControllerRef::Opponent,
        alt((
            tag(" your opponents control"),
            tag(" an opponent controls"),
            tag(" opponents control"),
        )),
    ))
    .parse(input)
}

/// CR 115.1 + CR 113.7: "abilities from <quality> sources" (Species 8472) or
/// "<quality> spells or abilities from <quality> sources" (Gaea's Revenge), each leg
/// optionally "your opponents control" (Thrun, Breaker of Silence), as the
/// `StaticMode::CantBeTargeted::by` filter. Both legs must name the same quality and
/// the same controllers, and the phrase must end the text, so nothing is dropped.
fn parse_targeting_source_quality(input: &str) -> OracleResult<'_, TargetFilter> {
    fn quality(i: &str) -> OracleResult<'_, TypedFilter> {
        alt((
            map(preceded(tag("non"), nom_primitives::parse_color), |color| {
                TypedFilter::default().properties(vec![FilterProp::NotColor { color }])
            }),
            map(nom_primitives::parse_color, |color| {
                TypedFilter::default().properties(vec![FilterProp::HasColor { color }])
            }),
            map(parse_type_filter_word, TypedFilter::new),
        ))
        .parse(i)
    }
    fn spell_leg(i: &str) -> OracleResult<'_, TypedFilter> {
        map(
            (quality, preceded(tag(" spells"), parse_opponents_control)),
            |(quality, controller)| TypedFilter {
                controller,
                ..quality
            },
        )
        .parse(i)
    }
    fn source_leg(i: &str) -> OracleResult<'_, TypedFilter> {
        map(
            (
                preceded(tag("abilities from "), quality),
                preceded(tag(" sources"), parse_opponents_control),
            ),
            |(quality, controller)| TypedFilter {
                controller,
                ..quality
            },
        )
        .parse(i)
    }
    verify(
        terminated(
            alt((
                map(source_leg, |sources| TargetFilter::And {
                    filters: vec![
                        TargetFilter::StackAbility {
                            controller: None,
                            tag: None,
                            kind: None,
                        },
                        TargetFilter::Typed(sources),
                    ],
                }),
                map_opt(
                    (spell_leg, preceded(tag(" or "), source_leg)),
                    |(spells, sources)| (spells == sources).then_some(TargetFilter::Typed(sources)),
                ),
            )),
            (opt(tag(".")), eof),
        ),
        |by: &TargetFilter| targeting_source_quality(by).is_some(),
    )
    .parse(input)
}

/// CR 115.1 + CR 702.18a: parse what follows a targeting-prohibition phrase.
/// The bare form and the unqualified "spells or abilities [your opponents control]"
/// form are `Supported`, a single readable source quality is `SourceQuality`; any
/// other source qualifier is `SourceQualified`.
fn parse_cant_be_targeted_shape(input: &str) -> OracleResult<'_, CantBeTargetedShape> {
    // The clause ends here: end of text, punctuation, or a duration / condition /
    // conjunction that continues the sentence rather than the source phrase.
    fn clause_end(i: &str) -> OracleResult<'_, ()> {
        alt((
            value((), eof),
            value((), peek(alt((tag("."), tag(","), tag(";"), tag(":"))))),
            value(
                (),
                peek(alt((
                    tag(" this turn"),
                    tag(" until "),
                    tag(" as long as "),
                    tag(" unless "),
                    tag(" if "),
                    tag(" and "),
                ))),
            ),
        ))
        .parse(i)
    }
    alt((
        // "... of / by spells or abilities [your opponents control]"
        preceded(
            alt((tag(" of "), tag(" by "))),
            terminated(
                (
                    alt((
                        tag("spells or abilities"),
                        tag("spell or ability"),
                        tag("spells and abilities"),
                    )),
                    parse_opponents_control,
                ),
                clause_end,
            ),
        )
        .map(|(_, opponents)| {
            CantBeTargetedShape::Supported(if opponents.is_some() {
                CantBeTargetedScope::OpponentsOnly
            } else {
                CantBeTargetedScope::AnyPlayer
            })
        }),
        // Bare form: "~ can't be targeted" / "~ can't be the target".
        value(
            CantBeTargetedShape::Supported(CantBeTargetedScope::AnyPlayer),
            clause_end,
        ),
        map(
            preceded(
                alt((tag(" of "), tag(" by "))),
                parse_targeting_source_quality,
            ),
            CantBeTargetedShape::SourceQuality,
        ),
        // Anything else names a source kind or quality.
        value(CantBeTargetedShape::SourceQualified, nom::combinator::rest),
    ))
    .parse(input)
}

fn analyze_cant_be_targeted(predicate_lower: &str) -> Option<CantBeTargetedShape> {
    let (_, _, rest) = nom_primitives::scan_preceded(predicate_lower, |i: &str| {
        // "the target" / "the targets" (plural subject: "creatures you control can't
        // be the targets of ...") / "targeted".
        terminated(
            alt((
                tag("can't be the target"),
                tag("can\u{2019}t be the target"),
                tag("cannot be the target"),
                tag("can't be targeted"),
                tag("can\u{2019}t be targeted"),
                tag("cannot be targeted"),
            )),
            opt(tag("s")),
        )
        .parse(i)
    })?;
    parse_cant_be_targeted_shape(rest)
        .ok()
        .map(|(_, shape)| shape)
}

/// Classify an effect predicate carrying a "can't be the target[ed]" prohibition.
///
/// Returns `None` when no such prohibition is present, or when it names a source
/// kind or quality, so a caller never collapses a qualified restriction into a
/// blanket one. The static routes, which can carry a source quality, read
/// [`static_targeting_prohibition`] instead.
pub(crate) fn classify_cant_be_targeted(predicate_lower: &str) -> Option<CantBeTargetedScope> {
    match analyze_cant_be_targeted(predicate_lower)? {
        CantBeTargetedShape::Supported(scope) => Some(scope),
        CantBeTargetedShape::SourceQuality(_) | CantBeTargetedShape::SourceQualified => None,
    }
}

/// CR 115.1 + CR 702.18a + CR 702.11b: read a static predicate carrying a "can't be
/// the target[ed]" prohibition into its finished mode. `None` when none is present.
/// `who` stays `AllPlayers` beside a source quality: "sources your opponents control"
/// is about the source's controller, which `by` carries.
pub(crate) fn static_targeting_prohibition(predicate_lower: &str) -> Option<TargetingProhibition> {
    let (who, by) = match analyze_cant_be_targeted(predicate_lower)? {
        CantBeTargetedShape::Supported(CantBeTargetedScope::AnyPlayer) => {
            (ProhibitionScope::AllPlayers, None)
        }
        CantBeTargetedShape::Supported(CantBeTargetedScope::OpponentsOnly) => {
            (ProhibitionScope::Opponents, None)
        }
        CantBeTargetedShape::SourceQuality(by) => (ProhibitionScope::AllPlayers, Some(by)),
        CantBeTargetedShape::SourceQualified => return Some(TargetingProhibition::Unmodeled),
    };
    Some(TargetingProhibition::Modeled(Box::new(
        StaticMode::CantBeTargeted { who, by },
    )))
}

/// CR 702.168d + CR 118.7a: Parse a disguise line with a trailing generic
/// reduction. The reduction belongs to the turn-face-up special action, not
/// to casting the creature or its face-down spell.
fn parse_disguise_keyword_line(text: &str) -> Option<Keyword> {
    let stripped = strip_reminder_text(text);
    let upper = stripped.trim().to_ascii_uppercase();
    let (after_for_each, (_, cost, _, amount, _)) = (
        tag::<_, _, OracleError<'_>>("DISGUISE "),
        nom_primitives::parse_mana_cost,
        tag(". THIS COST IS REDUCED BY "),
        nom_primitives::parse_mana_cost,
        tag(" FOR EACH "),
    )
        .parse(upper.as_str())
        .ok()?;
    let ManaCost::Cost {
        generic: amount_per,
        shards,
    } = amount
    else {
        return None;
    };
    if !shards.is_empty() {
        return None;
    }
    let count_text = after_for_each.to_ascii_lowercase();
    let (_, qty) =
        super::oracle_nom::quantity::parse_for_each_clause_ref_complete(&count_text).ok()?;
    Some(Keyword::Disguise(DisguiseCost::Reduced {
        cost,
        reduction: Box::new(CostReduction {
            mode: crate::types::statics::CostModifyMode::Reduce,
            amount_per,
            count: QuantityExpr::Ref { qty },
            condition: None,
        }),
    }))
}

/// Remainder-preserving keyword core — the SINGLE authority for keyword-line
/// parsing. Returns the typed keyword plus the input it did **not** consume.
///
/// Two wrappers sit on top and they differ only in what they do with that
/// remainder:
///   * `parse_granted_keyword_fragment` DISCARDS it (permissive; correct for an
///     embedded grant, where a trailing conditional belongs to the host ability);
///   * `parse_router_keyword_line` REQUIRES it to be an empty/punctuation/
///     reminder/modeled-modifier tail (strict; the only form valid at a
///     whole-line router boundary).
///
/// Returning `""` is a claim of full consumption. A branch must return the real
/// remainder whenever it stops early, or the strict router will silently accept
/// a line it never actually parsed.
///
/// Oracle text uses space-separated format: "protection from red", "ward {2}",
/// "flashback {2}{U}". Converts to the colon format that `FromStr` expects,
/// handling the "from" preposition used by protection keywords.
/// CR 702.82a / CR 702.82c: "Devour [quality] N".
///
/// Plain "Devour N" (CR 702.82a) sacrifices creatures; the qualified form
/// "Devour [quality] N" (CR 702.82c) sacrifices [quality] permanents. The
/// optional type qualifier sits between the keyword name and the count, so the
/// grammar is `"devour " (type_filter " ")? number`. `parse_type_filter_word`
/// errors on a bare number, so `opt` yields `None` for the plain form and the
/// quality defaults to `TypeFilter::Creature` (CR 702.82a). The word emits a
/// canonical-case `Subtype` (e.g. Food), so the synthesized runtime filter's
/// subtype membership test matches the canonical "Food" name. Returns
/// `(keyword, unconsumed)`.
fn parse_devour_keyword_line(text: &str) -> Option<(Keyword, &str)> {
    let (rest, _) = tag::<_, _, OracleError<'_>>("devour ").parse(text).ok()?;
    let (rest, quality) = opt((
        crate::parser::oracle_nom::target::parse_type_filter_word,
        tag::<_, _, OracleError<'_>>(" "),
    ))
    .parse(rest)
    .ok()?;
    let (unconsumed, n) = nom_primitives::parse_number.parse(rest).ok()?;
    Some((
        Keyword::Devour {
            n,
            quality: quality.map_or(TypeFilter::Creature, |(q, _)| q),
        },
        unconsumed,
    ))
}

/// CR 702.56a: Parse one repeatable payment, preserving the enclosing punctuation.
fn parse_replicate_keyword_line(text: &str) -> Option<(Keyword, &str)> {
    let (after_head, _) = tag::<_, _, OracleError<'_>>("replicate").parse(text).ok()?;
    let (body, dash) = alt((
        value(true, (space0, tag::<_, _, OracleError<'_>>("—"), space0)),
        value(false, space1),
    ))
    .parse(after_head)
    .ok()?;
    let (remainder, cost_text) = take_till::<_, _, OracleError<'_>>(|c| c == '.')
        .parse(body)
        .ok()?;
    let cost_text = cost_text.trim_end();
    let uppercase = cost_text.to_ascii_uppercase();
    let cost = if let Ok((_, mana)) =
        all_consuming(nom_primitives::parse_mana_cost).parse(uppercase.as_str())
    {
        ReplicateCost::Mana(mana)
    } else if dash {
        if let Some(amount) = all_consuming(preceded(tag("pay "), parse_fixed_energy_amount))
            .parse(cost_text)
            .ok()
            .and_then(|(_, amount)| ReplicateEnergy::new(amount))
        {
            ReplicateCost::PayEnergy(amount)
        } else {
            peek((
                tag::<_, _, OracleError<'_>>("tap "),
                alt((recognize(nom_primitives::parse_number), tag("another"))),
                preceded(space1, tag("untapped ")),
            ))
            .parse(cost_text)
            .ok()?;
            let AbilityCost::TapCreatures {
                requirement: TapCreaturesRequirement::Count { count: 1 },
                filter,
                ..
            } = parse_single_cost(cost_text)
            else {
                return None;
            };
            ReplicateCost::TapOne(Box::new(filter))
        }
    } else {
        return None;
    };
    Some((Keyword::Replicate(cost), remainder))
}

pub(crate) fn affinity_payload(text: &str) -> Option<&str> {
    terminated(
        tag_no_case::<_, _, OracleError<'_>>("affinity for"),
        alt((space1, eof)),
    )
    .parse(text)
    .ok()
    .map(|(payload, _)| payload)
}

/// Apply the strict Affinity grammar at Oracle sites that otherwise use FromStr.
pub(crate) fn parse_oracle_keyword_from_str(text: &str) -> Option<Keyword> {
    if affinity_payload(text).is_some() {
        return parse_router_keyword_fragment(&text.to_lowercase());
    }
    text.parse().ok()
}

/// CR 702.29e: Split a "[type]cycling …" keyword phrase whose [type] is a
/// combination of card types and/or a supertype — "basic landcycling {1}" (Ash
/// Barrens), "artifact landcycling {2}" (Sojourner's Companion) — into the type
/// words and the text after "cycling". The printed keyword fuses the last type
/// word to "cycling", so the type words are everything before it. `None` when
/// those words are not such a combination; a single-word type ("plainscycling")
/// keeps its own arm.
fn split_typecycling_card_type_phrase(text: &str) -> Option<(&str, &str)> {
    let (_, (type_words, after_cycling)) = split_once_on(text, "cycling").ok()?;
    parse_typecycling_card_type_phrase(type_words).map(|_| (type_words, after_cycling))
}

pub(crate) fn parse_keyword_line_core(text: &str) -> Option<(Keyword, &str)> {
    use crate::types::keywords::PartnerType;

    if matches_keyword_prefix_at_word_boundary(text, "replicate") {
        return parse_replicate_keyword_line(text);
    }

    if let Some(payload) = affinity_payload(text) {
        let (remainder, filter) =
            crate::types::text_grammar::parse_affinity_payload(payload).ok()?;
        return Some((Keyword::Affinity(filter), remainder));
    }

    if let Some(kw) = parse_disguise_keyword_line(text) {
        return Some((kw, ""));
    }

    // CR 702.124i: "Partner—[text]" (Character select, Friends forever).
    // CR 702.124k: "Choose a Background". CR 702.124m: "Doctor's companion".
    // MTGJSON sends Character Select, Friends Forever, and generic Partner all as keyword
    // "Partner"; the Oracle em-dash suffix disambiguates them. Must come BEFORE generic
    // "partner". The REAL nom remainder is returned so strict callers
    // (`parse_router_keyword_fragment`) see trailing prose and decline.
    if let Ok((rest, result)) = alt((
        value(
            Some(Keyword::Partner(PartnerType::CharacterSelect)),
            tag::<_, _, OracleError<'_>>("partner\u{2014}character select"),
        ),
        value(
            Some(Keyword::Partner(PartnerType::FriendsForever)),
            tag("partner\u{2014}friends forever"),
        ),
        value(
            Some(Keyword::Partner(PartnerType::ChooseABackground)),
            tag("choose a background"),
        ),
        value(
            Some(Keyword::Partner(PartnerType::DoctorsCompanion)),
            alt((tag("doctor\u{2019}s companion"), tag("doctor's companion"))),
        ),
        // CR 702.124j: "Partner with [Name]" — handled at the build_oracle_face level
        // via MTGJSON keyword detection. Skip here to avoid producing a duplicate with
        // incorrect casing from the lowered oracle text.
        value(None, tag("partner with ")),
    ))
    .parse(text)
    {
        return result.map(|kw| (kw, rest));
    }

    // CR 702.24: Cumulative upkeep granted via a quoted ability ("[enchanted
    // creature] has \"Cumulative upkeep {1}\"") routes through this shared keyword
    // parser; the top-level keyword-line path calls the dedicated cost-aware
    // parser directly, so delegate to it here too (Mana Chains, Dreams of the
    // Dead, Decomposition).
    if let Some(kw) = super::oracle_special::parse_cumulative_upkeep_keyword(text) {
        return Some((kw, ""));
    }

    if let Some(kw) = parse_bloodthirst_keyword_line(text) {
        return Some((kw, ""));
    }

    // CR 702.82a / CR 702.82c: "Devour [quality] N" — the optional type qualifier
    // precedes the count, so this must run BEFORE the generic numeric-count path,
    // which would capture only N and silently drop the quality (the reported bug).
    if let Some(result) = parse_devour_keyword_line(text) {
        return Some(result);
    }

    // CR 702.119b: "Emerge from [quality] {cost}" replaces ordinary Emerge's
    // creature sacrifice with a permanent matching the parsed quality.
    if tag::<_, _, OracleError<'_>>("emerge from ")
        .parse(text)
        .is_ok()
    {
        return parse_emerge_from_quality_keyword_line(text);
    }

    if let Some(kw) = parse_firebending_keyword_line(text) {
        return Some((kw, ""));
    }

    // CR 702.48a: "<Subtype> offering" — the Oracle line carries the quality the
    // bare "Offering" keyword name lacks.
    if let Some(kw) = parse_offering_keyword_line(text) {
        return Some((kw, ""));
    }

    // CR 702.112a: Renown N — parameterized keyword from Oracle text.
    // MTGJSON's keyword list carries only "Renown"; the Oracle line supplies N.
    if let Ok((_, (_, _, n))) = all_consuming((
        tag::<_, _, OracleError<'_>>("renown"),
        space1,
        nom_primitives::parse_number,
    ))
    .parse(text)
    {
        return Some((Keyword::Renown(n), ""));
    }

    // CR 702.68a: Frenzy N — parameterized keyword from Oracle/reminder/grant text.
    // MTGJSON's keyword list carries only "Frenzy"; the Oracle line supplies N.
    if let Ok((_, (_, _, n))) = all_consuming((
        tag::<_, _, OracleError<'_>>("frenzy"),
        space1,
        nom_primitives::parse_number,
    ))
    .parse(text)
    {
        return Some((Keyword::Frenzy(n), ""));
    }

    // Digital-only Alchemy (no CR entry): "Starting intensity N" — the printed
    // starting value of the card's intensity (a per-card value, not a CR 122
    // counter; the variant's own doc says "initial intensity value"). MTGJSON names the
    // mechanic "Intensity" (AtomicCards `keywords`), which has no
    // `FromStr` arm, so the Oracle line is the ONLY surface that carries N —
    // exactly the Renown/Frenzy shape above. Without this arm the line is not
    // a keyword: all 12 permanent carriers record an `Unimplemented` gap, and on
    // the spell side it either becomes its own failing unit (Mycelic Ballad,
    // Colossal Chorus, Static Discharge, Summitfest) or is swallowed into a
    // parsed ability's `description` (Hymn to the Ages, Legion's Chant, Piece It
    // Together). Ribald Shanty is the measured silent case — 0 gaps, supported,
    // `obj.intensity` never seeded, so `QuantityRef::Intensity { Source }`
    // resolved 0 instead of the printed 2.
    if let Ok((_, (_, _, n))) = all_consuming((
        tag::<_, _, OracleError<'_>>("starting intensity"),
        space1,
        nom_primitives::parse_number,
    ))
    .parse(text)
    {
        return Some((Keyword::StartingIntensity(n), ""));
    }

    // CR 702.167a/b: Craft with [materials] [cost] — the Oracle line carries the
    // materials class and activation cost that the bare "Craft" keyword lacks.
    if let Some(parsed) = parse_craft_keyword_line(text) {
        return Some(parsed);
    }
    if tag::<_, _, OracleError<'_>>("craft with ")
        .parse(text)
        .is_ok()
    {
        return None;
    }

    // Reserve empty colon parameters for kind lookup.
    if split_once_on(text, ":").is_ok_and(|(_, (_, param))| param.trim().is_empty()) {
        return None;
    }
    let direct: Keyword = text.parse().unwrap();
    if !matches!(direct, Keyword::Unknown(_)) {
        return Some((direct, ""));
    }

    // CR 702.29e: "[type]cycling {cost}" whose [type] is a combination of card
    // types and/or a supertype ("basic landcycling", "artifact landcycling").
    // Must be checked before the single-word typecycling guard below.
    if let Some((type_words, after_cycling)) = split_typecycling_card_type_phrase(text) {
        let cost_str = after_cycling.trim();
        if !cost_str.is_empty() {
            // The stored type is title-cased word by word ("Basic Land").
            let type_name = canonicalize_subtype_name(type_words);
            let remainder = mana_cost_remainder(cost_str);
            let cost = &cost_str[..cost_str.len() - remainder.len()];
            let colon_form = format!("typecycling:{type_name}:{cost}");
            let parsed: Keyword = colon_form.parse().unwrap();
            if !matches!(parsed, Keyword::Unknown(_)) {
                return Some((parsed, remainder));
            }
        }
    }

    // CR 702.29a: Cycling with em-dash cost (non-mana or compound cost).
    // "cycling—pay 2 life" (Street Wraith), "cycling—{2}{R}" (if any), or compound.
    // `parse_cycling_cost` delegates to `parse_oracle_cost` so comma-separated parts
    // compose into `AbilityCost::Composite`; synthesis then appends the mandatory
    // "discard this card" sub-cost. Placed before typecycling so the empty-subtype
    // guard never has to consider em-dash forms.
    if let Ok((rest, _)) = tag::<_, _, OracleError<'_>>("cycling\u{2014}").parse(text) {
        if let Some(cyc_cost) = parse_cycling_cost(rest) {
            return Some((Keyword::Cycling(cyc_cost), ""));
        }
    }

    // CR 702.29: Typecycling — "{subtype}cycling {cost}" e.g. "plainscycling {2}"
    // Guard: subtype prefix must be a single word (no spaces) to avoid false positives.
    if let Ok((_, (subtype, after_cycling))) = split_once_on(text, "cycling") {
        if !subtype.is_empty() && !subtype.contains(' ') {
            let cost_str = after_cycling.trim();
            if !cost_str.is_empty() {
                let remainder = mana_cost_remainder(cost_str);
                let cost = &cost_str[..cost_str.len() - remainder.len()];
                let colon_form = format!("typecycling:{subtype}:{cost}");
                let parsed: Keyword = colon_form.parse().unwrap();
                if !matches!(parsed, Keyword::Unknown(_)) {
                    return Some((parsed, remainder));
                }
            }
        }
    }

    // CR 702.21a: Ward with non-mana costs uses em-dash separator (U+2014).
    // "ward—pay N life", "ward—discard a card", "ward—sacrifice a permanent"
    if let Ok((rest, _)) = tag::<_, _, OracleError<'_>>("ward\u{2014}").parse(text) {
        // `parse_ward_cost` consumes the whole `rest` (or rejects it), so nothing
        // is left over on success.
        return parse_ward_cost(rest).map(|kw| (kw, ""));
    }

    // CR 702.34a: Flashback with em-dash cost — covers single non-mana costs
    // ("flashback—tap N untapped white creatures you control"), single mana costs
    // ("flashback—{2}{R}"), and compound costs ("flashback—{1}{U}, Pay 3 life").
    // `parse_flashback_cost` delegates to `parse_oracle_cost`, which composes
    // comma-separated parts into `AbilityCost::Composite` so the runtime split
    // (`split_flashback_cost` in casting.rs) can route mana sub-costs through the
    // mana-payment flow and residual sub-costs through `pay_additional_cost`.
    if let Ok((rest, _)) = tag::<_, _, OracleError<'_>>("flashback\u{2014}").parse(text) {
        if let Some(fb_cost) = parse_flashback_cost(rest) {
            return Some((Keyword::Flashback(fb_cost), ""));
        }
    }

    // CR 702.103a + CR 118.9: Bestow with em-dash cost — covers compound costs
    // such as Detective's Phoenix "Bestow—{R}, Collect evidence 6." Pure-mana
    // bestow ("Bestow {3}{G}{G}") arrives via MTGJSON's keywords array (FromStr
    // path). `parse_bestow_cost` delegates to `parse_oracle_cost`, which composes
    // comma-separated parts into `AbilityCost::Composite` so the runtime split
    // (`split_bestow_cost_components` in casting.rs) can route the mana sub-cost
    // through the mana-payment flow and the residual (Collect evidence) through
    // `pay_additional_cost`.
    if let Ok((rest, _)) = tag::<_, _, OracleError<'_>>("bestow\u{2014}").parse(text) {
        if let Some(bestow_cost) = parse_bestow_cost(rest) {
            return Some((Keyword::Bestow(bestow_cost), ""));
        }
    }

    // CR 702.152a + CR 118.9: Blitz with em-dash cost — compound mana + non-mana
    // ("Blitz—{2}{R}{R}, Discard a card." on Sabin, Master Monk; "Blitz—{2}{B}{B},
    // Pay 2 life." on Tenacious Underdog). Pure-mana blitz ("Blitz {1}{R}" on the
    // SNC cycle) arrives via MTGJSON's keywords array (FromStr path).
    // `parse_blitz_cost` delegates to `parse_oracle_cost`, which composes
    // comma-separated parts into `AbilityCost::Composite` so the runtime split
    // (`split_blitz_cost_components` in casting.rs) routes the mana sub-cost
    // through the mana-payment flow and the residual through `pay_additional_cost`.
    if let Ok((rest, _)) = tag::<_, _, OracleError<'_>>("blitz\u{2014}").parse(text) {
        if let Some(blitz_cost) = parse_blitz_cost(rest) {
            return Some((Keyword::Blitz(blitz_cost), ""));
        }
    }

    // CR 702.27a: Buyback with em-dash cost — non-mana costs like
    // "buyback—sacrifice a land" (Constant Mists). Pure-mana buyback
    // ("Buyback {3}") is handled by the direct `FromStr` path above.
    if let Ok((rest, _)) = tag::<_, _, OracleError<'_>>("buyback\u{2014}").parse(text) {
        if let Some(bb_cost) = parse_buyback_cost(rest) {
            return Some((Keyword::Buyback(bb_cost), ""));
        }
    }

    // CR 702.74a + CR 601.2f-h: Evoke with em-dash cost — covers non-mana
    // alternative costs ("evoke—exile a white card from your hand" on the MH2
    // Incarnations: Solitude, Endurance, Grief, Subtlety, Fury) and the
    // forward-compatible compound shape (mana + non-mana). Pure-mana evoke
    // ("Evoke {3}{U}", original Lorwyn cycle) arrives via MTGJSON's keywords
    // array and is handled by the `FromStr` path above.
    if let Ok((rest, _)) = tag::<_, _, OracleError<'_>>("evoke\u{2014}").parse(text) {
        if let Some(ev_cost) = parse_evoke_cost(rest) {
            return Some((Keyword::Evoke(ev_cost), ""));
        }
    }

    // CR 702.30a: Echo with em-dash cost — non-mana echo ("echo—discard a card"
    // on Rakdos Headliner / Deepcavern Imp). Pure-mana echo ("Echo {R}") arrives
    // via the space-mana fallback below. Placed before that fallback because the
    // generic space-split mangles "echo—discard a card".
    if let Ok((rest, _)) = tag::<_, _, OracleError<'_>>("echo\u{2014}").parse(text) {
        if let Some(echo_cost) = parse_echo_cost(rest) {
            return Some((Keyword::Echo(echo_cost), ""));
        }
    }

    // CR 702.42a: Entwine with em-dash cost — non-mana costs like
    // "entwine—sacrifice two lands" (Solar Tide). Pure-mana entwine
    // ("Entwine {2}{G}") is handled by the direct `FromStr` path above.
    if let Ok((rest, _)) = tag::<_, _, OracleError<'_>>("entwine\u{2014}").parse(text) {
        if let Some(entwine_cost) = parse_entwine_cost(rest) {
            let after_sentence = split_once_on(rest, ".").map_or("", |(_, (_, after))| after);
            return Some((Keyword::Entwine(entwine_cost), after_sentence));
        }
    }

    // CR 702.37a + CR 702.37e: Morph with em-dash cost — covers non-mana
    // morph costs ("morph—return two islands you control to their owner's hand" on Fathom Seer,
    // "morph—discard a card" on Gathan Raiders, "morph—pay 5 life" on Zombie Cutthroat,
    // "morph—reveal a black card in your hand" on Ruthless Ripper).
    if let Ok((rest, _)) = alt((
        tag::<_, _, OracleError<'_>>("morph\u{2014}"),
        tag("morph--"),
        tag("morph — "),
    ))
    .parse(text)
    {
        if let Some(morph_cost) = parse_morph_cost(rest) {
            let after_sentence = split_once_on(rest, ".").map_or("", |(_, (_, after))| after);
            let unconsumed = match &morph_cost {
                crate::types::keywords::MorphCost::NonMana(cost)
                    if !ability_cost_is_fully_typed(cost) =>
                {
                    rest
                }
                _ => after_sentence,
            };
            return Some((Keyword::Morph(morph_cost), unconsumed));
        }
    }

    // CR 702.128a + CR 602.1a: Embalm with em-dash cost — composite mana +
    // non-mana ("embalm—{2}{W}{W}, discard a card"). Pure-mana embalm
    // ("Embalm {3}{W}") arrives via MTGJSON's keywords array (FromStr path).
    // `parse_embalm_cost` delegates to `parse_oracle_cost` so comma-separated
    // parts compose into `AbilityCost::Composite`; synthesis then appends the
    // mandatory self-exile sub-cost.
    if let Ok((rest, _)) = tag::<_, _, OracleError<'_>>("embalm\u{2014}").parse(text) {
        if let Some(embalm_cost) = parse_embalm_cost(rest) {
            return Some((Keyword::Embalm(embalm_cost), ""));
        }
    }

    // CR 702.129a + CR 602.1a: Eternalize with em-dash cost — composite mana +
    // non-mana ("eternalize—{3}{U}{U}, discard a card", Champion of Wits family).
    // Pure-mana eternalize arrives via the FromStr path above.
    if let Ok((rest, _)) = tag::<_, _, OracleError<'_>>("eternalize\u{2014}").parse(text) {
        if let Some(eternalize_cost) = parse_eternalize_cost(rest) {
            return Some((Keyword::Eternalize(eternalize_cost), ""));
        }
    }

    // CR 702.120a: Escalate with em-dash cost — covers non-mana costs such as
    // Collective Effort's "Escalate—Tap an untapped creature you control."
    if let Ok((rest, _)) = tag::<_, _, OracleError<'_>>("escalate\u{2014}").parse(text) {
        let cost = normalize_escalate_cost(parse_oracle_cost(rest));
        if !matches!(cost, AbilityCost::Unimplemented { .. }) {
            return Some((Keyword::Escalate(cost), ""));
        }
    }

    // CR 702.138a: Escape with em-dash cost — composite mana + exile-from-graveyard
    // ("escape—{2}{U}{R}, exile four other cards from your graveyard"). Mirrors the
    // evoke/embalm/eternalize/escalate em-dash siblings above: detection is a
    // structural split on the em-dash inside `parse_escape_keyword`, which delegates
    // the comma-separated cost list wholesale to `parse_oracle_cost` (nom
    // combinators), composing the clauses into `AbilityCost::Composite`. Escape
    // appears on instants/sorceries (Run for Your Life, Cling to Dust) as well as
    // permanents (Uro, Kroxa); registering it here lets BOTH `is_keyword_cost_line`
    // guards in `dispatch_line_nom` (the `is_spell` guard and the general
    // keyword-cost guard) extract it uniformly with its alt-cost siblings, instead
    // of relying on a position-sensitive dedicated intercept. The `tag` prefix gate
    // is required because `parse_escape_keyword` splits on *any* em-dash; without it
    // an unrelated em-dash line could misfire.
    if tag::<_, _, OracleError<'_>>("escape\u{2014}")
        .parse(text)
        .is_ok()
    {
        if let Some(kw) = super::oracle_special::parse_escape_keyword(text) {
            // CR 702.138a: the escape cost is ONE sentence —
            // "Escape—{W}, Exile two other cards from your graveyard."
            //
            // Two ways this branch could quietly absorb trailing card text, and both
            // are closed here:
            //
            // 1. `parse_oracle_cost` NEVER fails. It returns
            //    `AbilityCost::Unimplemented` for prose it cannot type, so a keyword
            //    can come back "successfully" carrying raw leftovers in a cost slot.
            // 2. Worse, its sub-parsers match a PREFIX and drop the rest, so
            //    "Exile two other cards from your graveyard. if you control an
            //    artifact" types cleanly as an exile cost with the conditional
            //    silently gone — no `Unimplemented` to detect.
            //
            // Neither is visible from the returned cost, so bound the declaration at
            // its sentence terminator and report everything after it. The strict
            // router then declines and the line falls through to an honest
            // `Effect::Unimplemented`; the permissive grant wrapper is unaffected.
            let after_sentence = split_once_on(text, ".").map_or("", |(_, (_, after))| after);
            let unconsumed = match &kw {
                Keyword::Escape(EscapeCost::NonMana(cost))
                    if !ability_cost_is_fully_typed(cost) =>
                {
                    text
                }
                _ => after_sentence,
            };
            return Some((kw, unconsumed));
        }
    }

    // CR 702.75a: "hideaway N" — parameterized keyword.
    // Delegates to nom combinator for number parsing.
    if let Ok((rest, _)) = tag::<_, _, OracleError<'_>>("hideaway ").parse(text) {
        if let Ok((rem, n)) = nom_primitives::parse_number.parse(rest.trim()) {
            if rem.is_empty() {
                return Some((Keyword::Hideaway(n), ""));
            }
        }
    }

    // Digital-only Specialize: "specialize {cost}" alternative activation cost.
    if let Ok((rest, _)) = tag::<_, _, OracleError<'_>>("specialize ").parse(text) {
        let (cost, remainder) = parse_leading_mana_cost(rest.trim())?;
        return Some((Keyword::Specialize(cost), remainder));
    }

    // CR 702.87a: "level up {cost}" — two-word keyword name.
    if let Ok((rest, _)) = tag::<_, _, OracleError<'_>>("level up ").parse(text) {
        let (cost, remainder) = parse_leading_mana_cost(rest.trim())?;
        return Some((Keyword::LevelUp(cost), remainder));
    }

    // CR 702.162a: "more than meets the eye {cost}" — alternative cost to cast the
    // card converted (back face up). The Oracle line supplies the alternative cost.
    if let Ok((rest, _)) = tag::<_, _, OracleError<'_>>("more than meets the eye ").parse(text) {
        let (cost, remainder) = parse_leading_mana_cost(rest.trim())?;
        return Some((Keyword::MoreThanMeetsTheEye(cost), remainder));
    }

    // CR 701.57a: "discover N"
    // Delegates to nom combinator for number parsing.
    if let Ok((rest, _)) = tag::<_, _, OracleError<'_>>("discover ").parse(text) {
        if let Ok((rem, n)) = nom_primitives::parse_number.parse(rest.trim()) {
            // The empty-remainder guard is LOAD-BEARING, not an oversight, and it
            // must stay. CR 701.57: Discover is a keyword ACTION — the printed line
            // "Discover 4." is a spell INSTRUCTION, not a keyword declaration, and it
            // belongs to the effect parser. Accepting the terminal period here makes
            // the strict router consume the line as a keyword and DELETES the
            // discover effect. (Learned the hard way: relaxing this reds
            // discover_accept_hit_mv_equals_n_casts_to_stack and
            // discover_decline_sends_hit_to_hand.)
            if rem.is_empty() {
                return Some((Keyword::Discover(n), ""));
            }
        }
    }

    // CR 702.174g: "Gift an extra turn". The article is part of the printed form
    // and this kind takes "an", so the "gift a " scan below never saw it: the
    // outer keyword scan then fell back to the bare `Gift` form, which defaults
    // to `Card`, and Perch Protection promised a card draw instead of a turn
    // (#7286).
    //
    // A separate scan rather than an `alt` over both articles, because an
    // unknown "gift an [something]" must keep falling THROUGH to the outer scan
    // exactly as it does today. CR 702.174i's Octopus is the live case
    // (Octomancer, #5975) and has no `GiftKind` yet; folding it into the block
    // below would change its parse in a card this change has no business
    // touching. Left untyped here, the line is picked up by
    // `parse_untyped_gift_declaration` (called from the oracle line loop before
    // the spell/permanent catch-alls) as a `Keyword::Unknown` gap marker, and the
    // keyword merge drops MTGJSON's bare Gift rather than default it to `Card`
    // (`merge_extracted_keywords`).
    if let Ok((rest, _)) = tag::<_, _, OracleError<'_>>("gift an ").parse(text) {
        use crate::types::keywords::GiftKind;
        if let Ok((remainder, _)) = terminated(
            tag::<_, _, OracleError<'_>>("extra turn"),
            not(alphanumeric1),
        )
        .parse(rest)
        {
            return Some((Keyword::Gift(GiftKind::ExtraTurn), remainder));
        }
    }

    // Gift keyword: "gift a card", "gift a treasure", "gift a food", "gift a tapped fish"
    if let Ok((rest, _)) = tag::<_, _, OracleError<'_>>("gift a ").parse(text) {
        use crate::types::keywords::GiftKind;
        let kind = match rest.trim() {
            "card" => GiftKind::Card,
            "treasure" => GiftKind::Treasure,
            "food" => GiftKind::Food,
            "tapped fish" => GiftKind::TappedFish,
            _ => return None,
        };
        return Some((Keyword::Gift(kind), ""));
    }

    // CR 702.49d: Commander ninjutsu — multi-word keyword name (like "level up").
    if let Ok((rest, _)) = tag::<_, _, OracleError<'_>>("commander ninjutsu ").parse(text) {
        let (cost, remainder) = parse_leading_mana_cost(rest.trim())?;
        return Some((Keyword::CommanderNinjutsu(cost), remainder));
    }

    // CR 702.62a: Suspend N—{cost} — "suspend N—{cost}" with em-dash or ascii dash.
    // Format: "suspend 4—{u}", "suspend 1—{r}" or "suspend x—{x}{3}{r}".
    if let Ok((rest, _)) = tag::<_, _, OracleError<'_>>("suspend ").parse(text) {
        let (after_count, count) = parse_suspend_count.parse(rest.trim()).ok()?;
        let (cost, remainder) = parse_dash_mana_cost(after_count)?;
        // CR 107.3d: The X count depends on {X} in the suspend cost.
        if matches!(count, SuspendCount::X { .. }) && !cost.has_x() {
            return None;
        }
        return Some((Keyword::Suspend { count, cost }, remainder));
    }

    // CR 702.113a: Awaken N—{cost} — same N—{cost} format as Suspend.
    if let Ok((rest, _)) = tag::<_, _, OracleError<'_>>("awaken ").parse(text) {
        let (after_count, count) = nom_primitives::parse_number.parse(rest.trim()).ok()?;
        let (cost, remainder) = parse_dash_mana_cost(after_count)?;
        return Some((Keyword::Awaken { count, cost }, remainder));
    }

    // CR 702.77a: Reinforce N—{cost} — "[Cost], Discard this card: Put N +1/+1 counters
    // on target creature." Same N—{cost} format as Suspend/Awaken.
    // Uses parse_number_or_x to handle "Reinforce X—{cost}" (e.g. Swell of Courage).
    if let Ok((rest, _)) = tag::<_, _, OracleError<'_>>("reinforce ").parse(text) {
        let (after_count, count) = nom_primitives::parse_number_or_x.parse(rest.trim()).ok()?;
        let (cost, remainder) = parse_dash_mana_cost(after_count)?;
        return Some((Keyword::Reinforce { count, cost }, remainder));
    }

    // CR 702.160a + CR 719.3b: Prototype {cost} — {P}/{T}. The Oracle line carries
    // the secondary (prototype) power/toughness that the bare MTGJSON keyword lacks;
    // the generic name/param split below would drop the "— P/T" segment. CR 719.3b:
    // the prototyped spell/permanent uses ONLY this alternative P/T — never the
    // top-level (full-cast) P/T — so it must come from this Oracle segment.
    if let Ok((rest, _)) = tag::<_, _, OracleError<'_>>("prototype ").parse(text) {
        if let Ok((_, (cost_str, pt_str))) =
            split_once_on(rest, "\u{2014}").or_else(|_| split_once_on(rest, "--"))
        {
            let (cost, "") = parse_leading_mana_cost(cost_str.trim())? else {
                return None;
            };
            if let Ok((after_power, power)) = nom_primitives::parse_number.parse(pt_str.trim()) {
                if let Ok((tough_str, _)) = tag::<_, _, OracleError<'_>>("/").parse(after_power) {
                    if let Ok((after_toughness, toughness)) =
                        nom_primitives::parse_number.parse(tough_str)
                    {
                        return Some((
                            Keyword::Prototype {
                                cost,
                                power: Some(power as i32),
                                toughness: Some(toughness as i32),
                            },
                            // The toughness parse's tail was previously dropped, so
                            // "Prototype {1}{B} — 1/1 if you control an artifact"
                            // typed cleanly and the conditional vanished.
                            after_toughness,
                        ));
                    }
                }
            }
        }
    }

    // CR 702.60a: Ripple N — when you cast this spell, you may reveal the top N cards
    // of your library and cast any with the same name without paying their mana cost.
    // Cards: Surging Aether, Surging Dementia, Surging Might, Surging Sentinels;
    // Thrumming Stone grants Ripple 4.
    if let Ok((_, n)) = all_consuming(preceded(
        tag::<_, _, OracleError<'_>>("ripple "),
        nom_primitives::parse_number,
    ))
    .parse(text)
    {
        return Some((Keyword::Ripple(n), ""));
    }

    // CR 702.89a/b: "umbra armor" — and the obsolete "totem armor" the Oracle text
    // of older cards was updated from — is a single two-word keyword. The generic
    // name/parameter split below would read "umbra"/"totem" as the name and drop
    // "armor", so recognize the whole phrase here (mirrors the `ripple N` check).
    if all_consuming(alt((
        tag::<_, _, OracleError<'_>>("umbra armor"),
        tag("totem armor"),
    )))
    .parse(text)
    .is_ok()
    {
        return Some((Keyword::TotemArmor, ""));
    }

    if let Ok((quality, _)) = tag::<_, _, OracleError<'_>>("bands with other ").parse(text) {
        let normalized = normalize_bands_with_other_quality(quality);
        if !normalized.is_empty() {
            return Some((Keyword::BandsWithOther(normalized), ""));
        }
    }

    // CR 207.2d: an ability/flavor word label ("Echo of the Lost — …" on Hades,
    // Sorcerer of Eld) is not a keyword declaration. The generic name/parameter
    // split below would read the label's first word as a keyword name and
    // fabricate a keyword from the label ("Echo" with an empty mana cost),
    // silently swallowing the labeled ability. Decline so the line survives for
    // the static/trigger parsers. See
    // `keyword_candidate_ability_word_label` for the measurement behind the
    // seam; every genuine keyword-cost line with this shape is claimed by an arm
    // above (Suspend/Awaken/Reinforce/Prototype/em-dash cost families) or by a
    // router slot before this function is reached.
    if keyword_candidate_ability_word_label(text).is_some() {
        return None;
    }

    // For parameterized keywords, find the first space to split name from parameter.
    // Oracle format: "protection from multicolored" → name="protection", rest="from multicolored"
    // Oracle format: "ward {2}" → name="ward", rest="{2}"
    let (_, (name, rest)) = split_once_on(text, " ").ok()?;
    let rest = rest.trim();
    if rest.is_empty() {
        return None;
    }

    // CR 702.1 + CR 702.6a: a keyword declaration is the ability's name plus its
    // parameter. Leave "<keyword> abilities …" references to the parser that
    // handles the surrounding clause.
    if terminated(
        alt((tag::<_, _, OracleError<'_>>("abilities"), tag("ability"))),
        not(alpha1),
    )
    .parse(rest)
    .is_ok()
    {
        return None;
    }

    // CR 702.32a: Fading N.
    // CR 702.63a: Vanishing N.
    // CR 702.112a: Renown N.
    // CR 702.68a: Frenzy N.
    // Bare-integer count keywords take ONLY a leading integer. The generic
    // remainder path below would slurp a trailing clause (e.g. "vanishing 3 if
    // that creature doesn't have vanishing") into the FromStr param, where
    // `p.parse::<u32>()` fails and silently falls back to the default
    // (Vanishing(0)). Take only the leading numeric token and discard the
    // trailing text so "<kw> N <anything>" yields Keyword(N). This mirrors the
    // Renown/Frenzy/Ripple `parse_number` arms above, except it keeps (rather
    // than rejects) the count when trailing text follows.
    // CR 702.63b: Vanishing without a number has no count, so `parse_number`
    // fails and we fall through to the generic path, preserving today's
    // Vanishing(0) routing.
    // Pass only the keyword parameter to `FromStr` and surface any semantic tail.
    let (param, unconsumed): (Cow<'_, str>, &str) = if is_numeric_count_keyword(name) {
        // Bare-integer count keywords (Vanishing/Fading/Renown/Frenzy/Bushido/…):
        // take only the leading integer and surface the trailing clause as
        // `unconsumed` so the strict router can reject "<kw> N <semantic clause>".
        // (CR 702.82c "Devour [quality] N" is handled upstream by
        // `parse_devour_keyword_line`, so no qualifier-skip is needed here.)
        match nom_primitives::parse_number.parse(rest) {
            // `remainder` is the clause the permissive contract drops on the
            // floor. Surface it; the strict router turns it into a rejection.
            Ok((remainder, _)) => (
                Cow::Borrowed(&rest[..rest.len() - remainder.len()]),
                remainder,
            ),
            // No leading integer: the whole `rest` goes to `FromStr`, so whatever
            // it makes of it, it saw all of it.
            Err(_) => (Cow::Borrowed(rest), ""),
        }
    } else {
        // Strip "from" preposition (used by protection keywords).
        let param = tag::<_, _, OracleError<'_>>("from ")
            .parse(rest)
            .map_or(rest, |(rem, _)| rem);

        let remainder = mana_cost_remainder(param);
        (
            Cow::Borrowed(&param[..param.len() - remainder.len()]),
            remainder,
        )
    };

    let colon_form = format!("{name}:{param}");
    let parsed: Keyword = colon_form.parse().unwrap();
    if matches!(parsed, Keyword::Unknown(_)) {
        return None;
    }
    // CR 702.16a: `Keyword::from_str` keeps a protection quality it cannot type
    // as `CardType(raw)`; lower the typed noun phrases among them here, the one
    // site the printed keyword line, the keyword map and every granted keyword
    // fragment pass through.
    if let Keyword::Protection(ProtectionTarget::CardType(raw)) = &parsed {
        if let Some(lowered) = super::oracle_target::lower_protection_card_type(raw) {
            return Some((Keyword::Protection(lowered), unconsumed));
        }
    }
    Some((parsed, unconsumed))
}

/// CR 702.119b: Parse "emerge from [quality] {cost}" without swallowing a
/// missing mana cost or semantic suffix. The type parser owns the quality grammar
/// and the mana combinator leaves any trailing text for the strict router.
fn parse_emerge_from_quality_keyword_line(text: &str) -> Option<(Keyword, &str)> {
    let (after_prefix, _) = tag::<_, _, OracleError<'_>>("emerge from ")
        .parse(text)
        .ok()?;
    let (sacrifice_filter, after_quality) = parse_type_phrase_folding(after_prefix);
    if after_quality.len() == after_prefix.len() {
        return None;
    }
    let (after_cost, _) = space1::<_, OracleError<'_>>.parse(after_quality).ok()?;
    let (mana_cost, remainder) = parse_leading_mana_cost(after_cost)?;
    Some((
        Keyword::Emerge(EmergeCost::from_quality(mana_cost, sacrifice_filter)),
        remainder,
    ))
}

/// Permissive, grant-context keyword parser. Returns the typed leading keyword
/// and **deliberately discards** whatever the core did not consume.
///
/// This is the documented contract, not an oversight: inside a granted or quoted
/// ability ("enchanted creature has \"Vanishing 3\"", "... gains vanishing 3 if
/// that creature doesn't have vanishing"), a trailing conditional belongs to the
/// HOST ability, not to the keyword. Dropping it is correct there.
///
/// It is invalid at a whole-line router boundary for exactly the same reason —
/// there, the trailing clause is unparsed card text and dropping it is a silent
/// swallow. Routers must use `parse_router_keyword_line`, which is mechanically
/// enforced by `scripts/check-parser-combinators.sh`.
pub fn parse_granted_keyword_fragment(text: &str) -> Option<Keyword> {
    if matches_keyword_prefix_at_word_boundary(text, "replicate")
        || affinity_payload(text).is_some()
    {
        return parse_router_keyword_fragment(text);
    }
    parse_keyword_line_core(text).map(|(keyword, _discarded_remainder)| keyword)
}

/// Whether an `AbilityCost` was fully typed, i.e. contains no `Unimplemented`
/// component anywhere in it.
///
/// `parse_oracle_cost` returns `AbilityCost` UNCONDITIONALLY — it never fails, and
/// hands back `AbilityCost::Unimplemented { description }` for text it cannot type.
/// So "the cost parser succeeded" is not evidence the cost parsed: a keyword can be
/// constructed carrying raw leftover prose in a cost slot. A router that commits
/// such a keyword consumes the source line AND fabricates a cost — strictly worse
/// than declining, because the line then renders as supported.
fn ability_cost_is_fully_typed(cost: &AbilityCost) -> bool {
    match cost {
        AbilityCost::Unimplemented { .. } | AbilityCost::EffectCost { .. } => false,
        // Nesting variants (AND / OR composition); typed iff every part is.
        AbilityCost::Composite { costs, .. } | AbilityCost::OneOf { costs } => {
            costs.iter().all(ability_cost_is_fully_typed)
        }
        _ => true,
    }
}

/// Read a leading mana cost and keep the tail in its original case. ASCII
/// uppercasing preserves byte lengths. Require each adjacent brace group
/// to be part of the mana run.
fn parse_leading_mana_cost(text: &str) -> Option<(ManaCost, &str)> {
    let uppercase = text.to_ascii_uppercase();
    let (rest, cost) = terminated(
        nom_primitives::parse_mana_cost,
        not(preceded(space0, tag("{"))),
    )
    .parse(uppercase.as_str())
    .ok()?;
    Some((cost, &text[text.len() - rest.len()..]))
}

fn parse_dash_mana_cost(text: &str) -> Option<(ManaCost, &str)> {
    let (cost, ()) = parse_dash_separator(text).ok()?;
    parse_leading_mana_cost(cost)
}

/// Separate braced mana costs and counted costs from their Oracle tails.
/// Other parameters, including bare numeric costs, go whole to `FromStr`.
fn mana_cost_remainder(param: &str) -> &str {
    nom_primitives::parse_number(param)
        .ok()
        .and_then(|(rest, _)| parse_dash_mana_cost(rest))
        .or_else(|| parse_leading_mana_cost(param))
        .map_or("", |(_, remainder)| remainder)
}

/// CR 702.62a: the N of "suspend N—[cost]", a number or X. The floor a card puts on
/// X ("X can't be 0.") is a sentence of its own, which [`raise_suspend_x_floor`]
/// adds once the whole line is routed.
fn parse_suspend_count(input: &str) -> OracleResult<'_, SuspendCount> {
    alt((
        map(nom_primitives::parse_number, SuspendCount::Fixed),
        value(SuspendCount::X { min: 0 }, tag("x")),
    ))
    .parse(input)
}

/// CR 107.3d: "Suspend X—{X}{3}{R}. X can't be 0." (Detritivore). The sentence bounds
/// the X chosen for the suspend special action, so the floor rides the keyword that
/// grants the action. Every other keyword is returned unchanged.
pub(crate) fn raise_suspend_x_floor(keyword: Keyword, min_x_value: u32) -> Keyword {
    let Keyword::Suspend { count, cost } = keyword else {
        return keyword;
    };
    let count = match count {
        SuspendCount::Fixed(count) => SuspendCount::Fixed(count),
        SuspendCount::X { min } => SuspendCount::X {
            min: min.max(min_x_value),
        },
    };
    Keyword::Suspend { count, cost }
}

/// CR 602.5b: the only modeled modifier sentence a routed keyword line may carry
/// after its declaration. Adding a variant here is the ONLY way to widen the
/// permitted tail — arbitrary prose is never accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum KeywordLineModifier {
    /// CR 602.5b: "Activate only once each turn." (Crew's cadence sentence.)
    ActivateOnlyOnceEachTurn,
}

/// Exactly what the strict router tolerated after the keyword's semantic text.
/// This is evidence, not decoration: it records that the router SAW the tail and
/// classified it, rather than having quietly dropped it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PermittedKeywordRemainder {
    None,
    TerminalPunctuation,
    ReminderText,
    TerminalPunctuationAndReminderText,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct KeywordLineTail {
    pub(crate) modifiers: Vec<KeywordLineModifier>,
    pub(crate) permitted_remainder: PermittedKeywordRemainder,
}

/// A whole Oracle line that strictly and completely parsed as a keyword
/// declaration. A router may advance its source index ONLY on this value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RoutedKeywordLine {
    /// `None` when the line is a COMPLETE keyword declaration that has nothing to
    /// emit because MTGJSON is the typed authority for it (CR 702.124 Partner).
    /// The line is still fully accounted for, so the router consumes it — it just
    /// pushes no keyword. Without this the line would fall through and become a
    /// FALSE `Unimplemented` on a card that is fully supported.
    pub(crate) keyword: Option<Keyword>,
    pub(crate) tail: KeywordLineTail,
}

/// CR 702.124: the Partner family's typed keyword comes from MTGJSON, not from the
/// Oracle line. `parse_keyword_line_core` deliberately DECLINES "partner with
/// [Name]" (see the `value(None, tag("partner with "))` arm) because the cascade
/// sees LOWERCASED text and re-parsing would emit a duplicate keyword with mangled
/// casing — "alphinaud leveilleur" instead of "Alphinaud Leveilleur".
///
/// That refusal was harmless while priority 13 silently skipped the line. Under
/// consume-on-success it is NOT: measured on the full pool, it turned 60 fully
/// supported faces into false `Unimplemented`s. The line IS a complete declaration;
/// it simply has nothing left to contribute. Recognize it so the router consumes it
/// and emits nothing.
///
/// Still all-consuming: "Partner if you control an artifact" is rejected, because a
/// bare declaration must have an empty remainder.
fn is_partner_declaration_line(lower: &str) -> bool {
    if let Ok((rest, _)) = tag::<_, _, OracleError<'_>>("partner with ").parse(lower) {
        return !rest.trim().is_empty();
    }
    if let Ok((rest, _)) = tag::<_, _, OracleError<'_>>("partner\u{2014}").parse(lower) {
        return !rest.trim().is_empty();
    }
    if let Ok((rest, _)) = tag::<_, _, OracleError<'_>>("partner").parse(lower) {
        return rest.trim().is_empty();
    }
    false
}

/// CR 602.5b: the modeled modifier sentence, as a combinator.
fn parse_keyword_line_modifier(
    input: &str,
) -> nom::IResult<&str, KeywordLineModifier, OracleError<'_>> {
    value(
        KeywordLineModifier::ActivateOnlyOnceEachTurn,
        tag("activate only once each turn"),
    )
    .parse(input)
}

/// All-consuming permitted tail: whitespace, terminal punctuation, and modeled
/// modifier sentences — and nothing else. Any other text (a conditional, an
/// effect clause, a second sentence) makes the whole routed parse fail, which is
/// the entire point: the caller must then leave the line for ordinary parsing so
/// it becomes an honest `Effect::Unimplemented` instead of a silent swallow.
///
/// Returns the modifiers found and whether terminal punctuation was present.
fn parse_permitted_keyword_tail(input: &str) -> Option<(Vec<KeywordLineModifier>, bool)> {
    let mut modifiers = Vec::new();
    let mut had_terminal_punctuation = false;
    let mut rest = input.trim();

    while !rest.is_empty() {
        // Terminal punctuation is structural, not dispatch.
        if let Ok((after, _)) = tag::<_, _, OracleError<'_>>(".").parse(rest) {
            had_terminal_punctuation = true;
            rest = after.trim_start();
            continue;
        }
        if let Ok((after, modifier)) = parse_keyword_line_modifier(rest) {
            modifiers.push(modifier);
            rest = after.trim_start();
            continue;
        }
        // Arbitrary semantic prose — reject the whole line.
        return None;
    }

    Some((modifiers, had_terminal_punctuation))
}

/// Apply every modeled modifier to the typed keyword. A modifier we recognize but
/// cannot attach to THIS keyword is not a permitted tail — decline the routed
/// parse rather than drop it on the floor, which is exactly the class of silent
/// loss this unit exists to remove.
fn apply_keyword_line_modifiers(
    keyword: Keyword,
    modifiers: &[KeywordLineModifier],
) -> Option<Keyword> {
    let mut keyword = keyword;
    for modifier in modifiers {
        keyword = match (keyword, modifier) {
            // CR 702.122 + CR 602.5b: Crew's cadence sentence is modeled.
            (Keyword::Crew { power, .. }, KeywordLineModifier::ActivateOnlyOnceEachTurn) => {
                Keyword::Crew {
                    power,
                    once_per_turn: Some(Box::new(ActivationRestriction::OnlyOnceEachTurn)),
                }
            }
            (_, KeywordLineModifier::ActivateOnlyOnceEachTurn) => return None,
        };
    }
    Some(keyword)
}

/// The SINGLE router-facing keyword-line parser. Returns `Some` only when the
/// ENTIRE line is a keyword declaration plus a permitted tail (`P/R/M`).
///
/// This is the strict counterpart to `parse_granted_keyword_fragment`. The
/// difference is not stylistic — a router that commits on the permissive parser
/// consumes the line and throws away everything the keyword did not explain:
///
///   "crew 2 if it's an artifact"  -> permissive: Some(Crew(2)), suffix EATEN
///                                 -> strict:     None, line survives for fallback
///
/// A candidate prefix (`is_keyword_cost_line`) is necessary but NEVER sufficient;
/// neither is an MTGJSON keyword name. Only a complete typed extraction with an
/// exhaustively applied structured tail permits a router to advance.
pub(crate) fn parse_router_keyword_line(line: &str) -> Option<RoutedKeywordLine> {
    let trimmed = line.trim();

    // 1. Candidate recognition — a cheap reject, not evidence of support.
    if !is_keyword_cost_line(&trimmed.to_lowercase()) {
        return None;
    }

    // 2. Balanced reminder-text removal is the ONLY permitted normalization.
    let without_reminder = strip_reminder_text(trimmed);
    let semantic = without_reminder.trim();
    let had_reminder = semantic.len() != trimmed.len();
    let lower = semantic.to_lowercase();

    let permitted_remainder_of = |had_punct: bool| match (had_punct, had_reminder) {
        (false, false) => PermittedKeywordRemainder::None,
        (true, false) => PermittedKeywordRemainder::TerminalPunctuation,
        (false, true) => PermittedKeywordRemainder::ReminderText,
        (true, true) => PermittedKeywordRemainder::TerminalPunctuationAndReminderText,
    };

    // 2b. MTGJSON-authoritative declarations: fully accounted for, nothing to emit.
    if is_partner_declaration_line(&lower) {
        return Some(RoutedKeywordLine {
            keyword: None,
            tail: KeywordLineTail {
                modifiers: Vec::new(),
                permitted_remainder: permitted_remainder_of(false),
            },
        });
    }

    // 3. Remainder-preserving core — it never erases a suffix.
    let (keyword, unconsumed) = parse_keyword_line_core(&lower)?;

    // 4. The unconsumed tail must be entirely `P`/`M`, or we decline.
    let (modifiers, had_terminal_punctuation) = parse_permitted_keyword_tail(unconsumed)?;

    // 5. Modeled modifiers are applied exhaustively before the keyword escapes.
    let keyword = apply_keyword_line_modifiers(keyword, &modifiers)?;

    Some(RoutedKeywordLine {
        keyword: Some(keyword),
        tail: KeywordLineTail {
            modifiers,
            permitted_remainder: permitted_remainder_of(had_terminal_punctuation),
        },
    })
}

/// The remainder-CHECKING sibling of [`parse_granted_keyword_fragment`], which is
/// literally `parse_keyword_line_core(t).map(|(kw, _discarded_remainder)| kw)`.
///
/// Same core, same typed keyword — but any unconsumed SEMANTIC prose rejects the
/// fragment instead of being thrown away. Only a permitted (`P`/`M`) tail may
/// remain. This is the primitive every router-context keyword parse is built on:
/// the whole-line router ([`parse_router_keyword_line`]) adds candidate recognition
/// and reminder-text handling on top; the list router
/// ([`parse_router_keyword_list`]) applies it per comma part.
///
/// Takes ALREADY-LOWERCASED text, matching `parse_granted_keyword_fragment`'s
/// contract, so it is a drop-in at every site that used the permissive surface.
pub(crate) fn parse_router_keyword_fragment(lower: &str) -> Option<Keyword> {
    let (keyword, unconsumed) = parse_keyword_line_core(lower)?;
    let (modifiers, _had_terminal_punctuation) = parse_permitted_keyword_tail(unconsumed)?;
    apply_keyword_line_modifiers(keyword, &modifiers)
}

pub(crate) fn is_splice_declaration(line: &str) -> bool {
    tag_no_case::<_, _, OracleError<'_>>("splice onto ")
        .parse(line)
        .is_ok()
}

/// CR 702.174a: a printed "Gift a/an [something]" line whose [something] the router
/// cannot type (`GiftKind` has no "Octopus", CR 702.174i, or "Rhystic Study").
/// Returns `Keyword::Unknown` carrying the printed line, so the declaration stays a
/// coverage gap without becoming a spell instruction.
pub(crate) fn parse_untyped_gift_declaration(line: &str) -> Option<Keyword> {
    let printed = strip_reminder_text(line.trim()).trim().to_string();
    let lower = printed.to_lowercase();
    preceded(
        tag::<_, _, OracleError<'_>>("gift "),
        alt((tag("an "), tag("a "))),
    )
    .parse(lower.as_str())
    .ok()?;
    if parse_router_keyword_line(line).is_some() {
        return None;
    }
    Some(Keyword::Unknown(printed))
}

/// A candidate prefix matches only at a WORD BOUNDARY: the prefix must be followed
/// by end-of-line, whitespace, or an em-dash.
///
/// Extracted from [`is_keyword_cost_line`]'s guard so that every candidate
/// recognizer shares one boundary rule. Without it, a bare `tag("kicker")` accepts
/// "Kickerfoo {2}" — the router claims a line it cannot parse and (before this
/// unit) consumed it with no keyword and no diagnostic.
fn matches_keyword_prefix_at_word_boundary(lower: &str, prefix: &str) -> bool {
    tag::<_, _, OracleError<'_>>(prefix)
        .parse(lower)
        .is_ok_and(|(rest, _)| {
            rest.is_empty()
                || rest.as_bytes().first() == Some(&b' ')
                || rest.as_bytes().first() == Some(&b'\t')
                || tag::<_, _, OracleError<'_>>("\u{2014}").parse(rest).is_ok()
        })
}

/// CR 702.33 Kicker / CR 702.33c Multikicker (a kicker variant, not a sibling rule)
/// / CR 702.56 Replicate / CR 702.187 Mayhem — the four keyword ADDITIONAL COSTS
/// that declare themselves on their own Oracle line.
///
/// The priority-8f candidate set. Deliberately NOT merged into
/// [`KEYWORD_COST_PREFIXES`]: these are keyword ADDITIONAL COSTS whose lines also
/// feed `parse_kicker_additional_cost_line`, and `is_keyword_cost_line` additionally
/// gates `is_spell_resolution_instruction_line` — widening it there would change
/// which lines count as spell-resolution text.
pub(crate) const KICKER_FAMILY_PREFIXES: [&str; 4] =
    ["kicker", "multikicker", "replicate", "mayhem"];

/// Whether a line is a priority-8f kicker-family candidate, guarded at a word
/// boundary. Candidate recognition ONLY — never evidence that the line parses.
pub(crate) fn is_kicker_family_line(lower: &str) -> bool {
    KICKER_FAMILY_PREFIXES
        .iter()
        .any(|prefix| matches_keyword_prefix_at_word_boundary(lower, prefix))
}

/// Bare-integer-count keywords whose `FromStr` arm does `p.parse().unwrap_or(N)`
/// (or wraps the integer in `QuantityExpr::Fixed`) over the parameter string —
/// see the arms in `types/keywords.rs`. For these the generic normalizer must
/// take ONLY the leading integer and drop any trailing clause, or the count is
/// silently lost to the fallback.
///
/// CR 702.32a: Fading N.
/// CR 702.63a: Vanishing N.
/// CR 702.112a: Renown N.
/// CR 702.68a: Frenzy N.
/// CR 702.122a: Crew N.
fn is_numeric_count_keyword(name: &str) -> bool {
    // One `tag` per keyword name, grouped into ≤21-element `alt` blocks for
    // nom's tuple limit. `all_consuming` requires an exact whole-name match so
    // non-numeric keywords like "protection"/"landwalk" cannot leak into the
    // numeric branch.
    all_consuming(alt((
        alt((
            tag::<_, _, OracleError<'_>>("rampage"),
            tag("bushido"),
            tag("frenzy"),
            tag("absorb"),
            tag("fading"),
            tag("vanishing"),
            tag("dredge"),
            tag("modular"),
            tag("renown"),
            tag("fabricate"),
            tag("annihilator"),
            tag("tribute"),
            tag("afterlife"),
        )),
        alt((
            tag("casualty"),
            tag("mobilize"),
            tag("poisonous"),
            tag("amplify"),
            tag("graft"),
            tag("devour"),
            tag("toxic"),
            tag("saddle"),
            // Teamwork N — leading integer is the total-power threshold (mirrors
            // Crew/Saddle). The "(As an additional cost ...)" reminder text is
            // stripped before keyword parsing.
            tag("teamwork"),
            tag("soulshift"),
            tag("backup"),
            tag("firebending"),
            tag("hideaway"),
            tag("afflict"),
            // CR 702.122a: "Crew N" — leading integer is the total power
            // threshold; trailing clauses (e.g. once-per-turn riders) must be
            // dropped by the generic normalizer like every other count keyword.
            tag("crew"),
        )),
    )))
    .parse(name)
    .is_ok()
}

fn normalize_escalate_cost(cost: AbilityCost) -> AbilityCost {
    match cost {
        AbilityCost::EffectCost { effect } => match *effect {
            // CR 701.26a: a single-target tap effect-cost becomes a typed
            // tap-creatures cost. Untap / mass scopes keep the effect-cost form.
            Effect::SetTapState {
                target,
                scope: EffectScope::Single,
                state: TapStateChange::Tap,
            } => AbilityCost::TapCreatures {
                requirement: crate::types::ability::TapCreaturesRequirement::count(1),
                filter: target,
                direction: TapStateChange::Tap,
            },
            effect => AbilityCost::EffectCost {
                effect: Box::new(effect),
            },
        },
        other => other,
    }
}

/// Get a lowercase display name for a keyword variant.
pub fn keyword_display_name(keyword: &Keyword) -> String {
    match keyword {
        Keyword::Flying => "flying".to_string(),
        Keyword::FirstStrike => "first strike".to_string(),
        Keyword::DoubleStrike => "double strike".to_string(),
        Keyword::Trample => "trample".to_string(),
        Keyword::TrampleOverPlaneswalkers => "trample over planeswalkers".to_string(),
        Keyword::Deathtouch => "deathtouch".to_string(),
        Keyword::Lifelink => "lifelink".to_string(),
        Keyword::Vigilance => "vigilance".to_string(),
        Keyword::Haste => "haste".to_string(),
        Keyword::Reach => "reach".to_string(),
        Keyword::Defender => "defender".to_string(),
        Keyword::Menace => "menace".to_string(),
        Keyword::Indestructible => "indestructible".to_string(),
        Keyword::Hexproof => "hexproof".to_string(),
        Keyword::HexproofFrom(_) => "hexproof from".to_string(),
        Keyword::Shroud => "shroud".to_string(),
        Keyword::Flash => "flash".to_string(),
        Keyword::Fear => "fear".to_string(),
        Keyword::Intimidate => "intimidate".to_string(),
        Keyword::Skulk => "skulk".to_string(),
        Keyword::Shadow => "shadow".to_string(),
        Keyword::Horsemanship => "horsemanship".to_string(),
        Keyword::Wither => "wither".to_string(),
        Keyword::Infect => "infect".to_string(),
        Keyword::Afflict(n) => format!("afflict {n}"),
        Keyword::StartingIntensity(n) => format!("starting intensity {n}"),
        Keyword::Prowess => "prowess".to_string(),
        Keyword::Undying => "undying".to_string(),
        Keyword::Persist => "persist".to_string(),
        Keyword::Cascade => "cascade".to_string(),
        Keyword::Convoke => "convoke".to_string(),
        Keyword::Waterbend => "waterbend".to_string(),
        Keyword::Delve => "delve".to_string(),
        Keyword::Devoid => "devoid".to_string(),
        Keyword::Exalted => "exalted".to_string(),
        Keyword::Flanking => "flanking".to_string(),
        Keyword::Changeling => "changeling".to_string(),
        Keyword::Phasing => "phasing".to_string(),
        Keyword::Battlecry => "battlecry".to_string(),
        Keyword::Decayed => "decayed".to_string(),
        Keyword::Unleash => "unleash".to_string(),
        Keyword::Riot => "riot".to_string(),
        Keyword::LivingWeapon => "living weapon".to_string(),
        Keyword::JobSelect => "job select".to_string(),
        Keyword::TotemArmor => "totem armor".to_string(),
        Keyword::Evolve => "evolve".to_string(),
        Keyword::Extort => "extort".to_string(),
        Keyword::Exploit => "exploit".to_string(),
        Keyword::Explore => "explore".to_string(),
        Keyword::Ascend => "ascend".to_string(),
        Keyword::Storied => "storied".to_string(),
        Keyword::StartYourEngines => "start your engines!".to_string(),
        Keyword::Soulbond => "soulbond".to_string(),
        Keyword::Banding => "banding".to_string(),
        Keyword::BandsWithOther(quality) => format!("bands with other {}", quality.to_lowercase()),
        // CR 702.24a: Cumulative upkeep's display includes its base cost so
        // tooltips and AI hint text show the actual payment ("cumulative upkeep
        // — {1}", "cumulative upkeep — Pay 2 life", etc.) instead of a bare
        // keyword name. No generic typed-cost formatter exists today; the
        // local helper handles only the four shapes the cumulative-upkeep
        // parser emits (Mana, PayLife, Sacrifice, OneOf).
        Keyword::CumulativeUpkeep(ref cost) => {
            format!(
                "cumulative upkeep — {}",
                format_cumulative_upkeep_cost(cost)
            )
        }
        Keyword::Epic => "epic".to_string(),
        Keyword::Fuse => "fuse".to_string(),
        Keyword::Gravestorm => "gravestorm".to_string(),
        Keyword::Haunt => "haunt".to_string(),
        Keyword::Improvise => "improvise".to_string(),
        Keyword::Ingest => "ingest".to_string(),
        Keyword::Melee => "melee".to_string(),
        Keyword::Mentor => "mentor".to_string(),
        Keyword::Myriad => "myriad".to_string(),
        Keyword::Provoke => "provoke".to_string(),
        Keyword::Rebound => "rebound".to_string(),
        Keyword::Retrace => "retrace".to_string(),
        Keyword::Ripple(_) => "ripple".to_string(),
        Keyword::SplitSecond => "split second".to_string(),
        Keyword::Storm => "storm".to_string(),
        Keyword::Suspend { .. } => "suspend".to_string(),
        Keyword::Totem => "totem".to_string(),
        Keyword::Warp(_) => "warp".to_string(),
        Keyword::Sneak(_) => "sneak".to_string(),
        Keyword::WebSlinging(_) => "web-slinging".to_string(),
        Keyword::Mobilize(_) => "mobilize".to_string(),
        Keyword::Gift(_) => "gift".to_string(),
        Keyword::Discover(n) => format!("discover {n}"),
        Keyword::Spree => "spree".to_string(),
        Keyword::Tiered => "tiered".to_string(),
        Keyword::Ravenous => "ravenous".to_string(),
        Keyword::Daybound => "daybound".to_string(),
        Keyword::Nightbound => "nightbound".to_string(),
        Keyword::Enlist => "enlist".to_string(),
        Keyword::ReadAhead => "read ahead".to_string(),
        Keyword::Compleated => "compleated".to_string(),
        Keyword::Conspire => "conspire".to_string(),
        Keyword::Demonstrate => "demonstrate".to_string(),
        Keyword::Dethrone => "dethrone".to_string(),
        Keyword::DoubleTeam => "double team".to_string(),
        Keyword::LivingMetal => "living metal".to_string(),
        Keyword::Firebending(_) => "firebending".to_string(),
        // Parameterized keywords — return just the base name
        Keyword::Dredge(_) => "dredge".to_string(),
        Keyword::Modular(_) => "modular".to_string(),
        Keyword::Renown(_) => "renown".to_string(),
        Keyword::Fabricate(_) => "fabricate".to_string(),
        Keyword::Annihilator(_) => "annihilator".to_string(),
        Keyword::Bushido(_) => "bushido".to_string(),
        Keyword::Frenzy(_) => "frenzy".to_string(),
        Keyword::Tribute(_) => "tribute".to_string(),
        Keyword::Afterlife(_) => "afterlife".to_string(),
        Keyword::Fading(_) => "fading".to_string(),
        Keyword::Vanishing(_) => "vanishing".to_string(),
        Keyword::Rampage(_) => "rampage".to_string(),
        Keyword::Absorb(_) => "absorb".to_string(),
        Keyword::Crew { .. } => "crew".to_string(),
        Keyword::Poisonous(_) => "poisonous".to_string(),
        Keyword::Bloodthirst(_) => "bloodthirst".to_string(),
        Keyword::Amplify(_) => "amplify".to_string(),
        Keyword::Graft(_) => "graft".to_string(),
        Keyword::Devour { .. } => "devour".to_string(),
        Keyword::Toxic(_) => "toxic".to_string(),
        Keyword::Saddle(_) => "saddle".to_string(),
        Keyword::Teamwork(_) => "teamwork".to_string(),
        Keyword::Soulshift(_) => "soulshift".to_string(),
        Keyword::Backup(_) => "backup".to_string(),
        Keyword::Squad(_) => "squad".to_string(),
        Keyword::Typecycling { ref subtype, .. } => {
            format!("{}cycling", subtype.to_lowercase())
        }
        Keyword::Protection(_) => "protection".to_string(),
        Keyword::Kicker(_) => "kicker".to_string(),
        Keyword::Cycling(_) => "cycling".to_string(),
        Keyword::Flashback(_) => "flashback".to_string(),
        Keyword::Ward(_) => "ward".to_string(),
        Keyword::Equip(_) => "equip".to_string(),
        Keyword::Landwalk(_) => "landwalk".to_string(),
        Keyword::Partner(ref pt) => {
            use crate::types::keywords::PartnerType;
            match pt {
                PartnerType::Generic => "partner".to_string(),
                PartnerType::With(name) => format!("partner with {name}"),
                PartnerType::FriendsForever => "friends forever".to_string(),
                PartnerType::CharacterSelect => "character select".to_string(),
                PartnerType::DoctorsCompanion => "doctor's companion".to_string(),
                PartnerType::ChooseABackground => "choose a background".to_string(),
            }
        }
        Keyword::Companion(_) => "companion".to_string(),
        Keyword::Ninjutsu(_) => "ninjutsu".to_string(),
        Keyword::CommanderNinjutsu(_) => "commander ninjutsu".to_string(),
        Keyword::Enchant(_) => "enchant".to_string(),
        Keyword::EtbCounter { .. } => "etb counter".to_string(),
        Keyword::Reconfigure(_) => "reconfigure".to_string(),
        Keyword::Bestow(_) => "bestow".to_string(),
        Keyword::Embalm(_) => "embalm".to_string(),
        Keyword::Eternalize(_) => "eternalize".to_string(),
        Keyword::Unearth(_) => "unearth".to_string(),
        Keyword::Prowl(_) => "prowl".to_string(),
        Keyword::Morph(_) => "morph".to_string(),
        Keyword::Megamorph(_) => "megamorph".to_string(),
        Keyword::Madness(_) => "madness".to_string(),
        Keyword::Miracle(_) => "miracle".to_string(),
        Keyword::Dash(_) => "dash".to_string(),
        Keyword::Emerge(_) => "emerge".to_string(),
        Keyword::Escape(_) => "escape".to_string(),
        Keyword::Harmonize(_) => "harmonize".to_string(),
        Keyword::Mayhem(_) => "mayhem".to_string(),
        Keyword::Evoke(_) => "evoke".to_string(),
        Keyword::Foretell(_) => "foretell".to_string(),
        Keyword::Mutate(_) => "mutate".to_string(),
        Keyword::Disturb(_) => "disturb".to_string(),
        Keyword::Disguise(_) => "disguise".to_string(),
        Keyword::Blitz(_) => "blitz".to_string(),
        Keyword::Overload(_) => "overload".to_string(),
        Keyword::Spectacle(_) => "spectacle".to_string(),
        Keyword::Surge(_) => "surge".to_string(),
        Keyword::Encore(_) => "encore".to_string(),
        Keyword::Buyback(_) => "buyback".to_string(),
        Keyword::Echo(_) => "echo".to_string(),
        Keyword::Outlast(_) => "outlast".to_string(),
        Keyword::Scavenge(_) => "scavenge".to_string(),
        Keyword::Fortify(_) => "fortify".to_string(),
        Keyword::Prototype { .. } => "prototype".to_string(),
        Keyword::Plot(_) => "plot".to_string(),
        Keyword::Craft { .. } => "craft".to_string(),
        Keyword::Offspring(_) => "offspring".to_string(),
        Keyword::Impending { counters, .. } => format!("impending {counters}"),
        Keyword::LevelUp(_) => "level up".to_string(),
        Keyword::Hideaway(_) => "hideaway".to_string(),
        Keyword::Casualty(n) => format!("casualty {n}"),
        Keyword::Entwine(_) => "entwine".to_string(),
        Keyword::Affinity(_) => "affinity".to_string(),
        Keyword::Splice { .. } => "splice".to_string(),
        Keyword::Bargain => "bargain".to_string(),
        Keyword::Sunburst => "sunburst".to_string(),
        Keyword::Champion(_) => "champion".to_string(),
        Keyword::Training => "training".to_string(),
        Keyword::Assist => "assist".to_string(),
        Keyword::Augment => "augment".to_string(),
        Keyword::Aftermath => "aftermath".to_string(),
        Keyword::JumpStart => "jump-start".to_string(),
        Keyword::Cipher => "cipher".to_string(),
        Keyword::Transmute(_) => "transmute".to_string(),
        Keyword::Transfigure(_) => "transfigure".to_string(),
        Keyword::Cleave(_) => "cleave".to_string(),
        Keyword::Undaunted => "undaunted".to_string(),
        Keyword::Station => "station".to_string(),
        Keyword::Paradigm => "paradigm".to_string(),
        Keyword::Replicate(_) => "replicate".to_string(),
        Keyword::Awaken { .. } => "awaken".to_string(),
        Keyword::Escalate(_) => "escalate".to_string(),
        Keyword::Recover(_) => "recover".to_string(),
        Keyword::ForMirrodin => "for mirrodin!".to_string(),
        Keyword::MoreThanMeetsTheEye(_) => "more than meets the eye".to_string(),
        Keyword::Freerunning(_) => "freerunning".to_string(),
        Keyword::Increment => "increment".to_string(),
        Keyword::Specialize(_) => "specialize".to_string(),
        Keyword::Offering(quality) => format!("{} offering", quality.to_lowercase()),
        Keyword::Reinforce { count, .. } => {
            if *count == 0 {
                "reinforce x".to_string()
            } else {
                format!("reinforce {count}")
            }
        }
        Keyword::Unknown(s) => s.to_lowercase(),
    }
}
/// CR 702.24a: Render a cumulative-upkeep base cost as the display fragment
/// used after `cumulative upkeep — `. Only the four cost shapes the
/// cumulative-upkeep parser actually emits are handled (`Mana`, `PayLife`,
/// `Sacrifice`, `OneOf`); any other variant falls through to a debug
/// representation so a future cost shape never silently swallows the cost
/// text in tooltips.
fn format_cumulative_upkeep_cost(cost: &AbilityCost) -> String {
    match cost {
        AbilityCost::Mana { cost } => format_mana_cost_symbols(cost),
        AbilityCost::PayLife { amount } => match amount {
            QuantityExpr::Fixed { value } => format!("Pay {value} life"),
            other => format!("Pay {other:?} life"),
        },
        AbilityCost::Sacrifice(cost) => {
            let subject = format_sacrifice_subject(&cost.target);
            match &cost.requirement {
                SacrificeRequirement::ObjectCount {
                    bounds: crate::types::ability::CostObjectCount::Exactly { count },
                } => {
                    if *count == 1 {
                        format!("Sacrifice a {subject}")
                    } else {
                        format!("Sacrifice {count} {subject}s")
                    }
                }
                SacrificeRequirement::ObjectCount {
                    bounds: bounds @ crate::types::ability::CostObjectCount::AtLeast { .. },
                } => format!("Sacrifice at least {} {subject}s", bounds.min_count()),
                SacrificeRequirement::Variable => format!("Sacrifice any number of {subject}s"),
                SacrificeRequirement::Aggregate { value, .. } => {
                    format!("Sacrifice {subject} with total power {value} or greater")
                }
                SacrificeRequirement::All => format!("Sacrifice all {subject}s"),
            }
        }
        AbilityCost::OneOf { costs } => costs
            .iter()
            .map(format_cumulative_upkeep_cost)
            .collect::<Vec<_>>()
            .join(" or "),
        other => format!("{other:?}"),
    }
}

/// Render a `ManaCost` as MTG-style brace symbols (e.g. `{2}{U}{U}`).
/// `NoCost` collapses to `{0}`; `SelfManaCost` / `SelfManaValue` render the Oracle
/// phrase players see on cards like Snapcaster Mage's flashback or Sliver
/// Gravemother's encore grant.
fn format_mana_cost_symbols(cost: &ManaCost) -> String {
    match cost {
        ManaCost::NoCost => "{0}".to_string(),
        ManaCost::SelfManaCost => "its mana cost".to_string(),
        ManaCost::SelfManaValue => "its mana value".to_string(),
        ManaCost::SelfManaCostReduced { reduction } => {
            format!("its mana cost reduced by {{{reduction}}}")
        }
        ManaCost::Cost { shards, generic } => {
            let mut out = String::new();
            if *generic > 0 {
                out.push_str(&format!("{{{generic}}}"));
            }
            for shard in shards {
                out.push('{');
                out.push_str(mana_shard_symbol(*shard));
                out.push('}');
            }
            if out.is_empty() {
                "{0}".to_string()
            } else {
                out
            }
        }
    }
}

/// Render a single mana shard as its MTG abbreviation (inverse of
/// `ManaCostShard::FromStr`). Used by cumulative-upkeep display formatting;
/// kept local to this module because no other caller needs it today.
fn mana_shard_symbol(shard: ManaCostShard) -> &'static str {
    match shard {
        ManaCostShard::White => "W",
        ManaCostShard::Blue => "U",
        ManaCostShard::Black => "B",
        ManaCostShard::Red => "R",
        ManaCostShard::Green => "G",
        ManaCostShard::Colorless => "C",
        ManaCostShard::Snow => "S",
        ManaCostShard::X => "X",
        ManaCostShard::TwoOrMoreColorSource => "Z",
        ManaCostShard::WhiteBlue => "W/U",
        ManaCostShard::WhiteBlack => "W/B",
        ManaCostShard::BlueBlack => "U/B",
        ManaCostShard::BlueRed => "U/R",
        ManaCostShard::BlackRed => "B/R",
        ManaCostShard::BlackGreen => "B/G",
        ManaCostShard::RedWhite => "R/W",
        ManaCostShard::RedGreen => "R/G",
        ManaCostShard::GreenWhite => "G/W",
        ManaCostShard::GreenBlue => "G/U",
        ManaCostShard::TwoWhite => "2/W",
        ManaCostShard::TwoBlue => "2/U",
        ManaCostShard::TwoBlack => "2/B",
        ManaCostShard::TwoRed => "2/R",
        ManaCostShard::TwoGreen => "2/G",
        ManaCostShard::PhyrexianWhite => "W/P",
        ManaCostShard::PhyrexianBlue => "U/P",
        ManaCostShard::PhyrexianBlack => "B/P",
        ManaCostShard::PhyrexianRed => "R/P",
        ManaCostShard::PhyrexianGreen => "G/P",
        ManaCostShard::PhyrexianWhiteBlue => "W/U/P",
        ManaCostShard::PhyrexianWhiteBlack => "W/B/P",
        ManaCostShard::PhyrexianBlueBlack => "U/B/P",
        ManaCostShard::PhyrexianBlueRed => "U/R/P",
        ManaCostShard::PhyrexianBlackRed => "B/R/P",
        ManaCostShard::PhyrexianBlackGreen => "B/G/P",
        ManaCostShard::PhyrexianRedWhite => "R/W/P",
        ManaCostShard::PhyrexianRedGreen => "R/G/P",
        ManaCostShard::PhyrexianGreenWhite => "G/W/P",
        ManaCostShard::PhyrexianGreenBlue => "G/U/P",
        ManaCostShard::ColorlessWhite => "C/W",
        ManaCostShard::ColorlessBlue => "C/U",
        ManaCostShard::ColorlessBlack => "C/B",
        ManaCostShard::ColorlessRed => "C/R",
        ManaCostShard::ColorlessGreen => "C/G",
    }
}

/// Best-effort lowercase noun for the sacrificed permanent (e.g. "land",
/// "creature"). Falls back to "permanent" when the filter is more complex than
/// a single primary type; cumulative-upkeep sacrifice costs in practice are
/// always single-type ("Sacrifice a land", "Sacrifice a creature").
fn format_sacrifice_subject(target: &TargetFilter) -> String {
    if let TargetFilter::Typed(tf) = target {
        if let Some(primary) = tf.get_primary_type() {
            return type_filter_subject_name(primary);
        }
    }
    "permanent".to_string()
}

fn type_filter_subject_name(tf: &TypeFilter) -> String {
    match tf {
        TypeFilter::Creature => "creature".to_string(),
        TypeFilter::Land => "land".to_string(),
        TypeFilter::Artifact => "artifact".to_string(),
        TypeFilter::Enchantment => "enchantment".to_string(),
        TypeFilter::Instant => "instant".to_string(),
        TypeFilter::Sorcery => "sorcery".to_string(),
        TypeFilter::Planeswalker => "planeswalker".to_string(),
        TypeFilter::Battle => "battle".to_string(),
        TypeFilter::Kindred => "kindred".to_string(),
        TypeFilter::Scheme => "scheme".to_string(),
        TypeFilter::Permanent => "permanent".to_string(),
        TypeFilter::Card => "card".to_string(),
        TypeFilter::Any => "permanent".to_string(),
        TypeFilter::Subtype(s) => s.to_ascii_lowercase(),
        TypeFilter::Non(inner) => format!("non-{}", type_filter_subject_name(inner)),
        TypeFilter::AnyOf(_) => "permanent".to_string(),
    }
}

/// The complete fixed-prefix set the keyword-cost candidate recognizer accepts.
///
/// This is the SINGLE authority for the candidate prefix set. `ROUTER_KEYWORD_CASES`
/// (in tests) is asserted set-equal to it, so a prefix added here without a strict
/// parser, a valid fixture, a semantic-suffix rejection, and a declared production
/// reach fails the build. That gate is the whole point: a prefix in this list is a
/// promise that the router can strictly parse the line, and an unbacked promise is
/// exactly how a candidate recognizer starts silently swallowing card text.
///
/// CR 702.29e adds the one NON-fixed rule (typecycling, single-word and
/// multi-word), handled separately below.
pub(crate) const KEYWORD_COST_PREFIXES: [&str; 98] = [
    "cycling",
    "flashback",
    "crew",
    "ward",
    "equip", // already handled earlier but as safety
    "bestow",
    "embalm",
    "eternalize",
    "unearth",
    "commander ninjutsu",
    "ninjutsu",
    "prowl",
    "morph",
    "megamorph",
    "madness",
    "dash",
    "emerge",
    "escape",
    "evoke",
    "foretell",
    "mutate",
    "disturb",
    "disguise",
    "blitz",
    "overload",
    "spectacle",
    "freerunning",
    "surge",
    "encore",
    "buyback",
    "echo",
    "outlast",
    "scavenge",
    "fortify",
    "prototype",
    "plot",
    "craft",
    "offspring",
    "impending",
    "reconfigure",
    "suspend",
    "level up",
    "transfigure",
    "transmute",
    "forecast",
    "recover",
    "escalate",
    "replicate",
    "awaken",
    "reinforce",
    "retrace",
    "adapt",
    "monstrosity",
    "affinity",
    "convoke",
    "waterbend",
    "delve",
    "improvise",
    "miracle",
    "splice",
    "entwine",
    "toxic",
    "saddle",
    "teamwork",
    "soulshift",
    "backup",
    "squad",
    "warp",
    "sneak",
    "web-slinging",
    "mobilize",
    "hideaway",
    "gift",
    "discover",
    "harmonize",
    "collect evidence",
    "mayhem",
    "more than meets the eye",
    "living weapon",
    "champion",
    "amplify",
    "bloodthirst",
    "tribute",
    "persist",
    "undying",
    "fabricate",
    "modular",
    "partner",
    "spree",
    "tiered",
    "casualty",
    "bargain",
    "storied",
    "demonstrate",
    "strive",
    "exploit",
    "devoid",
    "starting intensity",
];

/// Check if a line is a keyword with a cost (e.g., "Cycling {2}", "Flashback {3}{R}", "Crew 3").
///
/// CANDIDATE RECOGNITION ONLY. A `true` here is NOT evidence that the line can be
/// parsed, and a router must never advance its source index on it alone — that is
/// precisely the bug this unit removes. Only `parse_router_keyword_line` returning
/// `Some` licenses a router to consume the line.
pub(crate) fn is_keyword_cost_line(lower: &str) -> bool {
    KEYWORD_COST_PREFIXES
        .iter()
        .any(|kw| matches_keyword_prefix_at_word_boundary(lower, kw))
        // CR 702.29e: Typecycling — first word ends in "cycling" but isn't "cycling" itself
        || lower
            .split_whitespace()
            .next()
            .is_some_and(|w| w.ends_with("cycling") && w != "cycling")
        // CR 702.29e: … or its [type] is a multi-word combination ("basic
        // landcycling", "artifact landcycling"), where the fused word is not first.
        || split_typecycling_card_type_phrase(lower).is_some()
}

/// CR 207.2d: the `(label, rest)` split when `line` is a keyword-cost candidate
/// whose leading spaced-dash label is a short ability/flavor word.
///
/// Some ability and flavor words begin with a word that is also a keyword-cost
/// prefix — "Echo of the Lost — During your turn, you may play cards from your
/// graveyard." (Hades, Sorcerer of Eld) matches `is_keyword_cost_line` because
/// "echo" is a candidate prefix at a word boundary, and the label is short
/// enough for `split_short_label_prefix` to read as a keyword-plus-parameter
/// declaration. The label has no rules meaning (CR 207.2d), so a line shaped
/// this way must not be claimed by the generic name/parameter split.
///
/// MEASURED, not assumed: a scan of the `client/public/card-data.json` export's
/// unique `oracle_text` lines (2026-09-30) finds 58 lines that are
/// `is_keyword_cost_line` candidates and carry a spaced dash; 36 of them carry a
/// ≤4-word label per `split_short_label_prefix(text, 4)`. Every one of those 36
/// except Hades is claimed by a dedicated arm BEFORE the decline site (Suspend/
/// Awaken/Reinforce/Prototype/em-dash cost families) or by a router slot before
/// `parse_keyword_line_core` is reached (ability-word-prefixed trigger lines at
/// priority 6b, Strive's pre-loop scan), so declining here removes exactly the
/// fabricated parse and leaves the genuine keyword lines untouched. The brace
/// guard inside `split_short_label_prefix` is what keeps "Prototype {1}{U}{U} —
/// 2/1" out of this class.
pub(crate) fn keyword_candidate_ability_word_label(line: &str) -> Option<(&str, &str)> {
    let lower = line.to_lowercase();
    if !is_keyword_cost_line(&lower) {
        return None;
    }
    split_short_label_prefix(line, 4)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::ability::{AbilityCost, ControllerRef, Effect, FilterProp, SacrificeCost};
    use crate::types::keywords::test_helpers::{mc, payload_bearing_samples};
    use crate::types::keywords::{BestowCost, BlitzCost, EchoCost, EvokeCost};
    use crate::types::mana::ManaCost;
    use crate::types::player::PlayerCounterKind;
    use crate::types::zones::Zone;

    #[test]
    fn granted_mana_cost_stops_before_the_tail() {
        let cases = [
            (
                "offspring {2} as you cast them. tokens created this way aren't legendary.",
                Some(Keyword::Offspring(ManaCost::generic(2))),
            ),
            (
                "ward {1}{w} foo",
                Some(Keyword::Ward(WardCost::Mana(ManaCost::Cost {
                    generic: 1,
                    shards: vec![ManaCostShard::White],
                }))),
            ),
            ("squad costs", None),
            ("plot ", None),
            ("plot:", None),
            ("offspring {0}{oops}", None),
        ];
        let failures: Vec<_> = cases
            .into_iter()
            .filter_map(|(text, expected)| {
                let actual = parse_granted_keyword_fragment(text);
                (actual != expected).then_some((text, actual, expected))
            })
            .collect();
        assert!(failures.is_empty(), "{failures:?}");
    }

    #[test]
    fn valid_granted_mana_costs_keep_their_values() {
        for (text, expected) in [
            (
                "suspend",
                Keyword::Suspend {
                    count: SuspendCount::Fixed(0),
                    cost: ManaCost::zero(),
                },
            ),
            ("miracle {0}", Keyword::Miracle(ManaCost::zero())),
            (
                "cycling 2",
                Keyword::Cycling(CyclingCost::Mana(ManaCost::generic(2))),
            ),
            (
                "suspend 17 — {0}",
                Keyword::Suspend {
                    count: SuspendCount::Fixed(17),
                    cost: ManaCost::zero(),
                },
            ),
        ] {
            assert_eq!(
                parse_granted_keyword_fragment(text),
                Some(expected),
                "{text}"
            );
        }
    }

    #[test]
    fn cost_references_and_qualified_equip_do_not_route_as_declarations() {
        let false_declarations: Vec<_> = [
            r#"Equip costs you pay cost {1} less."#,
            r#"Flashback costs you pay cost {2} less."#,
            r#"Flashback costs your opponents pay cost {2} more."#,
            r#"Buyback costs cost {2} less."#,
            r#"Dash costs you pay cost {2} less (as long as this creature is on the battlefield)."#,
            r#"Blitz costs you pay cost {1} less for each time you've cast your commander from the command zone this game."#,
            r#"Sneak into your parents' closet to get a deck. Your new brother is joining the game."#,
            r#"Equip worthy {1} (A creature is worthy if it's a legendary non-Villain that's red and/or white.)"#,
        ].into_iter().filter_map(|line| {
            parse_router_keyword_line(line).map(|routed| (line, routed.keyword))
        }).collect();
        assert!(false_declarations.is_empty(), "{false_declarations:?}");
    }

    #[test]
    fn nonmana_splice_does_not_route_as_a_mana_declaration() {
        let false_declarations: Vec<_> = [
            r#"Splice onto Arcane—Exile four cards from your graveyard. (As you cast an Arcane spell, you may reveal this card from your hand and pay its splice cost. If you do, add this card's effects to that spell.)"#,
            r#"Splice onto Arcane—Tap an untapped white creature you control. (As you cast an Arcane spell, you may reveal this card from your hand and pay its splice cost. If you do, add this card's effects to that spell.)"#,
            r#"Splice onto Arcane—An opponent gains 5 life. (As you cast an Arcane spell, you may reveal this card from your hand and pay its splice cost. If you do, add this card's effects to that spell.)"#,
            r#"Splice onto Arcane—Sacrifice two Mountains. (As you cast an Arcane spell, you may reveal this card from your hand and pay its splice cost. If you do, add this card's effects to that spell.)"#,
            r#"Splice onto Arcane—Return a blue creature you control to its owner's hand. (As you cast an Arcane spell, you may reveal this card from your hand and pay its splice cost. If you do, add this card's effects to that spell.)"#,
            "Splice onto Arcane—Discard a card with mana value {2}.",
        ].into_iter().filter_map(|line| {
            parse_router_keyword_line(line).map(|routed| (line, routed.keyword))
        }).collect();
        assert!(false_declarations.is_empty(), "{false_declarations:?}");
    }

    #[test]
    fn valid_printed_mana_declarations_keep_their_values() {
        for (line, expected) in [
            (
                "Buyback {3}",
                Keyword::Buyback(BuybackCost::Mana(ManaCost::generic(3))),
            ),
            (
                "Dash {2}{R}",
                Keyword::Dash(ManaCost::Cost {
                    generic: 2,
                    shards: vec![ManaCostShard::Red],
                }),
            ),
            ("Equip {0}", Keyword::Equip(ManaCost::zero())),
            (
                "Awaken 3—{5}{W}",
                Keyword::Awaken {
                    count: 3,
                    cost: ManaCost::Cost {
                        generic: 5,
                        shards: vec![ManaCostShard::White],
                    },
                },
            ),
            (
                "Reinforce 2—{2}{W}",
                Keyword::Reinforce {
                    count: 2,
                    cost: ManaCost::Cost {
                        generic: 2,
                        shards: vec![ManaCostShard::White],
                    },
                },
            ),
            (
                "Splice onto Arcane {1}{R}",
                Keyword::Splice {
                    subtype: "Arcane".into(),
                    cost: ManaCost::Cost {
                        generic: 1,
                        shards: vec![ManaCostShard::Red],
                    },
                },
            ),
        ] {
            assert_eq!(
                parse_router_keyword_line(line).and_then(|routed| routed.keyword),
                Some(expected),
                "{line}"
            );
        }
    }

    #[test]
    fn printed_count_keywords_need_a_readable_cost() {
        let false_declarations: Vec<_> = [
            "Awaken 3",
            "Awaken 3 —",
            "Awaken 3 — prose",
            "Reinforce 3",
            "Reinforce 3 —",
            "Reinforce 3 — prose",
            "Suspend 3 — prose",
        ]
        .into_iter()
        .filter_map(|line| parse_router_keyword_line(line).map(|routed| (line, routed.keyword)))
        .collect();
        assert!(false_declarations.is_empty(), "{false_declarations:?}");
    }

    #[test]
    fn companion_creature_restriction_routes_printed_declaration() {
        let parsed = crate::parser::oracle::parse_oracle_text(
            "Companion — Each creature card in your starting deck is a Cat, Elemental, Nightmare, Dinosaur, or Beast card. (If this card is your chosen companion, you may put it into your hand from outside the game for {3} as a sorcery.)",
            "Kaheera, the Orphanguard",
            &["Companion".to_owned()],
            &["Creature".to_owned()],
            &["Cat".to_owned(), "Beast".to_owned()],
        );
        assert_eq!(
            parsed.extracted_keywords,
            vec![Keyword::Companion(
                CompanionCondition::CreatureTypeRestriction(
                    ["Cat", "Elemental", "Nightmare", "Dinosaur", "Beast"]
                        .map(str::to_owned)
                        .to_vec()
                )
            )]
        );
        assert!(parsed
            .abilities
            .iter()
            .all(|ability| { !matches!(ability.effect.as_ref(), Effect::Unimplemented { .. }) }));
    }

    // Synthetic shape: no printed companion uses the "an <subtype> card" form.
    // Kaheera, the Orphanguard ("... is a Cat, Elemental, Nightmare, Dinosaur,
    // or Beast card.") is the nearest printed witness; this pins the article.
    #[test]
    fn companion_creature_restriction_router_accepts_an() {
        let line = "Companion — Each creature card in your starting deck is an Elf card.";
        assert_eq!(
            parse_router_keyword_list(line, &["companion".to_owned()]),
            Some(vec![Keyword::Companion(
                CompanionCondition::CreatureTypeRestriction(vec!["Elf".to_owned()])
            )])
        );
    }

    #[test]
    fn companion_creature_restriction_router_rejects_malformed_declarations() {
        for tail in [
            "an Aura card.",
            "a Cat or Aura card.",
            "a Cat card while you control a land.",
            "a Cat card and all nonland cards share a card type.",
            "a",
        ] {
            let line = format!("Companion — Each creature card in your starting deck is {tail}");
            assert_eq!(
                parse_router_keyword_list(&line, &["companion".to_owned()]),
                None,
                "{line}"
            );
        }
    }

    // SHAPE: CR 702.5a: public full-card ingestion preserves each printed
    // Enchant restriction; unrelated sibling abilities are not claimed fixed.
    #[test]
    fn enchant_negated_subtype_full_oracle_shape() {
        let cards = [
            ("Puppet Crafting", "Enchant artifact or non-Aura enchantment\nEnchanted permanent is a Construct creature with base power and toughness 5/5 in addition to its other types.\n{4}{G}: Return this card from your graveyard to your hand."),
            ("Aggression", "Enchant non-Wall creature\nEnchanted creature has first strike and trample.\nAt the beginning of the end step of enchanted creature's controller, destroy that creature if it didn't attack this turn."),
            ("Consuming Ferocity", "Enchant non-Wall creature\nEnchanted creature gets +1/+0.\nAt the beginning of your upkeep, put a +1/+0 counter on enchanted creature. If that creature has three or more +1/+0 counters on it, it deals damage equal to its power to its controller, then destroy that creature and it can't be regenerated."),
            ("Krovikan Plague", "Enchant non-Wall creature you control\nWhen this Aura enters, draw a card at the beginning of the next turn's upkeep.\nTap enchanted creature: This Aura deals 1 damage to any target. Put a -0/-1 counter on enchanted creature. Activate only if enchanted creature is untapped."),
        ];
        for (name, oracle) in cards {
            let parsed = crate::parser::oracle::parse_oracle_text(
                oracle,
                name,
                &["enchant".into()],
                &["Enchantment".into()],
                &["Aura".into()],
            );
            let filter = parsed
                .extracted_keywords
                .iter()
                .find_map(|keyword| {
                    if let Keyword::Enchant(filter) = keyword {
                        Some(filter)
                    } else {
                        None
                    }
                })
                .expect("every printed full-card Enchant must be retained");
            if name == "Puppet Crafting" {
                let TargetFilter::Or { filters } = filter else {
                    panic!("expected union")
                };
                assert_eq!(filters.len(), 2);
                let TargetFilter::Typed(artifact) = &filters[0] else {
                    panic!("artifact leg")
                };
                assert_eq!(artifact.type_filters, vec![TypeFilter::Artifact]);
                let TargetFilter::Typed(enchantment) = &filters[1] else {
                    panic!("enchantment leg")
                };
                assert_eq!(
                    enchantment.type_filters,
                    vec![
                        TypeFilter::Enchantment,
                        TypeFilter::Non(Box::new(TypeFilter::Subtype("Aura".into())))
                    ]
                );
                assert!(
                    parsed.parse_warnings.is_empty(),
                    "{:?}",
                    parsed.parse_warnings
                );
                assert!(parsed
                    .abilities
                    .iter()
                    .all(|a| !matches!(*a.effect, Effect::Unimplemented { .. })));
            } else {
                let TargetFilter::Typed(typed) = filter else {
                    panic!("single creature leg")
                };
                assert_eq!(
                    typed.type_filters,
                    vec![
                        TypeFilter::Creature,
                        TypeFilter::Non(Box::new(TypeFilter::Subtype("Wall".into())))
                    ]
                );
                assert_eq!(
                    typed.controller,
                    if name == "Krovikan Plague" {
                        Some(ControllerRef::You)
                    } else {
                        None
                    }
                );
            }
        }
        assert!(try_parse_multi_type_enchant("Enchant artifact or non-Aura enchantment").is_some());
        for phrase in [
            "Enchant artifact or non-Aura",
            "Enchant artifact or non-Aurora enchantment",
            "Enchant artifact or non-Aura enchantment if you control a creature",
        ] {
            assert!(
                try_parse_multi_type_enchant(phrase).is_none(),
                "must decline: {phrase}"
            );
        }
    }

    // SHAPE: CR 702.41a. Exercise both the Oracle-only and MTGJSON routes.
    #[test]
    fn affinity_for_qualities_build_exact_filters() {
        use crate::types::ability::TypedFilter;
        use crate::types::card_type::Supertype;

        let outlaws = ["Assassin", "Mercenary", "Pirate", "Rogue", "Warlock"]
            .map(|name| TypeFilter::Subtype(name.into()))
            .to_vec();
        for (line, filter) in [
            (
                "Affinity for tokens",
                TypedFilter::permanent().properties(vec![FilterProp::Token]),
            ),
            (
                "Affinity for historic permanents",
                TypedFilter::permanent().properties(vec![FilterProp::Historic]),
            ),
            (
                "Affinity for snow lands",
                TypedFilter::land().properties(vec![FilterProp::HasSupertype {
                    value: Supertype::Snow,
                }]),
            ),
            (
                "Affinity for outlaws",
                TypedFilter::new(TypeFilter::AnyOf(outlaws)),
            ),
            (
                "Affinity for Equipment",
                TypedFilter::new(TypeFilter::Artifact).subtype("Equipment".into()),
            ),
        ] {
            let expected = Keyword::Affinity(filter);
            for metadata in [&[][..], &["Affinity".to_string()][..]] {
                let parsed = super::super::oracle::parse_oracle_text(
                    line,
                    "Fixture",
                    metadata,
                    &["Creature".into()],
                    &[],
                );
                assert_eq!(parsed.extracted_keywords, vec![expected.clone()], "{line}");
            }
            assert_eq!(line.parse::<Keyword>().unwrap(), expected, "{line}");
            let colon = line.replacen("Affinity for ", "affinity:", 1);
            assert_eq!(colon.parse::<Keyword>().unwrap(), expected, "{colon}");
        }
    }

    #[test]
    fn affinity_with_an_unsupported_quality_preserves_sibling_abilities() {
        let grant = "Spells you cast have affinity for artifact creatures that weren't originally artifact creatures.";
        let activated =
            "{1}{U}{U}: Target permanent becomes an artifact in addition to its other types.";
        let memnarchitect = super::super::oracle::parse_oracle_text(
            &format!("{grant}\n{activated}"),
            "Memnarchitect",
            &[],
            &["Creature".into()],
            &[],
        );
        assert!(memnarchitect.statics.is_empty());
        assert!(
            memnarchitect.abilities.iter().any(|ability| {
                ability.description.as_deref() == Some(grant)
                    && ability.effect.unimplemented_description().is_some()
            }),
            "{:#?}",
            memnarchitect.abilities
        );
        let standalone = super::super::oracle::parse_oracle_text(
            activated,
            "Memnarchitect",
            &[],
            &["Creature".into()],
            &[],
        );
        assert_eq!(standalone.abilities.len(), 1);
        assert!(!matches!(
            standalone.abilities[0].effect.as_ref(),
            Effect::Unimplemented { .. }
        ));
        assert!(memnarchitect.abilities.iter().any(|ability| {
            ability.kind == standalone.abilities[0].kind
                && ability.cost == standalone.abilities[0].cost
                && ability.effect == standalone.abilities[0].effect
        }));

        let quality = "Affinity for Affinity";
        let cycling = "Affinitycycling {2}";
        assert!(parse_router_keyword_line(quality).is_none());
        let enforcermite = super::super::oracle::parse_oracle_text(
            &format!("{quality}\n{cycling}"),
            "Sojourner's Enforcermite",
            &[
                "Affinity".into(),
                "Affinitycycling".into(),
                "Cycling".into(),
            ],
            &["Artifact".into(), "Creature".into()],
            &[],
        );
        assert!(
            enforcermite.abilities.iter().any(|ability| {
                ability.description.as_deref() == Some(quality)
                    && ability.effect.unimplemented_description().is_some()
            }),
            "{:#?}",
            enforcermite.abilities
        );
        assert_eq!(
            enforcermite.extracted_keywords,
            vec![Keyword::Typecycling {
                cost: ManaCost::generic(2),
                subtype: "Affinity".into(),
            }]
        );
    }

    /// CR 702.29e: a typecycling line whose [type] is a combination of card types
    /// and/or a supertype routes strictly, the type stored title-cased word by word.
    #[test]
    fn typecycling_type_combination_lines_route_strictly() {
        // Sojourner's Companion and Ash Barrens, verbatim with reminder text.
        const SOJOURNER_LINE: &str = "Artifact landcycling {2} ({2}, Discard this card: Search your library for an artifact land card, reveal it, put it into your hand, then shuffle.)";
        const ASH_BARRENS_LINE: &str = "Basic landcycling {1} ({1}, Discard this card: Search your library for a basic land card, reveal it, put it into your hand, then shuffle.)";

        assert_eq!(
            parse_router_keyword_line(SOJOURNER_LINE).and_then(|routed| routed.keyword),
            Some(Keyword::Typecycling {
                cost: ManaCost::generic(2),
                subtype: "Artifact Land".into(),
            })
        );
        // SHAPE (preservation): the stored spelling of the existing combination.
        assert_eq!(
            parse_router_keyword_line(ASH_BARRENS_LINE).and_then(|routed| routed.keyword),
            Some(Keyword::Typecycling {
                cost: ManaCost::generic(1),
                subtype: "Basic Land".into(),
            })
        );

        // Homing Sliver's grant sentence is not a keyword line.
        assert!(parse_router_keyword_line(
            "Each Sliver card in each player's hand has slivercycling {3}."
        )
        .is_none());
        // Synthetic: no printed card puts a condition after a typecycling cost (the
        // nearest printed line is Sojourner's Companion's, above). CR 702.29e gives
        // typecycling no condition, so unexplained trailing text must not be
        // consumed as the keyword.
        assert!(
            parse_router_keyword_line("Artifact landcycling {2} if you control an artifact")
                .is_none()
        );
    }

    /// CR 702.29e + CR 702.41a: Sojourner's Companion's two printed lines are both
    /// keyword declarations; neither leaves an unimplemented ability behind.
    #[test]
    fn sojourners_companion_parses_without_unimplemented() {
        const ORACLE: &str = "Affinity for artifacts\nArtifact landcycling {2} ({2}, Discard this card: Search your library for an artifact land card, reveal it, put it into your hand, then shuffle.)";

        // MTGJSON's keyword array for the card, lowercased as the production
        // parser input is.
        let parsed = super::super::oracle::parse_oracle_text(
            ORACLE,
            "Sojourner's Companion",
            &[
                "affinity".into(),
                "cycling".into(),
                "landcycling".into(),
                "typecycling".into(),
            ],
            &["Artifact".into(), "Creature".into()],
            &["Salamander".into()],
        );

        assert!(
            parsed
                .extracted_keywords
                .contains(&Keyword::Affinity(TypedFilter::new(TypeFilter::Artifact))),
            "{:?}",
            parsed.extracted_keywords
        );
        assert!(
            parsed.extracted_keywords.contains(&Keyword::Typecycling {
                cost: ManaCost::generic(2),
                subtype: "Artifact Land".into(),
            }),
            "{:?}",
            parsed.extracted_keywords
        );
        assert!(
            parsed.abilities.iter().all(|ability| {
                ability.effect.unimplemented_description().is_none()
                    && !matches!(ability.effect.as_ref(), Effect::Unimplemented { .. })
            }),
            "{:#?}",
            parsed.abilities
        );
    }

    #[test]
    fn parse_keyword_line_core_emerge_from_artifact_preserves_quality() {
        let (keyword, remainder) = parse_keyword_line_core("emerge from artifact {5}{b}{b}")
            .expect("artifact-qualified Emerge must parse");
        assert!(remainder.is_empty());
        match keyword {
            Keyword::Emerge(EmergeCost {
                mana_cost,
                sacrifice_filter: TargetFilter::Typed(filter),
            }) => {
                assert_eq!(
                    mana_cost,
                    ManaCost::Cost {
                        shards: vec![ManaCostShard::Black, ManaCostShard::Black],
                        generic: 5,
                    }
                );
                assert_eq!(filter.type_filters, vec![TypeFilter::Artifact]);
            }
            other => panic!("expected artifact-qualified Emerge, got {other:?}"),
        }
    }

    #[test]
    fn parse_keyword_line_core_emerge_from_creature_preserves_quality() {
        let (keyword, remainder) = parse_keyword_line_core("emerge from creature {3}{u}")
            .expect("creature-qualified Emerge must parse");
        assert!(remainder.is_empty());
        match keyword {
            Keyword::Emerge(EmergeCost {
                mana_cost,
                sacrifice_filter: TargetFilter::Typed(filter),
            }) => {
                assert_eq!(
                    mana_cost,
                    ManaCost::Cost {
                        shards: vec![ManaCostShard::Blue],
                        generic: 3,
                    }
                );
                assert_eq!(filter.type_filters, vec![TypeFilter::Creature]);
            }
            other => panic!("expected creature-qualified Emerge, got {other:?}"),
        }
    }

    #[test]
    fn replicate_cost_parsing_preserves_the_keyword_boundary() {
        for (text, remainder) in [
            ("replicate {0}", ""),
            ("replicate — {1}{g}.", "."),
            ("replicate—tap an untapped horror you control.", "."),
            ("replicate—pay {e}{e}{e}.", "."),
            ("replicate—pay three {e}.", "."),
        ] {
            let (keyword, tail) = parse_keyword_line_core(text).unwrap();
            assert!(matches!(keyword, Keyword::Replicate(_)), "{text}");
            assert_eq!(tail, remainder, "{text}");
        }
    }

    #[test]
    fn parse_keyword_line_core_emerge_from_quality_requires_mana_cost() {
        assert!(parse_keyword_line_core("emerge from artifact").is_none());
    }

    #[test]
    fn parse_router_keyword_line_emerge_from_quality_rejects_semantic_suffix() {
        assert!(
            parse_router_keyword_line("Emerge from artifact {5} if you control an Island")
                .is_none(),
            "a semantic suffix must remain unconsumed so the strict router declines the line"
        );
    }

    #[test]
    fn parse_router_keyword_line_entwine_rejects_unconsumed_condition() {
        let res = parse_router_keyword_line("Entwine—Pay 2 life if you control an artifact");
        assert!(
            res.is_none(),
            "entwine with unconsumed conditional text must be rejected, got: {res:?}"
        );
        assert!(
            parse_router_keyword_line("Entwine—Sacrifice two lands. If you control an artifact")
                .is_none(),
            "entwine with trailing conditional text after period must be rejected"
        );
    }

    #[test]
    fn ability_cost_is_fully_typed_recurses_into_one_of() {
        assert!(!ability_cost_is_fully_typed(&AbilityCost::OneOf {
            costs: vec![AbilityCost::Composite {
                costs: vec![AbilityCost::Unimplemented {
                    description: "frobnicate".to_string()
                }]
            }],
        }));
    }

    #[test]
    fn parse_entwine_cost_rejects_composite_with_unimplemented_leg() {
        assert!(
            parse_entwine_cost("Pay 2 life, frobnicate a permanent").is_none(),
            "composite entwine cost with unimplemented leg must return None"
        );
    }

    #[test]
    fn parse_entwine_cost_rejects_choice_cost() {
        assert!(
            parse_entwine_cost("Pay 2 life or sacrifice a creature").is_none(),
            "entwine cost with OneOf choice must return None"
        );
    }

    /// CR 207.2d: an ability/flavor word label that happens to begin with a
    /// keyword-cost prefix ("Echo of the Lost — During your turn, you may play
    /// cards from your graveyard." on Hades, Sorcerer of Eld) is NOT a keyword
    /// declaration. The generic name/parameter split would read the label's first
    /// word as a keyword name and fabricate `Keyword::Echo` from the label,
    /// silently swallowing the labeled ability; both strict router surfaces must
    /// decline the line so it falls through to the static parser.
    #[test]
    fn short_label_prefix_is_not_a_keyword_declaration() {
        let hades = "Echo of the Lost — During your turn, you may play cards from your graveyard.";
        // Reach guard: the line IS a keyword-cost candidate — that is exactly why
        // the fabricated parse was reachable at all. Only the label decline rejects it.
        assert!(
            is_keyword_cost_line(&hades.to_lowercase()),
            "reach: \"echo\" must match the candidate prefix at a word boundary"
        );
        assert_eq!(
            parse_router_keyword_line(hades),
            None,
            "a rules-free ability/flavor word label must not route as a keyword declaration"
        );
        assert_eq!(
            parse_router_keyword_fragment(&hades.to_lowercase()),
            None,
            "the strict fragment sibling must decline the same line"
        );
    }

    /// The genuine `echo` keyword-cost declarations still route: the spaced-mana
    /// form ("Echo {2}") and the CR 702.30a em-dash non-mana form
    /// ("Echo—discard a card.") carry no spaced-dash label, so the label decline
    /// does not apply to either.
    #[test]
    fn real_echo_lines_still_route() {
        assert!(
            matches!(
                parse_router_keyword_line("Echo {2}").map(|routed| routed.keyword),
                Some(Some(Keyword::Echo(_)))
            ),
            "a spaced-mana Echo declaration must still route"
        );
        assert!(
            matches!(
                parse_router_keyword_line("Echo—discard a card.").map(|routed| routed.keyword),
                Some(Some(Keyword::Echo(_)))
            ),
            "the em-dash non-mana Echo declaration must still route"
        );
    }

    /// CR 702.62a: `Suspend N — {cost}` carries a spaced dash and a short label,
    /// so it lies inside the decline predicate's shape — but Suspend's dedicated
    /// arm returns before the decline coordinate and must keep doing so.
    #[test]
    fn suspend_spaced_dash_still_routes() {
        let routed = parse_router_keyword_line("Suspend 17 — {0}")
            .expect("the dedicated Suspend arm must claim the line before the label decline");
        assert!(
            matches!(
                &routed.keyword,
                Some(Keyword::Suspend {
                    count: SuspendCount::Fixed(17),
                    cost,
                }) if *cost == ManaCost::zero()
            ),
            "expected Suspend 17 with cost {{0}}, got {:?}",
            routed.keyword
        );
    }

    #[test]
    fn ward_get_poison_counters_parses_as_player_counter_cost() {
        // Issue #6640 (The Serpent Society): "Ward—Get five poison counters."
        let result = parse_ward_cost("Get five poison counters.");
        assert_eq!(
            result,
            Some(Keyword::Ward(WardCost::GetPlayerCounters {
                counter_kind: PlayerCounterKind::Poison,
                count: 5,
            }))
        );
    }

    #[test]
    fn ward_get_player_counters_accepts_digit_count_and_other_kinds() {
        // Class-level coverage: digit form, and a non-poison counter kind.
        let result = parse_ward_cost("Get 3 experience counters.");
        assert_eq!(
            result,
            Some(Keyword::Ward(WardCost::GetPlayerCounters {
                counter_kind: PlayerCounterKind::Experience,
                count: 3,
            }))
        );
    }

    #[test]
    fn ward_get_a_poison_counter_singular_defaults_to_count_one() {
        let result = parse_ward_cost("Get a poison counter.");
        assert_eq!(
            result,
            Some(Keyword::Ward(WardCost::GetPlayerCounters {
                counter_kind: PlayerCounterKind::Poison,
                count: 1,
            }))
        );
    }

    // Issue #6640 follow-up: counter-shaped "get ... counter(s)" text that
    // fails to parse (malformed count, unknown kind) must fail closed
    // (`None`).
    #[test]
    fn ward_get_counters_with_unparseable_count_fails_closed() {
        let result = parse_ward_cost("Get many poison counters.");
        assert_eq!(result, None);
    }

    #[test]
    fn ward_get_counters_with_unknown_kind_fails_closed() {
        let result = parse_ward_cost("Get five sprocket counters.");
        assert_eq!(result, None);
    }

    fn ward_discard(
        count: u32,
        filter: Option<TargetFilter>,
        selection: crate::types::ability::CardSelectionMode,
    ) -> Option<Keyword> {
        Some(Keyword::Ward(WardCost::Discard {
            count,
            filter,
            selection,
        }))
    }

    fn typed_card(card_type: TypeFilter) -> TargetFilter {
        TargetFilter::Typed(TypedFilter::new(card_type))
    }

    /// CR 701.9b + CR 702.21a: the random-selection axis of a discard ward cost
    /// (Alpharael, Stonechosen: "Ward—Discard a card at random.") is kept, as
    /// is a counted random discard.
    #[test]
    fn ward_discard_at_random_keeps_selection_and_count() {
        use crate::types::ability::CardSelectionMode::{Chosen, Random};
        assert_eq!(
            parse_ward_cost("Discard a card at random."),
            ward_discard(1, None, Random)
        );
        assert_eq!(
            parse_ward_cost("Discard two cards at random."),
            ward_discard(2, None, Random)
        );
        // Reach guard for the negatives below: the chosen form is still chosen.
        assert_eq!(
            parse_ward_cost("Discard a card."),
            ward_discard(1, None, Chosen)
        );
    }

    /// CR 702.21a + CR 205.2a: a card-type list is one discard cost, not a
    /// comma-split compound (Saruman of Many Colors).
    #[test]
    fn ward_discard_typed_list_is_one_filtered_discard() {
        use crate::types::ability::CardSelectionMode::Chosen;
        assert_eq!(
            parse_ward_cost("Discard an enchantment, instant, or sorcery card."),
            ward_discard(
                1,
                Some(TargetFilter::Or {
                    filters: vec![
                        typed_card(TypeFilter::Enchantment),
                        typed_card(TypeFilter::Instant),
                        typed_card(TypeFilter::Sorcery),
                    ],
                }),
                Chosen
            )
        );
        assert_eq!(
            parse_ward_cost("Discard a creature card."),
            ward_discard(1, Some(typed_card(TypeFilter::Creature)), Chosen)
        );
    }

    /// CR 702.21a + CR 701.9a: the count axis is kept.
    #[test]
    fn ward_discard_keeps_count() {
        use crate::types::ability::CardSelectionMode::Chosen;
        assert_eq!(
            parse_ward_cost("Discard two cards."),
            ward_discard(2, None, Chosen)
        );
        assert_eq!(
            parse_ward_cost("Discard a card."),
            ward_discard(1, None, Chosen)
        );
    }

    /// CR 702.21a: a discard cost the grammar does not model fails closed — no
    /// Ward keyword at all — instead of being read as a plain one-card discard.
    #[test]
    fn ward_discard_unmodeled_bodies_fail_closed() {
        use crate::types::ability::CardSelectionMode::Random;
        assert_eq!(
            parse_ward_cost("Discard a card at random."),
            ward_discard(1, None, Random),
            "reach guard: the modeled random form parses"
        );
        for unmodeled in [
            "Discard a creature card at random.",
            "Discard a card or pay {2}.",
            "Discard frobnitz.",
            "Discard your hand.",
            "Discard this card.",
        ] {
            assert_eq!(parse_ward_cost(unmodeled), None, "{unmodeled}");
        }
    }

    /// CR 702.21a: a bare or inflected discard verb is discard-led and fails
    /// closed.
    #[test]
    fn ward_discard_bare_and_inflected_verbs_fail_closed() {
        use crate::types::ability::CardSelectionMode::Chosen;
        assert_eq!(
            parse_ward_cost("Discard a card."),
            ward_discard(1, None, Chosen),
            "reach guard: the modeled form parses"
        );
        for unmodeled in ["Discard.", "Discard", "Discards a card.", "Discarded."] {
            assert_eq!(parse_ward_cost(unmodeled), None, "{unmodeled}");
        }
    }

    /// CR 702.21a + CR 118.3: a discard leg inside a compound cost is part of
    /// the one cost; a leg the grammar declines declines the whole cost rather
    /// than leaving a partial cost.
    #[test]
    fn ward_compound_with_discard_leg() {
        use crate::types::ability::CardSelectionMode::Chosen;
        assert_eq!(
            parse_ward_cost("{2}, Discard a card."),
            Some(Keyword::Ward(WardCost::Compound(vec![
                WardCost::Mana(ManaCost::generic(2)),
                WardCost::Discard {
                    count: 1,
                    filter: None,
                    selection: Chosen,
                },
            ])))
        );
        assert_eq!(parse_ward_cost("{2}, Discard frobnitz."), None);
        assert_eq!(parse_ward_cost("{2}, Discard."), None);
    }

    /// CR 702.21a + CR 118.3: a ward leg is modeled only when its grammar reads all of it.
    #[test]
    fn ward_unmodeled_cost_legs_fail_closed() {
        assert_eq!(
            parse_ward_cost("{2}"),
            Some(Keyword::Ward(WardCost::Mana(ManaCost::generic(2))))
        );
        // No printed Ward has a colored mana cost; extends Captain Howler, Sea Scourge's "Ward—{2}, Pay 2 life.".
        assert_eq!(
            parse_ward_cost("{2}{U}."),
            Some(Keyword::Ward(WardCost::Mana(ManaCost::Cost {
                shards: vec![ManaCostShard::Blue],
                generic: 2,
            })))
        );
        assert_eq!(
            parse_ward_cost("{2}, Pay 2 life."),
            Some(Keyword::Ward(WardCost::Compound(vec![
                WardCost::Mana(ManaCost::generic(2)),
                WardCost::PayLife(2),
            ])))
        );
        assert_eq!(
            parse_ward_cost("Waterbend {4}."),
            Some(Keyword::Ward(WardCost::Waterbend(ManaCost::generic(4))))
        );
        let Some(Keyword::Ward(WardCost::Sacrifice { count: 1, filter })) =
            parse_ward_cost("Sacrifice a permanent with mana value 1 or greater.")
        else {
            panic!("Ulamog's Dreadsire's sacrifice ward must parse");
        };
        let TargetFilter::Typed(typed) = filter else {
            panic!("expected a typed sacrifice filter, got {filter:?}");
        };
        assert!(
            typed
                .properties
                .iter()
                .any(|p| matches!(p, FilterProp::Cmc { .. })),
            "{typed:?}"
        );
        assert!(matches!(
            parse_ward_cost("Sacrifice three nonland permanents."),
            Some(Keyword::Ward(WardCost::Sacrifice { count: 3, .. }))
        ));

        for unmodeled in [
            "Collect evidence 4.",
            "Blight 2 nonsense.",
            // No printed Ward has this shape; extends Auntie Ool, Cursewretch's "Ward—Blight 2.".
            "{2}, Blight X.",
            // No printed Ward has this shape; extends The Unagi of Kyoshi Island's "Ward—Waterbend {4}.".
            "Waterbend frob.",
            // No printed Ward has this shape; extends Ulamog's Dreadsire's sacrifice Ward.
            "Sacrifice a permanent with mana value 1 or greater splorf.",
        ] {
            assert_eq!(parse_ward_cost(unmodeled), None, "{unmodeled}");
        }

        assert_eq!(
            parse_router_keyword_line("Ward\u{2014}{2}, Pay 2 life.").and_then(|r| r.keyword),
            Some(Keyword::Ward(WardCost::Compound(vec![
                WardCost::Mana(ManaCost::generic(2)),
                WardCost::PayLife(2),
            ])))
        );
        assert_eq!(
            parse_router_keyword_line("Ward\u{2014}Waterbend {4}.").and_then(|r| r.keyword),
            Some(Keyword::Ward(WardCost::Waterbend(ManaCost::generic(4))))
        );
        assert_eq!(
            parse_router_keyword_line("Ward\u{2014}{2}, Blight 2.").and_then(|r| r.keyword),
            None
        );
        assert_eq!(
            parse_granted_keyword_fragment("ward\u{2014}blight 2"),
            Some(Keyword::Ward(WardCost::Blight(2)))
        );
        for unread_tail in [
            // No printed Ward has this shape; extends Captain Howler, Sea Scourge's "Ward—{2}, Pay 2 life.".
            "Ward\u{2014}{2} splorf.",
            // No printed Ward has this shape; extends The Unagi of Kyoshi Island's "Ward—Waterbend {4}.".
            "Ward\u{2014}Waterbend {4} splorf.",
        ] {
            assert!(
                parse_router_keyword_line(unread_tail).is_none(),
                "{unread_tail}"
            );
        }
    }

    /// The strict router must not accept a discard ward line with a trailing
    /// clause the keyword grammar never read.
    #[test]
    fn ward_discard_router_rejects_trailing_clause() {
        assert!(parse_router_keyword_line("Ward\u{2014}Discard a card.").is_some());
        // No printed Ward has a conditional tail; extends Forum Necroscribe's "Ward—Discard a card.".
        assert!(parse_router_keyword_line(
            "Ward\u{2014}Discard a card if you control an artifact."
        )
        .is_none());
    }

    #[test]
    fn parse_granted_keyword_fragment_cascade() {
        // CR 702.85a: Cascade is a no-parameter keyword.
        let kw = parse_granted_keyword_fragment("cascade").unwrap();
        assert_eq!(kw, Keyword::Cascade);
    }

    /// CR 702.1 + CR 702.6a: "<keyword> abilities …" refers to abilities with that
    /// keyword and is never a declaration. The generic name/parameter path read the
    /// noun phrase as the parameter and fabricated `Equip {0}` (Nahiri, Storm of
    /// Stone's "equip abilities you activate cost {1} less to activate").
    #[test]
    fn parse_granted_keyword_fragment_rejects_keyword_ability_noun_phrase() {
        for text in [
            "equip abilities you activate cost {1} less to activate",
            "ninjutsu abilities you activate cost {1} less to activate",
            "equip ability",
        ] {
            assert_eq!(parse_granted_keyword_fragment(text), None, "{text}");
        }
        assert_eq!(
            parse_granted_keyword_fragment("equip {2}"),
            Some(Keyword::Equip(ManaCost::Cost {
                shards: vec![],
                generic: 2
            })),
            "control: a real equip declaration still parses"
        );
    }

    /// CR 702.82c: "Devour [quality] N" (Famished Worldsire — "Devour land 3")
    /// puts the count after the type qualifier. The parser must capture BOTH the
    /// count and the quality — the quality axis is the reported bug: dropping it
    /// yields the CR 702.82a creature default for a land-quality card.
    #[test]
    fn parse_granted_keyword_fragment_devour_quality_qualifier_count() {
        // CR 702.82c: land quality — the discriminating case. REVERTS to
        // `quality: Creature` (i.e. this assertion FAILS) if the qualifier is
        // dropped, which is exactly the reported bug.
        assert_eq!(
            parse_granted_keyword_fragment("devour land 3"),
            Some(Keyword::Devour {
                n: 3,
                quality: TypeFilter::Land,
            })
        );
        // CR 702.82a: the plain "Devour N" form defaults to the creature quality.
        assert_eq!(
            parse_granted_keyword_fragment("devour 3"),
            Some(Keyword::Devour {
                n: 3,
                quality: TypeFilter::Creature,
            })
        );
        // CR 702.82c + CR 205.3g: an artifact SUBTYPE quality (Feasting Hobbit —
        // "Devour Food 3") canonicalizes to `Subtype("Food")` so the runtime
        // subtype membership test matches the canonical "Food" name.
        assert_eq!(
            parse_granted_keyword_fragment("devour food 3"),
            Some(Keyword::Devour {
                n: 3,
                quality: TypeFilter::Subtype("Food".to_string()),
            })
        );
        // Regression (BLOCKING 2): a sibling numeric-count keyword still extracts
        // its leading count — the devour-qualifier path did not cannibalize the
        // generic numeric-count branch that Vanishing/Fading/Renown rely on.
        assert_eq!(
            parse_granted_keyword_fragment("vanishing 3"),
            Some(Keyword::Vanishing(3))
        );
    }

    /// CR 702.24: a GRANTED cumulative upkeep (the quoted-ability grant path
    /// routes through `parse_granted_keyword_fragment`) must parse with its cost, like
    /// the top-level keyword-line path — Mana Chains / Dreams of the Dead (mana),
    /// Decomposition (pay-life em-dash form).
    #[test]
    fn parse_granted_keyword_fragment_granted_cumulative_upkeep() {
        assert!(matches!(
            parse_granted_keyword_fragment("cumulative upkeep {1}"),
            Some(Keyword::CumulativeUpkeep(AbilityCost::Mana { .. }))
        ));
        assert!(matches!(
            parse_granted_keyword_fragment("cumulative upkeep {2}"),
            Some(Keyword::CumulativeUpkeep(AbilityCost::Mana { .. }))
        ));
        assert!(matches!(
            parse_granted_keyword_fragment("cumulative upkeep\u{2014}pay 1 life"),
            Some(Keyword::CumulativeUpkeep(AbilityCost::PayLife { .. }))
        ));
    }

    /// CR 702.85c: a spell printing cascade as repeated bare words has one instance
    /// per word; each triggers separately. MTGJSON dedupes the keywords array to a
    /// single "Cascade", so the Oracle line is the sole source of printed
    /// multiplicity — extract_granted_keyword_list must recover every occurrence.
    #[test]
    fn extract_granted_keyword_list_recovers_repeated_cascade_instances() {
        let mtgjson_kws = vec!["cascade".to_string()];
        let two = extract_granted_keyword_list("Cascade, cascade", &mtgjson_kws)
            .expect("repeated cascade line is a keyword line");
        assert_eq!(
            two.iter().filter(|k| matches!(k, Keyword::Cascade)).count(),
            2
        );
        let four = extract_granted_keyword_list("Cascade, cascade, cascade, cascade", &mtgjson_kws)
            .expect("repeated cascade line is a keyword line");
        assert_eq!(
            four.iter()
                .filter(|k| matches!(k, Keyword::Cascade))
                .count(),
            4
        );
    }

    /// CR 702.85c regression guard: a single printed cascade (Bloodbraid Elf) must
    /// still net exactly one instance — recovery must not over-count.
    #[test]
    fn extract_granted_keyword_list_single_cascade_yields_one_instance() {
        let mtgjson_kws = vec!["cascade".to_string()];
        let one = extract_granted_keyword_list("Cascade", &mtgjson_kws)
            .expect("single cascade line is a keyword line");
        assert_eq!(
            one.iter().filter(|k| matches!(k, Keyword::Cascade)).count(),
            1
        );
    }

    /// CR 702.116b: a creature printing myriad as repeated bare words has one
    /// instance per word; each triggers separately. MTGJSON dedupes the keywords
    /// array to a single "Myriad", so the Oracle line is the sole source of printed
    /// multiplicity — extract_granted_keyword_list must recover every occurrence. Scurry of
    /// Squirrels ("Myriad, myriad") is the real card this fixes.
    #[test]
    fn extract_granted_keyword_list_recovers_repeated_myriad_instances() {
        let mtgjson_kws = vec!["myriad".to_string()];
        let two = extract_granted_keyword_list("Myriad, myriad", &mtgjson_kws)
            .expect("repeated myriad line is a keyword line");
        assert_eq!(
            two.iter().filter(|k| matches!(k, Keyword::Myriad)).count(),
            2
        );
    }

    /// CR 702.116b regression guard: a single printed myriad must net exactly one
    /// instance — recovery must not over-count.
    #[test]
    fn extract_granted_keyword_list_single_myriad_yields_one_instance() {
        let mtgjson_kws = vec!["myriad".to_string()];
        let one = extract_granted_keyword_list("Myriad", &mtgjson_kws)
            .expect("single myriad line is a keyword line");
        assert_eq!(
            one.iter().filter(|k| matches!(k, Keyword::Myriad)).count(),
            1
        );
    }

    /// BUILDING-BLOCK / forward-looking test (CR 702.83a: Exalted is a triggered
    /// ability; CR 113.2c: multiple instances of an ability function independently).
    /// Exercises the `instances_function_separately()` recovery path for Exalted at
    /// the building-block level. This is NOT a claim that a specific printed card is
    /// fixed: no clean real "Exalted, exalted" keyword-only line exists yet — the one
    /// candidate (Urza's Dark Cannonball) prints "{cost} — Exalted, exalted", which
    /// the `{cost} —` keyword-line parser does not yet strip (see the deferred-gap
    /// pin below). When a clean printed instance lands, this test already covers it.
    #[test]
    fn extract_granted_keyword_list_recovers_repeated_exalted_instances() {
        let mtgjson_kws = vec!["exalted".to_string()];
        let two = extract_granted_keyword_list("Exalted, exalted", &mtgjson_kws)
            .expect("repeated exalted line is a keyword line");
        assert_eq!(
            two.iter().filter(|k| matches!(k, Keyword::Exalted)).count(),
            2
        );
    }

    /// CR 113.2c / CR 702.83a: Urza's Dark Cannonball prints a keyword line behind
    /// an activation-cost prefix. The prefix is not part of the keyword text, so
    /// `extract_granted_keyword_list` must still recover both Exalted instances.
    #[test]
    fn extract_granted_keyword_list_cost_prefixed_exalted_recovers_instances() {
        let mtgjson_kws = vec!["exalted".to_string()];
        let result = extract_granted_keyword_list("{TK}{TK} — Exalted, exalted", &mtgjson_kws)
            .expect("cost-prefixed repeated exalted line is a keyword line");
        assert_eq!(
            result
                .iter()
                .filter(|k| matches!(k, Keyword::Exalted))
                .count(),
            2
        );
    }

    /// CR 702.39b: repeated Provoke instances each trigger separately. MTGJSON
    /// dedupes the keywords array to one "Provoke", so keyword-line extraction
    /// must recover every printed occurrence before synthesis installs triggers.
    #[test]
    fn extract_granted_keyword_list_recovers_repeated_provoke_instances() {
        let mtgjson_kws = vec!["provoke".to_string()];
        let result = extract_granted_keyword_list("Provoke, provoke", &mtgjson_kws)
            .expect("repeated provoke line is a keyword line");
        assert_eq!(
            result
                .iter()
                .filter(|keyword| matches!(keyword, Keyword::Provoke))
                .count(),
            2
        );
    }

    /// CR 702.60a: Ripple N triggers when the spell is cast. N is captured into
    /// the parameterized `Keyword::Ripple(u32)`; trailing text is rejected.
    #[test]
    fn parse_granted_keyword_fragment_ripple() {
        assert_eq!(
            parse_granted_keyword_fragment("ripple 4"),
            Some(Keyword::Ripple(4)),
            "ripple 4 (Thrumming Stone grant)"
        );
        assert_eq!(
            parse_granted_keyword_fragment("ripple 2"),
            Some(Keyword::Ripple(2)),
            "ripple 2 — N is captured"
        );
        assert_eq!(parse_granted_keyword_fragment("ripple 4 extra"), None);
    }

    /// CR 702.63a: Vanishing N.
    /// CR 702.32a: Fading N.
    /// CR 702.112a: Renown N.
    ///
    /// The numeric-count normalizer must keep the leading integer even when a
    /// trailing clause follows (e.g. Flesh Duplicate's "vanishing 3 if ..."),
    /// instead of feeding the whole remainder to FromStr and falling back. This
    /// tests the building-block class, not a single card.
    #[test]
    fn parse_granted_keyword_fragment_numeric_count_with_trailing_text() {
        // Regression: Flesh Duplicate's conditional except-clause grant.
        assert_eq!(
            parse_granted_keyword_fragment("vanishing 3 if that creature doesn't have vanishing"),
            Some(Keyword::Vanishing(3)),
            "trailing 'if ...' clause must not erase the count"
        );
        // No-trailing-text form is unchanged.
        assert_eq!(
            parse_granted_keyword_fragment("vanishing 3"),
            Some(Keyword::Vanishing(3))
        );
        // CR 702.63b: a single-word bare keyword has no space, so the normalizer's
        // `split_once_on(text, " ")` fails and the line is not recognized here
        // (bare vanishing reaches the engine via the MTGJSON colon-form path, not
        // this Oracle-grant normalizer). This is unchanged pre-existing behavior;
        // the fix must not start spuriously accepting the space-less form.
        assert_eq!(parse_granted_keyword_fragment("vanishing"), None);
        // Fading shares the normalizer with no dedicated arm — proves the class.
        assert_eq!(
            parse_granted_keyword_fragment("fading 2 if it's an artifact"),
            Some(Keyword::Fading(2))
        );
        // Renown's dedicated `all_consuming` arm rejects trailing text, so the
        // trailing-text form falls through to the fixed normalizer.
        assert_eq!(
            parse_granted_keyword_fragment("renown 2 if it's your turn"),
            Some(Keyword::Renown(2))
        );
        // CR 702.122a: Crew N is also a bare-integer count keyword. A conditional
        // grant must keep the leading total-power threshold and drop the trailing
        // clause, exactly like the rest of the class.
        assert_eq!(
            parse_granted_keyword_fragment("crew 2 if it's an artifact"),
            Some(Keyword::Crew {
                power: 2,
                once_per_turn: None,
            })
        );
        // Non-numeric keyword must NOT be hijacked by the numeric branch: the
        // "from " preposition strip still produces a protection target.
        assert!(matches!(
            parse_granted_keyword_fragment("protection from red"),
            Some(Keyword::Protection(_))
        ));
    }

    #[test]
    fn parse_granted_keyword_fragment_bands_with_other_quality() {
        assert_eq!(
            parse_granted_keyword_fragment("bands with other wolves"),
            Some(Keyword::BandsWithOther("Wolf".to_string()))
        );
        assert_eq!(
            parse_granted_keyword_fragment("bands with other legends"),
            Some(Keyword::BandsWithOther("Legend".to_string()))
        );
    }

    #[test]
    fn extract_granted_keyword_list_bands_with_other_quality() {
        let result = extract_granted_keyword_list("Bands with other Wolves", &[])
            .expect("bands with other should parse from Oracle keyword line");
        assert_eq!(result, vec![Keyword::BandsWithOther("Wolf".to_string())]);
    }

    /// CR 702.48a: Offering — the Oracle line "<Subtype> offering (...)" carries
    /// the quality that the bare MTGJSON "Offering" keyword name lacks. Previously
    /// no arm matched, so Keyword::Offering was never produced and the cast path
    /// was unreachable. Quality is canonicalized to subtype casing.
    #[test]
    fn parse_granted_keyword_fragment_offering() {
        assert_eq!(
            parse_granted_keyword_fragment(
                "goblin offering (you may cast this spell any time you could cast an instant \
                 by sacrificing a goblin and paying the difference in mana costs.)"
            ),
            Some(Keyword::Offering("Goblin".to_string())),
            "Patron of the Akki — Goblin offering"
        );
        assert_eq!(
            parse_granted_keyword_fragment("artifact offering (...)"),
            Some(Keyword::Offering("Artifact".to_string())),
            "Blast-Furnace Hellkite — Artifact offering"
        );
        // Not a keyword line: a prose sentence merely ending in "offering".
        assert_eq!(
            parse_granted_keyword_fragment("make a generous offering"),
            None
        );
    }

    #[test]
    fn extract_granted_keyword_list_ripple_preserves_oracle_depth() {
        let mtgjson_kws = vec!["ripple".to_string()];

        let result = extract_granted_keyword_list("Ripple 4", &mtgjson_kws)
            .expect("Ripple N line should be recognized as a keyword line");

        assert_eq!(
            result,
            vec![Keyword::Ripple(4)],
            "Oracle text carries the ripple depth that MTGJSON's bare keyword omits"
        );
    }

    /// CR 702.85a: Full Oracle text for Bloodbraid Elf and Shardless Agent
    /// must parse to include `Keyword::Cascade`. Locks in cascade keyword
    /// extraction for the canonical reference cards so a future parser
    /// regression cannot silently drop it.
    #[test]
    fn parse_oracle_text_extracts_cascade_for_canonical_cards() {
        use crate::parser::oracle::parse_oracle_text;

        let bloodbraid = parse_oracle_text(
            "Haste\nCascade",
            "Bloodbraid Elf",
            &["Haste".to_string(), "Cascade".to_string()],
            &["Creature".to_string()],
            &["Elf".to_string(), "Berserker".to_string()],
        );
        assert!(
            bloodbraid.extracted_keywords.contains(&Keyword::Cascade),
            "Bloodbraid Elf must have Keyword::Cascade extracted, got {:?}",
            bloodbraid.extracted_keywords
        );

        let shardless = parse_oracle_text(
            "Cascade",
            "Shardless Agent",
            &["Cascade".to_string()],
            &["Artifact".to_string(), "Creature".to_string()],
            &["Human".to_string(), "Wizard".to_string()],
        );
        assert!(
            shardless.extracted_keywords.contains(&Keyword::Cascade),
            "Shardless Agent must have Keyword::Cascade extracted, got {:?}",
            shardless.extracted_keywords
        );
    }

    #[test]
    fn parse_oracle_text_extracts_storied_without_mtgjson_keyword_metadata() {
        use crate::parser::oracle::parse_oracle_text;

        for (name, text, types, subtypes) in [
            (
                "Balin, Loremaster",
                "Storied (If you control three or more artifacts, legendaries, and/or Sagas, you have an enduring story for the rest of the game.)\nWhenever Balin or another Dwarf you control enters, you may discard your hand. Draw X cards, where X is the number of cards discarded this way. If you have an enduring story, Balin deals X damage to each opponent.",
                &["Creature"],
                &["Dwarf", "Wizard"],
            ),
            (
                "Ori, Keeper of Songs",
                "Storied (If you control three or more artifacts, legendaries, and/or Sagas, you have an enduring story for the rest of the game.)\nAs long as you have an enduring story, Ori gets +1/+0 and has vigilance.",
                &["Creature"],
                &["Dwarf", "Bard"],
            ),
        ] {
            let parsed = parse_oracle_text(
                text,
                name,
                &[],
                &types.iter().map(ToString::to_string).collect::<Vec<_>>(),
                &subtypes.iter().map(ToString::to_string).collect::<Vec<_>>(),
            );

            assert!(
                parsed.extracted_keywords.contains(&Keyword::Storied),
                "{name} must extract Storied when MTGJSON keyword metadata is absent: {:?}",
                parsed.extracted_keywords
            );
            assert!(
                parsed.abilities.is_empty(),
                "{name} must not retain Storied as an unimplemented ability: {:?}",
                parsed.abilities
            );
        }
    }

    /// CR 702.195a-b (Storied) + CR 502.3 (untap-step restriction): Bombur, Gentle
    /// Dreamer pairs the already-implemented `Storied` keyword with a conditional
    /// "doesn't untap ... unless you have an enduring story" restriction. This
    /// full-card parse proves both halves land correctly in the SAME parse: the
    /// `Storied` reminder-text keyword extraction is untouched, and the second line
    /// becomes a `CantUntap` static gated on `Not(HasEnduringStory)` rather than an
    /// `Effect::Unimplemented` swallow.
    #[test]
    fn parse_oracle_text_bombur_gentle_dreamer_storied_and_conditional_cant_untap() {
        use crate::parser::oracle::parse_oracle_text;
        use crate::types::ability::{StaticCondition, TargetFilter};
        use crate::types::statics::StaticMode;

        let parsed = parse_oracle_text(
            "Storied (If you control three or more artifacts, legendaries, and/or Sagas, you have an enduring story for the rest of the game.)\nBombur doesn't untap during your untap step unless you have an enduring story.",
            "Bombur, Gentle Dreamer",
            &[],
            &["Creature".to_string()],
            &["Dwarf".to_string(), "Bard".to_string()],
        );

        // Storied itself must still be recognized exactly as it is on every other
        // card that carries it (Balin, Ori) — this task must not touch that path.
        assert!(
            parsed.extracted_keywords.contains(&Keyword::Storied),
            "Bombur must extract Storied: {:?}",
            parsed.extracted_keywords
        );

        // No Unimplemented fallback ability anywhere in the parse.
        assert!(
            parsed.abilities.is_empty(),
            "Bombur must not retain any unimplemented fallback ability: {:?}",
            parsed.abilities
        );

        // The "doesn't untap ... unless ..." line must become exactly one CantUntap
        // static, self-targeted, gated on the negated enduring-story condition.
        assert_eq!(
            parsed.statics.len(),
            1,
            "expected exactly one static (CantUntap), got {:?}",
            parsed.statics
        );
        let cant_untap = &parsed.statics[0];
        assert_eq!(cant_untap.mode, StaticMode::CantUntap);
        assert_eq!(cant_untap.affected, Some(TargetFilter::SelfRef));
        assert_eq!(
            cant_untap.condition,
            Some(StaticCondition::Not {
                condition: Box::new(StaticCondition::HasEnduringStory),
            }),
            "unless-clause must negate HasEnduringStory, got {:?}",
            cant_untap.condition
        );
    }

    #[test]
    fn parse_granted_keyword_fragment_toxic() {
        // CR 702.164: Toxic N — parameterized keyword from Oracle text
        let kw = parse_granted_keyword_fragment("toxic 2").unwrap();
        assert_eq!(kw, Keyword::Toxic(2));
    }

    #[test]
    fn parse_granted_keyword_fragment_renown() {
        // CR 702.112a: Renown N — parameterized keyword from Oracle text.
        let kw = parse_granted_keyword_fragment("renown 2").unwrap();
        assert_eq!(kw, Keyword::Renown(2));
    }

    #[test]
    fn parse_granted_keyword_fragment_frenzy() {
        // CR 702.68a: Frenzy N — parameterized keyword from Oracle/grant text.
        let kw = parse_granted_keyword_fragment("frenzy 2").unwrap();
        assert_eq!(kw, Keyword::Frenzy(2));
        // CR 702.68a: the Frenzy Sliver grant line "frenzy 1" must resolve to
        // Frenzy(1), not fall to Unknown/Unimplemented.
        let kw1 = parse_granted_keyword_fragment("frenzy 1").unwrap();
        assert_eq!(kw1, Keyword::Frenzy(1));
    }

    #[test]
    fn parse_granted_keyword_fragment_saddle() {
        // CR 702.171a: Saddle N
        let kw = parse_granted_keyword_fragment("saddle 3").unwrap();
        assert_eq!(kw, Keyword::Saddle(3));
    }

    #[test]
    fn parse_granted_keyword_fragment_soulshift() {
        // CR 702.46: Soulshift N
        let kw = parse_granted_keyword_fragment("soulshift 7").unwrap();
        assert_eq!(kw, Keyword::Soulshift(7));
    }

    #[test]
    fn parse_granted_keyword_fragment_backup() {
        // CR 702.165: Backup N
        let kw = parse_granted_keyword_fragment("backup 1").unwrap();
        assert_eq!(kw, Keyword::Backup(1));
    }

    #[test]
    fn parse_granted_keyword_fragment_squad() {
        // CR 702.157: Squad {cost}
        let kw = parse_granted_keyword_fragment("squad {2}").unwrap();
        assert!(matches!(kw, Keyword::Squad(ManaCost::Cost { .. })));
    }

    #[test]
    fn parse_granted_keyword_fragment_more_than_meets_the_eye() {
        use crate::types::mana::ManaCostShard;
        // CR 702.162a: "more than meets the eye {cost}" — the alternative cost
        // is supplied by the Oracle line. Colored cost case (Flamewar: {B}{R}).
        let kw = parse_granted_keyword_fragment("more than meets the eye {b}{r}").unwrap();
        match kw {
            Keyword::MoreThanMeetsTheEye(ManaCost::Cost { shards, generic }) => {
                assert_eq!(generic, 0);
                assert!(shards.contains(&ManaCostShard::Black));
                assert!(shards.contains(&ManaCostShard::Red));
                assert_eq!(shards.len(), 2);
            }
            other => panic!("expected MoreThanMeetsTheEye({{B}}{{R}}), got {other:?}"),
        }

        // Class-general: a generic + single color cost parses the same way,
        // proving the arm is not specialized to one card's cost.
        let kw2 = parse_granted_keyword_fragment("more than meets the eye {2}{u}").unwrap();
        match kw2 {
            Keyword::MoreThanMeetsTheEye(ManaCost::Cost { shards, generic }) => {
                assert_eq!(generic, 2);
                assert!(shards.contains(&ManaCostShard::Blue));
                assert_eq!(shards.len(), 1);
            }
            other => panic!("expected MoreThanMeetsTheEye({{2}}{{U}}), got {other:?}"),
        }
    }

    #[test]
    fn parse_granted_keyword_fragment_typecycling() {
        // CR 702.29: Typecycling — "plainscycling {2}" is typecycling, not regular cycling
        let kw = parse_granted_keyword_fragment("plainscycling {2}").unwrap();
        assert!(matches!(kw, Keyword::Typecycling { .. }));
        if let Keyword::Typecycling { subtype, .. } = &kw {
            assert_eq!(subtype, "Plains");
        }

        // "forestcycling {1}{G}" — different subtype
        let kw2 = parse_granted_keyword_fragment("forestcycling {1}{G}").unwrap();
        if let Keyword::Typecycling { subtype, .. } = &kw2 {
            assert_eq!(subtype, "Forest");
        }
    }

    #[test]
    fn parse_granted_keyword_fragment_regular_cycling_not_typecycling() {
        // "cycling {2}" must remain regular Cycling, not Typecycling
        let kw = parse_granted_keyword_fragment("cycling {2}").unwrap();
        assert!(matches!(kw, Keyword::Cycling(CyclingCost::Mana(_))));
    }

    #[test]
    fn parse_granted_keyword_fragment_cycling_em_dash_pay_life() {
        // CR 702.29a: Street Wraith — "cycling—pay 2 life" must yield
        // Keyword::Cycling(CyclingCost::NonMana(PayLife { life: 2 })).
        let kw = parse_granted_keyword_fragment("cycling\u{2014}pay 2 life").unwrap();
        let Keyword::Cycling(CyclingCost::NonMana(ac)) = kw else {
            panic!("expected Cycling NonMana variant, got {kw:?}");
        };
        assert!(
            matches!(ac, AbilityCost::PayLife { .. }),
            "expected PayLife, got {ac:?}"
        );
    }

    #[test]
    fn parse_granted_keyword_fragment_cycling_mana_backward_compat() {
        // Regression: plain mana cycling still dispatches through the direct
        // `FromStr` path and yields CyclingCost::Mana (unchanged behaviour).
        let kw = parse_granted_keyword_fragment("cycling {2}").unwrap();
        let Keyword::Cycling(CyclingCost::Mana(_)) = kw else {
            panic!("expected Cycling Mana variant, got {kw:?}");
        };
    }

    #[test]
    fn parse_granted_keyword_fragment_ward_pay_life_equal_to_power() {
        assert_eq!(
            parse_granted_keyword_fragment("ward—pay life equal to this creature's power"),
            Some(Keyword::Ward(WardCost::PayLifeEqualToPower))
        );
        assert_eq!(
            parse_granted_keyword_fragment("ward—pay life equal to ~'s power"),
            Some(Keyword::Ward(WardCost::PayLifeEqualToPower))
        );
    }

    #[test]
    fn parse_granted_keyword_fragment_protection_from_color() {
        use crate::types::keywords::ProtectionTarget;
        use crate::types::mana::ManaColor;

        // CR 702.16: "protection from red" parses to Protection(Color(Red))
        let kw = parse_granted_keyword_fragment("protection from red").unwrap();
        assert_eq!(
            kw,
            Keyword::Protection(ProtectionTarget::Color(ManaColor::Red))
        );

        let kw = parse_granted_keyword_fragment("protection from blue").unwrap();
        assert_eq!(
            kw,
            Keyword::Protection(ProtectionTarget::Color(ManaColor::Blue))
        );
    }

    #[test]
    fn parse_granted_keyword_fragment_protection_from_chosen_color() {
        use crate::types::keywords::ProtectionTarget;

        // CR 702.16: "protection from the chosen color" parses to Protection(ChosenColor)
        let kw = parse_granted_keyword_fragment("protection from the chosen color").unwrap();
        assert_eq!(kw, Keyword::Protection(ProtectionTarget::ChosenColor));
    }

    #[test]
    fn parse_granted_keyword_fragment_protection_from_each_of_your_opponents() {
        use crate::types::ability::ControllerRef;
        use crate::types::keywords::ProtectionTarget;

        // Issue #767 / CR 702.16k: Figure of Fable's Avatar form. Previously
        // fell through to ProtectionTarget::CardType("each of your opponents"),
        // which never matched any source at runtime.
        let kw = parse_granted_keyword_fragment("protection from each of your opponents").unwrap();
        assert_eq!(
            kw,
            Keyword::Protection(ProtectionTarget::FromPlayer(ControllerRef::Opponent))
        );
    }

    #[test]
    fn parse_granted_keyword_fragment_gift_a_card() {
        use crate::types::keywords::GiftKind;
        let kw = parse_granted_keyword_fragment("gift a card").unwrap();
        assert_eq!(kw, Keyword::Gift(GiftKind::Card));
    }

    #[test]
    fn parse_granted_keyword_fragment_gift_a_treasure() {
        use crate::types::keywords::GiftKind;
        let kw = parse_granted_keyword_fragment("gift a treasure").unwrap();
        assert_eq!(kw, Keyword::Gift(GiftKind::Treasure));
    }

    #[test]
    fn parse_granted_keyword_fragment_gift_a_food() {
        use crate::types::keywords::GiftKind;
        let kw = parse_granted_keyword_fragment("gift a food").unwrap();
        assert_eq!(kw, Keyword::Gift(GiftKind::Food));
    }

    #[test]
    fn parse_granted_keyword_fragment_gift_a_tapped_fish() {
        use crate::types::keywords::GiftKind;
        let kw = parse_granted_keyword_fragment("gift a tapped fish").unwrap();
        assert_eq!(kw, Keyword::Gift(GiftKind::TappedFish));
    }

    /// CR 702.174g: the article is part of the printed form and this is the one
    /// kind that takes "an". Matching only "gift a " dropped it, and the outer
    /// scan fell back to the bare `Gift` form, which defaults to `Card` — Perch
    /// Protection promised a card draw instead of a turn (#7286).
    #[test]
    fn parse_granted_keyword_fragment_gift_an_extra_turn() {
        use crate::types::keywords::GiftKind;
        let kw = parse_granted_keyword_fragment("gift an extra turn").unwrap();
        assert_eq!(kw, Keyword::Gift(GiftKind::ExtraTurn));
    }

    #[test]
    fn router_gift_an_extra_turn_preserves_the_tail() {
        use crate::types::keywords::GiftKind;

        assert!(matches!(
            parse_router_keyword_line("Gift an extra turn.").and_then(|routed| routed.keyword),
            Some(Keyword::Gift(GiftKind::ExtraTurn))
        ));
        assert!(
            parse_router_keyword_line("Gift an extra turn if you control a Bird").is_none(),
            "a semantic suffix must remain unconsumed so the strict router declines the line"
        );
    }

    /// The other "an" form, CR 702.174i's Octopus, has no `GiftKind` yet
    /// (Octomancer, #5975). It must keep falling THROUGH the new scan to the
    /// same answer it gave before, so this change touches exactly one card.
    #[test]
    fn parse_granted_keyword_fragment_gift_an_octopus_is_unchanged() {
        assert_eq!(parse_granted_keyword_fragment("gift an octopus"), None);
    }

    /// CR 702.174a: a printed "Gift a/an [something]" line the router cannot type
    /// becomes a `Keyword::Unknown` carrying the printed line (reminder text
    /// stripped): Archival Whorl's "Gift a Rhystic Study" and Octomancer's "Gift an
    /// Octopus (...)". A line the router types keeps its typed route, and a
    /// non-gift line is never captured.
    #[test]
    fn parse_untyped_gift_declaration_captures_only_untyped_gift_lines() {
        assert_eq!(
            parse_untyped_gift_declaration("Gift a Rhystic Study"),
            Some(Keyword::Unknown("Gift a Rhystic Study".to_string()))
        );
        assert_eq!(
            parse_untyped_gift_declaration(
                "Gift an Octopus (You may promise an opponent a gift as you cast this \
                 spell. If you do, when it enters, they create an 8/8 blue Octopus \
                 creature token.)"
            ),
            Some(Keyword::Unknown("Gift an Octopus".to_string()))
        );
        for typed in [
            "Gift a card (You may promise an opponent a gift as you cast this spell. If you do, they draw a card before its other effects.)",
            "Gift a Treasure",
            "Gift a tapped Fish",
            "Gift an extra turn",
        ] {
            assert_eq!(
                parse_untyped_gift_declaration(typed),
                None,
                "{typed}: the router types it, so it keeps its typed route"
            );
        }
        for other in ["Gifted Aetherborn", "Draw a card."] {
            assert_eq!(parse_untyped_gift_declaration(other), None, "{other}");
        }
    }

    #[test]
    fn gift_is_keyword_cost_line() {
        assert!(is_keyword_cost_line("gift a card"));
        assert!(is_keyword_cost_line("gift a treasure"));
        assert!(is_keyword_cost_line("gift a tapped fish"));
    }

    /// CR 702.183a: the Tiered header is a bare keyword line. It is consumed at
    /// Priority 0 by the modal block (`parse_oracle_block`), so the candidate
    /// recognizer must nominate it exactly as it does Spree's.
    #[test]
    fn tiered_is_keyword_cost_line() {
        assert!(is_keyword_cost_line("tiered"));
    }

    #[test]
    fn is_keyword_cost_line_new_keywords() {
        assert!(is_keyword_cost_line("toxic 2"));
        assert!(is_keyword_cost_line("saddle 3"));
        assert!(is_keyword_cost_line("soulshift 7"));
        assert!(is_keyword_cost_line("backup 1"));
        assert!(is_keyword_cost_line("squad {2}"));
    }

    #[test]
    fn is_keyword_cost_line_typecycling() {
        // Typecycling lines should be recognized as keyword cost lines
        assert!(is_keyword_cost_line("plainscycling {2}"));
        assert!(is_keyword_cost_line("forestcycling {1}{G}"));
        assert!(is_keyword_cost_line("islandcycling {2}"));
        // CR 702.29e: a multi-word type combination fuses only its last word.
        assert!(is_keyword_cost_line("basic landcycling {1}"));
        assert!(is_keyword_cost_line("artifact landcycling {2}"));
        // Homing Sliver's grant sentence is not a keyword line: the words before
        // "cycling" are not a type combination and the fused word is not first.
        assert!(!is_keyword_cost_line(
            "each sliver card in each player's hand has slivercycling {3}."
        ));
        // Regular cycling still matches (existing behavior)
        assert!(is_keyword_cost_line("cycling {2}"));
    }

    // --- expand_protection_parts tests ---

    /// CR 702.16i: a bare comma-separated color list continues the "protection
    /// from" prefix. Building-block test with synthetic split input (the real
    /// Swords use "protection from red and from blue" — the already-working
    /// "and from" path — so this exercises the new bare-list branch directly).
    #[test]
    fn expand_protection_bare_color_list_continues_prefix() {
        let expanded = expand_protection_parts(&["protection from white", "blue", "red"]);
        let entries: Vec<&str> = expanded.iter().map(|c| c.as_ref()).collect();
        assert!(
            entries.contains(&"protection from white"),
            "got {entries:?}"
        );
        assert!(entries.contains(&"protection from blue"), "got {entries:?}");
        assert!(entries.contains(&"protection from red"), "got {entries:?}");
        assert_eq!(
            entries.len(),
            3,
            "expected exactly three entries, got {entries:?}"
        );
    }

    /// CR 702.16i + CR 702.16a: Tinfoil Helm — a bare comma-list of subtypes and
    /// "hybrid mana" all continue the "protection from" prefix into eight
    /// separate protection entries. The subtype/quality tokens are non-keywords
    /// (map_keyword → None) so they do NOT reset the list.
    #[test]
    fn expand_protection_tinfoil_bare_subtype_list() {
        // Caller (`split_keyword_list`) has already split on ", and "/", "/" and ",
        // so the Oxford-comma "and " is consumed and each element is a clean token.
        let expanded = expand_protection_parts(&[
            "protection from aliens",
            "birds",
            "eldrazi",
            "lizards",
            "mutants",
            "robots",
            "yetis",
            "hybrid mana",
        ]);
        let protection_entries = expanded
            .iter()
            // allow-noncombinator: test assertion on already-expanded output, not parsing dispatch.
            .filter(|c| c.as_ref().starts_with("protection from "))
            .count();
        assert_eq!(
            protection_entries, 8,
            "expected eight protection entries, got {:?}",
            expanded
        );
    }

    /// CR 702.16i: a genuine trailing keyword (Akroma's "vigilance") ends the
    /// protection list and passes through unexpanded — it must NOT become
    /// "protection vigilance". Synthetic input, robust regardless of the caller
    /// split path.
    #[test]
    fn expand_protection_trailing_keyword_resets() {
        let expanded =
            expand_protection_parts(&["protection from black", "protection from red", "vigilance"]);
        let entries: Vec<&str> = expanded.iter().map(|c| c.as_ref()).collect();
        assert_eq!(
            entries,
            vec!["protection from black", "protection from red", "vigilance"],
            "vigilance must reset the list, not become a protection quality"
        );
    }

    /// CR 702.16i: a multi-word trailing keyword ("first strike") also resets.
    #[test]
    fn expand_protection_trailing_multiword_keyword_resets() {
        let expanded = expand_protection_parts(&["protection from black", "first strike"]);
        let entries: Vec<&str> = expanded.iter().map(|c| c.as_ref()).collect();
        assert_eq!(entries, vec!["protection from black", "first strike"]);
    }

    /// CR 702.16i: a genuine single-word keyword that is NOT a creature subtype
    /// ("haste") still resets the list — subtype precedence must not weaken the
    /// keyword-reset path for non-subtype keywords.
    #[test]
    fn expand_protection_trailing_haste_keyword_resets() {
        let expanded = expand_protection_parts(&["protection from white", "haste"]);
        let entries: Vec<&str> = expanded.iter().map(|c| c.as_ref()).collect();
        assert_eq!(
            entries,
            vec!["protection from white", "haste"],
            "haste is a keyword, not a subtype, so it must reset the list"
        );
        assert!(!crate::parser::oracle_util::is_subtype_word("haste"));
    }

    /// CR 702.16i + CR 205.3 (205.3m creature subtypes): subtype precedence — a recognized creature subtype
    /// is always classified as a bare protection *quality* and continues the
    /// list, even for a token that also collides with a keyword name. This is the
    /// invariant the subtype-precedence branch guarantees: for every recognized
    /// single-word subtype, `is_bare_protection_quality` returns true regardless
    /// of what `map_keyword` would return for that same token. Reverting the
    /// subtype-precedence branch would break this for any subtype that is also a
    /// keyword name (a latent overlap between the growing MTGJSON subtype
    /// vocabulary and the keyword set).
    #[test]
    fn bare_protection_quality_subtype_precedence_over_keyword_collision() {
        use crate::parser::oracle_util::is_subtype_word;

        // Real singular subtypes continue the list (never reset), exercising the
        // subtype-precedence branch directly. `is_subtype_word` matches the
        // singular head, so use singular tokens here.
        for subtype in ["alien", "sliver", "cleric", "dragon"] {
            assert!(
                is_subtype_word(subtype),
                "{subtype} must be a recognized subtype token"
            );
            assert!(
                is_bare_protection_quality(subtype),
                "{subtype} is a recognized subtype and must be a protection quality"
            );
        }

        // Invariant: whenever a single-word token is a recognized subtype, it is
        // a bare quality — independent of its keyword status. This is what makes
        // "protection from <color>, <subtype-that-is-also-a-keyword>, …" continue
        // rather than reset. (No such collision exists in the current vocabulary,
        // so this asserts the guarantee holds for the whole subtype class rather
        // than a single hand-picked token.)
        for token in ["merfolk", "wall", "assassin", "advisor"] {
            if is_subtype_word(token) {
                assert!(
                    is_bare_protection_quality(token),
                    "recognized subtype {token} must always be a protection quality"
                );
            }
        }
    }

    /// CR 702.16i: subtype-and-quality members expand into individual protection
    /// entries alongside colors and never reset, mirroring the Tinfoil Helm class
    /// with a leading color prefix. Regression companion to the subtype-precedence
    /// unit test above at the `expand_protection_parts` seam.
    #[test]
    fn expand_protection_color_then_subtype_list_all_continue() {
        let expanded =
            expand_protection_parts(&["protection from white", "sliver", "cleric", "hybrid mana"]);
        let protection_entries = expanded
            .iter()
            // allow-noncombinator: test assertion on already-expanded output, not parsing dispatch.
            .filter(|c| c.as_ref().starts_with("protection from "))
            .count();
        assert_eq!(
            protection_entries, 4,
            "color + two subtypes + hybrid mana must all expand as protection, got {expanded:?}"
        );
    }

    /// CR 702.16i: a compound rider — "hexproof from that color … and can't be
    /// blocked by creatures of that color" — must NOT swallow the "can't be
    /// blocked …" restriction as a bogus hexproof quality. The verb-clause guard
    /// resets the active prefix so the restriction passes through for the
    /// downstream clause splitter (regression guard for the block-restriction
    /// grant path).
    #[test]
    fn expand_protection_verb_clause_rider_resets() {
        let expanded = expand_protection_parts(&[
            "hexproof from that color until end of turn",
            "can't be blocked by creatures of that color this turn",
        ]);
        let entries: Vec<&str> = expanded.iter().map(|c| c.as_ref()).collect();
        assert!(
            entries.contains(&"can't be blocked by creatures of that color this turn"),
            "restriction rider must pass through unexpanded, got {entries:?}"
        );
        let swallowed = entries.iter().any(|e| {
            // allow-noncombinator: test assertion on already-expanded output, not parsing dispatch.
            e.contains("can't be blocked") && e.starts_with("hexproof from ")
        });
        assert!(
            !swallowed,
            "restriction must not be swallowed as a hexproof quality, got {entries:?}"
        );
    }

    /// CR 702.11d: Nevinyrral, Urborg Tyrant — Oxford-comma `Hexproof from A, B, and C`
    /// expands the final `"and <quality>"` member into its own `hexproof from` entry
    /// while closing the list; a non-quality trailing `"and <keyword>"` (Riftmarked
    /// Knight's `"flanking, protection from white, and haste"`) resets instead.
    #[test]
    fn expand_protection_oxford_comma_hexproof_list() {
        let expanded =
            expand_protection_parts(&["Hexproof from artifacts", "creatures", "and enchantments"]);
        let entries: Vec<&str> = expanded.iter().map(|c| c.as_ref()).collect();
        assert_eq!(
            entries,
            vec![
                "hexproof from artifacts",
                "hexproof from creatures",
                "hexproof from enchantments",
            ],
            "Oxford-comma hexproof list must expand all three card types"
        );

        // Riftmarked Knight: "create a 2/2 black Knight creature token with
        // flanking, protection from white, and haste."
        let reset = expand_protection_parts(&["flanking", "protection from white", "and haste"]);
        let reset_entries: Vec<&str> = reset.iter().map(|c| c.as_ref()).collect();
        assert_eq!(
            reset_entries,
            vec!["flanking", "protection from white", "and haste"],
            "trailing haste after `and ` must stay separate from protection from white"
        );
    }

    #[test]
    fn expand_protection_baneslayer_pattern() {
        // CR 702.16: "protection from Demons and from Dragons" → two Protection keywords
        let keywords = extract_granted_keyword_list(
            "Flying, first strike, lifelink, protection from Demons and from Dragons",
            &[
                "flying".to_string(),
                "first strike".to_string(),
                "lifelink".to_string(),
                "protection".to_string(),
            ],
        )
        .unwrap();
        let protection_count = keywords
            .iter()
            .filter(|k| matches!(k, Keyword::Protection(_)))
            .count();
        assert_eq!(
            protection_count, 2,
            "expected two separate Protection keywords"
        );
    }

    #[test]
    fn expand_protection_two_colors() {
        use crate::types::keywords::ProtectionTarget;
        use crate::types::mana::ManaColor;

        // CR 702.16: "protection from black and from red" → two color protections
        let keywords = extract_granted_keyword_list(
            "Flying, protection from black and from red",
            &["flying".to_string(), "protection".to_string()],
        )
        .unwrap();
        assert!(
            keywords.contains(&Keyword::Protection(ProtectionTarget::Color(
                ManaColor::Black
            )))
        );
        assert!(
            keywords.contains(&Keyword::Protection(ProtectionTarget::Color(
                ManaColor::Red
            )))
        );
    }

    #[test]
    fn expand_protection_three_comma_continuation() {
        // CR 702.16: comma + Oxford comma continuation
        let keywords = extract_granted_keyword_list(
            "First strike, protection from Vampires, from Werewolves, and from Zombies",
            &["first strike".to_string(), "protection".to_string()],
        )
        .unwrap();
        let protection_count = keywords
            .iter()
            .filter(|k| matches!(k, Keyword::Protection(_)))
            .count();
        assert_eq!(
            protection_count, 3,
            "expected three separate Protection keywords"
        );
    }

    #[test]
    fn expand_protection_preserves_qualifier_text() {
        use crate::types::keywords::ProtectionTarget;

        // Emrakul pattern: qualifier text preserved after split
        let keywords = extract_granted_keyword_list(
            "protection from spells and from permanents that were cast this turn",
            &["protection".to_string()],
        )
        .unwrap();
        assert!(
            keywords.contains(&Keyword::Protection(ProtectionTarget::CardType(
                "spells".to_string()
            )))
        );
        assert!(
            keywords.contains(&Keyword::Protection(ProtectionTarget::CardType(
                "permanents that were cast this turn".to_string()
            )))
        );
    }

    #[test]
    fn expand_protection_from_everything_no_split() {
        use crate::types::keywords::ProtectionTarget;

        // CR 702.16j: "protection from everything" → typed `Everything` variant
        // (no " and from " present, no expansion).
        let keywords =
            extract_granted_keyword_list("protection from everything", &["protection".to_string()])
                .unwrap();
        assert_eq!(keywords.len(), 1);
        assert_eq!(
            keywords[0],
            Keyword::Protection(ProtectionTarget::Everything)
        );
    }

    #[test]
    fn expand_protection_single_no_expansion() {
        use crate::types::keywords::ProtectionTarget;
        use crate::types::mana::ManaColor;

        // Single protection — expansion is a no-op
        let keywords = extract_granted_keyword_list(
            "Flying, protection from red",
            &["flying".to_string(), "protection".to_string()],
        )
        .unwrap();
        let prots: Vec<_> = keywords
            .iter()
            .filter(|k| matches!(k, Keyword::Protection(_)))
            .collect();
        assert_eq!(prots.len(), 1);
        assert_eq!(
            prots[0],
            &Keyword::Protection(ProtectionTarget::Color(ManaColor::Red))
        );
    }

    #[test]
    fn expand_protection_non_protection_line_unchanged() {
        // Non-protection keyword line — all matched by MTGJSON, no extracted keywords
        let keywords = extract_granted_keyword_list(
            "Flying, first strike, lifelink",
            &[
                "flying".to_string(),
                "first strike".to_string(),
                "lifelink".to_string(),
            ],
        )
        .unwrap();
        assert!(
            keywords.is_empty(),
            "all keywords matched by MTGJSON, none extracted"
        );
    }

    #[test]
    fn expand_protection_three_way_inline_and_from() {
        use crate::types::keywords::ProtectionTarget;
        use crate::types::mana::ManaColor;

        // Three-way inline split: "protection from red and from blue and from green"
        let keywords = extract_granted_keyword_list(
            "Flying, protection from red and from blue and from green",
            &["flying".to_string(), "protection".to_string()],
        )
        .unwrap();
        assert!(
            keywords.contains(&Keyword::Protection(ProtectionTarget::Color(
                ManaColor::Red
            )))
        );
        assert!(
            keywords.contains(&Keyword::Protection(ProtectionTarget::Color(
                ManaColor::Blue
            )))
        );
        assert!(
            keywords.contains(&Keyword::Protection(ProtectionTarget::Color(
                ManaColor::Green
            )))
        );
    }

    #[test]
    fn expand_protection_from_each_color_to_five_wubrg() {
        use crate::types::keywords::ProtectionTarget;
        use crate::types::mana::ManaColor;

        // CR 702.16 + CR 105.2: "protection from each color" is shorthand for
        // protection from white, blue, black, red, and green simultaneously
        // (Akroma's Will, Iridescent Angel, Spectra Ward, etc.).
        let keywords = extract_granted_keyword_list(
            "Flying, protection from each color",
            &["flying".to_string(), "protection".to_string()],
        )
        .unwrap();
        let prots: Vec<_> = keywords
            .iter()
            .filter_map(|k| match k {
                Keyword::Protection(pt) => Some(pt.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(
            prots.len(),
            5,
            "expected 5 color protections, got {prots:?}"
        );
        for color in [
            ManaColor::White,
            ManaColor::Blue,
            ManaColor::Black,
            ManaColor::Red,
            ManaColor::Green,
        ] {
            assert!(
                prots.contains(&ProtectionTarget::Color(color)),
                "missing Protection(Color({color:?})) in {prots:?}"
            );
        }
    }

    #[test]
    fn expand_protection_from_all_colors_to_five_wubrg() {
        use crate::types::keywords::ProtectionTarget;
        use crate::types::mana::ManaColor;

        // CR 702.16 + CR 105.2: "protection from all colors" is the same
        // shorthand as "from each color" (Pristine Angel pattern, simplified
        // form ignoring the artifact clause).
        let keywords =
            extract_granted_keyword_list("protection from all colors", &["protection".to_string()])
                .unwrap();
        let prots: Vec<_> = keywords
            .iter()
            .filter_map(|k| match k {
                Keyword::Protection(pt) => Some(pt.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(
            prots.len(),
            5,
            "expected 5 color protections, got {prots:?}"
        );
        assert!(prots.contains(&ProtectionTarget::Color(ManaColor::White)));
        assert!(prots.contains(&ProtectionTarget::Color(ManaColor::Blue)));
        assert!(prots.contains(&ProtectionTarget::Color(ManaColor::Black)));
        assert!(prots.contains(&ProtectionTarget::Color(ManaColor::Red)));
        assert!(prots.contains(&ProtectionTarget::Color(ManaColor::Green)));
    }

    #[test]
    fn expand_hexproof_from_each_color_to_five_wubrg() {
        use crate::types::keywords::HexproofFilter;
        use crate::types::mana::ManaColor;

        // CR 702.11d + CR 105.2: "hexproof from each color" — Breaker of
        // Creation. Mirrors the protection-from-each-color expansion.
        let keywords =
            extract_granted_keyword_list("hexproof from each color", &["hexproof".to_string()])
                .unwrap();
        let hf: Vec<_> = keywords
            .iter()
            .filter_map(|k| match k {
                Keyword::HexproofFrom(f) => Some(f.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(hf.len(), 5, "expected 5 color hexproofs, got {hf:?}");
        for color in [
            ManaColor::White,
            ManaColor::Blue,
            ManaColor::Black,
            ManaColor::Red,
            ManaColor::Green,
        ] {
            assert!(
                hf.contains(&HexproofFilter::Color(color)),
                "missing HexproofFrom(Color({color:?})) in {hf:?}"
            );
        }
    }

    #[test]
    fn contains_each_or_all_colors_phrase_word_boundary() {
        // Word-boundary guard: bare phrases match, color-stem extensions don't.
        assert!(super::contains_each_or_all_colors_phrase(
            "protection from each color"
        ));
        assert!(super::contains_each_or_all_colors_phrase(
            "protection from all colors"
        ));
        assert!(super::contains_each_or_all_colors_phrase(
            "protection from each color."
        ));
        assert!(super::contains_each_or_all_colors_phrase(
            "has protection from each color and from artifacts"
        ));
        // Negative: "colored" is not "color"; "colorless" not "colors".
        assert!(!super::contains_each_or_all_colors_phrase(
            "draw a card from each colored permanent"
        ));
        assert!(!super::contains_each_or_all_colors_phrase(
            "search from all colorless lands"
        ));
        // Not a from-phrase at all.
        assert!(!super::contains_each_or_all_colors_phrase(
            "for each color among permanents you control"
        ));
    }

    #[test]
    fn expand_protection_from_each_color_with_trailing_period() {
        use crate::types::keywords::ProtectionTarget;

        // Defensive: if an upstream caller forgets to strip the trailing
        // period, the helper still recognizes the shorthand and emits the
        // 5 typed Color protections rather than falling through to the
        // no-op CardType branch.
        let mut expanded: Vec<Cow<'_, str>> = Vec::new();
        super::push_quality_entry(&mut expanded, "protection from", "each color.");
        assert_eq!(expanded.len(), 5);

        // End-to-end through extract_granted_keyword_list is the more conservative
        // check — current callers do strip the period, so we don't assert
        // on that path. The helper-level guard is what we're locking in.
        let keywords =
            extract_granted_keyword_list("protection from each color", &["protection".to_string()])
                .unwrap();
        let prots = keywords
            .iter()
            .filter(|k| matches!(k, Keyword::Protection(ProtectionTarget::Color(_))))
            .count();
        assert_eq!(prots, 5);
    }

    #[test]
    fn protection_from_each_color_with_qualifier_not_expanded() {
        use crate::types::keywords::ProtectionTarget;

        // Guard: Commander's Plate ("protection from each color that's not in
        // your commander's color identity") and Council Guardian ("protection
        // from each color with the most votes") are dynamic, conditional
        // qualifiers — the "each color" prefix here is NOT the bare 5-WUBRG
        // shorthand. Expansion must leave them untouched: Plate's phrase is typed
        // as `ProtectionTarget::EachColor` and expanded at runtime; Council
        // Guardian's phrase would stay an untyped `CardType` on this path (the
        // card itself is typed per color by the vote parser).
        let keywords = extract_granted_keyword_list(
            "protection from each color that's not in your commander's color identity",
            &["protection".to_string()],
        )
        .unwrap();
        let prots: Vec<_> = keywords
            .iter()
            .filter(|k| matches!(k, Keyword::Protection(_)))
            .collect();
        assert_eq!(
            prots.len(),
            1,
            "qualified 'each color' phrase must not expand, got {prots:?}"
        );
        // Stays one typed EachColor entry (expanded at runtime), not 5 Color entries.
        assert!(
            !matches!(prots[0], Keyword::Protection(ProtectionTarget::Color(_))),
            "qualified 'each color' was wrongly expanded to a Color variant: {prots:?}"
        );
        assert_eq!(
            *prots[0],
            Keyword::Protection(ProtectionTarget::EachColor(
                crate::types::keywords::ProtectionColorSet::OutsideCommanderColorIdentity
            )),
            "Plate's phrase must reach the keyword list as the typed set quality"
        );
    }

    #[test]
    fn extract_granted_keyword_list_transmute() {
        // CR 702.53a: Transmute {cost} — single-keyword line with parameterized cost
        let mtgjson_kws = vec!["transmute".to_string()];

        // Verify parse_granted_keyword_fragment works directly
        let direct = parse_granted_keyword_fragment("transmute {1}{b}{b}");
        assert!(
            direct.is_some(),
            "parse_granted_keyword_fragment should handle 'transmute {{1}}{{b}}{{b}}'"
        );
        assert!(matches!(direct.unwrap(), Keyword::Transmute(_)));

        let result = extract_granted_keyword_list("Transmute {1}{B}{B}", &mtgjson_kws);
        assert!(result.is_some(), "Should recognize as keyword line");
        let keywords = result.unwrap();
        assert_eq!(keywords.len(), 1);
        assert!(matches!(keywords[0], Keyword::Transmute(_)));
    }

    /// CR 702.168d + CR 118.7a: Fugitive Codebreaker's red pip and dynamic
    /// turn-face-up discount both survive keyword extraction.
    #[test]
    fn extract_router_keyword_line_disguise_with_graveyard_reduction() {
        use crate::types::ability::{CountScope, QuantityRef, TypeFilter, ZoneRef};

        let keyword = parse_router_keyword_line(
            "Disguise {5}{R}. This cost is reduced by {1} for each instant and sorcery card in your graveyard. (You may cast this card face down for {3} as a 2/2 creature with ward {2}. Turn it face up any time for its disguise cost.)",
        )
        .and_then(|routed| routed.keyword)
        .expect("compound disguise keyword should extract");
        let Keyword::Disguise(DisguiseCost::Reduced { cost, reduction }) = &keyword else {
            panic!("expected reduced disguise cost, got {keyword:?}");
        };
        assert!(matches!(
            cost,
            ManaCost::Cost { generic: 5, shards }
                if shards.as_slice() == [ManaCostShard::Red]
        ));
        assert_eq!(reduction.amount_per, 1);
        assert!(matches!(
            reduction.count,
            QuantityExpr::Ref {
                qty: QuantityRef::ZoneCardCount {
                    zone: ZoneRef::Graveyard,
                    ref card_types,
                    filter: None,
                    scope: CountScope::Controller,
                },
            } if card_types == &[TypeFilter::Instant, TypeFilter::Sorcery]
        ));

        let serialized = serde_json::to_value(&keyword).expect("serialize reduced disguise");
        let round_trip: Keyword =
            serde_json::from_value(serialized).expect("deserialize reduced disguise");
        assert_eq!(round_trip, keyword);
        let legacy: Keyword = serde_json::from_value(serde_json::json!({
            "Disguise": {"type": "Cost", "generic": 5, "shards": ["Red"]}
        }))
        .expect("legacy disguise mana cost remains readable");
        assert!(matches!(legacy, Keyword::Disguise(DisguiseCost::Mana(_))));

        let parsed = crate::parser::oracle::parse_oracle_text(
            "Prowess, haste\nDisguise {5}{R}. This cost is reduced by {1} for each instant and sorcery card in your graveyard. (You may cast this card face down for {3} as a 2/2 creature with ward {2}. Turn it face up any time for its disguise cost.)\nWhen this creature is turned face up, discard your hand, then draw three cards.",
            "Fugitive Codebreaker",
            &["prowess".to_string(), "haste".to_string(), "disguise".to_string()],
            &["Creature".to_string()],
            &["Human".to_string(), "Detective".to_string()],
        );
        assert!(
            parsed
                .extracted_keywords
                .iter()
                .any(|kw| matches!(kw, Keyword::Disguise(DisguiseCost::Reduced { .. }))),
            "full Oracle parse should retain the reduced disguise cost: {parsed:#?}"
        );
        assert!(
            parsed.parse_warnings.is_empty(),
            "fully represented Fugitive line should not report a swallowed dynamic quantity: {:?}",
            parsed.parse_warnings
        );
    }

    #[test]
    fn parse_granted_keyword_fragment_umbra_and_totem_armor() {
        // CR 702.89a/b: both the current "umbra armor" and the obsolete
        // "totem armor" spelling map to Keyword::TotemArmor.
        assert_eq!(
            parse_granted_keyword_fragment("umbra armor"),
            Some(Keyword::TotemArmor)
        );
        assert_eq!(
            parse_granted_keyword_fragment("totem armor"),
            Some(Keyword::TotemArmor)
        );
    }

    #[test]
    fn extract_granted_keyword_list_umbra_armor_reachable_without_mtgjson_keyword() {
        // CR 702.89a: the Umbra cycle's "Umbra armor (…)" line carries reminder
        // text and is NOT surfaced in MTGJSON's `keywords` array, so it must be
        // recovered from the Oracle line. Regression guard that the runtime
        // umbra-armor replacement is actually reachable (the keyword is produced).
        for line in [
            "Umbra armor (If enchanted permanent would be destroyed, instead remove all damage marked on it and destroy this Aura.)",
            "Totem armor (If enchanted creature would be destroyed, instead remove all damage marked on it and destroy this Aura.)",
        ] {
            let result = extract_granted_keyword_list(line, &[]);
            assert_eq!(
                result,
                Some(vec![Keyword::TotemArmor]),
                "umbra/totem armor line must yield Keyword::TotemArmor, got {result:?} for {line:?}"
            );
        }
    }

    #[test]
    fn extract_granted_keyword_list_splice() {
        // CR 702.47a: Splice onto [type] {cost}
        let mtgjson_kws = vec!["splice".to_string()];
        let result = extract_granted_keyword_list("Splice onto Arcane {1}{W}", &mtgjson_kws);
        assert!(result.is_some(), "Should recognize as keyword line");
        let keywords = result.unwrap();
        assert_eq!(keywords.len(), 1);
        // CR 702.47a: the splice subtype AND its cost must both be captured.
        match &keywords[0] {
            Keyword::Splice { subtype, cost } => {
                assert_eq!(subtype, "Arcane");
                assert_eq!(*cost, crate::types::mana::parse_mtgjson_mana_cost("{1}{W}"));
            }
            other => panic!("expected Keyword::Splice, got {other:?}"),
        }
    }

    #[test]
    fn extract_granted_keyword_list_mobilize_where_x_quantity() {
        use crate::types::ability::{CountScope, QuantityRef, TypeFilter, ZoneRef};

        let mtgjson_kws = vec!["mobilize".to_string()];
        let result = extract_granted_keyword_list(
            "Mobilize X, where X is the number of creature cards in your graveyard",
            &mtgjson_kws,
        )
        .expect("mobilize where-X line should be recognized");

        assert_eq!(result.len(), 1);
        match &result[0] {
            Keyword::Mobilize(QuantityExpr::Ref {
                qty:
                    QuantityRef::ZoneCardCount {
                        zone,
                        card_types,
                        scope,
                        filter: None,
                    },
            }) => {
                assert_eq!(*zone, ZoneRef::Graveyard);
                assert_eq!(card_types, &vec![TypeFilter::Creature]);
                assert_eq!(*scope, CountScope::Controller);
            }
            other => panic!("expected dynamic Mobilize ZoneCardCount, got {other:?}"),
        }
    }

    #[test]
    fn extract_granted_keyword_list_mobilize_fixed_quantity() {
        let mtgjson_kws = vec!["mobilize".to_string()];
        let result = extract_granted_keyword_list("Mobilize 2", &mtgjson_kws)
            .expect("fixed mobilize line should be recognized");

        assert_eq!(
            result,
            vec![Keyword::Mobilize(QuantityExpr::Fixed { value: 2 })]
        );
    }

    #[test]
    fn extract_granted_keyword_list_firebending_source_power() {
        use crate::types::ability::{ObjectScope, QuantityRef};

        let mtgjson_kws = vec!["firebending".to_string()];
        let result =
            extract_granted_keyword_list("Firebending X, where X is ~'s power.", &mtgjson_kws)
                .expect("firebending source-power line should be recognized");

        assert_eq!(result.len(), 1);
        assert!(matches!(
            &result[0],
            Keyword::Firebending(QuantityExpr::Ref {
                qty: QuantityRef::Power {
                    scope: ObjectScope::Source,
                    ..
                }
            })
        ));
    }

    #[test]
    fn extract_granted_keyword_list_firebending_comma_separated_fixed_amounts() {
        let mtgjson_kws = vec![
            "flying".to_string(),
            "firebending".to_string(),
            "menace".to_string(),
            "trample".to_string(),
            "haste".to_string(),
        ];

        let flying = extract_granted_keyword_list("Flying, firebending 2", &mtgjson_kws)
            .expect("comma-separated flying/firebending should parse");
        assert_eq!(
            flying,
            vec![Keyword::Firebending(QuantityExpr::Fixed { value: 2 })]
        );

        let menace = extract_granted_keyword_list("Menace, firebending 3", &mtgjson_kws)
            .expect("comma-separated menace/firebending should parse");
        assert_eq!(
            menace,
            vec![Keyword::Firebending(QuantityExpr::Fixed { value: 3 })]
        );

        let trample_haste =
            extract_granted_keyword_list("Trample, firebending 4, haste", &mtgjson_kws)
                .expect("comma-separated trample/firebending/haste should parse");
        assert_eq!(
            trample_haste,
            vec![Keyword::Firebending(QuantityExpr::Fixed { value: 4 })]
        );
    }

    #[test]
    fn extract_granted_keyword_list_firebending_creatures_you_control() {
        use crate::types::ability::{ControllerRef, QuantityRef, TargetFilter, TypeFilter};

        let mtgjson_kws = vec!["firebending".to_string()];
        let result = extract_granted_keyword_list(
            "Firebending X, where X is the number of creatures you control.",
            &mtgjson_kws,
        )
        .expect("firebending creature-count line should be recognized");

        assert_eq!(result.len(), 1);
        match &result[0] {
            Keyword::Firebending(QuantityExpr::Ref {
                qty:
                    QuantityRef::ObjectCount {
                        filter: TargetFilter::Typed(filter),
                    },
            }) => {
                assert_eq!(filter.type_filters, vec![TypeFilter::Creature]);
                assert_eq!(filter.controller, Some(ControllerRef::You));
            }
            other => panic!("expected dynamic Firebending ObjectCount, got {other:?}"),
        }
    }

    #[test]
    fn extract_granted_keyword_list_firebending_experience_counters() {
        use crate::types::ability::{CountScope, QuantityRef};
        use crate::types::player::PlayerCounterKind;

        let mtgjson_kws = vec!["firebending".to_string()];
        let result = extract_granted_keyword_list(
            "Firebending X, where X is the number of experience counters you have.",
            &mtgjson_kws,
        )
        .expect("firebending experience-count line should be recognized");

        assert_eq!(result.len(), 1);
        assert!(matches!(
            &result[0],
            Keyword::Firebending(QuantityExpr::Ref {
                qty: QuantityRef::PlayerCounter {
                    kind: PlayerCounterKind::Experience,
                    scope: CountScope::Controller,
                }
            })
        ));
    }

    fn craft_keyword(text: &str) -> (TargetFilter, CostObjectCount) {
        match parse_granted_keyword_fragment(text).expect("craft keyword should parse") {
            Keyword::Craft {
                materials, count, ..
            } => (materials, count),
            other => panic!("expected Craft keyword, got {other:?}"),
        }
    }

    fn craft_filter_has_type(filter: &TargetFilter, wanted: &TypeFilter) -> bool {
        match filter {
            TargetFilter::Typed(typed) => typed.type_filters.iter().any(|tf| tf == wanted),
            TargetFilter::Or { filters } => filters
                .iter()
                .any(|filter| craft_filter_has_type(filter, wanted)),
            _ => false,
        }
    }

    #[test]
    fn parse_craft_materials_composes_count_and_type_phrase() {
        let (materials, count) = craft_keyword("craft with two creatures {5}{b}");
        assert_eq!(count, CostObjectCount::exactly(2));
        assert!(craft_filter_has_type(&materials, &TypeFilter::Creature));

        let (materials, count) = craft_keyword("craft with six artifacts {4}");
        assert_eq!(count, CostObjectCount::exactly(6));
        assert!(craft_filter_has_type(&materials, &TypeFilter::Artifact));
    }

    #[test]
    fn parse_craft_materials_supports_at_least_and_subtypes() {
        let (materials, count) = craft_keyword("craft with one or more dinosaurs {4}{r}");
        assert_eq!(count, CostObjectCount::at_least(1));
        assert!(craft_filter_has_type(
            &materials,
            &TypeFilter::Subtype("Dinosaur".to_string())
        ));

        let (materials, count) = craft_keyword("craft with cave {5}{g}");
        assert_eq!(count, CostObjectCount::exactly(1));
        assert!(craft_filter_has_type(
            &materials,
            &TypeFilter::Subtype("Cave".to_string())
        ));
    }

    #[test]
    fn parse_craft_materials_supports_unqualified_one_or_more() {
        let (materials, count) = craft_keyword("craft with one or more {5}");
        assert_eq!(count, CostObjectCount::at_least(1));
        match materials {
            TargetFilter::Or { filters } => assert_eq!(filters.len(), 2),
            other => panic!("expected any-material dual-zone filter, got {other:?}"),
        }
    }

    #[test]
    fn parse_craft_materials_refuses_unmodeled_selection_constraints() {
        for text in [
            "craft with two that share a card type {6}",
            "craft with four or more nonlands with activated abilities {8}{u}",
            "craft with a dinosaur, a merfolk, a pirate, and a vampire {4}",
        ] {
            let parsed = parse_granted_keyword_fragment(text);
            assert!(
                parsed.is_none(),
                "{text} must not parse as an approximate Craft cost, got {parsed:?}"
            );
        }
    }

    #[test]
    fn parse_granted_keyword_fragment_firebending_fixed_amount() {
        assert_eq!(
            parse_granted_keyword_fragment("firebending 5"),
            Some(Keyword::Firebending(QuantityExpr::Fixed { value: 5 }))
        );
    }

    #[test]
    fn extract_granted_keyword_list_bloodthirst_x_overrides_mtgjson_fallback() {
        let result = extract_granted_keyword_list(
            "Bloodthirst X (This creature enters with X +1/+1 counters on it, where X is the damage dealt to your opponents this turn.)",
            &["bloodthirst".to_string()],
        )
        .expect("bloodthirst X line should be recognized");

        assert_eq!(result, vec![Keyword::Bloodthirst(BloodthirstValue::X)]);
    }

    #[test]
    fn parse_granted_keyword_fragment_bloodthirst_fixed_and_x() {
        assert_eq!(
            parse_granted_keyword_fragment("bloodthirst 2").unwrap(),
            Keyword::Bloodthirst(BloodthirstValue::Fixed(2))
        );
        assert_eq!(
            parse_granted_keyword_fragment("bloodthirst x").unwrap(),
            Keyword::Bloodthirst(BloodthirstValue::X)
        );
    }

    #[test]
    fn parse_granted_keyword_fragment_landwalk_variants() {
        // CR 702.14: Landwalk variants from Oracle text
        let kw = parse_granted_keyword_fragment("swampwalk").unwrap();
        assert_eq!(kw, Keyword::Landwalk("Swamp".to_string()));

        let kw = parse_granted_keyword_fragment("islandwalk").unwrap();
        assert_eq!(kw, Keyword::Landwalk("Island".to_string()));

        let kw = parse_granted_keyword_fragment("forestwalk").unwrap();
        assert_eq!(kw, Keyword::Landwalk("Forest".to_string()));
    }

    #[test]
    fn parse_granted_keyword_fragment_unit_keywords() {
        // Unit keywords that should be recognized
        let kw = parse_granted_keyword_fragment("bargain").unwrap();
        assert_eq!(kw, Keyword::Bargain);

        let kw = parse_granted_keyword_fragment("training").unwrap();
        assert_eq!(kw, Keyword::Training);

        let kw = parse_granted_keyword_fragment("jump-start").unwrap();
        assert_eq!(kw, Keyword::JumpStart);

        let kw = parse_granted_keyword_fragment("undaunted").unwrap();
        assert_eq!(kw, Keyword::Undaunted);

        let kw = parse_granted_keyword_fragment("for mirrodin!").unwrap();
        assert_eq!(kw, Keyword::ForMirrodin);
    }

    #[test]
    fn extract_granted_keyword_list_for_mirrodin_without_mtgjson_keyword() {
        let keywords = extract_granted_keyword_list(
            "For Mirrodin! (When this Equipment enters, create a 2/2 red Rebel creature token, then attach this to it.)",
            &[],
        )
        .expect("For Mirrodin! should be extracted even when MTGJSON omits it");

        assert_eq!(keywords, vec![Keyword::ForMirrodin]);
        assert!(
            extract_granted_keyword_list("Flying", &[]).is_none(),
            "the MTGJSON-missing path should stay scoped to known omissions"
        );
    }

    #[test]
    fn is_keyword_cost_line_rejects_trigger_text() {
        // "when you cycle a card" is trigger text, not a keyword cost line
        assert!(!is_keyword_cost_line("when you cycle a card"));
        assert!(!is_keyword_cost_line(
            "whenever you cycle or discard a card"
        ));
    }

    #[test]
    fn is_keyword_cost_line_em_dash() {
        // CR 702.138: Escape uses em-dash separator — must be recognized
        assert!(is_keyword_cost_line(
            "escape\u{2014}{w}, exile two other cards from your graveyard."
        ));
    }

    #[test]
    fn parse_granted_keyword_fragment_escape_em_dash() {
        // CR 702.138a: Escape joins the em-dash alt-cost keyword family.
        // parse_granted_keyword_fragment receives already-lowercased oracle text.
        use crate::types::keywords::EscapeCost;
        let kw = parse_granted_keyword_fragment(
            "escape\u{2014}{2}{u}{r}, exile four other cards from your graveyard",
        )
        .expect("escape em-dash keyword must parse");
        match kw {
            Keyword::Escape(EscapeCost::NonMana(AbilityCost::Composite { costs })) => {
                assert!(
                    matches!(
                        costs.as_slice(),
                        [
                            AbilityCost::Mana { .. },
                            AbilityCost::Exile {
                                count: 4,
                                zone: Some(Zone::Graveyard),
                                ..
                            }
                        ]
                    ),
                    "unexpected escape composite cost: {costs:?}"
                );
            }
            other => panic!("expected Keyword::Escape(NonMana(Composite)), got {other:?}"),
        }
    }

    #[test]
    fn parse_granted_keyword_fragment_suspend() {
        use crate::types::mana::ManaCost;

        // CR 702.62a: Suspend N—{cost}
        let kw = parse_granted_keyword_fragment("suspend 4\u{2014}{u}").unwrap();
        match kw {
            Keyword::Suspend { count, cost } => {
                assert_eq!(count, SuspendCount::Fixed(4));
                assert!(matches!(cost, ManaCost::Cost { generic: 0, shards } if shards.len() == 1));
            }
            other => panic!("Expected Suspend, got {other:?}"),
        }

        // Suspend 1—{R} (Rift Bolt)
        let kw = parse_granted_keyword_fragment("suspend 1\u{2014}{r}").unwrap();
        match kw {
            Keyword::Suspend { count, .. } => assert_eq!(count, SuspendCount::Fixed(1)),
            other => panic!("Expected Suspend, got {other:?}"),
        }
    }

    /// CR 107.3d: suspend X keeps the {X} of its cost; an X no cost gives a value to is
    /// left unread, as is a clause after the cost.
    ///
    /// The first line is Detritivore's as the router passes it: the document parser has
    /// taken off "X can't be 0.", and `raise_suspend_x_floor` adds that floor afterwards.
    /// The unread lines are made up, to check what is refused; Detritivore is the nearest card.
    #[test]
    fn parse_router_keyword_fragment_suspend_x() {
        assert_eq!(
            parse_router_keyword_fragment("suspend x—{x}{3}{r}."),
            Some(Keyword::Suspend {
                count: SuspendCount::X { min: 0 },
                cost: crate::types::mana::parse_mtgjson_mana_cost("{X}{3}{R}"),
            })
        );
        for unread in [
            "suspend x—{3}{r}",
            "suspend x—{x}{3}{r} if you control an artifact",
        ] {
            assert_eq!(parse_router_keyword_fragment(unread), None, "{unread}");
        }
    }

    #[test]
    fn is_keyword_cost_line_suspend() {
        // CR 702.62a: Suspend lines must be recognized as keyword cost lines
        assert!(is_keyword_cost_line("suspend 4\u{2014}{u}"));
        assert!(is_keyword_cost_line("suspend 1\u{2014}{r}"));
    }

    #[test]
    fn parse_prototype_keyword_line_extracts_pt() {
        use crate::types::mana::ManaCost;

        // CR 702.160a + CR 719.3b: "Prototype {cost} — {P}/{T}" carries the
        // alternative power/toughness. The prototype P/T (2/1) must come from the
        // Oracle "— P/T" segment, NOT the card's top-level P/T (Arcane Proxy: 4/3).
        let kw = parse_granted_keyword_fragment("prototype {1}{u}{u} \u{2014} 2/1").unwrap();
        match kw {
            Keyword::Prototype {
                cost,
                power,
                toughness,
            } => {
                assert_eq!(power, Some(2));
                assert_eq!(toughness, Some(1));
                assert!(
                    matches!(cost, ManaCost::Cost { generic: 1, ref shards } if shards.len() == 2),
                    "expected {{1}}{{U}}{{U}}, got {cost:?}"
                );
            }
            other => panic!("Expected Prototype with P/T, got {other:?}"),
        }
    }

    #[test]
    fn parse_prototype_keyword_line_without_pt_falls_through() {
        // Graceful degradation: a cost-only "prototype {2}" line (no "— P/T")
        // must NOT panic — it falls through to the cost-only keyword path.
        let kw = parse_granted_keyword_fragment("prototype {2}");
        if let Some(Keyword::Prototype {
            power, toughness, ..
        }) = kw
        {
            assert_eq!(power, None);
            assert_eq!(toughness, None);
        }
    }

    #[test]
    fn parse_partner_variant_oracle_text() {
        use crate::types::keywords::PartnerType;

        // CR 702.124: Partner variant keywords from Oracle text
        let kw = parse_granted_keyword_fragment(
            "partner\u{2014}character select (you can have two commanders if both have this ability.)",
        ).unwrap();
        assert_eq!(kw, Keyword::Partner(PartnerType::CharacterSelect));

        let kw = parse_granted_keyword_fragment(
            "partner\u{2014}friends forever (you can have two commanders if both have this ability.)",
        ).unwrap();
        assert_eq!(kw, Keyword::Partner(PartnerType::FriendsForever));

        let kw = parse_granted_keyword_fragment(
            "choose a background (you can have a background as a second commander.)",
        )
        .unwrap();
        assert_eq!(kw, Keyword::Partner(PartnerType::ChooseABackground));

        let kw = parse_granted_keyword_fragment(
            "doctor\u{2019}s companion (you can have two commanders if the other is the doctor.)",
        )
        .unwrap();
        assert_eq!(kw, Keyword::Partner(PartnerType::DoctorsCompanion));

        // Also test with straight apostrophe
        let kw = parse_granted_keyword_fragment("doctor's companion").unwrap();
        assert_eq!(kw, Keyword::Partner(PartnerType::DoctorsCompanion));

        // The permissive (embedded-grant) surface discards the remainder by contract:
        // the trailing clause belongs to the enclosing sentence.
        assert_eq!(
            parse_granted_keyword_fragment("choose a background xyzzy"),
            Some(Keyword::Partner(PartnerType::ChooseABackground))
        );
    }

    /// The five lowercase Partner-family spellings `parse_keyword_line_core` claims
    /// (both apostrophes of "Doctor's companion"), with the keyword each yields.
    fn partner_family_spellings() -> [(&'static str, Keyword); 5] {
        use crate::types::keywords::PartnerType;

        [
            (
                "partner\u{2014}character select",
                Keyword::Partner(PartnerType::CharacterSelect),
            ),
            (
                "partner\u{2014}friends forever",
                Keyword::Partner(PartnerType::FriendsForever),
            ),
            (
                "choose a background",
                Keyword::Partner(PartnerType::ChooseABackground),
            ),
            (
                "doctor's companion",
                Keyword::Partner(PartnerType::DoctorsCompanion),
            ),
            (
                "doctor\u{2019}s companion",
                Keyword::Partner(PartnerType::DoctorsCompanion),
            ),
        ]
    }

    // CR 702.124i / CR 702.124k / CR 702.124m: the shared core must report the REAL
    // nom remainder for the Partner family, never a fabricated full consumption.
    #[test]
    fn parse_keyword_line_core_partner_family_returns_real_remainder() {
        for (spelling, keyword) in partner_family_spellings() {
            // Positive guard: the bare declaration is claimed with nothing left over.
            assert_eq!(
                parse_keyword_line_core(spelling),
                Some((keyword.clone(), "")),
                "{spelling}"
            );
            for tail in [" xyzzy", "x", " (reminder.)"] {
                let line = format!("{spelling}{tail}");
                assert_eq!(
                    parse_keyword_line_core(&line),
                    Some((keyword.clone(), tail)),
                    "{line}"
                );
            }
        }

        // CR 702.124j: "Partner with [name]" is typed from MTGJSON; the core declines.
        assert_eq!(
            parse_keyword_line_core("partner with alphinaud leveilleur"),
            None
        );
        assert_eq!(parse_keyword_line_core("partner with "), None);
    }

    #[test]
    fn parse_router_keyword_fragment_partner_family_declines_trailing_prose() {
        for (spelling, keyword) in partner_family_spellings() {
            // Reach guards: the strict fragment reaches the arm and tolerates a
            // terminal period.
            assert_eq!(
                parse_router_keyword_fragment(spelling),
                Some(keyword.clone()),
                "{spelling}"
            );
            assert_eq!(
                parse_router_keyword_fragment(&format!("{spelling}.")),
                Some(keyword.clone()),
                "{spelling}."
            );
            // Semantic prose and a word-boundary violation are both declined.
            assert_eq!(
                parse_router_keyword_fragment(&format!("{spelling} xyzzy")),
                None,
                "{spelling} xyzzy"
            );
            assert_eq!(
                parse_router_keyword_fragment(&format!("{spelling}x")),
                None,
                "{spelling}x"
            );
        }
    }

    #[test]
    fn parse_router_keyword_list_partner_family_reminder_and_prose() {
        use crate::types::keywords::PartnerType;

        fn names(list: &[&str]) -> Vec<String> {
            list.iter().map(|name| (*name).to_string()).collect()
        }

        // Choose a Background: MTGJSON is the typed authority, so a complete
        // declaration emits nothing.
        let background = names(&["choose a background"]);
        for line in [
            "Choose a Background (You can have a Background as a second commander.)",
            "Choose a Background",
        ] {
            assert_eq!(
                parse_router_keyword_list(line, &background),
                Some(Vec::new()),
                "{line}"
            );
        }
        assert_eq!(
            parse_router_keyword_list("Choose a Background xyzzy", &background),
            None
        );

        // Doctor's companion.
        let companion = names(&["doctor's companion"]);
        assert_eq!(
            parse_router_keyword_list(
                "Doctor's companion (You can have two commanders if the other is the Doctor.)",
                &companion
            ),
            Some(Vec::new())
        );
        assert_eq!(
            parse_router_keyword_list("Doctor's companion xyzzy", &companion),
            None
        );

        // MTGJSON names both em-dash variants as plain "Partner", so the Oracle
        // suffix is the only source of the typed variant.
        let partner = names(&["partner"]);
        for (declaration, variant) in [
            (
                "Partner\u{2014}Character select",
                PartnerType::CharacterSelect,
            ),
            (
                "Partner\u{2014}Character select (You can have two commanders if both have this ability.)",
                PartnerType::CharacterSelect,
            ),
            (
                "Partner\u{2014}Friends forever (You can have two commanders if both have this ability.)",
                PartnerType::FriendsForever,
            ),
        ] {
            assert_eq!(
                parse_router_keyword_list(declaration, &partner),
                Some(vec![Keyword::Partner(variant)]),
                "{declaration}"
            );
        }
        for hostile in [
            "Partner\u{2014}Character select xyzzy",
            "Partner\u{2014}Friends forever xyzzy",
        ] {
            assert_eq!(
                parse_router_keyword_list(hostile, &partner),
                None,
                "{hostile}"
            );
        }
    }

    // Contract pin only: this line never reaches the core, because step 2b
    // (`is_partner_declaration_line`) claims it first.
    #[test]
    fn parse_router_keyword_line_partner_declaration_reminder() {
        let routed = parse_router_keyword_line(
            "Partner\u{2014}Character select (You can have two commanders if both have this ability.)",
        )
        .expect("a complete Partner declaration is routed");
        assert_eq!(routed.keyword, None);
        assert_eq!(
            routed.tail.permitted_remainder,
            PermittedKeywordRemainder::ReminderText
        );
    }

    // CR 702.124m: "that has / with <keyword>" requires the keyword text to be fully
    // consumed; the Partner-family arm used to fabricate that.
    #[test]
    fn parse_post_spell_modifier_with_doctors_companion_requires_full_consumption() {
        use crate::parser::oracle_trigger::parse_post_spell_modifier;
        use crate::types::ability::{FilterProp, TargetFilter, TypedFilter};
        use crate::types::keywords::PartnerType;

        assert_eq!(
            parse_post_spell_modifier("with doctor's companion"),
            Some(TargetFilter::Typed(TypedFilter::default().properties(
                vec![FilterProp::WithKeyword {
                    value: Keyword::Partner(PartnerType::DoctorsCompanion),
                }]
            )))
        );
        assert_eq!(
            parse_post_spell_modifier("with doctor's companion xyzzy"),
            None
        );
    }

    // --- CR 702.11f: hexproof from X and from Y expansion ---

    #[test]
    fn expand_hexproof_from_compound() {
        use crate::types::keywords::HexproofFilter;
        use crate::types::mana::ManaColor;

        // CR 702.11f: "hexproof from white and from black" → two HexproofFrom keywords
        let expanded = expand_protection_parts(&["hexproof from white and from black"]);
        assert!(expanded.len() == 2);
        assert_eq!(expanded[0], "hexproof from white");
        assert_eq!(expanded[1], "hexproof from black");

        // Through extract_granted_keyword_list
        let keywords = extract_granted_keyword_list(
            "hexproof from white and from black",
            &["hexproof".to_string()],
        )
        .unwrap();
        assert!(keywords.len() == 2);
        assert_eq!(
            keywords[0],
            Keyword::HexproofFrom(HexproofFilter::Color(ManaColor::White))
        );
        assert_eq!(
            keywords[1],
            Keyword::HexproofFrom(HexproofFilter::Color(ManaColor::Black))
        );
    }

    #[test]
    fn hexproof_from_single_no_expansion() {
        use crate::types::keywords::HexproofFilter;
        use crate::types::mana::ManaColor;

        // Single hexproof-from — no expansion needed
        let keywords =
            extract_granted_keyword_list("hexproof from red", &["hexproof".to_string()]).unwrap();
        let hf: Vec<_> = keywords
            .iter()
            .filter(|k| matches!(k, Keyword::HexproofFrom(_)))
            .collect();
        assert_eq!(hf.len(), 1);
        assert_eq!(
            hf[0],
            &Keyword::HexproofFrom(HexproofFilter::Color(ManaColor::Red))
        );
    }

    #[test]
    fn hexproof_from_oracle_parses() {
        use crate::types::keywords::HexproofFilter;
        use crate::types::mana::ManaColor;

        // parse_granted_keyword_fragment handles "hexproof from red"
        let kw = parse_granted_keyword_fragment("hexproof from red").unwrap();
        assert_eq!(
            kw,
            Keyword::HexproofFrom(HexproofFilter::Color(ManaColor::Red))
        );

        let kw = parse_granted_keyword_fragment("hexproof from artifacts").unwrap();
        assert_eq!(
            kw,
            Keyword::HexproofFrom(HexproofFilter::CardType("artifacts".to_string()))
        );
    }

    /// CR 702.xxx: Paradigm (Strixhaven) — bare-keyword recognition.
    /// Assign when WotC publishes SOS CR update.
    #[test]
    fn parse_granted_keyword_fragment_paradigm() {
        let kw = parse_granted_keyword_fragment("paradigm").unwrap();
        assert_eq!(kw, Keyword::Paradigm);
    }

    /// CR 702.34a: Compound flashback cost ("Flashback—{1}{U}, Pay 3 life") —
    /// Deep Analysis class. Parses to FlashbackCost::NonMana wrapping a
    /// Composite of Mana + PayLife sub-costs. The runtime split
    /// (`split_flashback_cost_components` in casting.rs) routes the mana piece
    /// through the normal mana-payment flow and the life piece through
    /// `pay_additional_cost`.
    #[test]
    fn parse_granted_keyword_fragment_flashback_compound_mana_and_life() {
        use crate::types::ability::QuantityExpr;
        use crate::types::mana::ManaCostShard;

        // Lowercased Oracle text passed through `parse_granted_keyword_fragment` after
        // reminder text is stripped by the upstream pipeline.
        let kw = parse_granted_keyword_fragment("flashback\u{2014}{1}{u}, pay 3 life").unwrap();
        let Keyword::Flashback(FlashbackCost::NonMana(AbilityCost::Composite { costs })) = kw
        else {
            panic!("expected NonMana(Composite), got {:?}", kw);
        };
        assert_eq!(costs.len(), 2);
        let AbilityCost::Mana { cost: mana } = &costs[0] else {
            panic!("expected Mana sub-cost, got {:?}", costs[0]);
        };
        assert_eq!(
            mana,
            &ManaCost::Cost {
                generic: 1,
                shards: vec![ManaCostShard::Blue],
            }
        );
        assert_eq!(
            costs[1],
            AbilityCost::PayLife {
                amount: QuantityExpr::Fixed { value: 3 }
            }
        );
    }

    /// CR 702.129a + CR 602.1a: Champion of Wits family —
    /// "eternalize—{3}{U}{U}, discard a card" must parse to
    /// `Eternalize(EternalizeCost::NonMana(Composite[Mana{3UU}, Discard]))`,
    /// i.e. the discard suffix is NOT dropped.
    #[test]
    fn parse_granted_keyword_fragment_eternalize_em_dash_discard() {
        use crate::types::mana::ManaCostShard;

        let kw =
            parse_granted_keyword_fragment("eternalize\u{2014}{3}{u}{u}, discard a card").unwrap();
        let Keyword::Eternalize(EternalizeCost::NonMana(AbilityCost::Composite { costs })) = kw
        else {
            panic!("expected Eternalize NonMana(Composite), got {kw:?}");
        };
        assert_eq!(
            costs.len(),
            2,
            "mana + discard, no exile-self yet (synthesis)"
        );
        let AbilityCost::Mana { cost: mana } = &costs[0] else {
            panic!("expected Mana sub-cost, got {:?}", costs[0]);
        };
        assert_eq!(
            mana,
            &ManaCost::Cost {
                generic: 3,
                shards: vec![ManaCostShard::Blue, ManaCostShard::Blue],
            }
        );
        assert!(
            matches!(&costs[1], AbilityCost::Discard { .. }),
            "discard suffix must survive, got {:?}",
            costs[1]
        );
    }

    /// CR 702.128a: Embalm em-dash composite cost parses the discard suffix.
    #[test]
    fn parse_granted_keyword_fragment_embalm_em_dash_discard() {
        let kw = parse_granted_keyword_fragment("embalm\u{2014}{2}{w}{w}, discard a card").unwrap();
        let Keyword::Embalm(EmbalmCost::NonMana(AbilityCost::Composite { costs })) = kw else {
            panic!("expected Embalm NonMana(Composite), got {kw:?}");
        };
        assert_eq!(costs.len(), 2);
        assert!(matches!(&costs[0], AbilityCost::Mana { .. }));
        assert!(matches!(&costs[1], AbilityCost::Discard { .. }));
    }

    /// CR 702.152a: Sabin, Master Monk — "Blitz—{2}{R}{R}, Discard a card."
    /// The em-dash blitz form is a compound alternative cost (CR 118.9): the
    /// mana sub-cost is paid as the spell's total cost and the discard is an
    /// additional cost (CR 601.2h). Before this branch existed the whole line
    /// fell through to `Effect::Unimplemented`, so the card had NO blitz at all.
    #[test]
    fn parse_granted_keyword_fragment_blitz_em_dash_discard() {
        use crate::types::keywords::BlitzCost;
        use crate::types::mana::ManaCostShard;

        let kw = parse_granted_keyword_fragment("blitz\u{2014}{2}{r}{r}, discard a card").unwrap();
        let Keyword::Blitz(BlitzCost::NonMana(AbilityCost::Composite { costs })) = kw else {
            panic!("expected Blitz NonMana(Composite), got {kw:?}");
        };
        assert_eq!(costs.len(), 2, "mana + discard");
        let AbilityCost::Mana { cost: mana } = &costs[0] else {
            panic!("expected Mana sub-cost, got {:?}", costs[0]);
        };
        assert_eq!(
            mana,
            &ManaCost::Cost {
                generic: 2,
                shards: vec![ManaCostShard::Red, ManaCostShard::Red],
            }
        );
        assert!(
            matches!(&costs[1], AbilityCost::Discard { .. }),
            "discard suffix must survive, got {:?}",
            costs[1]
        );
    }

    /// CR 702.152a: Tenacious Underdog — "Blitz—{2}{B}{B}, Pay 2 life." The
    /// second (and only other) member of the em-dash blitz class, proving the
    /// branch handles the whole class and not just Sabin's discard shape. This
    /// card carried NO `Unimplemented` marker before the fix — it was a silent
    /// misprice that charged the printed cost.
    #[test]
    fn parse_granted_keyword_fragment_blitz_em_dash_pay_life() {
        use crate::types::ability::QuantityExpr;
        use crate::types::keywords::BlitzCost;
        use crate::types::mana::ManaCostShard;

        let kw = parse_granted_keyword_fragment("blitz\u{2014}{2}{b}{b}, pay 2 life").unwrap();
        let Keyword::Blitz(BlitzCost::NonMana(AbilityCost::Composite { costs })) = kw else {
            panic!("expected Blitz NonMana(Composite), got {kw:?}");
        };
        assert_eq!(costs.len(), 2, "mana + pay-life");
        let AbilityCost::Mana { cost: mana } = &costs[0] else {
            panic!("expected Mana sub-cost, got {:?}", costs[0]);
        };
        assert_eq!(
            mana,
            &ManaCost::Cost {
                generic: 2,
                shards: vec![ManaCostShard::Black, ManaCostShard::Black],
            }
        );
        assert_eq!(
            costs[1],
            AbilityCost::PayLife {
                amount: QuantityExpr::Fixed { value: 2 }
            }
        );
    }

    /// CR 702.152a anti-widening control: the 14 space-form `Blitz {cost}` cards
    /// (Caldaia Guardian, Jaxis, Mayhem Patrol, ...) already worked via the
    /// `FromStr` direct-parse branch and must KEEP producing `BlitzCost::Mana`.
    /// If the new em-dash branch ever swallowed the space form, this flips —
    /// which is what stops the fix widening silently across those 14 cards.
    #[test]
    fn parse_granted_keyword_fragment_blitz_simple_mana_unchanged() {
        use crate::types::keywords::BlitzCost;
        use crate::types::mana::ManaCostShard;

        let kw = parse_granted_keyword_fragment("blitz {2}{g}").unwrap();
        let Keyword::Blitz(BlitzCost::Mana(mana)) = kw else {
            panic!("expected BlitzCost::Mana, got {kw:?}");
        };
        assert_eq!(
            mana,
            ManaCost::Cost {
                generic: 2,
                shards: vec![ManaCostShard::Green],
            }
        );
    }

    /// Regression: pure-mana embalm/eternalize still dispatch through the direct
    /// `FromStr` path to the `Mana` variant (backward compat at the keyword level).
    #[test]
    fn parse_granted_keyword_fragment_eternalize_mana_backward_compat() {
        let kw = parse_granted_keyword_fragment("eternalize {3}{b}{b}").unwrap();
        assert!(matches!(kw, Keyword::Eternalize(EternalizeCost::Mana(_))));
    }

    /// CR 702.34a regression: Battle Screech's tap-creatures flashback shape
    /// must continue to parse to `FlashbackCost::NonMana(TapCreatures)`.
    #[test]
    fn parse_granted_keyword_fragment_flashback_tap_creatures_unchanged() {
        let kw = parse_granted_keyword_fragment(
            "flashback\u{2014}tap three untapped white creatures you control",
        )
        .unwrap();
        let Keyword::Flashback(FlashbackCost::NonMana(AbilityCost::TapCreatures {
            requirement,
            ..
        })) = kw
        else {
            panic!("expected NonMana(TapCreatures), got {:?}", kw);
        };
        assert_eq!(requirement.fixed_count(), Some(3));
    }

    /// CR 702.34a regression: simple `Flashback {cost}` (Cackling Counterpart,
    /// Roar of the Wurm) goes through the FromStr direct-parse branch and
    /// produces `FlashbackCost::Mana`.
    #[test]
    fn parse_granted_keyword_fragment_flashback_simple_mana_unchanged() {
        let kw = parse_granted_keyword_fragment("flashback {3}{g}").unwrap();
        let Keyword::Flashback(FlashbackCost::Mana(_)) = kw else {
            panic!("expected FlashbackCost::Mana, got {:?}", kw);
        };
    }

    /// CR 702.74a + CR 118.9: MH2 Incarnation evoke ("Evoke—Exile a [color]
    /// card from your hand.") parses into `EvokeCost::NonMana(Exile{..})`.
    /// Discriminator for #580: pre-fix `parse_granted_keyword_fragment` returns
    /// `None` for this line (no `evoke—` arm); post-fix returns the typed
    /// non-mana cost so the runtime can surface the alt-cast prompt.
    #[test]
    fn parse_granted_keyword_fragment_evoke_exile_white_card_from_hand() {
        use crate::types::ability::FilterProp;
        use crate::types::keywords::EvokeCost;
        use crate::types::mana::ManaColor;
        use crate::types::zones::Zone;

        let kw = parse_granted_keyword_fragment("evoke\u{2014}exile a white card from your hand.")
            .unwrap();
        let Keyword::Evoke(EvokeCost::NonMana(AbilityCost::Exile {
            count,
            zone,
            filter,
        })) = kw
        else {
            panic!("expected Evoke(NonMana(Exile)), got {:?}", kw);
        };
        assert_eq!(count, 1u32);
        assert_eq!(zone, Some(Zone::Hand));
        // The filter must carry a White color property — verifies Solitude's
        // "white card" Oracle subject mapped through to the typed filter.
        let filter = filter.expect("expected a card-color filter");
        let TargetFilter::Typed(typed) = filter else {
            panic!("expected Typed filter, got {:?}", filter);
        };
        assert!(
            typed.properties.iter().any(|p| {
                matches!(
                    p,
                    FilterProp::HasColor {
                        color: ManaColor::White
                    }
                )
            }),
            "expected a HasColor(White) property on the exile filter, got {:?}",
            typed.properties,
        );
    }

    /// CR 702.74a regression: pure-mana Evoke ({2}{U} Mulldrifter-class) must
    /// continue to flow through the `FromStr` ingestion path and produce
    /// `EvokeCost::Mana`. Guarantees the EvokeCost lift is compatible with
    /// the legacy Lorwyn evoke serialization.
    #[test]
    fn from_str_evoke_pure_mana_unchanged() {
        use crate::types::keywords::EvokeCost;
        use std::str::FromStr;
        let kw = Keyword::from_str("Evoke:2U").unwrap();
        let Keyword::Evoke(EvokeCost::Mana(_)) = kw else {
            panic!("expected Evoke(Mana), got {:?}", kw);
        };
    }

    /// CR 702.120a: Escalate accepts any additional-cost shape, not just mana.
    #[test]
    fn parse_granted_keyword_fragment_escalate_tap_creature_cost() {
        let kw =
            parse_granted_keyword_fragment("escalate\u{2014}tap an untapped creature you control")
                .unwrap();
        let Keyword::Escalate(AbilityCost::TapCreatures { requirement, .. }) = kw else {
            panic!("expected Escalate(TapCreatures), got {:?}", kw);
        };
        assert_eq!(requirement.fixed_count(), Some(1));
    }

    /// CR 303.4a + CR 702.5: "Enchant creature, land, or planeswalker"
    /// (Imprisoned in the Moon) must extract a single `Keyword::Enchant` with a
    /// `TargetFilter::Or` union — not drop the keyword when later legs fail
    /// to match a keyword name.
    #[test]
    fn extract_enchant_multi_type_union() {
        let kws = extract_granted_keyword_list(
            "Enchant creature, land, or planeswalker",
            &["enchant".to_string()],
        )
        .expect("multi-type enchant line should extract a keyword");
        assert_eq!(kws.len(), 1, "expected one enchant keyword");
        let Keyword::Enchant(TargetFilter::Or { filters }) = &kws[0] else {
            panic!("expected Keyword::Enchant(Or), got {:?}", kws[0]);
        };
        assert_eq!(filters.len(), 3);
        let got_types: Vec<_> = filters
            .iter()
            .map(|f| match f {
                TargetFilter::Typed(tf) => tf.type_filters.clone(),
                other => panic!("expected Typed leg, got {other:?}"),
            })
            .collect();
        assert_eq!(
            got_types,
            vec![
                vec![TypeFilter::Creature],
                vec![TypeFilter::Land],
                vec![TypeFilter::Planeswalker],
            ]
        );
    }

    /// Single-type "Enchant creature" must continue to flow through the legacy
    /// MTGJSON-parameterized path (FromStr on `Keyword::Enchant:creature`).
    /// The new multi-type helper only claims lists — single-type lines are
    /// skipped so Pacifism / Rancor / Enchanted-Evening class cards aren't
    /// affected.
    #[test]
    fn extract_enchant_single_type_not_claimed_by_multi_helper() {
        // Single-type enchant with no commas — helper must bail.
        assert!(super::try_parse_multi_type_enchant("Enchant creature").is_none());
        assert!(super::try_parse_multi_type_enchant("Enchant creature you control").is_none());
    }

    /// Controller suffix ("you control") must apply uniformly to every leg of
    /// a multi-type enchant list.
    #[test]
    fn extract_enchant_multi_type_controller_suffix() {
        let kw =
            super::try_parse_multi_type_enchant("Enchant creature or planeswalker you control")
                .expect("multi-type with controller suffix should parse");
        let Keyword::Enchant(TargetFilter::Or { filters }) = kw else {
            panic!("expected Or");
        };
        for leg in &filters {
            let TargetFilter::Typed(tf) = leg else {
                panic!("expected Typed");
            };
            assert_eq!(tf.controller, Some(ControllerRef::You));
        }
    }

    /// CR 205.4a + CR 702.5a: Supertype adjectives belong to the Enchant list
    /// leg they prefix; they must not be dropped or applied to sibling legs.
    #[test]
    fn extract_enchant_multi_type_preserves_per_leg_supertype() {
        use crate::types::card_type::Supertype;

        let kw = super::try_parse_multi_type_enchant("Enchant legendary creature or planeswalker")
            .expect("multi-type with qualified leg should parse");
        let Keyword::Enchant(TargetFilter::Or { filters }) = kw else {
            panic!("expected Or");
        };
        assert_eq!(filters.len(), 2);

        let TargetFilter::Typed(first) = &filters[0] else {
            panic!("expected first Typed leg");
        };
        assert_eq!(first.type_filters, vec![TypeFilter::Creature]);
        assert!(first.properties.contains(&FilterProp::HasSupertype {
            value: Supertype::Legendary
        }));

        let TargetFilter::Typed(second) = &filters[1] else {
            panic!("expected second Typed leg");
        };
        assert_eq!(second.type_filters, vec![TypeFilter::Planeswalker]);
        assert!(
            !second
                .properties
                .iter()
                .any(|prop| matches!(prop, FilterProp::HasSupertype { .. })),
            "supertype leaked to sibling leg: {:?}",
            second.properties
        );
    }

    /// CR 702.5a: "Enchant creature or Food" (Sugar Coat, BLB) — Food is an
    /// artifact subtype, not a core card type, so it requires explicit support
    /// in `parse_enchant_type_leg`. The result must be a two-leg `Or` filter
    /// covering both creatures and Food artifacts.
    #[test]
    fn extract_enchant_creature_or_food_subtype() {
        let kw = super::try_parse_multi_type_enchant("Enchant creature or Food")
            .expect("\"Enchant creature or Food\" should parse");
        let Keyword::Enchant(TargetFilter::Or { ref filters }) = kw else {
            panic!("expected Keyword::Enchant(Or), got {kw:?}");
        };
        assert_eq!(filters.len(), 2, "expected two legs");
        let types: Vec<_> = filters
            .iter()
            .map(|f| match f {
                TargetFilter::Typed(tf) => tf.type_filters.clone(),
                other => panic!("expected Typed leg, got {other:?}"),
            })
            .collect();
        assert_eq!(
            types,
            vec![
                vec![TypeFilter::Creature],
                vec![TypeFilter::Subtype("Food".to_string())],
            ]
        );
    }

    /// CR 702.5a: Artifact subtypes must parse as enchant target legs through
    /// the canonical subtype classifier, not a hand-maintained token subset.
    #[test]
    fn extract_enchant_artifact_subtypes() {
        for subtype in crate::types::card_type::ARTIFACT_SUBTYPES {
            let line = format!("Enchant creature or {subtype}");
            let kw = super::try_parse_multi_type_enchant(&line)
                .unwrap_or_else(|| panic!("\"{}\" should parse", line));
            let Keyword::Enchant(TargetFilter::Or { filters }) = kw else {
                panic!("expected Or for {subtype}");
            };
            assert_eq!(filters.len(), 2);
            let TargetFilter::Typed(tf) = &filters[1] else {
                panic!("expected Typed artifact subtype leg for {subtype}");
            };
            assert_eq!(
                tf.type_filters,
                vec![TypeFilter::Subtype((*subtype).to_string())]
            );
        }

        assert!(
            super::try_parse_multi_type_enchant("Enchant creature or Goblin").is_none(),
            "creature subtypes must not be accepted as artifact enchant target legs"
        );
    }

    // ── Cumulative upkeep display (CR 702.24a) ──

    #[test]
    fn cumulative_upkeep_keyword_display_mana() {
        // CR 702.24a: Mana-only cumulative upkeep renders its cost symbols
        // ("cumulative upkeep — {1}") so tooltips show the payment, not just
        // the bare keyword name.
        let kw = Keyword::CumulativeUpkeep(AbilityCost::Mana {
            cost: ManaCost::generic(1),
        });
        let s = keyword_display_name(&kw);
        // allow-noncombinator: substring assertion on display-formatter output, not parsing dispatch.
        assert!(s.contains("cumulative upkeep"), "{s}");
        // allow-noncombinator: substring assertion on display-formatter output, not parsing dispatch.
        assert!(s.contains("{1}"), "{s}");
    }

    #[test]
    fn cumulative_upkeep_keyword_display_pay_life() {
        // CR 702.24a + CR 119.4: Pay-life cumulative upkeep renders as
        // "cumulative upkeep — Pay N life".
        let kw = Keyword::CumulativeUpkeep(AbilityCost::PayLife {
            amount: QuantityExpr::Fixed { value: 2 },
        });
        let s = keyword_display_name(&kw);
        // allow-noncombinator: substring assertion on display-formatter output, not parsing dispatch.
        assert!(s.contains("cumulative upkeep"), "{s}");
        // allow-noncombinator: substring assertion on display-formatter output, not parsing dispatch.
        assert!(s.contains("Pay 2 life"), "{s}");
    }

    #[test]
    fn cumulative_upkeep_keyword_display_sacrifice() {
        // CR 702.24a: Sacrifice cumulative upkeep renders the subject from
        // the typed filter ("Sacrifice a land" for Polar Kraken).
        use crate::types::ability::{TypeFilter, TypedFilter};
        let kw = Keyword::CumulativeUpkeep(AbilityCost::Sacrifice(SacrificeCost::count(
            TargetFilter::Typed(TypedFilter::new(TypeFilter::Land)),
            1,
        )));
        let s = keyword_display_name(&kw);
        // allow-noncombinator: substring assertion on display-formatter output, not parsing dispatch.
        assert!(s.contains("cumulative upkeep"), "{s}");
        // allow-noncombinator: substring assertion on display-formatter output, not parsing dispatch.
        assert!(s.contains("Sacrifice a land"), "{s}");
    }

    #[test]
    fn cumulative_upkeep_keyword_display_one_of() {
        // CR 702.24a: Disjunctive cumulative upkeep ("{G} or {W}", Elephant
        // Grass) joins each branch with " or ".
        let kw = Keyword::CumulativeUpkeep(AbilityCost::OneOf {
            costs: vec![
                AbilityCost::Mana {
                    cost: ManaCost::Cost {
                        shards: vec![ManaCostShard::Green],
                        generic: 0,
                    },
                },
                AbilityCost::Mana {
                    cost: ManaCost::Cost {
                        shards: vec![ManaCostShard::White],
                        generic: 0,
                    },
                },
            ],
        });
        let s = keyword_display_name(&kw);
        // allow-noncombinator: substring assertion on display-formatter output, not parsing dispatch.
        assert!(s.contains("cumulative upkeep"), "{s}");
        // allow-noncombinator: substring assertion on display-formatter output, not parsing dispatch.
        assert!(s.contains(" or "), "{s}");
        // allow-noncombinator: substring assertion on display-formatter output, not parsing dispatch.
        assert!(s.contains("{G}"), "{s}");
        // allow-noncombinator: substring assertion on display-formatter output, not parsing dispatch.
        assert!(s.contains("{W}"), "{s}");
    }

    /// CR 702.173a: Freerunning recognized by is_keyword_cost_line.
    #[test]
    fn is_keyword_cost_line_freerunning() {
        assert!(is_keyword_cost_line("freerunning {3}{b}{b}"));
        assert!(is_keyword_cost_line("freerunning {1}{b}"));
    }

    /// CR 702.173a: Freerunning parsed from oracle text via parse_granted_keyword_fragment.
    #[test]
    fn parse_granted_keyword_fragment_freerunning() {
        use crate::types::keywords::Keyword;
        let kw = parse_granted_keyword_fragment("freerunning {3}{b}{b}").unwrap();
        match kw {
            Keyword::Freerunning(_cost) => {
                // Successfully parsed — cost structure validated by ManaCost parser
            }
            other => panic!("expected Keyword::Freerunning, got {other:?}"),
        }
    }

    /// Digital-only Alchemy "Starting intensity N" (no CR entry — "intensity" has
    /// zero matches in `docs/MagicCompRules.txt`): the SINGLE keyword-line authority
    /// must read N and claim full consumption. Reverted, every assertion below
    /// returns `None`.
    #[test]
    fn parse_keyword_line_core_reads_starting_intensity() {
        // All four spellings the live corpus prints (0 x7, 1 x6, 2 x4, 3 x3 faces).
        for n in 0..=3u32 {
            assert_eq!(
                parse_keyword_line_core(&format!("starting intensity {n}")),
                Some((Keyword::StartingIntensity(n), "")),
                "the core must read N={n} and claim full consumption"
            );
        }
        // Hostile siblings. These are `None` pre-fix too: the obligation is that the
        // new arm does not start claiming a line that carries no count.
        assert_eq!(parse_keyword_line_core("starting intensity"), None);
        assert_eq!(parse_keyword_line_core("starting intensity x"), None);
    }

    /// The whole-line router entry point (spell priority 9 / permanent priority 13),
    /// including the candidate-prefix gate that rejects before the core is reached.
    #[test]
    fn parse_router_keyword_line_routes_starting_intensity() {
        for (line, n) in [
            ("Starting intensity 0", 0u32),
            ("Starting intensity 1", 1),
            ("Starting intensity 2", 2),
            ("Starting intensity 3", 3),
        ] {
            let routed = parse_router_keyword_line(line)
                .unwrap_or_else(|| panic!("{line:?} must strictly route"));
            assert_eq!(routed.keyword, Some(Keyword::StartingIntensity(n)));
            assert_eq!(
                routed.tail.permitted_remainder,
                PermittedKeywordRemainder::None,
                "{line:?} is fully consumed by the keyword"
            );
        }
        // Unmodelled semantic text must be DECLINED, not absorbed (the
        // KNOWN_NOUN_PARAM_LEAKS obligation).
        assert!(
            parse_router_keyword_line("Starting intensity 0 if you control an artifact").is_none(),
            "a semantic suffix must never be swallowed by the strict router"
        );
        // Same first word, different sentence: the prefix matches the whole phrase at
        // a word boundary, not the bare word "starting".
        assert!(
            parse_router_keyword_line("Starting with you, each player draws a card.").is_none()
        );
    }

    /// The strict LIST router on the route all 20 corpus carriers take (priority 1b),
    /// with production MTGJSON keyword names (lowercased "Intensity").
    #[test]
    fn parse_router_keyword_list_extracts_starting_intensity_with_mtgjson_names() {
        let names = vec!["intensity".to_string()];
        assert_eq!(
            parse_router_keyword_list("Starting intensity 2", &names),
            Some(vec![Keyword::StartingIntensity(2)])
        );
        assert_eq!(
            parse_router_keyword_list("Starting intensity 0", &names),
            Some(vec![Keyword::StartingIntensity(0)])
        );
        // A trailing semantic clause declines the WHOLE line, so it survives for
        // ordinary parsing and stays honestly red.
        assert_eq!(
            parse_router_keyword_list("Starting intensity 2 and draw a card", &names),
            None
        );
    }

    /// The mana arm of every keyword cost type whose `payload_bearing_samples`
    /// entry takes a non-mana arm: the `Mana(ManaCost)` side of the
    /// FlashbackCost family, `DisguiseCost::Mana`, WardCost's mana-bearing
    /// costs, and `AbilityCost::Mana` for the AbilityCost keywords. Plus the
    /// "its mana cost reduced by {N}" placeholder, which the parser emits on
    /// granted keywords (Dream Devourer's foretell) and which is resolved only
    /// at lookup time, so it is a serialized keyword payload. Suspend X is here for
    /// its count: the `payload_bearing_samples` entry takes the fixed one.
    fn mana_arm_samples() -> Vec<Keyword> {
        vec![
            Keyword::Foretell(ManaCost::SelfManaCostReduced { reduction: 2 }),
            Keyword::Bestow(BestowCost::Mana(mc("{3}{G}{G}"))),
            Keyword::Embalm(EmbalmCost::Mana(mc("{3}{W}"))),
            Keyword::Eternalize(EternalizeCost::Mana(mc("{4}{B}{B}"))),
            Keyword::Cycling(CyclingCost::Mana(mc("{2}"))),
            Keyword::Flashback(FlashbackCost::Mana(mc("{1}{U}"))),
            Keyword::Escape(EscapeCost::Mana(mc("{2}{B}"))),
            Keyword::Evoke(EvokeCost::Mana(mc("{2}{U}"))),
            Keyword::Buyback(BuybackCost::Mana(mc("{3}"))),
            Keyword::Echo(EchoCost::Mana(mc("{1}{R}"))),
            Keyword::Blitz(BlitzCost::Mana(mc("{2}{R}"))),
            Keyword::Entwine(EntwineCost::Mana(mc("{2}{R}"))),
            Keyword::Disguise(DisguiseCost::Mana(mc("{1}{W/U}"))),
            Keyword::morph(mc("{2}{R}")),
            Keyword::Ward(WardCost::Mana(mc("{2}"))),
            Keyword::Ward(WardCost::Waterbend(mc("{4}"))),
            Keyword::Ward(WardCost::Compound(vec![
                WardCost::Mana(mc("{2}")),
                WardCost::PayLife(2),
            ])),
            Keyword::CumulativeUpkeep(AbilityCost::Mana { cost: mc("{1}") }),
            Keyword::Escalate(AbilityCost::Mana { cost: mc("{1}{R}") }),
            // CR 107.3d: Detritivore's variable count and its printed floor.
            Keyword::Suspend {
                count: SuspendCount::X { min: 1 },
                cost: mc("{X}{3}{R}"),
            },
        ]
    }

    /// Ward costs parsed from Oracle text (CR 702.21a), keyed by that text. The
    /// first is Captain Howler, Sea Scourge's printed ward; the other two are
    /// parser-accepted compound shapes whose non-mana leg the client cannot
    /// render, which the client must show as no detail rather than as the
    /// mana leg alone.
    fn parsed_ward_samples() -> std::collections::BTreeMap<&'static str, Keyword> {
        [
            "Ward\u{2014}{2}, Pay 2 life.",
            "Ward\u{2014}{2}, Pay life equal to this creature's power.",
            "Ward\u{2014}{1}, Get a poison counter.",
        ]
        .into_iter()
        .map(|oracle| {
            let lower = oracle.to_lowercase();
            let (kw, rest) = crate::parser::oracle_keyword::parse_keyword_line_core(&lower)
                .unwrap_or_else(|| panic!("{oracle} parses as a keyword line"));
            assert!(rest.is_empty(), "{oracle} left {rest:?} unconsumed");
            assert!(
                matches!(&kw, Keyword::Ward(WardCost::Compound(legs)) if legs.len() == 2),
                "{oracle} parses as a two-leg compound ward, got {kw:?}"
            );
            (oracle, kw)
        })
        .collect()
    }

    /// Discard ward costs parsed from Oracle text (CR 702.21a + CR 701.9), keyed
    /// by that text: the plain and random one-card costs, a counted cost, and a
    /// card-type-filtered cost (the client shows no detail for the filtered one).
    fn parsed_ward_discard_samples() -> std::collections::BTreeMap<&'static str, Keyword> {
        [
            "Ward\u{2014}Discard a card.",
            "Ward\u{2014}Discard a card at random.",
            "Ward\u{2014}Discard two cards.",
            "Ward\u{2014}Discard an enchantment, instant, or sorcery card.",
        ]
        .into_iter()
        .map(|oracle| {
            let lower = oracle.to_lowercase();
            let (kw, rest) = crate::parser::oracle_keyword::parse_keyword_line_core(&lower)
                .unwrap_or_else(|| panic!("{oracle} parses as a keyword line"));
            assert!(rest.is_empty(), "{oracle} left {rest:?} unconsumed");
            assert!(
                matches!(&kw, Keyword::Ward(WardCost::Discard { .. })),
                "{oracle} parses as a discard ward, got {kw:?}"
            );
            (oracle, kw)
        })
        .collect()
    }

    /// Engine-authored wire golden for the client's keyword-detail formatter
    /// (`client/src/viewmodel/keywordProps.ts`). The client once formatted a
    /// hand-written, externally tagged `ManaCost` shape that the engine never
    /// emits, and its tests agreed with themselves: every keyword mana cost
    /// rendered blank. Serializing the real payloads here and failing on drift
    /// keeps the client's fixture the engine's actual output.
    #[test]
    fn keyword_payload_wire_golden_matches_the_client_fixture() {
        let mut samples = payload_bearing_samples();
        samples.extend(mana_arm_samples());
        let wire = serde_json::json!({
            "samples": samples,
            "parsed_ward": parsed_ward_samples(),
            "parsed_ward_discard": parsed_ward_discard_samples(),
        });
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../client/src/test/fixtures/keyword-payload-wire.json"
        );
        if std::env::var_os("UPDATE_WIRE_GOLDEN").is_some() {
            std::fs::write(
                path,
                format!("{}\n", serde_json::to_string_pretty(&wire).unwrap()),
            )
            .expect("write the keyword payload golden");
        }
        let committed: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(path).expect("committed keyword payload golden"),
        )
        .expect("the keyword payload golden parses");
        assert_eq!(
            wire, committed,
            "the client's keyword payload golden drifted — re-run with UPDATE_WIRE_GOLDEN=1"
        );
    }
}

/// Plan 02 step 5 item 12 — the exhaustive `is_keyword_cost_line` family registry.
///
/// Every fixed candidate prefix occurs here exactly once, plus the one dynamic
/// typecycling rule. `router_registry_is_set_equal_to_the_candidate_recognizer`
/// asserts set-equality against `KEYWORD_COST_PREFIXES`, so a prefix added to the
/// recognizer without a strict parser, a valid fixture, a semantic-suffix
/// rejection and a declared production reach FAILS THE BUILD.
///
/// That gate is the point. A candidate prefix is a promise that the router can
/// strictly parse the line; an unbacked promise is precisely how a recognizer
/// starts silently swallowing card text.
///
/// Fixtures are VERBATIM current corpus lines (MTGJSON AtomicCards, 41,270 unique
/// Oracle lines), not synthetic spellings — the plan's own reconciliation
/// instruction. Where the plan's synthetic differed from the live grammar it was
/// replaced without changing the prefix-set obligation (e.g. the real line is
/// title-case "More Than Meets the Eye", and Affinity's real parameter is a
/// creature type, not "artifacts").
#[cfg(test)]
mod router_registry_tests {
    use super::*;

    /// Where a candidate prefix's line actually commits in production.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum ProductionReach {
        /// The generic strict router at spell priority 9 / permanent priority 13.
        KeywordCostLine,
        /// Commits through an earlier TYPED route that returns an ability / modal /
        /// additional-cost rather than a generic keyword (Equip, Spree, Strive).
        /// The generic router must not manufacture a keyword for these.
        SpecializedTypedRoute,
        /// CR 701.59 Collect Evidence and CR 701.67 Waterbend are keyword ACTIONS,
        /// and CR 702.57 Forecast is inherently an activated ability. A keyword
        /// action is something a player PERFORMS, so it can only ever surface as an
        /// activation COST inside "<kw> N: <body>" — never as a bare declaration.
        /// Corpus agrees: these three have ONLY colon-bearing forms. The strict
        /// router must DECLINE them; an earlier typed route commits them (verified
        /// live: Giant Koi keeps cost {type: Waterbend} and stays green).
        ActivatedAbilityOnly,
        /// ZERO standalone corpus lines. Only ever "{1}{G}: Adapt 2." inside an
        /// activated body, and `is_keyword_cost_line` is only ever called on whole
        /// lines — so these prefixes are provably DEAD at the router.
        ///
        /// Retained deliberately: the set-equality gate is anchored to the CODE's
        /// prefix set, not to the corpus. A future router-cleanup task may remove
        /// them, and MUST re-verify the zero-standalone-line evidence against a
        /// FRESH corpus rather than inheriting this note.
        NoStandaloneForm,
    }

    struct RouterKeywordCase {
        prefix: &'static str,
        valid_line: &'static str,
        reach: ProductionReach,
    }

    /// The hostile suffix. Semantic prose that no permitted tail (P/R/M) admits.
    const SEMANTIC_SUFFIX: &str = " if you control an artifact";

    const ROUTER_KEYWORD_CASES: &[RouterKeywordCase] = &[
        RouterKeywordCase {
            prefix: "cycling",
            valid_line: "Cycling {1}",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "replicate",
            valid_line: "Replicate {1}{R}",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "flashback",
            valid_line: "Flashback {B}",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "ward",
            valid_line: "Ward {1}",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "equip",
            valid_line: "Equip {0}",
            reach: ProductionReach::SpecializedTypedRoute,
        },
        RouterKeywordCase {
            prefix: "bestow",
            valid_line: "Bestow {1}{G}",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "embalm",
            valid_line: "Embalm {W}",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "eternalize",
            valid_line: "Eternalize {2}{G}{G}",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "unearth",
            valid_line: "Unearth {2}",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "commander ninjutsu",
            valid_line: "Commander ninjutsu {U}{B}",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "ninjutsu",
            valid_line: "Ninjutsu {B}",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "prowl",
            valid_line: "Prowl {U}",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "madness",
            valid_line: "Madness {0}",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "dash",
            valid_line: "Dash {R}",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "emerge",
            valid_line: "Emerge {5}{U}",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "escape",
            valid_line: "Escape—{W}, Exile two other cards from your graveyard.",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "evoke",
            valid_line: "Evoke {B}",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "foretell",
            valid_line: "Foretell {0}",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "mutate",
            valid_line: "Mutate {1}{U}",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "disturb",
            valid_line: "Disturb {U}",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "disguise",
            valid_line: "Disguise {3}",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "blitz",
            valid_line: "Blitz {1}{R}",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "overload",
            valid_line: "Overload {1}{B}",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "spectacle",
            valid_line: "Spectacle {B}",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "freerunning",
            valid_line: "Freerunning {1}{B}",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "surge",
            valid_line: "Surge {U}",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "encore",
            valid_line: "Encore {5}",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "buyback",
            valid_line: "Buyback {2}",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "echo",
            valid_line: "Echo {0}",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "outlast",
            valid_line: "Outlast {2}",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "scavenge",
            valid_line: "Scavenge {0}",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "fortify",
            valid_line: "Fortify {3}",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "crew",
            valid_line: "Crew 1",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "morph",
            valid_line: "Morph {0}",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "megamorph",
            valid_line: "Megamorph {R}",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "prototype",
            valid_line: "Prototype {1}{B} — 1/1",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "offspring",
            valid_line: "Offspring {1}",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "impending",
            valid_line: "Impending 5—{1}{B}",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "suspend",
            valid_line: "Suspend 1—{R}",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "awaken",
            valid_line: "Awaken 2—{4}{W}",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "reinforce",
            valid_line: "Reinforce 1—{W}",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "adapt",
            valid_line: "Adapt 2",
            reach: ProductionReach::NoStandaloneForm,
        },
        RouterKeywordCase {
            prefix: "monstrosity",
            valid_line: "Monstrosity 3",
            reach: ProductionReach::NoStandaloneForm,
        },
        RouterKeywordCase {
            prefix: "toxic",
            valid_line: "Toxic 1",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "saddle",
            valid_line: "Saddle 1",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "teamwork",
            valid_line: "Teamwork 1",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "soulshift",
            valid_line: "Soulshift 1",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "backup",
            valid_line: "Backup 1",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "mobilize",
            valid_line: "Mobilize 1",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "hideaway",
            valid_line: "Hideaway 4",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "discover",
            valid_line: "Discover 4.",
            // CR 701.57: a keyword ACTION. The printed line is a spell INSTRUCTION
            // that belongs to the effect parser, not a keyword declaration — the
            // generic router must decline it or the discover effect is deleted.
            reach: ProductionReach::SpecializedTypedRoute,
        },
        RouterKeywordCase {
            prefix: "collect evidence",
            valid_line:
                "Collect evidence 6: This Vehicle becomes an artifact creature until end of turn.",
            reach: ProductionReach::ActivatedAbilityOnly,
        },
        RouterKeywordCase {
            prefix: "amplify",
            valid_line: "Amplify 1",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "bloodthirst",
            valid_line: "Bloodthirst 1",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "tribute",
            valid_line: "Tribute 1",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "fabricate",
            valid_line: "Fabricate 1",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "modular",
            valid_line: "Modular 1",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "casualty",
            valid_line: "Casualty 1",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "plot",
            valid_line: "Plot {R}",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "reconfigure",
            valid_line: "Reconfigure {1}",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "level up",
            valid_line: "Level up {1}",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "transfigure",
            valid_line: "Transfigure {1}{B}{B}",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "transmute",
            valid_line: "Transmute {1}{B}{B}",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "forecast",
            valid_line: "Forecast — {W}{U}, Reveal this card from your hand: Tap target creature.",
            reach: ProductionReach::ActivatedAbilityOnly,
        },
        RouterKeywordCase {
            prefix: "recover",
            valid_line: "Recover {1}{G}",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "escalate",
            valid_line: "Escalate {1}",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "waterbend",
            valid_line: "Waterbend {6}: Draw a card.",
            reach: ProductionReach::ActivatedAbilityOnly,
        },
        RouterKeywordCase {
            prefix: "miracle",
            valid_line: "Miracle {0}",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "splice",
            valid_line: "Splice onto Arcane {G}",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "entwine",
            valid_line: "Entwine {1}",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "squad",
            valid_line: "Squad {2}",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "warp",
            valid_line: "Warp {3}",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "sneak",
            valid_line: "Sneak {B}",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "web-slinging",
            valid_line: "Web-slinging {U}",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "harmonize",
            valid_line: "Harmonize {4}{G}",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "mayhem",
            valid_line: "Mayhem {2}",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "more than meets the eye",
            valid_line: "More Than Meets the Eye {1}{W}",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "affinity",
            valid_line: "Affinity for Cats",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "gift",
            valid_line: "Gift a card",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "champion",
            valid_line: "Champion an Elf",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "convoke",
            valid_line: "Convoke",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "delve",
            valid_line: "Delve",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "improvise",
            valid_line: "Improvise",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "retrace",
            valid_line: "Retrace",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "living weapon",
            valid_line: "Living weapon",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "persist",
            valid_line: "Persist",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "undying",
            valid_line: "Undying",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "partner",
            valid_line: "Partner",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "spree",
            valid_line: "Spree",
            reach: ProductionReach::SpecializedTypedRoute,
        },
        RouterKeywordCase {
            prefix: "tiered",
            valid_line: "Tiered",
            reach: ProductionReach::SpecializedTypedRoute,
        },
        RouterKeywordCase {
            prefix: "bargain",
            valid_line: "Bargain",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "storied",
            valid_line: "Storied",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "demonstrate",
            valid_line: "Demonstrate",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "exploit",
            valid_line: "Exploit",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "devoid",
            valid_line: "Devoid",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "starting intensity",
            valid_line: "Starting intensity 0",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "craft",
            valid_line: "Craft with Cave {5}{G}",
            reach: ProductionReach::KeywordCostLine,
        },
        RouterKeywordCase {
            prefix: "strive",
            valid_line:
                "Strive — This spell costs {1} more to cast for each target beyond the first.",
            reach: ProductionReach::SpecializedTypedRoute,
        },
        RouterKeywordCase {
            prefix: "TYPECYCLING",
            valid_line: "Plainscycling {2}",
            reach: ProductionReach::KeywordCostLine,
        },
    ];

    /// THE gate: the registry and the candidate recognizer are the same set.
    #[test]
    fn router_registry_is_set_equal_to_the_candidate_recognizer() {
        let mut registry: Vec<&str> = ROUTER_KEYWORD_CASES
            .iter()
            .map(|c| c.prefix)
            .filter(|p| *p != "TYPECYCLING")
            .collect();
        registry.sort_unstable();
        let dupes = registry.len();
        registry.dedup();
        assert_eq!(
            dupes,
            registry.len(),
            "every fixed prefix must occur exactly once in the registry"
        );

        let mut recognizer: Vec<&str> = KEYWORD_COST_PREFIXES.to_vec();
        recognizer.sort_unstable();

        assert_eq!(
            registry, recognizer,
            "ROUTER_KEYWORD_CASES and KEYWORD_COST_PREFIXES have diverged. A prefix              added to the candidate recognizer without a strict parser, a valid              fixture, a semantic-suffix rejection and a declared production reach is              exactly how silent swallowing gets reintroduced."
        );
        assert!(
            ROUTER_KEYWORD_CASES
                .iter()
                .any(|c| c.prefix == "TYPECYCLING"),
            "the dynamic typecycling rule (CR 702.29e) needs its own case"
        );
    }

    /// Non-vacuity for the whole registry: every fixture really is a candidate,
    /// so a later `None` from the strict router is a STRICT-PARSE rejection and
    /// not the recognizer quietly failing to match.
    #[test]
    fn every_registry_fixture_is_recognized_as_a_candidate() {
        for case in ROUTER_KEYWORD_CASES {
            assert!(
                is_keyword_cost_line(&case.valid_line.to_lowercase()),
                "[{}] fixture is not even a candidate: {:?}",
                case.prefix,
                case.valid_line
            );
        }
    }

    /// The hostile line must STILL be a candidate. This is what makes the
    /// rejection below meaningful: the recognizer says yes, and only the strict
    /// parser says no.
    #[test]
    fn every_hostile_line_is_still_a_candidate() {
        for case in ROUTER_KEYWORD_CASES {
            let hostile = format!("{}{}", case.valid_line, SEMANTIC_SUFFIX);
            assert!(
                is_keyword_cost_line(&hostile.to_lowercase()),
                "[{}] hostile line must still match the recognizer, else the                  rejection test below is vacuous: {hostile:?}",
                case.prefix
            );
        }
    }

    /// The core obligation: a keyword-cost candidate carrying unmodelled semantic
    /// text is NEVER strictly routed. It survives for ordinary parsing and becomes
    /// an honest `Effect::Unimplemented`.
    #[test]
    fn every_registry_case_rejects_a_semantic_suffix() {
        let leaks: Vec<&str> = ROUTER_KEYWORD_CASES
            .iter()
            .filter(|case| {
                parse_router_keyword_line(&format!("{}{}", case.valid_line, SEMANTIC_SUFFIX))
                    .is_some()
            })
            .map(|case| case.prefix)
            .collect();

        // RATCHET, not a blessing. These six families still absorb a trailing
        // semantic clause, and they are the ONLY ones left: every other family in
        // the registry now rejects it.
        //
        // They share one root cause and it is NOT the one this unit fixed. Their
        // parameter is a NOUN or FILTER, not a mana cost — "Affinity for Cats",
        // "Champion an Elf", "Splice onto Arcane {G}", "Craft with Cave {5}{G}",
        // bare "Partner", "Bloodthirst 1" — so the mana-cost combinator cannot
        // measure where the parameter ends, and each needs its own
        // remainder-preserving noun/filter sub-parser (`parse_type_phrase_folding` already
        // returns a remainder and is the obvious substrate).
        //
        // Pinned as an EXACT set so the gate still bites: a NEW leaking family, or a
        // fixed one silently regressing, fails this test immediately. Removing an
        // entry here is the definition of done for the follow-up.
        const KNOWN_NOUN_PARAM_LEAKS: [&str; 3] = ["bloodthirst", "champion", "partner"];
        let mut sorted = leaks.clone();
        sorted.sort_unstable();
        assert_eq!(
            sorted.as_slice(),
            KNOWN_NOUN_PARAM_LEAKS.as_slice(),
            "the set of families that absorb a trailing semantic clause CHANGED. If a \
             family was fixed, drop it from KNOWN_NOUN_PARAM_LEAKS. If a NEW family \
             appears here, it is a fresh silent-swallow path and must be fixed, not pinned."
        );
    }

    /// The reach half. Without this, a strict parser that rejects EVERYTHING would
    /// pass the rejection test above.
    #[test]
    fn every_generic_router_case_strictly_parses_its_valid_line() {
        for case in ROUTER_KEYWORD_CASES {
            match case.reach {
                ProductionReach::KeywordCostLine => assert!(
                    parse_router_keyword_line(case.valid_line).is_some(),
                    "[{}] valid whole-line fixture must strictly route, or the                      rejection test is passing for the wrong reason: {:?}",
                    case.prefix,
                    case.valid_line
                ),
                // These commit through an EARLIER typed route (try_parse_equip, the
                // Spree modal block, the Strive pre-parser, the activated-ability
                // path), so in production the generic router is never consulted for
                // them. Asserting on the router's behaviour here would be testing a
                // code path that does not run. Their real obligations are the
                // universal semantic-suffix rejection above plus the card-level
                // reach guards in oracle_tests.rs.
                ProductionReach::SpecializedTypedRoute
                | ProductionReach::ActivatedAbilityOnly => {}
                // Dead at the router: no production reach assertion is possible, and
                // faking one would be decoration. The strict CORE is still exercised.
                ProductionReach::NoStandaloneForm => {}
            }
        }
    }

    /// D1: the two dead-at-router prefixes still get their strict core exercised,
    /// so they are not merely unasserted placeholders.
    #[test]
    fn dead_prefixes_still_exercise_the_strict_core() {
        for case in ROUTER_KEYWORD_CASES
            .iter()
            .filter(|c| c.reach == ProductionReach::NoStandaloneForm)
        {
            let hostile = format!("{}{}", case.valid_line, SEMANTIC_SUFFIX);
            assert!(
                parse_router_keyword_line(&hostile).is_none(),
                "[{}] even a dead prefix must reject a semantic suffix",
                case.prefix
            );
        }
    }

    /// CR 702.29e: the dynamic typecycling rule.
    ///
    /// The plan asked that the hostile lexical sibling "recycling {2}" not be a
    /// candidate. IT CANNOT BE, and the plan's premise is falsified by a real card.
    ///
    /// The obvious gate — require the segment before "cycling" to name a subtype —
    /// would REGRESS Sojourner's Enforcermite, whose printed line is
    /// "Affinitycycling {2}" (search for a card *with affinity*). The candidate
    /// recognizer keeps this exceptional printed spelling. CR 702.29e defines the
    /// normal parameter as a card type, subtype, supertype, or combination thereof,
    /// which includes "basic land" and "artifact land". No lexical rule separates "re"
    /// from "affinity" without a vocabulary that admits keywords, and "recycling"
    /// has ZERO corpus lines (grep over 41,270 unique Oracle lines).
    ///
    /// Building that vocabulary to reject a hostile that does not exist, at the
    /// cost of breaking one that does, is not a trade worth making. The candidate
    /// recognizer is only a FILTER now — the strict router is the authority — so an
    /// over-broad candidate is no longer a swallow risk. What must hold is that the
    /// real forms route and a semantic suffix is still rejected, both asserted here.
    #[test]
    fn dynamic_typecycling_rule_admits_the_real_vocabulary() {
        for line in [
            "Forestcycling {1}{G}",
            "Plainscycling {2}",
            "Slivercycling {3}",
            // The card that falsifies the "subtype-only" premise.
            "Affinitycycling {2}",
            // The multi-word type combinations (Ash Barrens, Sojourner's Companion).
            "Basic landcycling {1}",
            "Artifact landcycling {2}",
        ] {
            assert!(
                is_keyword_cost_line(&line.to_lowercase()),
                "real typecycling line must be a candidate: {line:?}"
            );
            assert!(
                parse_router_keyword_line(line).is_some(),
                "real typecycling line must strictly route: {line:?}"
            );
            // Synthetic: no printed card puts a condition after a typecycling cost.
            // CR 702.29e gives typecycling no condition, so a line with unexplained
            // trailing text must not be consumed as the keyword.
            let hostile = format!("{line}{SEMANTIC_SUFFIX}");
            assert!(
                is_keyword_cost_line(&hostile.to_lowercase()),
                "the hostile line must still be a candidate, else its rejection is vacuous: {hostile:?}"
            );
            assert!(
                parse_router_keyword_line(&hostile).is_none(),
                "typecycling with unmodelled semantic text must be rejected: {hostile:?}"
            );
        }
    }

    /// CR 702.37a + CR 702.37e: Non-mana morph cost (Fathom Seer).
    #[test]
    fn parse_morph_non_mana_cost_fathom_seer() {
        let line = "Morph—Return two Islands you control to their owner's hand. (You may cast this card face down as a 2/2 creature for {3}. Turn it face up any time for its morph cost.)";
        let routed = parse_router_keyword_line(line).expect("must parse morph keyword line");
        let kw = routed.keyword.expect("must produce keyword");
        match kw {
            Keyword::Morph(crate::types::keywords::MorphCost::NonMana(
                crate::types::ability::AbilityCost::ReturnToHand { count, filter, .. },
            )) => {
                assert_eq!(count, 2);
                assert!(filter.is_some());
            }
            other => panic!("expected Morph(NonMana(ReturnToHand)), got {other:?}"),
        }
    }

    /// CR 702.37a + CR 702.37e: Non-mana reveal morph cost (Dragon's Eye Savants).
    #[test]
    fn parse_morph_non_mana_cost_dragons_eye_savants() {
        let line = "Morph—Reveal a blue card in your hand. (You may cast this card face down as a 2/2 creature for {3}. Turn it face up any time for its morph cost.)";
        let routed = parse_router_keyword_line(line).expect("must parse morph keyword line");
        let kw = routed.keyword.expect("must produce keyword");
        match kw {
            Keyword::Morph(crate::types::keywords::MorphCost::NonMana(
                crate::types::ability::AbilityCost::Reveal { count, filter, .. },
            )) => {
                assert_eq!(
                    count,
                    crate::types::ability::QuantityExpr::Fixed { value: 1 }
                );
                assert!(filter.is_some());
            }
            other => panic!("expected Morph(NonMana(Reveal)), got {other:?}"),
        }
    }

    /// CR 702.37e: Reject partially parsed morph costs with unconsumed semantic text.
    #[test]
    fn parse_morph_cost_rejects_unconsumed_semantic_tail() {
        let hostile1 = "Morph—Pay 5 life if you control an artifact";
        assert!(
            parse_router_keyword_line(hostile1).is_none(),
            "partially parsed morph cost must be rejected: {hostile1:?}"
        );

        // CR 107.3d: variable non-mana morph costs are not supported yet.
        let hostile_x = "Morph—Reveal X blue cards in your hand";
        assert!(
            parse_router_keyword_line(hostile_x).is_none(),
            "symbolic-X morph reveal cost must be rejected: {hostile_x:?}"
        );

        let hostile2 = "Morph—Reveal a blue card in your hand if you control an artifact";
        assert!(
            parse_router_keyword_line(hostile2).is_none(),
            "partially parsed morph reveal cost must be rejected: {hostile2:?}"
        );
    }

    /// CR 107.3d: variable-count non-mana morph costs are not supported yet, so
    /// the parser rejects them and they stay unsupported in coverage.
    #[test]
    fn parse_morph_cost_rejects_variable_counts() {
        for line in [
            "Morph—Pay X life",
            "Morph—Discard X cards",
            "Morph—Sacrifice X creatures",
        ] {
            assert!(
                parse_router_keyword_line(line).is_none(),
                "variable-count morph cost must be rejected: {line:?}"
            );
        }
    }
}
