use nom::branch::alt;
use nom::bytes::complete::{tag, tag_no_case, take_till, take_until};
use nom::character::complete::{digit1, multispace0, space0, space1};
use nom::combinator::{
    all_consuming, eof, map, map_opt, map_res, opt, peek, recognize, rest, value, verify,
};
use nom::error::ParseError;
use nom::multi::{many1_count, separated_list1};
use nom::sequence::{pair, preceded, separated_pair, terminated};
use nom::Parser;

use super::oracle_effect::imperative::{parse_discard_card_filter, parse_say_phrase_payment};
use super::oracle_modal::split_short_label_prefix;
use super::oracle_nom::bridge::nom_on_lower;
use super::oracle_nom::context::ParseContext;
use super::oracle_nom::error::{OracleError, OracleResult};
use super::oracle_nom::primitives as nom_primitives;
use super::oracle_nom::primitives::{scan_contains, split_once_on};
use super::oracle_nom::quantity as nom_quantity;
use super::oracle_nom::target::{
    parse_cost_self_reference, parse_cost_self_reference_for, parse_self_reference,
    split_counted_return_to_hand_object, CostChannel, CountedReturnObject,
};
use super::oracle_static::parse_dynamic_x_clause;
use super::oracle_target::{
    distribute_shared_properties, fold_article_led_type_union, parse_shared_quality,
    parse_synthetic_target, parse_synthetic_target_with_ctx, parse_target,
    parse_type_phrase_folding, target_filter_has_meaningful_content,
};
use super::oracle_util::parse_count_expr;
use super::oracle_util::parse_creature_subtype;
use super::oracle_util::parse_mana_symbols;
use super::oracle_util::parse_number;
use super::oracle_util::CountWord;
use super::oracle_util::TextPair;
use crate::types::ability::{
    AbilityCost, AggregateFunction, AttachmentReferent, BeholdCostAction, BlightCount, ChoiceType,
    Comparator, ControllerRef, CostObjectCount, CostReduction, CounterCostSelection, FilterProp,
    ObjectProperty, PlayerFilter, PlayerRelation, PlayerScope, QuantityExpr, QuantityRef,
    SacrificeCost, SacrificeRequirement, TapCreaturesRequirement, TapStateChange, TargetFilter,
    TypedFilter, EXILE_COST_ANY_NUMBER, EXILE_COST_X, REMOVE_COUNTER_COST_ALL,
    REMOVE_COUNTER_COST_ANY_NUMBER, REMOVE_COUNTER_COST_X,
};
use crate::types::counter::parse_counter_match;
use crate::types::zones::Zone;

/// Parse a source-authored additional, alternative, or keyword cost.
/// Returns an AbilityCost (possibly Composite for multi-part costs).
///
/// On [`CostChannel::SourceCost`], in sacrifice and exile legs a bare
/// "it" names the source the same clause named first. The five `behold … and
/// exile it` additional costs, whose "it" is the beheld card, never reach this
/// function: `parse_additional_cost_line` hands them whole to
/// [`parse_single_cost_in`] on [`CostChannel::SpellAdditionalCost`], whose
/// `parse_behold_cost` arm consumes them before any leg arm runs (here
/// `split_cost_parts` would split them at " and " first). A
/// resolving ability's own optional payment ("you may <cost>. When/If you do,
/// …", CR 118.12 + CR 603.12), whose object pronoun names something that
/// ability's text introduced, must go through [`parse_oracle_cost_in`] with
/// [`CostChannel::ResolutionPayment`]; a keyword's printed [cost] paid at
/// resolution (echo, cumulative upkeep) is still the source's own cost.
pub fn parse_oracle_cost(text: &str) -> AbilityCost {
    parse_oracle_cost_in(text, CostChannel::SourceCost)
}

/// [`parse_oracle_cost`] for a cost written on an explicit [`CostChannel`].
pub(crate) fn parse_oracle_cost_in(text: &str, channel: CostChannel) -> AbilityCost {
    let text = text.trim();
    let lower = text.to_lowercase();

    if let Some(cost) = parse_oxford_mana_alternatives_nom(&lower) {
        return cost;
    }

    let parts = split_cost_parts(text);
    if let Some(cost) = parts
        .alternative
        .and_then(|(left, right)| parse_binary_cost_alternatives_nom(left, right, channel))
    {
        return cost;
    }
    parse_cost_components(text, parts.components, channel)
}

/// Parse the entire cost before the colon of an activated ability (CR 602.1a).
pub(crate) fn parse_activation_cost(text: &str) -> AbilityCost {
    parse_oracle_cost_in(text, CostChannel::ActivatedAbility)
}

/// CR 118.12: parse exactly two top-level cost alternatives with full input
/// consumption. Typed-leaf validation prevents noun filters containing "or"
/// from becoming payment branches.
fn parse_binary_cost_alternatives_nom(
    left: &str,
    right: &str,
    channel: CostChannel,
) -> Option<AbilityCost> {
    let (left, right) = validate_binary_cost_legs(left, right)?;
    // Each leg keeps its original casing: `split_cost_parts` lowercases the
    // components it emits and `parse_single_cost_in` matches them
    // case-insensitively, so a spoken leg's phrase is preserved verbatim
    // (`Say "Red or Blue"` must not become `red or blue`).
    let costs = [left, right]
        .into_iter()
        .map(|leg| parse_cost_components(leg, split_cost_parts(leg).components, channel))
        .collect::<Vec<_>>();
    costs
        .iter()
        .all(is_concrete_cost_leg)
        .then_some(AbilityCost::OneOf { costs })
}

/// CR 601.2f + CR 601.2h: two " and "-joined costs are both part of the total cost and both paid.
#[cfg(test)]
pub(crate) fn parse_binary_cost_conjunction_nom(text: &str) -> Option<AbilityCost> {
    parse_binary_cost_conjunction_nom_in(text, CostChannel::SourceCost)
}

/// `parse_binary_cost_conjunction_nom` for a conjunction written on an
/// explicit [`CostChannel`], so both legs are read with the same channel.
pub(crate) fn parse_binary_cost_conjunction_nom_in(
    text: &str,
    channel: CostChannel,
) -> Option<AbilityCost> {
    let (_, (left, right)) = split_once_on(text, " and ").ok()?;
    let (left, right) = validate_binary_cost_legs(left, right)?;
    let costs = vec![
        parse_single_cost_in(left, channel),
        parse_single_cost_in(right, channel),
    ];
    costs
        .iter()
        .all(is_concrete_cost_leg)
        .then_some(AbilityCost::Composite { costs })
}

/// A leg ending in a comma belongs to a longer list.
fn validate_binary_cost_legs<'a>(left: &'a str, right: &'a str) -> Option<(&'a str, &'a str)> {
    if left.is_empty()
        || right.is_empty()
        || left.trim_end().ends_with(',')
        || right.trim_end().ends_with(',')
    {
        return None;
    }
    Some((left, right))
}

/// CR 118.12: parse the exact three-mana Oxford/non-Oxford alternative grammar
/// used by resolution-time optional payments.
fn parse_oxford_mana_alternatives_nom(text: &str) -> Option<AbilityCost> {
    type E<'a> = super::oracle_nom::error::OracleError<'a>;
    let (_, (mut first, last)) = all_consuming(preceded(
        opt(tag::<_, _, E<'_>>("pay ")),
        separated_pair(
            separated_list1(tag(", "), parse_mana_cost_nom),
            alt((tag(", or "), tag(" or "))),
            parse_mana_cost_nom,
        ),
    ))
    .parse(text)
    .ok()?;
    first.push(last);
    (first.len() == 3).then_some(AbilityCost::OneOf {
        costs: first
            .into_iter()
            .map(|cost| AbilityCost::Mana { cost })
            .collect(),
    })
}

/// CR 601.2f + CR 118.8 + CR 601.2h: Parse a GERUND-form cost phrase
/// ("discarding a card", "paying 2 life and sacrificing an artifact or
/// creature") into an `AbilityCost` by de-conjugating each ` and `-joined
/// component to its imperative stem and delegating the recomposed phrase to
/// [`parse_oracle_cost`], the single cost authority.
///
/// The gerund construction appears in "cast … by <doing X> in addition to
/// (paying) its other costs" ADDITIONAL-cost riders (Festival of Embers pay-life;
/// Dragon Man, Reformed Robot discard; Demilich / Helbrute exile-from-graveyard;
/// Wickerfolk Indomitable / Demonic Embrace composite riders) and in the
/// self-flash rider in `oracle_casting.rs`. English gerund→imperative is
/// irregular (pay→paying, discard→discarding, sacrifice→sacrificing[−e],
/// remove→removing[−e], exile→exiling[−e], tap→tapping[+p]), so it cannot be a
/// generic `strip_suffix("ing")`; each verb is one composed `value(stem,
/// tag(gerund))` arm. Extend by a single arm per cost verb, only once
/// `parse_oracle_cost` models its imperative.
///
/// Returns `AbilityCost::Unimplemented { .. }` when the leading verb is not a
/// modeled cost gerund, **or any component's imperative is unmodeled**; never
/// returns a tree containing an `Unimplemented` leg, so callers decline (or
/// drop) rather than silently attaching a wrong or partially payable cost.
pub(crate) fn parse_gerund_cost(phrase: &str) -> AbilityCost {
    let original = phrase.trim();
    let parts = split_cost_parts(original).components;
    let Some((first, rest)) = parts.split_first() else {
        return AbilityCost::Unimplemented {
            description: original.to_string(),
        };
    };
    let Some(first) = deconjugate_gerund_component(first) else {
        return AbilityCost::Unimplemented {
            description: original.to_string(),
        };
    };
    let recomposed =
        std::iter::once(first)
            .chain(rest.iter().map(|part| {
                deconjugate_gerund_component(part).unwrap_or_else(|| (*part).to_string())
            }))
            .collect::<Vec<String>>()
            .join(" and ");
    let cost = parse_oracle_cost(&recomposed);
    if cost.contains_unimplemented() {
        AbilityCost::Unimplemented {
            description: original.to_string(),
        }
    } else {
        cost
    }
}

/// De-conjugate one gerund cost component onto its imperative stem, preserving
/// the component's remainder verbatim. `None` when the component does not open
/// with a modeled cost gerund (the caller keeps it as-is; the imperative
/// authority decides whether the recomposition is modeled).
fn deconjugate_gerund_component(part: &str) -> Option<String> {
    type E<'a> = super::oracle_nom::error::OracleError<'a>;
    let part = part.trim();
    let lower = part.to_lowercase();
    // Compose one `value(stem, tag(gerund))` arm per cost verb — each maps a
    // gerund onto the imperative stem `parse_oracle_cost` already recognizes.
    nom_on_lower(part, &lower, |input| {
        alt((
            value("pay", tag::<_, _, E<'_>>("paying ")),
            value("discard", tag("discarding ")),
            value("sacrifice", tag("sacrificing ")),
            value("tap", tag("tapping ")),
            value("remove", tag("removing ")),
            value("exile", tag("exiling ")),
        ))
        .parse(input)
    })
    .map(|(stem, rest)| format!("{stem} {rest}"))
}

/// True when a cost leg parsed to a typed cost rather than falling back to `Unimplemented` / `EffectCost`.
fn is_concrete_cost_leg(cost: &AbilityCost) -> bool {
    !matches!(
        cost,
        AbilityCost::Unimplemented { .. } | AbilityCost::EffectCost { .. }
    )
}

/// Inner cost parser that handles comma-splitting but NOT top-level `or`.
/// Prevents infinite recursion when parsing each alternative of a OneOf.
/// CR 607.2d + CR 608.2h: "reveal the <chosen attribute> you chose" (A Killer
/// Among Us) reveals a value already stored on the source's `chosen_attributes`
/// and openly visible in this full-information engine — informationally a no-op,
/// the same reason "secretly" is stripped from the linked choice. Recognize it
/// so the cost splitter drops it instead of misparsing "Reveal the …" as a
/// phantom `Sacrifice` and leaving a spurious second cost component.
///
/// The revealed descriptor must name a chosen-attribute category (a creature
/// type word or a category noun), not an arbitrary object, so this stays scoped
/// to CR 607.2d linked reveals.
fn is_reveal_chosen_attribute_noop(part: &str) -> bool {
    type E<'a> = super::oracle_nom::error::OracleError<'a>;
    let lower = part.trim().trim_end_matches('.').to_lowercase();
    let Ok((mid, _)) = tag::<_, _, E<'_>>("reveal the ").parse(lower.as_str()) else {
        return false;
    };
    let Ok((rest, attr)) = terminated(
        take_until::<_, _, E<'_>>(" you chose"),
        tag::<_, _, E<'_>>(" you chose"),
    )
    .parse(mid) else {
        return false;
    };
    if !rest.trim().is_empty() {
        return false;
    }
    matches!(
        attr,
        "creature type"
            | "color"
            | "card type"
            | "card name"
            | "name"
            | "land type"
            | "basic land type"
    ) || parse_creature_subtype(attr).is_some_and(|(_, len)| len == attr.len())
}

fn parse_cost_components(text: &str, components: Vec<&str>, channel: CostChannel) -> AbilityCost {
    let parts = fixup_from_among_remove_counter_parts(components);
    // Drop no-op "reveal the <chosen attribute> you chose" components so the
    // remaining cost list is exactly the real costs (e.g. a single Sacrifice),
    // never a Composite carrying a phantom reveal-Sacrifice. Keep the original
    // parts if this would eliminate everything (defensive — never happens for a
    // real cost line, which always has a paying component).
    // ponytail: filtered here rather than modeled as an AbilityCost::None
    // variant — dropping a part is a smaller diff than a new no-op cost arm.
    let filtered: Vec<String> = parts
        .iter()
        .filter(|p| !is_reveal_chosen_attribute_noop(p))
        .cloned()
        .collect();
    let parts = if filtered.is_empty() { parts } else { filtered };
    if parts.len() > 1 {
        let mut costs: Vec<AbilityCost> = parts
            .iter()
            .map(|p| parse_single_cost_in(p.trim(), channel))
            .collect();
        // CR 601.2b: "Sacrifice A, B, and C" splits into ["Sacrifice A", "B", "C"].
        // Bare noun-phrase continuations after a verb-cost are additional instances
        // of that same cost. Applies to Sacrifice, Exile, and TapCreatures.
        fixup_bare_noun_continuations(&mut costs, channel);
        return AbilityCost::Composite { costs };
    }

    parse_single_cost_in(parts.first().map_or(text, String::as_str), channel)
}

// CR 107.1a: Keep an explicit fractional rounding suffix inside its cost
// component, rather than treating its comma as a component separator.
fn parse_half_life_cost_prefix(input: &str) -> super::oracle_nom::error::OracleResult<'_, ()> {
    value(
        (),
        pair(
            tag("pay half "),
            verify(nom_quantity::parse_possessive_quantity_ref, |qty| {
                matches!(
                    qty,
                    QuantityRef::LifeTotal {
                        player: PlayerScope::Controller
                    }
                )
            }),
        ),
    )
    .parse(input)
}

/// CR 205.2b: a permanent can satisfy any of its card types. Here commas
/// and the terminal "or" list the alternatives for a single sacrifice.
fn parse_comma_type_list(input: &str) -> OracleResult<'_, &str> {
    recognize(verify(
        nom_primitives::parse_core_type_disjunction,
        |types: &[crate::types::card_type::CoreType]| types.len() >= 3,
    ))
    .parse(input)
}

fn after_sacrifice_type_list(component: &str) -> Option<&str> {
    let (nouns, _) = tag_no_case::<_, _, OracleError<'_>>("sacrifice ")
        .parse(component)
        .ok()?;
    nom_on_lower(nouns, &nouns.to_ascii_lowercase(), |s| {
        value(
            (),
            preceded(nom_primitives::parse_article, parse_comma_type_list),
        )
        .parse(s)
    })
    .map(|((), tail)| tail)
}

struct CostParts<'a> {
    components: Vec<&'a str>,
    alternative: Option<(&'a str, &'a str)>,
}

fn split_cost_parts(text: &str) -> CostParts<'_> {
    let mut parts = Vec::new();
    let mut alternative = None;
    let mut start = 0;
    let mut brace_depth = 0u32;
    let mut in_double_quotes = false;
    let bytes = text.as_bytes();
    let mut i = 0;

    while i < text.len() {
        if i == start {
            if let Some(tail) = after_sacrifice_type_list(text[start..].trim_start()) {
                i = text.len() - tail.len();
                continue;
            }
        }
        let ch = text[i..].chars().next().expect("valid UTF-8");
        match ch {
            '{' => brace_depth += 1,
            '}' => brace_depth = brace_depth.saturating_sub(1),
            // Un-card (no CR entry): a spoken cost's double-quoted phrase is
            // VERBATIM speech, so a comma or " and " inside it never separates
            // cost components (I'm Rubber, You're Glue prints a sentence).
            // Delimiter recognition tracks double quotes only, aligned with
            // the shared phrase parser, so an apostrophe in a possessive ("owner's")
            // does not swallow outer cost separators.
            '"' => in_double_quotes = !in_double_quotes,
            ',' if brace_depth == 0 && !in_double_quotes => {
                // CR 107.1a: The rounding comma is part of the fractional
                // life-cost clause; a later comma still separates costs.
                let prefix = text[start..i].trim().to_lowercase();
                let suffix = text[i..].to_lowercase();
                if all_consuming(parse_half_life_cost_prefix)
                    .parse(prefix.as_str())
                    .is_ok()
                    && nom_quantity::parse_explicit_rounding_suffix(&suffix).is_ok()
                {
                    i += ch.len_utf8();
                    continue;
                }
                let part = text[start..i].trim();
                if !part.is_empty() {
                    parts.push(part);
                }
                start = i + 1;
            }
            ' ' if brace_depth == 0 && !in_double_quotes && bytes[i..].starts_with(b" and ") => {
                let part = text[start..i].trim();
                if !part.is_empty() {
                    parts.push(part);
                }
                start = i + " and ".len();
                i += " and ".len() - 1;
            }
            ' ' if brace_depth == 0 && !in_double_quotes && alternative.is_none() => {
                if let Ok((right, _)) =
                    tag_no_case::<_, _, OracleError<'_>>(" or ").parse(&text[i..])
                {
                    alternative = Some((&text[..i], right));
                }
            }
            _ => {}
        }
        i += ch.len_utf8();
    }
    let last = text[start..].trim();
    if !last.is_empty() {
        parts.push(last);
    }
    CostParts {
        components: parts,
        alternative,
    }
}

/// CR 601.2b / CR 602.2b + CR 122.1: "Remove N counters from among [type],
/// [type], and [type] you control" is one activation-cost component. The
/// top-level splitter cannot know whether a comma belongs to a type list or to
/// the next cost, so merge only contiguous fragments that still parse as a
/// complete `RemoveCounter` from-among cost.
fn fixup_from_among_remove_counter_parts(parts: Vec<&str>) -> Vec<String> {
    let mut fixed = Vec::new();
    let mut i = 0;

    while i < parts.len() {
        let mut part = parts[i].trim().to_string();
        if is_from_among_remove_counter_cost(&part) {
            let mut next = i + 1;
            while next < parts.len() {
                let candidate = format!("{part}, {}", parts[next].trim());
                if !is_from_among_remove_counter_cost(&candidate) {
                    break;
                }
                part = candidate;
                next += 1;
            }
            fixed.push(part);
            i = next;
        } else {
            fixed.push(part);
            i += 1;
        }
    }

    fixed
}

fn is_from_among_remove_counter_cost(text: &str) -> bool {
    matches!(
        parse_single_cost(text),
        AbilityCost::RemoveCounter {
            target: Some(_),
            selection: CounterCostSelection::AmongObjects,
            ..
        }
    )
}

/// CR 601.2b: After comma/and-splitting, bare noun-phrase segments that follow
/// a verb-cost (Sacrifice, Exile, TapCreatures) are continuations of that verb,
/// not independent costs. E.g., "Sacrifice a green creature, a white creature,
/// and a blue creature" splits into three parts but only the first has the verb.
fn fixup_bare_noun_continuations(costs: &mut [AbilityCost], channel: CostChannel) {
    #[derive(Clone, Copy)]
    enum PrecedingVerb {
        Sacrifice,
        Exile {
            zone: Option<Zone>,
        },
        TapCreatures {
            direction: TapStateChange,
        },
        // (continuation verb carries parsed direction)
        /// CR 701.9a: a chosen hand-discard leg ("discard an Island card and
        /// another card"); its continuations use the article-anchored grammar in
        /// `parse_discard_continuation`.
        Discard,
    }

    let mut last_verb: Option<PrecedingVerb> = None;
    #[allow(clippy::needless_range_loop)]
    for i in 0..costs.len() {
        match &costs[i] {
            AbilityCost::Sacrifice(_) => last_verb = Some(PrecedingVerb::Sacrifice),
            AbilityCost::Exile { zone, .. } => {
                last_verb = Some(PrecedingVerb::Exile { zone: *zone })
            }
            AbilityCost::TapCreatures { direction, .. } => {
                last_verb = Some(PrecedingVerb::TapCreatures {
                    direction: *direction,
                })
            }
            AbilityCost::Discard {
                selection: crate::types::ability::CardSelectionMode::Chosen,
                self_scope: crate::types::ability::DiscardSelfScope::FromHand,
                ..
            } => last_verb = Some(PrecedingVerb::Discard),
            // A committed sacrifice list has its own verb. If it declined,
            // its complete component must survive as an unpayable cost.
            AbilityCost::Unimplemented { description }
                if last_verb.is_some()
                    && after_sacrifice_type_list(description).is_none()
                    && nom_on_lower(description, &description.to_lowercase(), tap_x_head)
                        .is_none() =>
            {
                if description.trim().is_empty() {
                    continue;
                }
                let verb = last_verb.unwrap();
                let lower = description.to_lowercase();
                // CR 601.2b + CR 701.9a: a discard continuation is terminal. Either
                // the whole segment is one article-led "<article> [<type>] card"
                // leg, or it stays an honest `Unimplemented` (never falling through
                // to the sacrifice/exile-shaped rehydration below).
                if matches!(verb, PrecedingVerb::Discard) {
                    if let Some(cost) = parse_discard_continuation(&lower) {
                        costs[i] = cost;
                    }
                    continue;
                }
                // CR 700.7 + CR 201.5 + CR 201.5a: a demonstrative or by-name
                // reference identifies one object; a granted ability's by-name
                // reference can identify its granter. So the omitted-verb leg of
                // "sacrifice two lands and this artifact" is that object, never a
                // choice among permanents, and it does not inherit the zone the
                // previous leg printed.
                if let Ok((_, filter)) = parse_continuation_self_reference(
                    lower.trim().trim_end_matches('.').trim(),
                    channel,
                ) {
                    match verb {
                        PrecedingVerb::Sacrifice => {
                            costs[i] = AbilityCost::Sacrifice(SacrificeCost::count(filter, 1));
                            continue;
                        }
                        PrecedingVerb::Exile { .. } => {
                            costs[i] = AbilityCost::Exile {
                                count: 1,
                                zone: None,
                                filter: Some(filter),
                            };
                            continue;
                        }
                        // No printed tap cost names its source this way, and
                        // discard continuations are handled above.
                        PrecedingVerb::TapCreatures { .. } | PrecedingVerb::Discard => {}
                    }
                }
                // CR 601.2b/f + #2343 (Mechtitan Core): a continuation that names an
                // explicit count of two or more objects ("four other artifact
                // creatures and/or Vehicles you control") must recover that true
                // count and the full (possibly disjunctive) filter — the historical
                // `count: 1` + `parse_target` path dropped both. Scope the recovery
                // to explicit counts >= 2 so single-object continuations keep their
                // previous parse unchanged (this fix moves no parser surface outside
                // the explicit-multi-count class). `parse_type_phrase_folding` (the exile
                // arm's own consumption-aware primitive) must consume the whole
                // object phrase into a concrete filter, so an unsupported rider
                // stays an honest `Unimplemented` rather than a false-green cost.
                if let Some((count, rest)) = parse_number(&lower).filter(|(n, _)| *n >= 2) {
                    let filter_text = strip_count_article_prefix(rest.trim())
                        .trim_end_matches('.')
                        .trim();
                    let (filter, remainder) = parse_type_phrase_folding(filter_text);
                    if remainder.trim().is_empty() && !matches!(filter, TargetFilter::Any) {
                        costs[i] = match verb {
                            PrecedingVerb::Sacrifice => {
                                AbilityCost::Sacrifice(SacrificeCost::count(filter, count))
                            }
                            PrecedingVerb::Exile { zone } => AbilityCost::Exile {
                                count,
                                zone: extract_filter_zone(&filter).or(zone),
                                filter: Some(filter),
                            },
                            PrecedingVerb::TapCreatures { direction } => {
                                AbilityCost::TapCreatures {
                                    requirement: TapCreaturesRequirement::count(count),
                                    filter,
                                    direction,
                                }
                            }
                            // Handled (and `continue`d) before this branch.
                            PrecedingVerb::Discard => continue,
                        };
                    }
                    // An explicit-count continuation is terminal: only the
                    // full-consumption/non-`Any` branch above may rehydrate it. If
                    // that did not fire (an unmodeled rider left a remainder, or an
                    // `Any` filter), leave the continuation as an honest
                    // `Unimplemented` — never fall through to the article/count-1
                    // fallback below, which would emit a broad `count: 1` cost that
                    // both drops the unmodeled rider and loses the real count.
                    continue;
                }
                // Baseline single-object rehydration (unchanged pre-existing
                // behavior): a bare "<article> <type>" continuation of the verb
                // ("Sacrifice a green creature, a white creature, and a blue
                // creature"). Left exactly as before so this fix does not move it.
                let stripped = strip_article(description, &lower);
                if stripped.is_empty() {
                    continue;
                }
                let (filter, _) = parse_synthetic_target(&format!("target {}", stripped));
                if matches!(filter, TargetFilter::Any) {
                    continue;
                }
                costs[i] = match verb {
                    PrecedingVerb::Sacrifice => {
                        AbilityCost::Sacrifice(SacrificeCost::count(filter, 1))
                    }
                    PrecedingVerb::Exile { zone } => AbilityCost::Exile {
                        count: 1,
                        zone,
                        filter: Some(filter),
                    },
                    PrecedingVerb::TapCreatures { direction } => AbilityCost::TapCreatures {
                        requirement: TapCreaturesRequirement::count(1),
                        filter,
                        direction,
                    },
                    // Handled (and `continue`d) before this branch.
                    PrecedingVerb::Discard => continue,
                };
            }
            _ => {
                last_verb = None;
            }
        }
    }
}

/// CR 700.7 + CR 201.5 + CR 201.5a: a whole omitted-verb cost leg that is exactly
/// a demonstrative or by-name reference to the ability's source, or a granted
/// ability's by-name reference to its granter. The "this <type>"
/// spelling is admitted only behind its `this ` head, so the effect-side pronoun
/// arms of [`parse_self_reference`] never apply to a cost; bare "it" is decided
/// by `channel` alone.
fn parse_continuation_self_reference<'a>(
    input: &'a str,
    channel: CostChannel,
) -> OracleResult<'a, TargetFilter> {
    all_consuming(alt((
        |i| parse_cost_self_reference_for(i, channel),
        preceded(
            peek(tag::<_, _, OracleError<'a>>("this ")),
            parse_self_reference,
        ),
    )))
    .parse(input)
}

/// CR 601.2b + CR 701.9a: a bare continuation of a hand-discard cost leg
/// ("discard an Island card and another card"): exactly
/// `<another|an|a> (card | <type> card)`, consuming the whole (period-trimmed)
/// segment. Anything else (a trailing rider, a noun without `card`, a plural
/// count) returns `None` so the leg stays an honest `Unimplemented`.
fn parse_discard_continuation(lower: &str) -> Option<AbilityCost> {
    type E<'a> = super::oracle_nom::error::OracleError<'a>;
    let (_, noun) = all_consuming(preceded(
        alt((tag::<_, _, E<'_>>("another "), tag("an "), tag("a "))),
        rest,
    ))
    .parse(lower.trim().trim_end_matches('.'))
    .ok()?;
    let filter = if all_consuming(tag::<_, _, E<'_>>("card"))
        .parse(noun)
        .is_ok()
    {
        None
    } else {
        // The noun must be "<type phrase> card"; `parse_discard_card_filter`
        // alone also accepts a bare type ("creature") with no `card` noun.
        all_consuming(terminated(take_until::<_, _, E<'_>>(" card"), tag(" card")))
            .parse(noun)
            .ok()?;
        Some(parse_discard_card_filter(noun)?)
    };
    Some(AbilityCost::Discard {
        count: QuantityExpr::Fixed { value: 1 },
        filter,
        selection: crate::types::ability::CardSelectionMode::Chosen,
        self_scope: crate::types::ability::DiscardSelfScope::FromHand,
    })
}

/// CR 601.2b + CR 701.4a: Parse the pre-choice behold cost "choose a creature
/// type and behold N creatures of that type" (Celestial Reunion). Emits a
/// `Behold { type_choice: Some(CreatureType) }` whose `filter` carries the
/// `IsChosenCreatureType` leg — the "of that type" scoping resolved at cost time
/// against the type the player will choose. Combinators only (one `alt` per
/// axis); the found creatures are beheld from hand/battlefield as usual.
fn parse_choose_type_and_behold_cost(lower: &str) -> Option<AbilityCost> {
    type E<'a> = super::oracle_nom::error::OracleError<'a>;
    let (input, _) = tag::<_, _, E<'_>>("choose ").parse(lower).ok()?;
    let (input, _) = alt((tag::<_, _, E<'_>>("a "), tag("an ")))
        .parse(input)
        .ok()?;
    let (input, _) = tag::<_, _, E<'_>>("creature type and behold ")
        .parse(input)
        .ok()?;
    let (input, count) =
        if let Ok((rest, _)) = alt((tag::<_, _, E<'_>>("a "), tag("an "))).parse(input) {
            (rest, 1)
        } else if let Ok((rest, count)) =
            terminated(nom_primitives::parse_number, tag::<_, _, E<'_>>(" ")).parse(input)
        {
            (rest, count)
        } else {
            return None;
        };
    all_consuming(alt((
        tag::<_, _, E<'_>>("creatures of that type"),
        tag("creature of that type"),
    )))
    .parse(input.trim())
    .ok()?;
    Some(AbilityCost::Behold {
        count,
        filter: TypedFilter::creature()
            .properties(vec![FilterProp::CHOSEN_CREATURE_TYPE])
            .into(),
        action: BeholdCostAction::ChooseOrReveal,
        type_choice: Some(ChoiceType::creature_type()),
    })
}

fn parse_behold_cost(lower: &str) -> Option<AbilityCost> {
    type E<'a> = super::oracle_nom::error::OracleError<'a>;
    let (input, _) = tag::<_, _, E<'_>>("behold ").parse(lower).ok()?;
    let (input, count) =
        if let Ok((rest, _)) = alt((tag::<_, _, E<'_>>("a "), tag("an "))).parse(input) {
            (rest, 1)
        } else if let Ok((rest, count)) =
            terminated(nom_primitives::parse_number, tag::<_, _, E<'_>>(" ")).parse(input)
        {
            (rest, count)
        } else {
            (input, 1)
        };
    let (_, filter_text) = take_till::<_, _, E<'_>>(|c| c == '.' || c == '(')
        .parse(input)
        .ok()?;
    let (_, (filter_text, exile)) = all_consuming(alt((
        map(
            terminated(
                take_until::<_, _, E<'_>>(" and exile it"),
                tag(" and exile it"),
            ),
            |filter_text: &str| (filter_text.trim(), true),
        ),
        map(rest, |filter_text: &str| (filter_text.trim(), false)),
    )))
    .parse(filter_text.trim())
    .ok()?;
    let (filter, remainder) = parse_type_phrase_folding(filter_text);
    if !remainder.trim().is_empty() || matches!(filter, TargetFilter::Any) {
        return None;
    }
    let action = if exile {
        BeholdCostAction::ExileChosen
    } else {
        BeholdCostAction::ChooseOrReveal
    };
    Some(AbilityCost::Behold {
        count,
        filter,
        action,
        type_choice: None,
    })
}

/// CR 701.4a (behold) + CR 601.2b/f (additional cost): Parse the
/// SPELLED-OUT choose-or-reveal behold cost printed without the "behold" keyword.
///
/// CR 701.4a: "Behold a [quality]" means "Reveal a [quality] card from your hand
/// or choose a [quality] permanent you control on the battlefield." Some cards
/// print this action longhand in the cost line itself rather than as reminder
/// text after a "behold" keyword:
///   - "choose a creature you control or reveal a creature card from your hand"
///     (Monstrous Emergence)
///
/// This is the exact action of `BeholdCostAction::ChooseOrReveal`: choose a
/// matching permanent you control OR reveal a matching card from your hand,
/// without moving it. `eligible_behold_choices` already scopes the controlled
/// leg to "you control" and the revealed leg to your hand, so the emitted
/// `Behold` filter is the bare type shared by both legs. The two legs must name
/// the same type (always true on printed cards); a mismatch falls through to the
/// generic cost parser.
///
/// The "warped creature card you own in exile" leg (Close Encounter) is NOT this
/// shape — exile-zone selection and the "warped" property are unsupported by
/// `eligible_behold_choices`, so that card is handled by honest deferral, not
/// here.
fn parse_choose_or_reveal_behold_cost(lower: &str) -> Option<AbilityCost> {
    type E<'a> = super::oracle_nom::error::OracleError<'a>;
    fn choose(input: &str) -> super::oracle_nom::error::OracleResult<'_, &str> {
        preceded(
            (tag("choose "), alt((tag("a "), tag("an ")))),
            terminated(take_until(" you control"), tag(" you control")),
        )
        .parse(input)
    }

    fn reveal(input: &str) -> super::oracle_nom::error::OracleResult<'_, &str> {
        preceded(
            (tag("reveal "), alt((tag("a "), tag("an ")))),
            terminated(
                take_until(" card from your hand"),
                tag(" card from your hand"),
            ),
        )
        .parse(input)
    }

    let (_, (choose_type_text, reveal_type_text)) = all_consuming(terminated(
        alt((
            separated_pair(choose, tag(" or "), reveal),
            map(
                separated_pair(reveal, tag(" or "), choose),
                |(reveal, choose)| (choose, reveal),
            ),
        )),
        opt(tag::<_, _, E<'_>>(".")),
    ))
    .parse(lower)
    .ok()?;

    let (choose_filter, choose_rem) = parse_type_phrase_folding(choose_type_text.trim());
    let (reveal_filter, reveal_rem) = parse_type_phrase_folding(reveal_type_text.trim());
    if !choose_rem.trim().is_empty()
        || !reveal_rem.trim().is_empty()
        || matches!(choose_filter, TargetFilter::Any)
        || choose_filter != reveal_filter
    {
        return None;
    }

    Some(AbilityCost::Behold {
        count: 1,
        filter: choose_filter,
        action: BeholdCostAction::ChooseOrReveal,
        type_choice: None,
    })
}

fn parse_remove_counter_kind(
    input: &str,
) -> super::oracle_nom::error::OracleResult<'_, crate::types::counter::CounterMatch> {
    type E<'a> = super::oracle_nom::error::OracleError<'a>;
    alt((
        value(
            crate::types::counter::CounterMatch::Any,
            alt((tag("counters"), tag("counter"))),
        ),
        map(
            terminated(
                take_until::<_, _, E<'_>>(" counter"),
                alt((tag(" counters"), tag(" counter"))),
            ),
            parse_counter_match,
        ),
    ))
    .parse(input)
}

fn parse_remove_counter_quantity_and_kind(
    input: &str,
) -> Option<(u32, crate::types::counter::CounterMatch)> {
    type E<'a> = super::oracle_nom::error::OracleError<'a>;
    let input = input.trim();
    if let Ok((_, counter_type)) = all_consuming(preceded(
        tag::<_, _, E<'_>>("all "),
        parse_remove_counter_kind,
    ))
    .parse(input)
    {
        return Some((REMOVE_COUNTER_COST_ALL, counter_type));
    }
    // CR 601.2b / CR 602.2b: "any number of" requires a count choice just
    // like literal X, but stays a separate sentinel for parser/data clarity.
    if let Ok((_, counter_type)) = all_consuming(preceded(
        tag::<_, _, E<'_>>("any number of "),
        parse_remove_counter_kind,
    ))
    .parse(input)
    {
        return Some((REMOVE_COUNTER_COST_ANY_NUMBER, counter_type));
    }
    // CR 601.2b: "X" is a variable cost announced before target selection.
    if let Ok((_, counter_type)) = all_consuming(preceded(
        alt((tag::<_, _, E<'_>>("x "), tag("X "))),
        parse_remove_counter_kind,
    ))
    .parse(input)
    {
        return Some((REMOVE_COUNTER_COST_X, counter_type));
    }
    // CR 107.3 + CR 601.2b: "one or more" counters is a player-chosen variable
    // count (X), announced at activation; "that much" / "counters removed this
    // way" then scale by the chosen value.
    if let Ok((_, counter_type)) = all_consuming(preceded(
        tag::<_, _, E<'_>>("one or more "),
        parse_remove_counter_kind,
    ))
    .parse(input)
    {
        return Some((REMOVE_COUNTER_COST_X, counter_type));
    }
    if let Ok((_, (count, counter_type))) = all_consuming(pair(
        terminated(nom_primitives::parse_number, tag::<_, _, E<'_>>(" ")),
        parse_remove_counter_kind,
    ))
    .parse(input)
    {
        return Some((count, counter_type));
    }
    all_consuming(preceded(
        alt((tag::<_, _, E<'_>>("a "), tag("an "))),
        parse_remove_counter_kind,
    ))
    .parse(input)
    .ok()
    .map(|(_, counter_type)| (1, counter_type))
}

fn parse_remove_counter_target(target_text: &str) -> (Option<TargetFilter>, CounterCostSelection) {
    let (target_text, selection) = pair(opt(tag::<_, _, nom::error::Error<&str>>("among ")), rest)
        .parse(target_text)
        .map(|(_, (among, target_text))| {
            (
                target_text,
                if among.is_some() {
                    CounterCostSelection::AmongObjects
                } else {
                    CounterCostSelection::SingleObject
                },
            )
        })
        .unwrap_or((target_text, CounterCostSelection::SingleObject));
    let (target, remainder) = parse_target(target_text);
    if !remainder.trim().is_empty() || matches!(target, TargetFilter::Any | TargetFilter::SelfRef) {
        return (None, CounterCostSelection::SingleObject);
    }
    (Some(target), selection)
}

pub fn parse_single_cost(text: &str) -> AbilityCost {
    parse_single_cost_in(text, CostChannel::SourceCost)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum BlightOperand {
    Fixed(u32),
    AnnouncedX,
}

pub(crate) fn parse_blight_head(input: &str) -> OracleResult<'_, &str> {
    terminated(tag("blight"), peek(alt((tag(" "), eof)))).parse(input)
}

pub(crate) fn parse_blight_operand(input: &str) -> OracleResult<'_, BlightOperand> {
    preceded(
        tag("blight "),
        alt((
            map(map_res(digit1, str::parse::<u32>), BlightOperand::Fixed),
            value(
                BlightOperand::AnnouncedX,
                terminated(tag("x"), peek(alt((tag("."), tag(" "), eof)))),
            ),
        )),
    )
    .parse(input)
}

pub(crate) fn parse_fixed_blight(input: &str) -> OracleResult<'_, u32> {
    map_opt(parse_blight_operand, |operand| match operand {
        BlightOperand::Fixed(count) => Some(count),
        BlightOperand::AnnouncedX => None,
    })
    .parse(input)
}

/// CR 701.26a / CR 701.26b: typed tap/untap direction head for the set-based
/// tap-state cost. `Tap` covers both printed verb spellings (`tap`/`tapped`);
/// `Untap` is the CR 701.26b direction.
fn tap_state_cost_direction(input: &str) -> OracleResult<'_, TapStateChange> {
    alt((
        value(TapStateChange::Tap, alt((tag("tap "), tag("tapped ")))),
        value(TapStateChange::Untap, tag("untap ")),
    ))
    .parse(input)
}

fn tap_x_head(input: &str) -> OracleResult<'_, (TapStateChange, bool)> {
    map(
        pair(
            tap_state_cost_direction,
            pair(
                opt(terminated(tag("up to"), space1)),
                terminated(alt((tag("x"), tag("{x}"))), alt((space1, eof))),
            ),
        ),
        |(direction, (range, _))| (direction, range.is_none()),
    )
    .parse(input)
}

/// CR 107.1c + CR 118.3: "tap any number of untapped" / "untap any number of
/// tapped". The state word is required and must be the one the verb changes.
fn tap_any_number_head(input: &str) -> OracleResult<'_, TapStateChange> {
    let (rest, direction) =
        terminated(tap_state_cost_direction, tag("any number of ")).parse(input)?;
    let required_state = if direction.is_tap() {
        "untapped "
    } else {
        "tapped "
    };
    value(direction, tag(required_state)).parse(rest)
}

fn tap_cost_filter(text: &str, count_word: CountWord) -> Option<TargetFilter> {
    let target_text = format!("target {text}");
    let (filter, remainder) = parse_synthetic_target(&target_text);
    remainder.trim().is_empty().then(|| match count_word {
        CountWord::SourceExclusion => distribute_shared_properties(filter, &[FilterProp::Another]),
        CountWord::Plain => filter,
    })
}

fn is_meaningful_tap_x_filter(filter: &TargetFilter) -> bool {
    match filter {
        TargetFilter::Typed(filter) => {
            filter.controller == Some(ControllerRef::You)
                && (!filter.type_filters.is_empty()
                    || filter
                        .properties
                        .iter()
                        .any(|prop| *prop != FilterProp::Another))
        }
        TargetFilter::Or { filters } => {
            !filters.is_empty() && filters.iter().all(is_meaningful_tap_x_filter)
        }
        _ => false,
    }
}

pub(super) fn parse_minimum_sacrifice_quantifier(input: &str) -> OracleResult<'_, ()> {
    value(
        (),
        terminated(
            alt((tag("one or more"), tag("at least one"))),
            alt((space1, eof)),
        ),
    )
    .parse(input)
}

/// Read the entire object phrase shared by a ranged sacrifice cost and its
/// linked instructions. A selector or unparsed restriction cannot name the set.
pub(super) fn parse_ranged_sacrifice_filter(filter_text: &str) -> Option<TargetFilter> {
    let phrase = format!("target {filter_text}");
    let mut ctx = ParseContext::default();
    let (filter, remainder) = parse_synthetic_target_with_ctx(&phrase, &mut ctx);
    (take_until::<_, _, OracleError<'_>>(". ")
        .parse(filter_text)
        .is_err()
        && remainder.trim().is_empty()
        && ctx.diagnostics.is_empty()
        && ctx.target_selection_mode.is_chosen()
        && matches!(
            &filter,
            TargetFilter::Typed(_) | TargetFilter::Or { .. } | TargetFilter::And { .. }
        )
        && target_filter_has_meaningful_content(&filter))
    .then_some(filter)
}

/// [`parse_single_cost`] for a cost leg written on an explicit [`CostChannel`].
pub(crate) fn parse_single_cost_in(text: &str, channel: CostChannel) -> AbilityCost {
    type E<'a> = super::oracle_nom::error::OracleError<'a>;
    let text = text.trim();
    let lower = text.to_lowercase();

    // CR 601.2b + CR 701.4a: pre-choice behold ("choose a creature type and
    // behold N creatures of that type") — tried first so the "choose … and
    // behold …" shape is not swallowed by the generic choose-effect cost.
    if let Some(cost) = parse_choose_type_and_behold_cost(&lower) {
        return cost;
    }

    if let Some(cost) = parse_behold_cost(&lower) {
        return cost;
    }

    // Un-card (no CR entry): `say "<phrase>" [in a <adjective> voice]` as an
    // activation cost (Infernal Spawn of Evil). Must precede the effect-parser
    // fallback, whose `EffectCost { PayCost(SayPhrase) }` wrapper is unpayable.
    if let Some((_, rest)) = nom_on_lower(text, &lower, |i| value((), tag("say ")).parse(i)) {
        if let Ok((_, (phrase, pace))) = parse_say_phrase_payment(rest) {
            return AbilityCost::SayPhrase {
                phrase,
                pace,
                repetitions: 1,
            };
        }
    }

    // CR 701.4a + CR 601.2f: spelled-out "choose … or reveal …" behold cost
    // (Monstrous Emergence). Tried after the keyword form; both yield `Behold`.
    if let Some(cost) = parse_choose_or_reveal_behold_cost(&lower) {
        return cost;
    }

    // {T} — tap
    if lower == "{t}" {
        return AbilityCost::Tap;
    }

    // {Q} — untap
    if lower == "{q}" {
        return AbilityCost::Untap;
    }

    // Loyalty: [+N], [-N], [0]
    if text.starts_with('[') {
        if let Some(end) = text.find(']') {
            let inner = &text[1..end];
            // Handle minus sign variants: −, –, -
            let normalized = inner.replace(['−', '–'], "-");
            if let Ok(n) = normalized.parse::<i32>() {
                return AbilityCost::Loyalty { amount: n };
            }
            // +N
            if let Some(stripped) = normalized.strip_prefix('+') {
                if let Ok(n) = stripped.parse::<i32>() {
                    return AbilityCost::Loyalty { amount: n };
                }
            }
        }
    }

    // "Sacrifice ~" / "Sacrifice a/an/N {filter}"
    if let Some(((), rest)) = nom_on_lower(text, &lower, |i| value((), tag("sacrifice ")).parse(i))
    {
        let rest = rest.trim();
        let rest_lower = rest.to_lowercase();
        // CR 201.5 / CR 201.5a / CR 701.21a: "Sacrifice <self>". The shared cost
        // self-ref combinator distinguishes the host (`~`/"cardname"/"this X" →
        // SelfRef) from a granted body's by-name reference to its granting object
        // (GRANTING_SELF_PLACEHOLDER → GrantingObject, e.g. Deconstruction
        // Hammer's "Sacrifice Deconstruction Hammer"). A bare "it" in a printed
        // source-cost sacrifice leg names the source the same clause named first (Ior Ruin
        // Expedition's "… from this enchantment and sacrifice it");
        // `parse_cost_self_reference_for` binds it on `SourceCost` only. On
        // `ResolutionPayment` (Gorbag of Minas Morgul's "you may sacrifice it")
        // the antecedent is an object the trigger introduced, so the pronoun is
        // left unbound.
        let self_filter = nom_on_lower(rest, &rest_lower, |i| {
            alt((
                |i| parse_cost_self_reference_for(i, channel),
                value(TargetFilter::SelfRef, tag("this ")),
            ))
            .parse(i)
        });
        if let Some((filter, _)) = self_filter {
            return AbilityCost::Sacrifice(SacrificeCost::count(filter, 1));
        }
        // CR 107.2: "sacrifice any number of [filter]" — player chooses 0..=all
        // eligible permanents (Rottenmouth Viper, Scapeshift-class additional costs).
        if let Some(((), rest_after_any)) = nom_on_lower(rest, &rest_lower, |i| {
            value((), tag("any number of ")).parse(i)
        }) {
            let filter_text = rest_after_any.trim().trim_end_matches('.');
            let target_phrase = format!("target {filter_text}");
            let (filter, remainder) = parse_synthetic_target(&target_phrase);
            if remainder.trim().is_empty() {
                return AbilityCost::Sacrifice(SacrificeCost::new(
                    filter,
                    SacrificeRequirement::Variable,
                ));
            }
        }
        // CR 701.21a: only permanents the payer controls can be sacrificed, so "all <filter>" names every such permanent; no count is chosen.
        if nom_on_lower(rest, &rest_lower, |i| value((), tag("all ")).parse(i)).is_some() {
            return match parse_sacrifice_cost_filter(rest) {
                Some(filter) => {
                    AbilityCost::Sacrifice(SacrificeCost::new(filter, SacrificeRequirement::All))
                }
                None => AbilityCost::Unimplemented {
                    description: text.to_string(),
                },
            };
        }
        // CR 118.8 + CR 701.21a: this minimum belongs to a spell's additional
        // cost. Refuse an unread filter before the legacy numeric fallback.
        if channel == CostChannel::SpellAdditionalCost {
            if let Some(((), filter_text)) =
                nom_on_lower(rest, &rest_lower, parse_minimum_sacrifice_quantifier)
            {
                if let Some(filter) = parse_ranged_sacrifice_filter(filter_text) {
                    return AbilityCost::Sacrifice(SacrificeCost::new(
                        filter,
                        SacrificeRequirement::ObjectCount {
                            bounds: CostObjectCount::at_least(1),
                        },
                    ));
                }
                return AbilityCost::Unimplemented {
                    description: text.to_string(),
                };
            }
        }

        // Try to extract a numeric count: "sacrifice two creatures", "sacrifice three lands"
        // CR 107.3a: `X` in an activation or additional cost is chosen as part
        // of activating or casting, so preserve it as a variable cost marker.
        let (requirement, filter_text) = if let Some(((), rest_after_x)) =
            nom_on_lower(rest, &rest_lower, |i| value((), tag("x ")).parse(i))
        {
            (
                SacrificeRequirement::Variable,
                rest_after_x.trim().to_string(),
            )
        } else if let Some((count, rest_after_count)) = parse_number(&rest_lower) {
            if count > 1 {
                // Parsed a count > 1 — use it and strip the count from the filter text
                (
                    SacrificeRequirement::count(count),
                    rest_after_count.trim().to_string(),
                )
            } else {
                // Count was 1 — treat as single sacrifice with article stripping
                let stripped = strip_article(rest, &rest_lower);
                (SacrificeRequirement::default(), stripped.to_string())
            }
        } else {
            // No number found — strip article
            let stripped = strip_article(rest, &rest_lower);
            (SacrificeRequirement::default(), stripped.to_string())
        };
        // CR 205.2a: a sacrifice cost's filter may be a TYPE UNION whose right
        // conjunct leads with a determiner — "Sacrifice another creature or an
        // artifact" (Mold Folk, Elite Headhunter), "... or an enchantment"
        // (Slaughter-Priest of Mogis), "... or a Treasure" (Skullport Merchant),
        // and the mirror image "an artifact or another creature" (Malevolent
        // Noble). The shared grammar leaves that tail as remainder because the
        // same surface is an elided-verb clause elsewhere; a cost has no verb to
        // elide, so it opts into the union reading.
        //
        // ORDER IS LOAD-BEARING: `another` is applied to the LEFT conjunct and the
        // union is folded AFTER. In this surface "another" scopes only the left
        // conjunct — the right one carries its own determiner ("an"), so an
        // artifact-ified source may still pay with itself (Elite Headhunter and
        // Gut, True Soul Zealot both carry an official ruling saying exactly
        // that). Folding first and distributing after would stamp `Another` onto
        // the artifact leg and forbid it. The article-LESS surface is unaffected:
        // there `parse_target` has already built the `Or` itself and
        // `distribute_shared_properties` correctly reaches both legs, because that
        // phrase has no second determiner.
        //
        // A RIDER THE GRAMMAR CANNOT READ MAKES THE WHOLE COST DECLINE, because a
        // cost has nowhere to put a remainder and a lost restriction WIDENS the
        // set of permanents that may pay. `parse_sacrifice_cost_filter` carries
        // that rule and the two measured exemptions that keep it narrow.
        let Some(filter) = parse_sacrifice_cost_filter(&filter_text) else {
            return AbilityCost::Unimplemented {
                description: text.to_string(),
            };
        };
        return AbilityCost::Sacrifice(SacrificeCost::new(filter, requirement));
    }

    // "Pay N life" / "Pay life equal to <dynamic quantity>" / "N life"
    if let Some(((), rest)) = nom_on_lower(text, &lower, |i| value((), tag("pay ")).parse(i)) {
        let rest_lower = rest.to_lowercase();
        // CR 107.1a + CR 601.2f: An explicit rounding direction belongs to
        // this activation cost. Require the complete G12 grammar before using
        // parse_half_rounded, whose absent-suffix fallback is for other contexts.
        if all_consuming(pair(
            parse_half_life_cost_prefix,
            nom_quantity::parse_explicit_rounding_suffix,
        ))
        .parse(lower.as_str())
        .is_ok()
        {
            let (_, amount) = nom_quantity::parse_half_rounded(&rest_lower)
                .expect("complete half-life cost grammar was verified");
            return AbilityCost::PayLife { amount };
        }
        // CR 119.4 + CR 903.4 + CR 903.4f: "Pay life equal to the number of
        // colors in your commander(s)' color identity" — War Room. Parse via
        // dedicated combinator so the class covers both "commander's" and
        // "commanders'" apostrophe variants.
        if let Some(qty) = parse_life_equal_to_quantity(&rest_lower) {
            return AbilityCost::PayLife {
                amount: QuantityExpr::Ref { qty },
            };
        }
        if scan_contains(&rest_lower, "life") {
            let life_amount_text = take_till::<_, _, E<'_>>(|c| c == '.' || c == '(')
                .parse(rest_lower.as_str())
                .map(|(_, amount)| amount.trim())
                .unwrap_or(rest_lower.as_str());
            if all_consuming(tag::<_, _, E<'_>>("x life"))
                .parse(life_amount_text)
                .is_ok()
            {
                return AbilityCost::PayLife {
                    amount: QuantityExpr::Ref {
                        qty: QuantityRef::Variable {
                            name: "X".to_string(),
                        },
                    },
                };
            }
            if let Some((n, after_n)) = parse_number(&rest_lower) {
                // CR 119.4 + CR 122.1: "Pay N life for each <clause>" — a
                // per-object multiplier on the life cost (e.g. Tornado's
                // "Pay 3 life for each velocity counter on this enchantment").
                // Model on `oracle_effect::parse_unless_mana_cost_tail`.
                // `after_n` is
                // "life for each <clause>" because parse_number trim_start()s
                // the remainder, so "life " / "for each " carry their
                // separators on the TRAILING side.
                if let Ok((_, for_each_clause)) = preceded(
                    tag::<_, _, E<'_>>("life "),
                    preceded(
                        tag::<_, _, E<'_>>("for each "),
                        nom::combinator::rest::<&str, E<'_>>,
                    ),
                )
                .parse(after_n)
                {
                    return match nom_quantity::parse_for_each_clause_ref_complete(for_each_clause) {
                        Ok((_, qty)) => AbilityCost::PayLife {
                            amount: QuantityExpr::Multiply {
                                factor: n as i32,
                                inner: Box::new(QuantityExpr::Ref { qty }),
                            },
                        },
                        // CR 119.4 + CR 601.2f: a multiplier the quantity grammar
                        // cannot read (a counter-kind census of a pronoun, whose
                        // object this cost cannot bind, or any other unread
                        // clause) is a gap — never the flat "Pay N life" with the
                        // "for each" dropped, which would under-charge the cost.
                        Err(_) => AbilityCost::Unimplemented {
                            description: text.to_string(),
                        },
                    };
                }
                // Flat "Pay N life" — no " for each " tail.
                // The cost word ends at end-of-text or a sentence boundary; a
                // trailing qualifier ("... if you control an artifact") is not
                // consumed, so the cost is declined rather than read as unconditional.
                if terminated(tag::<_, _, E<'_>>("life"), alt((eof, peek(tag(".")))))
                    .parse(after_n.trim().trim_end_matches(','))
                    .is_ok()
                {
                    return AbilityCost::PayLife {
                        amount: QuantityExpr::Fixed { value: n as i32 },
                    };
                }
            }
        }
        // Pay speed: "pay x speed" / "pay N speed"
        if let Some(speed_text) = rest_lower.strip_suffix(" speed") {
            if speed_text.trim() == "x" {
                return AbilityCost::PaySpeed {
                    amount: QuantityExpr::Ref {
                        qty: QuantityRef::Variable {
                            name: "X".to_string(),
                        },
                    },
                };
            }
            if let Some((amount, remainder)) = parse_number(speed_text) {
                if remainder.trim().is_empty() {
                    return AbilityCost::PaySpeed {
                        amount: QuantityExpr::Fixed {
                            value: amount as i32,
                        },
                    };
                }
            }
        }
    } else if lower.ends_with(" life") {
        if let Some((n, _)) = parse_number(&lower) {
            return AbilityCost::PayLife {
                amount: QuantityExpr::Fixed { value: n as i32 },
            };
        }
    }

    // "Discard a card" / "Discard N cards"
    if let Some(((), rest)) = nom_on_lower(text, &lower, |i| value((), tag("discard ")).parse(i)) {
        let rest_lower = rest.to_lowercase();
        if let Some(cost) = parse_discard_cost_body(text, &rest_lower) {
            return cost;
        }
        if let Some((n, _)) = parse_number(&rest_lower) {
            return AbilityCost::Discard {
                count: QuantityExpr::Fixed { value: n as i32 },
                filter: None,
                selection: crate::types::ability::CardSelectionMode::Chosen,
                self_scope: crate::types::ability::DiscardSelfScope::FromHand,
            };
        }
        return AbilityCost::Discard {
            count: QuantityExpr::Fixed { value: 1 },
            filter: None,
            selection: crate::types::ability::CardSelectionMode::Chosen,
            self_scope: crate::types::ability::DiscardSelfScope::FromHand,
        };
    }

    if let Some(((), rest)) = nom_on_lower(text, &lower, |i| value((), tag("exile ")).parse(i)) {
        let rest_lower = rest.to_lowercase();
        // CR 701.13a: Self-exile costs — "Exile this card from your
        // graveyard/hand", "Exile this artifact/creature/enchantment/land", or a
        // granted body naming its granting object ("Exile The Dominion Bracelet"
        // → GrantingObject).
        if let Some((filter, zone)) = try_parse_self_exile_cost(&rest_lower, channel) {
            return AbilityCost::Exile {
                count: 1,
                zone,
                filter: Some(filter),
            };
        }
        // "Exile the top card of your library" / "Exile the top N cards of your library"
        if let Some(count) = try_parse_exile_top_library(&rest_lower) {
            return AbilityCost::Exile {
                count,
                zone: Some(Zone::Library),
                filter: None,
            };
        }
        // CR 107.3a + CR 118.8: "Exile X card(s) from your graveyard" — variable
        // count announced during casting (Harvest Pyre). One "x " head feeds two
        // forms: the unconditional bare-zone form, which has no filter to carry,
        // and the typed form below, which is scoped to the costs that announce
        // this X: a spell's additional cost and an activation cost (CR 602.1a).
        if let Some(((), rest_after_x)) =
            nom_on_lower(rest, &rest_lower, |i| value((), tag("x ")).parse(i))
        {
            let after_lower = rest_after_x.to_lowercase();
            if nom_on_lower(rest_after_x, &after_lower, |i| {
                value(
                    (),
                    alt((
                        tag("card from your graveyard"),
                        tag("cards from your graveyard"),
                    )),
                )
                .parse(i)
            })
            .is_some()
            {
                return AbilityCost::Exile {
                    count: EXILE_COST_X,
                    zone: Some(Zone::Graveyard),
                    filter: None,
                };
            }
            // CR 118.8 + CR 602.1a + CR 107.3a + CR 601.2b: a spell's additional
            // cost and an activation's pre-colon cost announce this
            // graveyard-exile X. The remaining channels keep the numeric
            // fallback's 0.
            if matches!(
                channel,
                CostChannel::SpellAdditionalCost | CostChannel::ActivatedAbility
            ) {
                // CR 107.3a + CR 601.2b: "Exile X <type> cards from your graveyard"
                // (Haunting Misery, Chill Haunting) carries the same announced
                // count with the printed type restriction. Gated on the filter's
                // zone so a non-graveyard typed exile ("Exile X artifacts you
                // control") keeps its existing parse.
                let (filter, remainder) = parse_type_phrase_folding(rest_after_x);
                if remainder.trim().is_empty()
                    && extract_filter_zone(&filter) == Some(Zone::Graveyard)
                {
                    return AbilityCost::Exile {
                        count: EXILE_COST_X,
                        zone: Some(Zone::Graveyard),
                        filter: Some(filter),
                    };
                }
            }
        }
        // CR 601.2b + CR 602.2b: "Exile any number of <filter>" — the count is
        // chosen while the spell is cast or the ability activated (March
        // cycle, Gorex). Lowers to the typed exile cost with the any-number
        // sentinel so the quantity survives into card data; previously this
        // fell through to the EffectCost fallback and the engine had to
        // re-derive "any number" from the ChangeZone shape. Ordered before
        // the generic typed arm, whose fold cannot consume the "any number
        // of" prefix. The aggregate-threshold sibling below
        // (`try_parse_exile_with_aggregate_cost`) still wins its own shape:
        // its trailing threshold clause leaves a non-empty remainder here.
        if let Some(((), rest_after_any)) = nom_on_lower(rest, &rest_lower, |i| {
            value((), tag("any number of ")).parse(i)
        }) {
            // CR 118.8: bare-zone sibling first — "card(s) from your
            // graveyard" without a type filter (Painbringer) lowers with no
            // filter, mirroring the counted bare-graveyard arm, so the fold
            // below never sees the bare shape.
            let after_any_lower = rest_after_any.to_lowercase();
            if nom_on_lower(rest_after_any, &after_any_lower, |i| {
                value(
                    (),
                    all_consuming(alt((
                        tag("card from your graveyard"),
                        tag("cards from your graveyard"),
                    ))),
                )
                .parse(i)
            })
            .is_some()
            {
                return AbilityCost::Exile {
                    count: EXILE_COST_ANY_NUMBER,
                    zone: Some(Zone::Graveyard),
                    filter: None,
                };
            }
            let (filter, remainder) = parse_type_phrase_folding(rest_after_any);
            if remainder.trim().is_empty() {
                let zone = extract_filter_zone(&filter);
                return AbilityCost::Exile {
                    count: EXILE_COST_ANY_NUMBER,
                    zone,
                    filter: Some(filter),
                };
            }
        }
        // CR 118.8: "Exile N card(s) from your graveyard" without a type filter.
        if let Some((count, after_count)) = parse_number(&rest_lower) {
            let after_count_lower = after_count.trim_start().to_lowercase();
            if nom_on_lower(after_count.trim_start(), &after_count_lower, |i| {
                value(
                    (),
                    alt((
                        tag("card from your graveyard"),
                        tag("cards from your graveyard"),
                    )),
                )
                .parse(i)
            })
            .is_some()
            {
                return AbilityCost::Exile {
                    count,
                    zone: Some(Zone::Graveyard),
                    filter: None,
                };
            }
        }
        let count = parse_number(&rest_lower).map(|(n, _)| n).unwrap_or(1);
        let filter_start = parse_number(rest)
            .map(|(_, remaining)| remaining)
            .unwrap_or(rest);
        let filter_text = strip_count_article_prefix(filter_start);
        let (filter, remainder) = parse_type_phrase_folding(filter_text);
        if remainder.trim().is_empty() {
            let zone = extract_filter_zone(&filter);
            return AbilityCost::Exile {
                count,
                zone,
                filter: Some(filter),
            };
        }
    }

    // "Blight N"
    if parse_blight_head(&lower).is_ok() {
        return match all_consuming(parse_fixed_blight).parse(lower.as_str()) {
            Ok((_, count)) => AbilityCost::Blight {
                count: BlightCount::Fixed(count),
            },
            Err(_) => AbilityCost::Unimplemented {
                description: text.to_string(),
            },
        };
    }

    // "Remove N {type} counter(s) from ~" or "Remove all {type} counters from ~"
    if let Some(((), rest)) = nom_on_lower(text, &lower, |i| value((), tag("remove ")).parse(i)) {
        let rest_lower = rest.to_lowercase();
        if scan_contains(&rest_lower, "counter") {
            let (counter_phrase, target, selection) = pair(
                terminated(take_until::<_, _, E<'_>>(" from "), tag(" from ")),
                nom::combinator::rest,
            )
            .parse(rest_lower.as_str())
            .ok()
            .map_or(
                (
                    rest_lower.as_str(),
                    None,
                    CounterCostSelection::SingleObject,
                ),
                |(_, split): (&str, (&str, &str))| {
                    let (before_from, target_text) = split;
                    let (target, selection) = parse_remove_counter_target(target_text);
                    (before_from.trim(), target, selection)
                },
            );
            if let Some((count, counter_type)) =
                parse_remove_counter_quantity_and_kind(counter_phrase)
            {
                return AbilityCost::RemoveCounter {
                    count,
                    counter_type,
                    target,
                    selection,
                };
            }
        }
    }

    // CR 107.3a and CR 107.3f: the owner determines when the tap count is bound.
    // Commit the X head before the generic cost and effect fallbacks.
    if let Some(((direction, exact), tap_rest)) = nom_on_lower(text, &lower, tap_x_head) {
        let tap_lower = tap_rest.to_lowercase();
        let parsed = nom_on_lower(tap_rest, &tap_lower, |input| {
            map(
                terminated(
                    pair(
                        opt(terminated(tag("other"), space1)),
                        verify(
                            alt((
                                value(TapStateChange::Tap, tag("untapped")),
                                value(TapStateChange::Untap, tag("tapped")),
                            )),
                            |state| *state == direction,
                        ),
                    ),
                    space1,
                ),
                |(other, _)| {
                    if other.is_some() {
                        CountWord::SourceExclusion
                    } else {
                        CountWord::Plain
                    }
                },
            )
            .parse(input)
        });
        let requirement = match channel {
            CostChannel::ActivatedAbility => Some(TapCreaturesRequirement::AnnouncedX),
            CostChannel::ResolutionPayment => Some(TapCreaturesRequirement::ResolutionX),
            CostChannel::SourceCost | CostChannel::SpellAdditionalCost => None,
        };
        if let (true, Some(requirement), Some((word, filter_text))) = (exact, requirement, parsed) {
            if let Some(filter) = tap_cost_filter(&filter_text.to_lowercase(), word)
                .filter(is_meaningful_tap_x_filter)
            {
                return AbilityCost::TapCreatures {
                    requirement,
                    filter,
                    direction,
                };
            }
        }
        return AbilityCost::Unimplemented {
            description: text.to_string(),
        };
    }

    // CR 107.1c + CR 118.8 + CR 601.2b: a spell's "tap any number of untapped
    // creatures you control" (Burn at the Stake, Explosive Singularity). A tail
    // the filter can't read ("... with total power 10 or greater", Mossbridge
    // Troll) restricts the payment, so it fails instead of being dropped.
    if channel == CostChannel::SpellAdditionalCost {
        if let Some((direction, filter_text)) = nom_on_lower(text, &lower, tap_any_number_head) {
            return match tap_cost_filter(&filter_text.to_lowercase(), CountWord::Plain)
                .filter(is_meaningful_tap_x_filter)
            {
                Some(filter) => AbilityCost::TapCreatures {
                    requirement: TapCreaturesRequirement::AnyNumber,
                    filter,
                    direction,
                },
                None => AbilityCost::Unimplemented {
                    description: text.to_string(),
                },
            };
        }
    }

    // CR 701.26a (tap: "Tap an untapped creature you control" / "Tap two
    // untapped creatures you control" / "Tap another untapped creature you
    // control") and CR 701.26b (untap: "Untap a tapped creature you control" /
    // "Untap two tapped creatures you control"). CR 118.3 + CR 601.2b + CR
    // 601.2h + CR 602.2b: these are cost resources the ability's controller
    // must have available in full. The tap/untap verb
    // selects the direction; the untap branch requires the `tapped` state.
    if let Some((direction, tap_rest)) = nom_on_lower(text, &lower, tap_state_cost_direction) {
        let tap_lower = tap_rest.to_lowercase();
        // The leading quantifier reports a typed `CountWord` alongside the
        // count. "Another"/"other" is not merely a quantity of one: it is the
        // source-exclusion qualifier, and this branch CONSUMES it, so the
        // remainder handed to `parse_target` no longer carries it. Without the
        // signal the exclusion is lost and the source pays its own cost
        // (Spire Mechcycle, #7522). Same failure and same typed remedy as the
        // sacrifice imperative's `parse_count_expr_with_exclusion` (#4513).
        let article_head = if direction.is_tap() {
            nom_on_lower(tap_rest, &tap_lower, |i| {
                alt((
                    value(CountWord::SourceExclusion, tag("another untapped ")),
                    value(CountWord::Plain, tag("an untapped ")),
                    value(CountWord::Plain, tag("an ")),
                ))
                .parse(i)
            })
        } else {
            nom_on_lower(tap_rest, &tap_lower, |i| {
                alt((
                    value(CountWord::SourceExclusion, tag("another tapped ")),
                    value(CountWord::Plain, tag("a tapped ")),
                    value(CountWord::Plain, tag("an tapped ")),
                ))
                .parse(i)
            })
        };
        let numeric_arm = super::oracle_util::parse_number(&tap_lower).and_then(|(n, r)| {
            let r = r.trim_start();
            if direction.is_tap() {
                // Tap direction keeps the historical optional "untapped " tag.
                let state = value((), tag::<_, _, E<'_>>("untapped "))
                    .parse(r)
                    .ok()
                    .map(|(rest, ())| rest.to_string())
                    .unwrap_or_else(|| r.to_string());
                // The numeric branch does NOT consume "other" ("tap two other
                // untapped artifacts you control"): the `untapped ` tag fails on
                // the "other " lead, so the phrase reaches `parse_target` intact
                // and `parse_type_phrase_folding` supplies `FilterProp::Another` itself.
                // Nothing to re-apply here.
                Some((n, state, CountWord::Plain))
            } else {
                // CR 701.26b: Untap direction requires the tapped state.
                // Mirror the Tap numeric sibling's "other" handling: preserve
                // the "other tapped " phrase in the remainder so `parse_target`
                // supplies `FilterProp::Another` (source exclusion) instead of
                // dropping the qualifier; a bare "tapped " state tag is
                // consumed on the plain path.
                let parse_other_tapped = tag::<_, _, E<'_>>("other tapped ").parse(r);
                if parse_other_tapped.is_ok() {
                    Some((n, r.to_string(), CountWord::Plain))
                } else {
                    tag::<_, _, E<'_>>("tapped ")
                        .parse(r)
                        .ok()
                        .map(|(rest, _)| (n, rest.to_string(), CountWord::Plain))
                }
            }
        });
        let (count, filter_text, count_word) = article_head
            .map(|(word, r)| (1u32, r.to_lowercase(), word))
            .or(numeric_arm)
            .unwrap_or((0, String::new(), CountWord::Plain));

        if let Some(filter) = (count > 0)
            .then(|| tap_cost_filter(&filter_text, count_word))
            .flatten()
        {
            return AbilityCost::TapCreatures {
                requirement: TapCreaturesRequirement::count(count),
                filter,
                direction,
            };
        }
    }

    // "Collect evidence N" — exile cards with total mana value N or more from graveyard (CR 701.59a)
    if let Some(((), rest)) = nom_on_lower(text, &lower, |i| {
        value((), tag("collect evidence ")).parse(i)
    }) {
        let rest_lower = rest.to_lowercase();
        if let Some((n, _)) = parse_number(rest_lower.trim()) {
            return AbilityCost::CollectEvidence { amount: n };
        }
    }

    // "Forage" — exile three cards from your graveyard or sacrifice a Food
    // (CR 701.61a). A modal cost: both ways are offered, so a player who can't
    // exile three cards can still forage by sacrificing a Food (and vice versa).
    if lower == "forage" {
        return AbilityCost::OneOf {
            costs: vec![
                AbilityCost::Exile {
                    count: 3,
                    zone: Some(Zone::Graveyard),
                    filter: None,
                },
                AbilityCost::Sacrifice(SacrificeCost::count(
                    TargetFilter::Typed(TypedFilter::permanent().subtype("Food".to_string())),
                    1,
                )),
            ],
        };
    }

    // "Pay {E}" / "Pay {E}{E}" / "Pay N {E}" / "Pay X {E}" — energy costs (CR 107.14)
    if let Some(amount) = try_parse_energy_cost(&lower) {
        return AbilityCost::PayEnergy { amount };
    }

    // "Return a land you control to its owner's hand" — bounce cost
    if let Some(((), rest)) = nom_on_lower(text, &lower, |i| value((), tag("return ")).parse(i)) {
        let rest_lower = rest.to_lowercase();
        if let Some(filter_and_zone) = try_parse_return_to_hand_cost(&rest_lower) {
            return filter_and_zone;
        }
    }

    // CR 701.3d: "Unattach this Equipment" / "Unattach ~" — explicit
    // activation costs on Equipment such as Sunforger.
    if nom_on_lower(text, &lower, |i| {
        value((), alt((tag("unattach this equipment"), tag("unattach ~")))).parse(i)
    })
    .is_some()
    {
        return AbilityCost::Unattach;
    }

    // CR 701.3d + CR 608.2k: "Unattach a[n] <type> from ~" — unattach a matching
    // attachment from the source host as a cost (Captain America's Throw). The
    // detached object stays on the battlefield and becomes this ability's
    // cost-referent. Kept AFTER the more-specific self-unattach branch above.
    // The "from ~" recipient is normalized from the card name upstream
    // (`normalize_card_name_refs`).
    if let Some(((), after_article)) = nom_on_lower(text, &lower, |i| {
        let (i, _) = tag("unattach ").parse(i)?;
        value((), alt((tag("an "), tag("a ")))).parse(i)
    }) {
        let (filter, remainder) = parse_type_phrase_folding(after_article);
        let rem_lower = remainder.to_lowercase();
        if let Some(((), tail)) = nom_on_lower(remainder, &rem_lower, |i| {
            value((), preceded(tag(" from "), parse_cost_self_reference)).parse(i)
        }) {
            if tail.is_empty() {
                // Only count == 1 has Oracle support today ("a[n] <type>").
                return AbilityCost::UnattachFrom { filter, count: 1 };
            }
        }
    }

    // CR 118.3 + CR 119.3 + CR 115.10a: "have an opponent gain N life" (Invigorate)
    // and "have each other player gain N life" (Reverent Silence, Skyshroud Cutter)
    // — an effect performed as a cost. "An opponent" is CHOSEN by the payer during
    // payment, not targeted; "each other player" (CR 102.3: teammates included)
    // reaches every player but the payer. This arm is the explicit, tested
    // authority for the recipient-cost shapes `AbilityCost::player_recipient_cost`
    // recognizes; the effect fallback below would lower "each other player" to a
    // per-player scope the cost payer cannot perform.
    if let Some(((recipient, amount), _)) = nom_on_lower(text, &lower, |i| {
        let (i, recipient) = preceded(
            tag("have "),
            alt((
                value(
                    TargetFilter::Typed(TypedFilter::default().controller(ControllerRef::Opponent)),
                    tag("an opponent "),
                ),
                value(
                    TargetFilter::PlayerMatching {
                        player: Box::new(PlayerFilter::AllExcept {
                            exclude: Box::new(PlayerFilter::Controller),
                            relation: PlayerRelation::All,
                        }),
                    },
                    tag("each other player "),
                ),
            )),
        )
        .parse(i)?;
        let (i, _) = alt((tag("gains "), tag("gain "))).parse(i)?;
        let (i, amount) = nom_primitives::parse_number(i)?;
        let (i, _) = (tag(" life"), opt(tag(".")), eof).parse(i)?;
        Ok((i, (recipient, amount)))
    }) {
        return AbilityCost::EffectCost {
            effect: Box::new(crate::types::ability::Effect::GainLife {
                amount: QuantityExpr::Fixed {
                    value: amount as i32,
                },
                player: recipient,
            }),
        };
    }

    // CR 115.1 vs CR 115.10a: a targeted or all-opponents life-gain recipient is not
    // the chosen-recipient cost above. The effect fallback would lower "have target
    // opponent gain N life" to the SAME `GainLife { Typed(Opponent) }` value, silently
    // turning a target into a payer's choice; refuse instead. Scoped to the gain-life
    // verb so other "have target opponent <verb>" costs are untouched.
    if nom_on_lower(text, &lower, |i| {
        value(
            (),
            (
                tag("have "),
                alt((tag("target opponent "), tag("each opponent "))),
                alt((tag("gains "), tag("gain "))),
            ),
        )
        .parse(i)
    })
    .is_some()
    {
        return AbilityCost::Unimplemented {
            description: text.to_string(),
        };
    }

    // "reveal your hand" — reveal the controller's entire hand.
    // CR 701.20a: Reveal means show to all players. Used as alternative cost
    // (Land Grant class). Modeled as EffectCost wrapping Effect::RevealHand.
    // Verified: CR 701.20.
    if nom_on_lower(text, &lower, |i| {
        value((), tag("reveal your hand")).parse(i)
    })
    .is_some()
    {
        return AbilityCost::EffectCost {
            effect: Box::new(crate::types::ability::Effect::RevealHand {
                choice_count: None,
                target: TargetFilter::SelfRef,
                card_filter: TargetFilter::Any,
                count: None,
                selection: crate::types::ability::CardSelectionMode::Chosen,
                choice_optional: false,
                reveal: true,
                cardinality: crate::types::ability::ObjectSelectionCardinality::SINGLE,
            }),
        };
    }

    // CR 701.20a: "Reveal this card / ~ from your hand" — the source reveals itself.
    if nom_on_lower(text, &lower, |i| {
        value(
            (),
            (
                tag("reveal "),
                alt((
                    value((), tag("this card")),
                    value(
                        (),
                        verify(parse_cost_self_reference, |f| {
                            matches!(f, TargetFilter::SelfRef)
                        }),
                    ),
                )),
                alt((tag(" from your hand"), tag(" in your hand"))),
            ),
        )
        .parse(i)
    })
    .is_some()
    {
        return AbilityCost::Reveal {
            count: QuantityExpr::Fixed { value: 1 },
            filter: None,
            shared_quality: None,
        };
    }

    // CR 701.20a + CR 107.3a: "Reveal <N|X> <card phrase> from your hand" — a
    // counted, typed reveal. X stays symbolic so the value announced while
    // casting or activating is the number revealed (Martyr cycle).
    if let Ok((body, _)) = tag::<_, _, E<'_>>("reveal ").parse(lower.as_str()) {
        if let Some(cost) = parse_reveal_from_hand_cost_body(body) {
            return cost;
        }
    }

    // "Reveal a [Type] card from your hand" — fallback for reveal shapes the
    // strict `parse_reveal_from_hand_cost_body` grammar declines.
    if let Some(((), rest)) = nom_on_lower(text, &lower, |i| value((), tag("reveal ")).parse(i)) {
        let rest_lower = rest.to_lowercase();
        if let Ok((_, (before, _))) = split_once_on(&rest_lower, "from your hand") {
            let filter_raw = before.trim();
            let filter_raw = strip_article(filter_raw, filter_raw);
            let filter_raw = filter_raw
                .strip_suffix(" card")
                .or_else(|| filter_raw.strip_suffix(" cards"))
                .unwrap_or(filter_raw)
                .trim();
            let (filter, _) = parse_synthetic_target(&format!("target {filter_raw}"));
            return AbilityCost::Reveal {
                count: QuantityExpr::Fixed { value: 1 },
                filter: Some(filter),
                shared_quality: None,
            };
        }
    }

    // "Exert this creature" / "Exert ~" — exert cost (CR 701.43)
    if nom_on_lower(text, &lower, |i| {
        value((), alt((tag("exert this "), tag("exert ~")))).parse(i)
    })
    .is_some()
    {
        return AbilityCost::Exert;
    }

    // "Mill a card" / "Mill N cards" — mill cost
    if let Some(((), rest)) = nom_on_lower(text, &lower, |i| value((), tag("mill ")).parse(i)) {
        let rest_lower = rest.to_lowercase();
        if rest_lower == "a card" {
            return AbilityCost::Mill { count: 1 };
        }
        if let Some((n, _)) = parse_number(&rest_lower) {
            return AbilityCost::Mill { count: n };
        }
    }

    // "Pay {N}{W}" — mana cost with "pay" prefix
    if let Some(((), rest)) = nom_on_lower(text, &lower, |i| value((), tag("pay ")).parse(i)) {
        let rest_lower = rest.to_lowercase();
        let mana_text = rest_lower.trim();
        if mana_text.starts_with('{') {
            if let Some((cost, mana_rest)) = parse_mana_symbols(mana_text) {
                if mana_rest.trim().is_empty() {
                    return AbilityCost::Mana { cost };
                }
            }
        }
    }

    // Waterbend {N}: tap-to-pay cost for Avatar waterbending abilities.
    if let Some(((), rest)) = nom_on_lower(text, &lower, |i| value((), tag("waterbend ")).parse(i))
    {
        let rest_lower = rest.to_lowercase();
        if let Some((mana_cost, _)) = parse_mana_symbols(rest_lower.trim()) {
            return AbilityCost::Waterbend { cost: mana_cost };
        }
    }

    // Vehicle tier costs: "12+ | {3}{W}" — skip the tier prefix and parse the actual cost
    if scan_contains(&lower, "| ") {
        let tp = TextPair::new(text, &lower);
        if let Some((before, after)) = tp.split_around(" | ") {
            let prefix = before.lower.trim();
            if let Some(num_part) = prefix.strip_suffix('+') {
                if !num_part.is_empty() && num_part.chars().all(|c| c.is_ascii_digit()) {
                    let actual_cost = after.original.trim();
                    if !actual_cost.is_empty() {
                        let cost = parse_single_cost_in(actual_cost, channel);
                        if !matches!(cost, AbilityCost::Unimplemented { .. }) {
                            return cost;
                        }
                    }
                }
            }
        }
    }

    // Ability-word prefixed costs: "Cohort — {T}", "Boast — {1}", "Metalcraft — {T}",
    // "Exhaust — {N}", "Max speed — {N}"
    if let Some(cost) = try_strip_ability_word_cost(text, channel) {
        return cost;
    }

    // Mana cost: {N}{W}{U} etc. — delegate to nom combinator for uppercase input.
    if lower.starts_with('{') {
        let upper = text.to_ascii_uppercase();
        if let Ok((rest, cost)) = nom_primitives::parse_mana_cost.parse(&upper) {
            if rest.trim().is_empty() {
                return AbilityCost::Mana { cost };
            }
        }
    }

    // CR 117.1 + CR 601.2b + CR 107.4a/107.4e/202.1: "Exile any number of
    // [color] cards from your graveyard with [N] or more/greater [color] mana
    // symbols among their mana costs" — Baron Helmut Zemo's Boast cost. Must run
    // before the EffectCost fallback, which would otherwise wrap the exile as a
    // non-functional `ChangeZone` effect-cost.
    if let Some(cost) = try_parse_exile_with_aggregate_cost(&lower) {
        return cost;
    }

    // CR 113.6m + CR 118.3: an explicit-origin self-to-library cost (Daniels,
    // Temporal Agent's "Put this card from your graveyard on the bottom of your
    // library") must not reach the EffectCost fallback, which would drop the
    // origin and make the cost payable from the battlefield.
    if nom_on_lower(text, &lower, self_library_cost_with_origin).is_some() {
        return AbilityCost::Unimplemented {
            description: text.to_string(),
        };
    }

    // CR 118.3: Fallback — try parsing the cost text as an effect. Many
    // activation costs are structurally identical to effects ("Put a -1/-1
    // counter on ~", "Return a land you control to its owner's hand") and
    // the effect parser already handles them.
    let def = super::oracle_effect::parse_effect_chain(
        text,
        crate::types::ability::AbilityKind::Activated,
    );
    if !matches!(
        def.effect.as_ref(),
        crate::types::ability::Effect::Unimplemented { .. }
    ) {
        return AbilityCost::EffectCost { effect: def.effect };
    }

    AbilityCost::Unimplemented {
        description: text.to_string(),
    }
}

/// CR 113.6m + CR 118.3: a cost that moves the source out of a named zone
/// functions only from that zone; `PutAtLibraryPosition` carries no origin, so
/// the explicit-origin form is a strict failure until it does.
///
/// Matches (lowercase) "put <self> from your graveyard on (top of|the bottom
/// of) (your|its owner's) library". "from your graveyard" is the only origin
/// printed in the class; another origin zone is added as a further `alt` arm
/// of that leg.
fn self_library_cost_with_origin(input: &str) -> OracleResult<'_, ()> {
    value(
        (),
        (
            tag("put "),
            verify(parse_self_reference, |filter| {
                *filter == TargetFilter::SelfRef
            }),
            tag(" from your graveyard"),
            alt((tag(" on top of "), tag(" on the bottom of "))),
            alt((tag("your library"), tag("its owner's library"))),
            opt(tag(".")),
            eof,
        ),
    )
    .parse(input)
}

/// CR 701.20a + CR 107.3a: Strict grammar for a counted reveal-from-hand
/// cost body (the lowercase text after "reveal "):
/// `<a|an|N|x> <card phrase> from your hand`. The card phrase delegates to
/// `parse_discard_card_filter`, the shared hand-card noun authority, so a
/// color ("red cards") or type ("Dragon card") restricts what can pay.
/// `None` for an untyped noun, a trailing clause, or any other shape —
/// the caller's fallback keeps handling those.
fn parse_reveal_from_hand_cost_body(body: &str) -> Option<AbilityCost> {
    type E<'a> = super::oracle_nom::error::OracleError<'a>;
    let (_, (count, noun, trailing_quality)) = all_consuming((
        terminated(
            nom_quantity::parse_quantity_expr_number,
            tag::<_, _, E<'_>>(" "),
        ),
        alt((
            terminated(take_until(" from your hand"), tag(" from your hand")),
            terminated(
                take_until(" in your hand"),
                terminated(tag(" in your hand"), opt(tag("."))),
            ),
        )),
        opt(preceded(tag(" that share "), rest)),
    ))
    .parse(body)
    .ok()?;
    // CR 701.20a: The shared-quality clause may precede the zone ("two cards
    // that share a color from your hand") or follow it (Illuminated Folio:
    // "two cards from your hand that share a color").
    let (noun, leading_quality) = match (
        take_until::<_, _, E<'_>>(" that share "),
        tag(" that share "),
        rest,
    )
        .parse(noun)
    {
        Ok((_, (noun, _, quality))) => (noun, Some(quality)),
        Err(_) => (noun, None),
    };
    let shared_quality = match leading_quality.or(trailing_quality) {
        None => None,
        Some(quality) => match all_consuming(preceded(
            opt(alt((tag::<_, _, E<'_>>("a "), tag("an ")))),
            parse_shared_quality,
        ))
        .parse(quality)
        {
            Ok((_, quality)) => Some(quality),
            // A present clause naming a quality the engine cannot type stays a
            // parse gap rather than becoming a permissive reveal.
            Err(_) => {
                return Some(AbilityCost::Unimplemented {
                    description: format!("reveal {body}"),
                })
            }
        },
    };
    // An untyped noun ("two cards") reveals any card from hand.
    let filter = match all_consuming(alt((tag::<_, _, E<'_>>("cards"), tag("card")))).parse(noun) {
        Ok(_) => TargetFilter::Typed(TypedFilter::card()),
        Err(_) => parse_discard_card_filter(noun)?,
    };
    Some(AbilityCost::Reveal {
        count,
        filter: Some(filter),
        shared_quality,
    })
}

/// CR 701.9a + CR 701.9b: Strict grammar for a hand-discard cost body (the
/// lowercase text after "discard "). Single authority shared by
/// `parse_single_cost` and the ward-cost reader. `None` when no modeled shape
/// consumes the whole body; `Some(Unimplemented)` for the recognized-but-
/// unmodeled typed random discard. `text` is the full original cost text,
/// used only for that description.
pub(crate) fn parse_discard_cost_body(text: &str, body: &str) -> Option<AbilityCost> {
    type E<'a> = super::oracle_nom::error::OracleError<'a>;
    // CR 207.2c: "Discard this card" — Channel self-ref cost (ability word, not keyword).
    if all_consuming(tag::<_, _, E<'_>>("this card"))
        .parse(body)
        .is_ok()
    {
        return Some(AbilityCost::Discard {
            count: QuantityExpr::Fixed { value: 1 },
            filter: None,
            selection: crate::types::ability::CardSelectionMode::Chosen,
            self_scope: crate::types::ability::DiscardSelfScope::SourceCard,
        });
    }
    if all_consuming(tag::<_, _, E<'_>>("a card"))
        .parse(body)
        .is_ok()
    {
        return Some(AbilityCost::Discard {
            count: QuantityExpr::Fixed { value: 1 },
            filter: None,
            selection: crate::types::ability::CardSelectionMode::Chosen,
            self_scope: crate::types::ability::DiscardSelfScope::FromHand,
        });
    }
    if all_consuming(tag::<_, _, E<'_>>("your hand"))
        .parse(body)
        .is_ok()
    {
        return Some(AbilityCost::Discard {
            count: QuantityExpr::Ref {
                qty: QuantityRef::HandSize {
                    player: PlayerScope::Controller,
                },
            },
            filter: None,
            selection: crate::types::ability::CardSelectionMode::Chosen,
            self_scope: crate::types::ability::DiscardSelfScope::FromHand,
        });
    }
    // CR 701.9b: Random is a selection mode on an otherwise ordinary
    // hand-discard cost. Accept only the complete unfiltered grammar used
    // by the measured card corpus. A typed or malformed random phrase must
    // fail closed below instead of falling through to the chosen parser and
    // silently giving the payer a choice.
    if let Ok((_, count)) = all_consuming(parse_random_discard_cost_body).parse(body) {
        return Some(AbilityCost::Discard {
            count,
            filter: None,
            selection: crate::types::ability::CardSelectionMode::Random,
            self_scope: crate::types::ability::DiscardSelfScope::FromHand,
        });
    }
    if preceded(take_until::<_, _, E<'_>>(" at random"), tag(" at random"))
        .parse(body)
        .is_ok()
    {
        return Some(AbilityCost::Unimplemented {
            description: text.to_string(),
        });
    }
    // CR 701.9a + CR 608.2c: "Discard a/<N> <type> card(s)" — capture the
    // card-type filter so only matching cards can pay the cost (Lotleth
    // Troll: "Discard a creature card:"). Without this the typed
    // restriction is dropped and any card pays the cost. Mirrors the
    // effect-form discard and the trigger-side cost parser, which both
    // delegate to `parse_discard_card_filter`: `parse_count_expr` eats the
    // leading count token ("a "/"two ") and the remainder is the typed noun
    // phrase. Ordered before the plain `parse_number` arm so "two creature
    // cards" is not swallowed as an untyped count.
    let (count, after_count) = parse_count_expr(body).ok()??;
    let noun = after_count.trim_start();
    if let Some(filter) = parse_discard_card_filter(noun) {
        return Some(AbilityCost::Discard {
            count,
            filter: Some(filter),
            selection: crate::types::ability::CardSelectionMode::Chosen,
            self_scope: crate::types::ability::DiscardSelfScope::FromHand,
        });
    }
    // CR 107.3a: an untyped "discard X cards" keeps X symbolic so the
    // announced value is discarded, not the X→0 of `parse_number`.
    if all_consuming(alt((tag::<_, _, E<'_>>("cards"), tag("card"))))
        .parse(noun)
        .is_ok()
    {
        return Some(AbilityCost::Discard {
            count,
            filter: None,
            selection: crate::types::ability::CardSelectionMode::Chosen,
            self_scope: crate::types::ability::DiscardSelfScope::FromHand,
        });
    }
    None
}

/// CR 701.9b: Complete grammar for the unfiltered random discard-cost body.
/// CR 107.3a: an `X` count stays symbolic (`Variable("X")`), never the cost
/// parser's usual zero sentinel, so the announced number of cards is discarded
/// (Devastating Dreams).
fn parse_random_discard_cost_body(
    input: &str,
) -> super::oracle_nom::error::OracleResult<'_, QuantityExpr> {
    alt((
        value(QuantityExpr::Fixed { value: 1 }, tag("a card at random")),
        terminated(
            nom_quantity::parse_quantity_expr_number,
            alt((tag(" card at random"), tag(" cards at random"))),
        ),
    ))
    .parse(input)
}

/// CR 601.2f + CR 602.2b: Recognize the *head* of a self ACTIVATED-ability
/// cost-reduction sentence — "this ability costs {N} less to activate" —
/// regardless of any trailing "if [condition]" / "for each [condition]" tail.
/// Deliberately scoped to the activated-ability form only (NOT the spell
/// "this spell costs {N} less to cast" form, which uses a different path).
///
/// CR 601.2f folds all cost reductions into the total cost; CR 602.2b makes an
/// activated ability's activation cost the analog of a spell's mana cost. The
/// upstream suffix-conditional stripper uses this to decline peeling the trailing
/// "if [condition]" off such a sentence, so the whole sentence reaches
/// `try_parse_cost_reduction` (whose own "if" arm re-homes the condition). #3223.
///
/// Combinator-based (parser-combinator gate): runs on an already-lowercase slice
/// and mirrors `try_parse_cost_reduction`'s `parse_mana_symbols` path.
pub(crate) fn is_self_cost_reduction_prefix(lower: &str) -> bool {
    // Scoped to the ACTIVATED-ability form only ("this ability costs {N} less/more
    // to activate"). The spell form ("this spell costs {N} less/more to cast") is
    // parsed through a different (spell) path that does NOT route through
    // `strip_cost_reduction_node`, so suppressing the suffix split there would
    // only strand its condition as a swallowed clause (e.g. Lashwhip Predator).
    let Ok((rest, _)) = tag::<_, _, nom::error::Error<&str>>("this ability costs ").parse(lower)
    else {
        return false;
    };

    // Extract the {N} mana amount (same parse_mana_symbols path as the reducer).
    let Some((_mana_cost, after_mana)) = parse_mana_symbols(rest) else {
        return false;
    };

    let after_mana = after_mana.trim_start();
    // CR 601.2f: both cost reductions ("less") and cost increases ("more") are
    // self-referential total-cost modifiers — keep the whole sentence intact for
    // `try_parse_cost_reduction` (Loreseeker's Stone class).
    alt((
        tag::<_, _, nom::error::Error<&str>>("less to activate"),
        tag::<_, _, nom::error::Error<&str>>("more to activate"),
    ))
    .parse(after_mana)
    .is_ok()
}

/// CR 118.7b/c/d: The mana scope named by a cost reduction's "This effect
/// reduces only the amount of X mana you pay" rider.
///
/// Two printed forms exist — "colored" (Morophon, the Boundless; Edgewalker;
/// Ragemonger; Bard Class; Head of the Class; Nekrataal Avatar; Vorthos,
/// Steward of Myth) and a single named color (the Defiler cycle, "...only the
/// amount of blue mana you pay"). Both express the SAME reach: the reduction
/// may only cancel matching colored pips, and an unmatched unit is lost instead
/// of spilling into generic mana the way CR 118.7b otherwise requires. The
/// named color is preserved so a caller that must cross-check it against the
/// reduction's own color (the Defiler cycle does) still can; callers that only
/// need the reach discard the payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ColoredManaOnlyScope {
    /// "...only the amount of colored mana you pay."
    AnyColor,
    /// "...only the amount of [white|blue|black|red|green] mana you pay."
    Single(crate::types::mana::ManaColor),
}

/// CR 118.7b/c/d: Recognize the colored-only rider sentence, positioned at its
/// start ("this effect reduces only ..." — already lowercase).
///
/// Single authority for this clause so the general `ModifyCost` path and the
/// Defiler cycle's dedicated parser cannot drift apart on which phrasings count.
pub(crate) fn parse_colored_mana_only_clause(
    input: &str,
) -> super::oracle_nom::error::OracleResult<'_, ColoredManaOnlyScope> {
    let (rest, _) = tag("this effect reduces only the amount of ").parse(input)?;
    let (rest, scope) = alt((
        value(ColoredManaOnlyScope::AnyColor, tag("colored")),
        map(nom_primitives::parse_color, ColoredManaOnlyScope::Single),
    ))
    .parse(rest)?;
    let (rest, _) = tag(" mana you pay").parse(rest)?;
    // Require a sentence boundary so a longer sentence that merely OPENS with
    // this wording ("... mana you pay for that spell's kicker", say) cannot
    // false-positive. Accepting a bare space here would admit exactly that
    // continuation, so only a period or end-of-input terminates the rider.
    // `peek` leaves the terminator for the caller — the Defiler parser consumes
    // the trailing '.' itself. All 12 printed riders end with '.'; `eof` covers
    // a line whose trailing period was already stripped upstream.
    let (rest, _) = peek(alt((eof, tag(".")))).parse(rest)?;
    Ok((rest, scope))
}

/// CR 118.7b/c/d: True when `lower` carries the colored-only rider anywhere in
/// the line — the rider is a separate sentence appended to the reduction
/// sentence, so it is scanned at word boundaries rather than anchored.
///
/// Known limitation: the answer is per-LINE, not bound to one specific
/// reduction clause. A single Oracle line carrying two different reductions
/// where only one takes the rider would attribute it to both. No printed card
/// has that shape — all 12 riders in the corpus sit on a line with exactly one
/// reduction — so binding the rider structurally to its clause is deferred
/// until a card needs it.
pub fn line_reduces_colored_mana_only(lower: &str) -> bool {
    nom_primitives::scan_at_word_boundaries(lower, parse_colored_mana_only_clause).is_some()
}

/// CR 601.2f: Parse "this ability/spell costs {N} less/more to activate/cast for each [condition]".
/// Returns `None` for unrecognized patterns.
pub fn try_parse_cost_reduction(text: &str) -> Option<CostReduction> {
    let lower = text.to_lowercase();
    let ((), rest) = nom_on_lower(text, &lower, |i| {
        value(
            (),
            alt((tag("this ability costs "), tag("this spell costs "))),
        )
        .parse(i)
    })?;

    // Extract the {N} mana amount
    let rest_lower = rest.to_lowercase();
    let (mana_cost, after_mana) = parse_mana_symbols(&rest_lower)?;
    let amount_per = match mana_cost {
        crate::types::mana::ManaCost::Cost { generic, shards } if shards.is_empty() => generic,
        // CR 107.3c: When the cost modification is "{X}" and X is *defined by the
        // text* ("..., where X is <count>"), the amount is dynamic, not a
        // player-chosen one. Route to the where-X branch; any other shard
        // shape (colored/colorless adjustments) stays an honest gap — CR 118.7a
        // limits generic-component adjustments for the Reduce path; Raise grows
        // only generic as well (CR 601.2f).
        crate::types::mana::ManaCost::Cost { generic: 0, shards }
            if shards.as_slice() == [crate::types::mana::ManaCostShard::X] =>
        {
            return try_parse_dynamic_x_cost_reduction(after_mana.trim_start());
        }
        _ => return None, // Only generic mana modification supported
    };

    let after_mana = after_mana.trim_start();

    // CR 601.2f: Directional axis — "less" reduces, "more" raises. Shared with
    // external `ReduceAbilityCost` statics via `CostModifyMode`.
    let (mode, after_mode) = parse_self_cost_modify_direction(after_mana)?;

    // CR 602.2b: An activated ability's analog to a spell's mana cost is its activation cost.
    // CR 601.2f: Cost reductions reduce that cost, with the mana component floored at {0};
    //           cost increases are added into the total cost.
    // CR 102.1: The active player is the player whose turn it is, so "during your
    //           turn" is the controller-is-active-player test.
    // Timing-gated flat form ("... less/more to activate during your turn[s]" / "... less/more
    // to cast during your turn[s]") is therefore exactly the `IsYourTurn` flat
    // conditional (count = Fixed(1)). Checked before the generic "if [condition]"
    // form because "during your turn" is not introduced by "if". Hylda's Crown of
    // Winter: "This ability costs {1} less to activate during your turn."
    if nom_on_lower(after_mode, after_mode, |i| {
        value((), (tag(" during your "), alt((tag("turns"), tag("turn"))))).parse(i)
    })
    .is_some_and(|((), rest)| rest.trim().trim_end_matches('.').trim().is_empty())
    {
        return Some(CostReduction {
            mode,
            amount_per,
            count: QuantityExpr::Fixed { value: 1 },
            condition: Some(crate::types::ability::ParsedCondition::IsYourTurn),
        });
    }

    // CR 602.2b + CR 601.2f conditional flat form: "... less/more to activate if [condition]" /
    // "... less/more to cast if [condition]". The adjustment is a flat {amount_per}
    // (count = Fixed(1)) gated by `condition`. Checked before the "for each"
    // form; if the "if " marker is present but the condition does not parse,
    // return None so the clause stays a loud gap (coverage honesty) rather than
    // silently mis-parsing.
    if let Some(((), cond_text)) =
        nom_on_lower(after_mode, after_mode, |i| value((), tag(" if ")).parse(i))
    {
        let cond_text = cond_text.trim().trim_end_matches('.').trim();
        let condition = super::oracle_condition::parse_restriction_condition(cond_text)?;
        return Some(CostReduction {
            mode,
            amount_per,
            count: QuantityExpr::Fixed { value: 1 },
            condition: Some(condition),
        });
    }

    // Strip " for each " after the already-consumed less/more verb.
    let ((), after_less) = nom_on_lower(after_mode, after_mode, |i| {
        value((), tag(" for each ")).parse(i)
    })?;

    // Try parse_for_each_clause first (handles counters, player counts, hand size, etc.),
    // then fall back to parse_type_phrase_folding for standard object count patterns.
    if let Ok((_, qty)) = nom_quantity::parse_for_each_clause_ref_complete(after_less) {
        return Some(CostReduction {
            mode,
            amount_per,
            count: QuantityExpr::Ref { qty },
            condition: None,
        });
    }

    // Parse the condition as a type phrase
    let (filter, remainder) = parse_type_phrase_folding(after_less);
    if !remainder.trim().is_empty() {
        return None;
    }

    Some(CostReduction {
        mode,
        amount_per,
        count: QuantityExpr::Ref {
            qty: QuantityRef::ObjectCount { filter },
        },
        condition: None,
    })
}

/// CR 601.2f: After the `{N}` amount, consume "less|more to activate|cast" and
/// return the direction plus the remainder (timing / if / for each / where-X).
fn parse_self_cost_modify_direction(
    after_mana: &str,
) -> Option<(crate::types::statics::CostModifyMode, &str)> {
    use crate::types::statics::CostModifyMode;
    nom_on_lower(after_mana, after_mana, |i| {
        alt((
            map(alt((tag("less to activate"), tag("less to cast"))), |_| {
                CostModifyMode::Reduce
            }),
            map(alt((tag("more to activate"), tag("more to cast"))), |_| {
                CostModifyMode::Raise
            }),
        ))
        .parse(i)
    })
}

/// CR 601.2f + CR 602.2b + CR 107.3c: Parse the dynamic-{X} activated-ability
/// cost-modification tail "less|more to activate, where X is <count>" (verb axis also
/// accepts "… to cast"). `input` is the already-lowercase slice immediately
/// after the leading "{X}" amount.
///
/// CR 107.3c: because X is defined by the ability's own text ("where X is ..."),
/// the controller does not choose it — the amount is dynamic. This
/// maps to `CostReduction { amount_per: 1, count: Ref(<qty>), .. }` so the
/// runtime `apply_cost_reduction` computes `delta = 1 * count` and resolves
/// `count` from game state. CR 118.7a/CR 601.2f then adjust only the generic
/// component (`Reduce` floors at {0}; `Raise` adds).
///
/// Covers the entire "{X} less/more to activate, where X is <any QuantityRef>" class
/// (Survey Mechan, The Dominion Bracelet, and any future card of this shape) by
/// delegating the count phrase to `parse_dynamic_x_clause`. Returns `None` when
/// the where-X clause does not parse so the clause stays an honest gap rather
/// than a misparse.
fn try_parse_dynamic_x_cost_reduction(input: &str) -> Option<CostReduction> {
    let (mode, after_verb) = parse_self_cost_modify_direction(input)?;

    // Delegate ", where x is <phrase>" to the shared dynamic-X combinator.
    let (_, qty) = parse_dynamic_x_clause(after_verb).ok()?;
    Some(CostReduction {
        mode,
        amount_per: 1,
        count: QuantityExpr::Ref { qty },
        condition: None,
    })
}

fn strip_count_article_prefix(text: &str) -> &str {
    let trimmed = text.trim();
    nom_on_lower(
        trimmed,
        &trimmed.to_lowercase(),
        nom_primitives::parse_article,
    )
    .map(|((), rest)| rest)
    .unwrap_or(trimmed)
}

/// Strip leading "a " / "an " article from mixed-case text, using lowercase for matching.
fn strip_article<'a>(text: &'a str, lower: &str) -> &'a str {
    nom_on_lower(text, lower, nom_primitives::parse_article)
        .map(|((), rest)| rest)
        .unwrap_or(text)
}

/// CR 109.4 + CR 701.21: Sacrifice costs phrased "another [type]" / "other [type]"
/// must carry `FilterProp::Another` so the ability source is excluded (Bound by
/// Moonsilver, Mazirek class). `parse_target("target another …")` usually adds
/// the property, but belt-and-suspenders here in case the type phrase is
/// recovered without the prefix (article stripping, numeric count paths, etc.).
fn ensure_another_sacrifice_filter(filter: TargetFilter, phrase: &str) -> TargetFilter {
    let lower = phrase.trim().to_lowercase();
    let has_another_prefix = nom_on_lower(&lower, &lower, |i| {
        value((), alt((tag("another "), tag("other ")))).parse(i)
    })
    .is_some();
    if !has_another_prefix {
        return filter;
    }
    distribute_shared_properties(filter, &[FilterProp::Another])
}

/// CR 601.2h + CR 602.2b: Build the object filter for a sacrifice cost from its
/// noun phrase (article/count already stripped), or DECLINE by returning `None`
/// when a restriction the grammar built a filter for would be LOST.
///
/// A cost has nowhere to put a remainder. Every other consumer of `parse_target`
/// keeps parsing the tail — a duration, a trailing clause, the rest of a
/// sentence — but the entire phrase here IS the filter, so a MODIFIER the
/// grammar could not read is a restriction that silently vanishes. Dropping it
/// does not fail safe: it WIDENS the set of permanents allowed to pay a cost
/// whose printed text names fewer. CR 601.2h (via CR 602.2b, which extends the
/// casting rules to an activated ability's cost) says the player pays the total
/// cost and unpayable costs can't be paid; a filter wider than the text lets a
/// payment through that the card never authorized. Transmutation Font
/// ("Sacrifice three artifact tokens with different names") is the live case:
/// the rider vanished and ANY three artifact tokens paid.
///
/// Declining makes the caller emit `AbilityCost::Unimplemented`, which
/// `game::costs` turns into a payment failure, so the ability cannot be
/// activated at all. That is a COVERAGE LOSS and deliberately so: the same trade
/// the explicit-multi-count recovery branch in `fixup_bare_noun_continuations`
/// already makes, where an unsupported rider "stays an honest `Unimplemented`
/// rather than a false-green cost".
///
/// The riders this DOES read are the ones with a modeled filter home:
/// a determiner-led type union (`fold_article_led_type_union`) and
/// "attached to ~" (`fold_attached_to_source_rider`).
///
/// SCOPE — [`sacrifice_filter_lost_a_restriction`] carries the two exemptions and
/// the measured reason each exists. Widening the decline past them is not a
/// safe default: `AbilityCost::Unimplemented` is not inert on every cost
/// channel, and the corpus proves it.
fn parse_sacrifice_cost_filter(filter_text: &str) -> Option<TargetFilter> {
    let phrase = format!("target {filter_text}");
    let (base, rest) = parse_synthetic_target(&phrase);
    let lower = filter_text.to_ascii_lowercase();
    if let Ok((suffix, _)) = parse_comma_type_list(&lower) {
        // Only the bare list is modeled here. The target grammar can consume
        // a selection mode such as "chosen at random" outside its filter.
        return (suffix.is_empty() && rest.trim().is_empty()).then_some(base);
    }
    // ORDER IS LOAD-BEARING: `another` is applied to the LEFT conjunct and the
    // union is folded AFTER — see `fold_article_led_type_union`'s doc comment for
    // why an artifact-ified source may still pay the right conjunct of
    // "another creature or an artifact".
    let base = ensure_another_sacrifice_filter(base, filter_text);
    // Keep the folded union only when the fold consumed what it read. A fold that
    // stopped part-way is not evidence for the union reading, so fall back to the
    // unfolded filter — which is strictly NARROWER, and a filter that is too
    // narrow refuses a payment the card allows and surfaces as a visible refusal.
    let base_was_typed = matches!(base, TargetFilter::Typed(_));
    let unfolded = base.clone();
    let (folded, folded_rest) = fold_article_led_type_union(base, rest);

    // A fold that FIRED is held to full consumption, and that is a STRICTER rule
    // than the clause-opener exemption below — deliberately so. Once the grammar
    // has committed to the union reading it has claimed the whole phrase, so a
    // leftover tail means it ran out of grammar mid-claim; "another creature or an
    // artifact or a land" must not ship as `another creature` merely because its
    // tail happens to open with "or ". `fold_article_led_type_union` builds an
    // `Or` only when it fires — every decline path returns `(base, rest)`
    // untouched — so this predicate separates the two exactly.
    if base_was_typed && matches!(folded, TargetFilter::Or { .. }) {
        return folded_rest.trim().is_empty().then_some(folded);
    }

    // The fold DECLINED, so the base filter stands and `rest` is whatever the
    // shared grammar left. Consume the riders this cost channel understands, then
    // decline only if what remains is a genuine lost restriction.
    let (filter, tail) = fold_attached_to_source_rider(unfolded, rest);
    (!sacrifice_filter_lost_a_restriction(&filter, tail)).then_some(filter)
}

/// Did the sacrifice-cost noun phrase leave behind text that is a LOST FILTER
/// RESTRICTION — a modifier of the object the grammar already typed?
///
/// Only that case may decline. The rule is deliberately narrow, and both
/// exemptions below were MEASURED against the whole corpus rather than reasoned
/// about; the blunt "any remainder declines" rule regresses four shipping cards,
/// three of them into a rules violation strictly worse than the seam being
/// closed.
///
/// EXEMPTION 1 — a filter that carries no information at all
/// (`TypedFilter::default()`: no type, no property, no controller). `parse_target`
/// built nothing, so nothing was LOST FROM a filter; the whole phrase went
/// unread. `TypedFilter::type_filters`' own documentation names that shape a
/// defect at the branch that produced it. Declining here would be a different,
/// pre-existing seam — the count-expression phrases the grammar cannot read at
/// all ("one or more artifacts" — Radiant Lotus; "up to three permanents" —
/// Baba Lysaga, Night Witch; "two +1/+1 counters" — Shichifukujin Dragon; "half
/// the lands you control, rounded up" — Tectonic Split) — and closing it needs a
/// count model this change does not add. A bare cost-position "it" reaches
/// this seam only on `ResolutionPayment` (the reflexive optional-payment
/// callers — oracle_modal's MayPay arm, Gorbag of Minas Morgul's "you may
/// sacrifice it. When you do, choose one —", and
/// oracle_trigger::split_reflexive_optional_payment /
/// ::is_unsupported_disjunctive_reflexive_optional_payment, Flaxen Intruder's
/// "you may sacrifice it. When you do, destroy target artifact or
/// enchantment.", which `split_reflexive_optional_payment`'s payability filter
/// then declines), where the grammar deliberately does not bind the pronoun and
/// the phrase lowers to this information-free filter exactly as before; on
/// `SourceCost` it lowers to `SelfRef` upstream.
///
/// EXEMPTION 2 — a tail that opens a NEW CLAUSE (`,` `.` `;` or a leading
/// conjunction) rather than modifying the noun. "sacrifice a creature, discard a
/// card" (Dusk Mangler) and "sacrifice all permanents you control and discard
/// your hand" (Kaervek's Spite) are a second COST, not a narrower object; a
/// leading "or" is an alternative whose loss is a narrowing, which fails safe.
fn sacrifice_filter_lost_a_restriction(filter: &TargetFilter, tail: &str) -> bool {
    let tail = tail.trim();
    if tail.is_empty() {
        return false;
    }
    if matches!(filter, TargetFilter::Typed(tf) if *tf == TypedFilter::default()) {
        return false;
    }
    let tail_lower = tail.to_lowercase();
    let opens_new_clause = nom_on_lower(tail, &tail_lower, |i| {
        value(
            (),
            alt((
                tag(","),
                tag("."),
                tag(";"),
                tag("and "),
                tag("or "),
                tag("then "),
                tag("unless "),
            )),
        )
        .parse(i)
    })
    .is_some();
    !opens_new_clause
}

/// CR 301.5 + CR 303.4: Consume the "attached to ~" rider on a sacrifice cost's
/// object phrase and record it as `FilterProp::AttachedTo { to: AttachmentReferent::Source }`, whose matcher
/// is "this object's `attached_to` field is the filter source".
///
/// Faunsbane Troll ("{1}, Sacrifice an Aura attached to this creature") and
/// Ronin, Shadow Stalker ("{T}, Sacrifice an Equipment attached to Ronin") — the
/// two corpus instances, and one shape after `normalize_card_name_refs` rewrites
/// both self-references to `~`. Without the rider the filter is every Aura /
/// every Equipment on the battlefield, so an Aura on an opponent's creature could
/// pay Faunsbane Troll's cost.
///
/// Only a `Typed` filter can grow the property; an anaphor or an already-built
/// `Or` is returned untouched, and the unconsumed tail then makes
/// `parse_sacrifice_cost_filter` decline rather than guess. The referent grammar
/// is deliberately just `~`: the recipient-anaphoric "attached to it" of
/// `oracle_nom::quantity::parse_for_each_attached_to_source` has no recipient in
/// a cost, and no corpus sacrifice cost uses it.
pub(crate) fn fold_attached_to_source_rider(
    filter: TargetFilter,
    tail: &str,
) -> (TargetFilter, &str) {
    if !matches!(filter, TargetFilter::Typed(_)) {
        return (filter, tail);
    }
    let tail_lower = tail.to_lowercase();
    let Some(((), rest)) = nom_on_lower(tail, &tail_lower, |i| {
        preceded(multispace0, value((), tag("attached to ~"))).parse(i)
    }) else {
        return (filter, tail);
    };
    (
        distribute_shared_properties(
            filter,
            &[FilterProp::AttachedTo {
                to: AttachmentReferent::Source,
            }],
        ),
        rest,
    )
}

/// CR 117.1 + CR 601.2b + CR 107.4a/107.4e/202.1: Parse Baron Helmut Zemo's
/// Boast cost — "Exile any number of [color] cards from your graveyard with [N]
/// or more [color] mana symbols among their mana costs" — into a standalone
/// `AbilityCost::ExileWithAggregate` (the aggregate-threshold sibling of
/// `CollectEvidence`). `lower` is the already-lowercased cost text.
///
/// Composed from nom combinators (no string-dispatch): each grammar axis (the
/// any-number prefix, the filter color + card noun, the graveyard zone, the
/// threshold number, the comparator words, the aggregated color + symbol noun) is
/// a single `tag`/`alt`/`parse_color`/`parse_number` step. Hybrid symbols count
/// for each of their colors at resolution time (CR 107.4e) via the
/// `ObjectProperty::ManaSymbolCount` resolver.
fn try_parse_exile_with_aggregate_cost(lower: &str) -> Option<AbilityCost> {
    type E<'a> = super::oracle_nom::error::OracleError<'a>;
    let (i, _) = tag::<_, _, E<'_>>("exile any number of ")
        .parse(lower)
        .ok()?;
    // Filter: "[color] card(s)".
    let (i, filter_color) = nom_primitives::parse_color(i).ok()?;
    let (i, _) = alt((tag::<_, _, E<'_>>(" cards"), tag(" card")))
        .parse(i)
        .ok()?;
    // Zone: "from your graveyard" — owned by you, in the graveyard.
    let (i, _) = tag::<_, _, E<'_>>(" from your graveyard with ")
        .parse(i)
        .ok()?;
    // Threshold: "[N] or more/greater".
    let (i, n) = nom_primitives::parse_number(i).ok()?;
    let (i, _) = alt((tag::<_, _, E<'_>>(" or more "), tag(" or greater ")))
        .parse(i)
        .ok()?;
    // Aggregated property: "[color] mana symbols among their mana costs".
    let (i, agg_color) = nom_primitives::parse_color(i).ok()?;
    let (i, _) = alt((
        tag::<_, _, E<'_>>(" mana symbols among their mana costs"),
        tag(" mana symbols among their costs"),
    ))
    .parse(i)
    .ok()?;
    // The whole cost phrase must have been consumed — a trailing remainder means
    // this is a different (unsupported) shape that must not silently match.
    if !i.trim().is_empty() {
        return None;
    }

    let filter = TargetFilter::Typed(
        TypedFilter::card()
            .controller(ControllerRef::You)
            .properties(vec![
                FilterProp::HasColor {
                    color: filter_color,
                },
                FilterProp::InZone {
                    zone: Zone::Graveyard,
                },
            ]),
    );
    Some(AbilityCost::ExileWithAggregate {
        filter,
        function: AggregateFunction::Sum,
        property: ObjectProperty::ManaSymbolCount(agg_color),
        comparator: Comparator::GE,
        value: n as i32,
        zone: Zone::Graveyard,
    })
}

/// CR 701.13a: Parse self-exile cost patterns like "this card from
/// your graveyard", "this artifact", "this creature from your hand". Returns the
/// self-reference filter (`SelfRef` for the host; `GrantingObject` when a
/// granted body names its granting object — The Dominion Bracelet's "Exile The
/// Dominion Bracelet") and the zone (if specified). Also handles `~`
/// (normalized card name) variants.
fn try_parse_self_exile_cost(
    rest: &str,
    channel: CostChannel,
) -> Option<(TargetFilter, Option<Zone>)> {
    let rest = rest.trim().trim_end_matches('.');
    // Bare "~" / "cardname" / granter placeholder means exile the referenced
    // object itself (from the battlefield, implicit zone).
    if let Some((filter, tail)) =
        nom_on_lower(rest, rest, |i| parse_cost_self_reference_for(i, channel))
    {
        if tail.trim().is_empty() {
            return Some((filter, None));
        }
    }
    let is_self = nom_on_lower(rest, rest, |i| {
        value((), alt((tag("this "), tag("~ ")))).parse(i)
    })
    .is_some();
    // "<self> from your <zone>" / "<self> in your <zone>" — delegate the trailing zone
    // phrase to the shared scanner so hand/graveyard/library/exile are all supported
    // via one combinator with word-boundary safety (rejects "from your graveyardkeeper").
    if is_self {
        if let Some((zone, _ctrl, _props)) = super::oracle_target::scan_zone_phrase(rest) {
            return Some((TargetFilter::SelfRef, Some(zone)));
        }
    }
    // "this artifact" / "this creature" / "this enchantment" / "this land" / "this permanent"
    // / "this card" / "this vehicle" (self-exile from battlefield)
    if let Some(((), after_this)) = nom_on_lower(rest, rest, |i| value((), tag("this ")).parse(i)) {
        if matches!(
            after_this,
            "artifact" | "creature" | "enchantment" | "land" | "permanent" | "card" | "vehicle"
        ) {
            return Some((TargetFilter::SelfRef, None)); // battlefield (implicit)
        }
    }
    None
}

/// Parse "the top card of your library" / "the top N cards of your library".
fn try_parse_exile_top_library(rest: &str) -> Option<u32> {
    let ((), after_top) = nom_on_lower(rest, rest, |i| value((), tag("the top ")).parse(i))?;
    let after_top = after_top.trim();
    if nom_on_lower(after_top, after_top, |i| {
        value((), tag("card of your library")).parse(i)
    })
    .is_some()
    {
        return Some(1);
    }
    if let Some((n, remainder)) = parse_number(after_top) {
        if nom_on_lower(remainder.trim(), remainder.trim(), |i| {
            value((), tag("cards of your library")).parse(i)
        })
        .is_some()
        {
            return Some(n);
        }
    }
    None
}

/// CR 107.3a + CR 107.14: Parse energy costs like "{E}", "{E}{E}", "pay N {e}", "pay eight {e}",
/// "pay x {e}" (Chthonian Nightmare / issue #1092). Returns a `QuantityExpr` rather
/// than a bare count so a variable-X amount ("pay x {e}") can be represented as
/// `QuantityExpr::Ref { qty: Variable("X") }`, mirroring the "pay x life" /
/// "pay x speed" branches above instead of silently collapsing X to 0.
fn try_parse_energy_cost(lower: &str) -> Option<QuantityExpr> {
    let text = nom_on_lower(lower, lower, |i| value((), tag("pay ")).parse(i))
        .map(|((), rest)| rest)
        .unwrap_or(lower)
        .trim();
    if let Ok((_, value)) = all_consuming(parse_fixed_energy_amount).parse(text) {
        return Some(QuantityExpr::Fixed { value });
    }
    // Count {e} symbols
    if scan_contains(text, "{e}") {
        let count = text.matches("{e}").count() as u32;
        // Verify the text is ONLY {E} symbols (no other text)
        let cleaned = text.replace("{e}", "").replace(' ', "");
        if cleaned.is_empty() {
            return Some(QuantityExpr::Fixed {
                value: count as i32,
            });
        }
    }
    // "pay N {e}" / "pay eight {e}" / "pay six {e}" / "pay x {e}"
    if text.ends_with("{e}") {
        let prefix = text.trim_end_matches("{e}").trim();
        if prefix == "x" {
            return Some(QuantityExpr::Ref {
                qty: QuantityRef::Variable {
                    name: "X".to_string(),
                },
            });
        }
        if let Some((n, _)) = parse_number(prefix) {
            return Some(QuantityExpr::Fixed { value: n as i32 });
        }
    }
    None
}

pub(crate) fn parse_fixed_energy_amount(input: &str) -> OracleResult<'_, i32> {
    alt((
        map_res(many1_count(terminated(tag("{e}"), space0)), i32::try_from),
        map_res(
            terminated(nom_primitives::parse_number, preceded(space1, tag("{e}"))),
            i32::try_from,
        ),
    ))
    .parse(input)
}

/// Parse "return [count|article] <filter> to <its owner's hand | their owner's
/// hand | their owners' hands | your hand>" costs.
fn try_parse_return_to_hand_cost(rest_lower: &str) -> Option<AbilityCost> {
    // CR 400.3 + CR 601.2h: shared destination/count grammar (also used by
    // trigger unless-costs). `trailing` is ignored exactly as before.
    let CountedReturnObject {
        count,
        object: filter_text,
        ..
    } = split_counted_return_to_hand_object(rest_lower)?;
    // CR 201.5 / CR 201.5a: "~" / "this X" is the host self-reference; the
    // granter placeholder is a granted body's by-name reference to its granting
    // object. Preserve the explicit filter so the runtime does not treat an
    // unconstrained filter as "any permanent you control".
    if let Some((filter, rest)) = nom_on_lower(filter_text, filter_text, |i| {
        alt((
            parse_cost_self_reference,
            value(
                TargetFilter::SelfRef,
                alt((
                    tag("this card"),
                    tag("this creature"),
                    tag("this artifact"),
                    tag("this equipment"),
                    tag("this land"),
                    tag("this permanent"),
                    tag("this enchantment"),
                )),
            ),
        ))
        .parse(i)
    }) {
        if rest.trim().is_empty() {
            return Some(AbilityCost::ReturnToHand {
                count,
                filter: Some(filter),
                from_zone: None,
            });
        }
    }

    let target_text = format!("target {filter_text}");
    let (filter, rem) = parse_synthetic_target(&target_text);
    let filter = if rem.trim().is_empty() {
        filter
    } else {
        let (folded_filter, folded_rem) = parse_type_phrase_folding(filter_text);
        if folded_rem.trim().is_empty() {
            folded_filter
        } else if count == 1
            // CR 201.5: a by-name reference never starts with an article or count,
            // so nothing may have been stripped ahead of the object phrase.
            && rest_lower.trim_start().starts_with(filter_text)
            && folded_rem.trim() == filter_text.trim()
            && match &folded_filter {
                TargetFilter::Any => true,
                TargetFilter::Typed(tf) => {
                    tf.type_filters.is_empty()
                        && tf.properties.is_empty()
                        && tf.controller.is_none()
                }
                _ => false,
            }
        {
            // CR 201.5: By-name self-reference fallback (e.g. "Recurring Nightmare")
            folded_filter
        } else {
            return None;
        }
    };
    let filter = match filter {
        // CR 201.5: A cost using the source card's own name, such as
        // "Return Recurring Nightmare to its owner's hand", refers to that
        // source object. Only one object is the source, so an unreadable
        // object phrase with a count above one is declined rather than
        // lowered as an unpayable self-reference.
        TargetFilter::Any if count == 1 => TargetFilter::SelfRef,
        TargetFilter::Any => return None,
        TargetFilter::Typed(TypedFilter {
            type_filters,
            controller: None,
            properties,
        }) if type_filters.is_empty() && properties.is_empty() => {
            if count != 1 {
                return None;
            }
            TargetFilter::SelfRef
        }
        filter => filter,
    };
    Some(AbilityCost::ReturnToHand {
        count,
        filter: Some(filter),
        from_zone: None,
    })
}

/// Strip ability-word cost prefixes like "Cohort — {T}", "Boast — {1}",
/// "Exhaust — {3}", "Renew — {1}{G}", "{TK}{TK} — {T}".
/// These are ability words or ticket costs that precede a standard cost.
fn try_strip_ability_word_cost(text: &str, channel: CostChannel) -> Option<AbilityCost> {
    let lower = text.to_lowercase();
    // Use split_short_label_prefix to generically strip ability word prefixes
    // (e.g. "Cohort — {T}", "Boast — {1}", "Exhaust — {3}") without
    // maintaining a hardcoded ability word list.
    if let Some((_label, rest)) = split_short_label_prefix(text, 4) {
        let cost = parse_single_cost_in(rest.trim(), channel);
        if !matches!(cost, AbilityCost::Unimplemented { .. }) {
            return Some(cost);
        }
    }
    // Ticket costs: "{TK}{TK} — {T}", "{TK}{TK}{TK} — {3}"
    if nom_on_lower(text, &lower, |i| value((), tag("{tk}")).parse(i)).is_some() {
        // Try splitting on em-dash, en-dash, or hyphen separator
        let dash_split = split_once_on(text, " \u{2014} ")
            .or_else(|_| split_once_on(text, " \u{2013} "))
            .or_else(|_| split_once_on(text, " - "));
        if let Ok((_, (_, rest))) = dash_split {
            let cost = parse_single_cost_in(rest.trim(), channel);
            if !matches!(cost, AbilityCost::Unimplemented { .. }) {
                return Some(cost);
            }
        }
    }
    None
}

fn extract_filter_zone(filter: &TargetFilter) -> Option<Zone> {
    match filter {
        TargetFilter::Typed(TypedFilter { properties, .. }) => properties.iter().find_map(|prop| {
            if let FilterProp::InZone { zone } = prop {
                Some(*zone)
            } else {
                None
            }
        }),
        // Recurse into composite filters so a multi-type source-zone cost carries
        // the same top-level `zone` a single-type one would. "Exile four instant
        // and/or sorcery cards from your graveyard" (Demilich) lowers to an
        // `Or([Typed{Instant, InZone(Graveyard)}, Typed{Sorcery, InZone(Graveyard)}])`
        // filter; without this, `zone` stayed `None` and the payment layer's
        // no-zone default (`exile_cost_effective_zone`) looked in the hand instead
        // of the graveyard, making the cost unpayable and the card uncastable.
        // Every leg of these disjunctions names the same zone, so the first leg
        // that yields a zone is authoritative.
        TargetFilter::Or { filters } | TargetFilter::And { filters } => {
            filters.iter().find_map(extract_filter_zone)
        }
        TargetFilter::Not { filter } => extract_filter_zone(filter),
        _ => None,
    }
}

/// CR 119.4 + CR 903.4: Parse "life equal to <dynamic quantity>" after the
/// leading "pay " token has been consumed. Returns the resolved
/// `QuantityRef`, or `None` if the tail doesn't match a supported dynamic
/// life-amount phrase.
///
/// Composed with nom combinators as prefix + possessive + suffix so the class
/// covers both singular "commander's" and plural "commanders'" apostrophe
/// placements. Additional dynamic life-cost quantities slot in by extending
/// the outer `alt()`.
fn parse_life_equal_to_quantity(rest_lower: &str) -> Option<QuantityRef> {
    let (_, qty) = parse_life_equal_to_quantity_nom(rest_lower).ok()?;
    Some(qty)
}

fn parse_life_equal_to_quantity_nom(
    i: &str,
) -> super::oracle_nom::error::OracleResult<'_, QuantityRef> {
    let (i, _) = value((), tag("life equal to the number of colors in ")).parse(i)?;
    let (i, ()) = nom_primitives::parse_your_commanders_color_identity(i)?;
    Ok((i, QuantityRef::ColorsInCommandersColorIdentity))
}

/// CR 702.24a: Parse a sequence of mana costs separated by " or ", e.g.,
/// `"{G} or {W}"` for Elephant Grass-style cumulative upkeep, or `"{1}{R} or
/// {2}{B}"` for hybrid alternatives. Returns `Some(Vec<ManaCost>)` only when at
/// least two alternatives are present — a single mana cost is *not* a
/// disjunction and should fall through to the caller's plain mana-cost branch.
///
/// This is a building block for any disjunctive mana cost (cumulative upkeep,
/// kicker, additional cost, alternative cost) — not just cumulative upkeep.
///
/// Implementation: `separated_list1(tag(" or "), parse_mana_cost_nom)` with a
/// trailing `all_consuming` guard. `parse_mana_cost_nom` is a nom-compatible
/// wrapper over the legacy `parse_mana_symbols` helper (which returns
/// `Option<(ManaCost, &str)>` rather than an `IResult`).
pub(crate) fn parse_or_separated_mana_costs(
    text: &str,
) -> Option<Vec<crate::types::mana::ManaCost>> {
    let (_, costs) = all_consuming(separated_list1(
        tag::<_, _, super::oracle_nom::error::OracleError<'_>>(" or "),
        parse_mana_cost_nom,
    ))
    .parse(text.trim())
    .ok()?;
    if costs.len() < 2 {
        None
    } else {
        Some(costs)
    }
}

/// Nom-compatible wrapper over `parse_mana_symbols`. Consumes a single
/// brace-delimited mana cost (`{G}`, `{2}{U}`, etc.) and returns the parsed
/// `ManaCost` plus the remaining input. Fails as a nom error if the input
/// doesn't start with a mana symbol.
fn parse_mana_cost_nom(
    input: &str,
) -> super::oracle_nom::error::OracleResult<'_, crate::types::mana::ManaCost> {
    match parse_mana_symbols(input) {
        Some((cost, rest)) => Ok((rest, cost)),
        None => Err(nom::Err::Error(
            super::oracle_nom::error::OracleError::from_error_kind(
                input,
                nom::error::ErrorKind::Tag,
            ),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::oracle_util::GRANTING_SELF_PLACEHOLDER;
    use crate::types::ability::{
        ControllerRef, DiscardSelfScope, FilterProp, ObjectScope, ParsedCondition, QuantityExpr,
        SacrificeRequirement, SharedQuality, TypeFilter, TypedFilter,
    };
    use crate::types::card_type::Supertype;
    use crate::types::counter::CounterMatch;
    use crate::types::mana::{ManaCost, ManaCostShard};

    /// Toy Boat's printed cumulative upkeep cost is the spoken phrase alone:
    /// `Say "Toy Boat" quickly.` It parses to one saying with its casing kept.
    #[test]
    fn printed_spoken_cost_keeps_phrase_casing() {
        assert!(
            matches!(
                parse_oracle_cost("Say \"Toy Boat\" quickly"),
                AbilityCost::SayPhrase { ref phrase, .. } if phrase == "Toy Boat"
            ),
            "Toy Boat's printed cost is one quick saying"
        );
    }

    /// Synthetic, not printed: no card offers a spoken leg as an alternative.
    /// The quoted phrase itself contains the ` or ` separator, so only quote
    /// tracking selects the real separator outside the quotation; matching the
    /// casing alone would split inside the phrase.
    #[test]
    fn alternative_splitter_skips_a_delimiter_inside_a_quotation() {
        let AbilityCost::OneOf { costs } =
            parse_oracle_cost("Say \"Red or Blue\" quickly or pay {2}")
        else {
            panic!("expected two alternative cost legs");
        };
        assert!(
            matches!(&costs[0], AbilityCost::SayPhrase { phrase, .. } if phrase == "Red or Blue"),
            "the spoken leg keeps its whole phrase and casing: {costs:?}"
        );
        assert!(
            matches!(&costs[1], AbilityCost::Mana { .. }),
            "the second leg is the mana alternative: {costs:?}"
        );

        // A delimiter that appears only inside a quotation is no separator:
        // the top-level splitter tracks double quotes, so the alternative is
        // found only at the outer ` or ` (and a quote-only text has none).
        let parts = split_cost_parts("Say \"Red or Blue\" quickly");
        assert_eq!(parts.alternative, None);
        assert_eq!(parts.components, vec!["Say \"Red or Blue\" quickly"]);
        let parts = split_cost_parts("Say \"Red or Blue\" quickly or pay {2}");
        assert_eq!(
            parts.alternative,
            Some(("Say \"Red or Blue\" quickly", "pay {2}"))
        );
    }

    fn assert_sacrifice_type_list(cost: &AbilityCost, expected: &[TypeFilter]) {
        fn collect(filter: &TargetFilter, leaves: &mut Vec<TypeFilter>) {
            match filter {
                TargetFilter::Or { filters } if !filters.is_empty() => {
                    for branch in filters {
                        collect(branch, leaves);
                    }
                }
                TargetFilter::Typed(typed)
                    if typed.properties.is_empty() && typed.controller.is_none() =>
                {
                    match typed.type_filters.as_slice() {
                        [TypeFilter::AnyOf(types)] if !types.is_empty() => {
                            leaves.extend_from_slice(types)
                        }
                        [single] => leaves.push(single.clone()),
                        _ => panic!("expected one disjunctive type per branch: {typed:?}"),
                    }
                }
                other => panic!("expected a typed disjunction: {other:?}"),
            }
        }
        let AbilityCost::Sacrifice(sacrifice) = cost else {
            panic!("expected one sacrifice: {cost:?}")
        };
        assert_eq!(sacrifice.requirement.fixed_count(), Some(1));
        let mut types = Vec::new();
        collect(&sacrifice.target, &mut types);
        assert_eq!(types, expected);
    }

    #[test]
    fn sacrifice_type_list_preserves_all_alternatives() {
        use TypeFilter::*;
        assert_sacrifice_type_list(
            &parse_oracle_cost("Sacrifice an artifact, creature, or land"),
            &[Artifact, Creature, Land],
        );
        assert_sacrifice_type_list(
            &parse_oracle_cost(
                "Sacrifice an artifact, creature, enchantment, land or planeswalker",
            ),
            &[Artifact, Creature, Enchantment, Land, Planeswalker],
        );
    }

    /// Un-card (no CR entry): a spoken cost's double-quoted phrase is VERBATIM
    /// speech, so an apostrophe in a possessive ("owner's hand") never masks an
    /// outer cost separator.
    #[test]
    fn cost_separator_is_preserved_around_possessive_apostrophes() {
        let text = "Return a land you control to its owner's hand and pay {2}";
        assert_eq!(
            split_cost_parts(text).components,
            vec!["Return a land you control to its owner's hand", "pay {2}"]
        );
        let AbilityCost::Composite { costs } = parse_oracle_cost(text) else {
            panic!("expected composite cost with return and mana legs: {text}");
        };
        assert_eq!(costs.len(), 2);
        assert!(matches!(&costs[0], AbilityCost::ReturnToHand { .. }));
        assert!(matches!(&costs[1], AbilityCost::Mana { .. }));
    }

    #[test]
    fn sacrifice_type_list_keeps_adjacent_costs() {
        for text in [
            "{1}, Sacrifice an artifact, creature, or land, Discard a card",
            "{1}, Sacrifice an artifact, creature or land and discard a card",
        ] {
            let AbilityCost::Composite { costs } = parse_oracle_cost(text) else {
                panic!("expected three costs: {text}")
            };
            assert_eq!(costs.len(), 3);
            assert_eq!(costs[0], parse_oracle_cost("{1}"));
            assert_sacrifice_type_list(
                &costs[1],
                &[TypeFilter::Artifact, TypeFilter::Creature, TypeFilter::Land],
            );
            assert_eq!(costs[2], parse_oracle_cost("Discard a card"));
        }
        let AbilityCost::OneOf { costs } =
            parse_oracle_cost("Sacrifice an artifact, creature, or land or pay 2 life")
        else {
            panic!("expected two alternative costs")
        };
        assert_eq!(costs.len(), 2);
        assert_sacrifice_type_list(
            &costs[0],
            &[TypeFilter::Artifact, TypeFilter::Creature, TypeFilter::Land],
        );
        assert_eq!(costs[1], parse_oracle_cost("Pay 2 life"));
        assert_eq!(
            parse_oracle_cost("{1}, {T}, Sacrifice an artifact"),
            AbilityCost::Composite {
                costs: vec![
                    parse_oracle_cost("{1}"),
                    AbilityCost::Tap,
                    parse_oracle_cost("Sacrifice an artifact")
                ],
            }
        );
    }

    #[test]
    fn sacrifice_type_list_declines_unread_restrictions() {
        assert_sacrifice_type_list(
            &parse_oracle_cost("Sacrifice an artifact, creature, or land"),
            &[TypeFilter::Artifact, TypeFilter::Creature, TypeFilter::Land],
        );
        for text in [
            "Sacrifice an artifact, creature, or land with a frobnosticator",
            "Sacrifice an artifact, creature, or landlocked",
            "Sacrifice an artifact, creature, or land with a frobnosticator chosen at random",
            "Sacrifice an artifact, creature, or land chosen at random",
        ] {
            assert_eq!(
                parse_oracle_cost(text),
                AbilityCost::Unimplemented {
                    description: text.to_string()
                },
                "{text}"
            );
        }
    }

    #[test]
    fn sacrifice_type_list_keeps_a_declined_explicit_cost_after_other_costs() {
        let list = "Sacrifice an artifact, creature, or land";
        let restricted = format!("{list} with a frobnosticator");
        for first in [
            "{1}",
            "Sacrifice a creature",
            "Exile a card from your hand",
            "Tap two untapped creatures you control",
        ] {
            let first_cost = parse_oracle_cost(first);
            assert!(!first_cost.contains_unimplemented(), "{first}");
            let AbilityCost::Composite { costs } = parse_oracle_cost(&format!("{first}, {list}"))
            else {
                panic!("expected two independent costs after {first}");
            };
            assert_eq!(costs.len(), 2);
            assert_eq!(costs[0], first_cost);
            assert_sacrifice_type_list(
                &costs[1],
                &[TypeFilter::Artifact, TypeFilter::Creature, TypeFilter::Land],
            );
            assert_eq!(
                parse_oracle_cost(&format!("{first}, {restricted}")),
                AbilityCost::Composite {
                    costs: vec![
                        first_cost,
                        AbilityCost::Unimplemented {
                            description: restricted.clone()
                        }
                    ]
                },
                "{first}"
            );
        }
    }

    #[test]
    fn half_life_activation_cost_keeps_rounding_in_its_component() {
        for (text, expected) in [
            (
                "Pay half your life, rounded up",
                crate::types::ability::RoundingMode::Up,
            ),
            (
                "Pay half your life, rounded down",
                crate::types::ability::RoundingMode::Down,
            ),
        ] {
            assert!(matches!(
                parse_oracle_cost(text),
                AbilityCost::PayLife {
                    amount: QuantityExpr::DivideRounded {
                        inner,
                        divisor: 2,
                        rounding,
                    },
                } if rounding == expected
                    && matches!(*inner, QuantityExpr::Ref {
                        qty: QuantityRef::LifeTotal { player: PlayerScope::Controller }
                    })
            ));
        }

        let AbilityCost::Composite { costs } =
            parse_oracle_cost("{B}{B}, Pay half your life, rounded up, {T}")
        else {
            panic!("expected three cost components");
        };
        assert_eq!(costs.len(), 3);
        assert!(matches!(costs[0], AbilityCost::Mana { .. }));
        assert!(matches!(
            costs[1],
            AbilityCost::PayLife {
                amount: QuantityExpr::DivideRounded {
                    rounding: crate::types::ability::RoundingMode::Up,
                    ..
                }
            }
        ));
        assert!(matches!(costs[2], AbilityCost::Tap));

        assert!(matches!(
            parse_oracle_cost("Pay 2 life"),
            AbilityCost::PayLife {
                amount: QuantityExpr::Fixed { value: 2 }
            }
        ));
        assert!(matches!(
            parse_oracle_cost("{W/P}"),
            AbilityCost::Mana { .. }
        ));
    }

    #[test]
    fn half_life_cost_rejects_unsupported_rounding_qualifier() {
        let AbilityCost::Composite { costs } =
            parse_oracle_cost("{B}, Pay half your life, rounded up somehow")
        else {
            panic!("mana component must remain separate");
        };
        assert!(matches!(costs[0], AbilityCost::Mana { .. }));
        assert!(matches!(costs[1], AbilityCost::Unimplemented { .. }));
    }

    /// CR 205.2a + CR 601.2h: a sacrifice cost whose filter is a TYPE UNION with
    /// an article-led right conjunct keeps BOTH legs — "Sacrifice another
    /// creature or an artifact" (Mold Folk, Sivriss, Elite Headhunter, Street
    /// Urchin) and "... or an enchantment" (Skophos Warleader, Slaughter-Priest
    /// of Mogis).
    ///
    /// Revert-failing: before the cost parser opted into
    /// `fold_article_led_type_union` this collapsed to
    /// `Typed{[Creature], Another}` and the engine refused to let the controller
    /// sacrifice an artifact or enchantment to pay a cost the card allows.
    ///
    /// The article-less surface is the reach-guard: the shared grammar already
    /// unions it, so both must produce the same legs and the same distributed
    /// `Another`.
    #[test]
    fn sacrifice_cost_unions_an_article_led_right_conjunct() {
        for (article_led, article_less, right) in [
            (
                "Sacrifice another creature or an artifact",
                "Sacrifice another creature or artifact",
                TypeFilter::Artifact,
            ),
            (
                "Sacrifice another creature or an enchantment",
                "Sacrifice another creature or enchantment",
                TypeFilter::Enchantment,
            ),
        ] {
            let cost = parse_oracle_cost(article_led);
            let AbilityCost::Sacrifice(SacrificeCost {
                target,
                requirement,
                ..
            }) = &cost
            else {
                panic!("expected a Sacrifice cost for {article_led:?}, got {cost:?}");
            };
            assert_eq!(
                *requirement,
                SacrificeRequirement::ObjectCount {
                    bounds: crate::types::ability::CostObjectCount::Exactly { count: 1 }
                },
                "one permanent is sacrificed"
            );
            let TargetFilter::Or { filters } = target else {
                panic!("{article_led:?} must union both legs, got {target:?}");
            };
            assert_eq!(filters.len(), 2, "{filters:?}");
            let legs: Vec<&TypedFilter> = filters
                .iter()
                .map(|f| match f {
                    TargetFilter::Typed(tf) => tf,
                    other => panic!("each leg must be Typed, got {other:?}"),
                })
                .collect();
            assert!(legs[0].type_filters.contains(&TypeFilter::Creature));
            assert!(legs[1].type_filters.contains(&right));
            // "another" scopes only the LEFT conjunct here: the right one carries
            // its own determiner ("an artifact"), so it is not "another artifact".
            // Official rulings — Elite Headhunter (2019-10-04): "If Elite Headhunter
            // somehow becomes an artifact, you can sacrifice it to pay the cost of
            // its activated ability"; Gut, True Soul Zealot (2022-06-10): "If Gut
            // somehow becomes an artifact, you may sacrifice it to its own ability."
            // Stamping `Another` on the right leg would forbid exactly that.
            // Deliberately no CR number: the rules text defines no "another" entry,
            // and this repo treats a wrong citation as worse than none.
            assert!(
                legs[0].properties.contains(&FilterProp::Another),
                "\"another\" scopes the left conjunct: {:?}",
                legs[0]
            );
            assert!(
                !legs[1].properties.contains(&FilterProp::Another),
                "the article-led right conjunct must NOT carry `Another` — an \
                 artifact-ified source may pay with itself: {:?}",
                legs[1]
            );

            // The ARTICLE-LESS twin is a different phrase in this respect: it has no
            // second determiner, so its "another" does scope both legs and the
            // shared grammar distributes it. The two surfaces therefore must NOT be
            // equal — that expectation was the falsified premise.
            let bare = parse_oracle_cost(article_less);
            let AbilityCost::Sacrifice(SacrificeCost { target: bare_t, .. }) = &bare else {
                panic!("expected a Sacrifice cost for {article_less:?}, got {bare:?}");
            };
            let TargetFilter::Or { filters: bare_legs } = bare_t else {
                panic!("the article-less twin must union, got {bare_t:?}");
            };
            for leg in bare_legs {
                let TargetFilter::Typed(tf) = leg else {
                    panic!("expected Typed leg, got {leg:?}")
                };
                assert!(
                    tf.properties.contains(&FilterProp::Another),
                    "the article-less surface DOES distribute `another` to both legs: {tf:?}"
                );
            }
        }
    }

    /// A rider the grammar cannot read is DECLINED, and the two exemptions that
    /// keep the decline narrow are pinned in the same test.
    ///
    /// A cost has nowhere to put a remainder: a MODIFIER left behind is a
    /// restriction that silently vanishes from the filter, widening the set of
    /// permanents that can pay it (CR 601.2h via CR 602.2b). Transmutation Font
    /// ("Sacrifice three artifact tokens with different names") is the live case.
    ///
    /// The FOLD's own remainder is a separate source and keeps its pre-existing
    /// treatment — fall back to the unfolded left conjunct, which is strictly
    /// NARROWER. The error is asymmetric: a filter that is too narrow refuses a
    /// payment the card allows and surfaces as a visible refusal, while one that
    /// is too broad lets the cost be paid with a permanent the card never named.
    ///
    /// EXEMPTIONS, both measured against the whole corpus (a blunt "any remainder
    /// declines" rule regresses four shipping cards, three of them into a rules
    /// violation strictly worse than the seam being closed):
    ///
    ///   * a `TypedFilter::default()` filter — the grammar built NOTHING, so
    ///     nothing was lost FROM a filter (Radiant Lotus, Baba Lysaga).
    ///   * a tail that opens a new clause — a second COST, not a narrower object
    ///     (Dusk Mangler, Kaervek's Spite).
    ///
    /// Revert-failing: drop the `sacrifice_filter_lost_a_restriction` call and
    /// Transmutation Font's case folds back to a bare `Typed{[Artifact], [Token]}`
    /// that admits three of ANY artifact token regardless of name. Drop either
    /// exemption and the matching case below becomes `Unimplemented`.
    #[test]
    fn sacrifice_cost_declines_only_a_lost_filter_restriction() {
        // Transmutation Font — the rider modifies a filter the grammar DID build,
        // and it has no filter home, so the cost declines.
        let font_text = "Sacrifice three artifact tokens with different names";
        let font = parse_oracle_cost(font_text);
        let AbilityCost::Unimplemented { description } = &font else {
            panic!("an unreadable rider must stay an honest Unimplemented, got {font:?}");
        };
        assert_eq!(
            description, font_text,
            "the decline must carry the cost's own text"
        );

        // Discriminator for the case above: the rider-FREE twin still parses, so
        // the assertion is about the rider and not about the branch being broken.
        let plain = parse_oracle_cost("Sacrifice three artifact tokens");
        let AbilityCost::Sacrifice(SacrificeCost {
            target: plain_t,
            requirement,
            ..
        }) = &plain
        else {
            panic!("expected a Sacrifice cost, got {plain:?}");
        };
        assert_eq!(
            requirement.fixed_count(),
            Some(3),
            "reach-guard: the rider-free twin keeps its count"
        );
        assert!(
            matches!(plain_t, TargetFilter::Typed(tf)
                if tf.type_filters == vec![TypeFilter::Artifact]
                    && tf.properties == vec![FilterProp::Token]),
            "reach-guard: only the RIDER is refused, not the noun phrase, got {plain_t:?}"
        );

        // EXEMPTION 1 — the grammar read nothing, so nothing was lost from a
        // filter. Radiant Lotus and Baba Lysaga, Night Witch: count expressions
        // this change does not model. Their pre-existing (wrong, vacuous) filter
        // is left exactly as it was rather than traded for an Unimplemented.
        for phrase in [
            "Sacrifice one or more artifacts",
            "Sacrifice up to three permanents",
        ] {
            let cost = parse_oracle_cost(phrase);
            let AbilityCost::Sacrifice(SacrificeCost { target, .. }) = &cost else {
                panic!("{phrase:?} must keep its pre-existing Sacrifice cost, got {cost:?}");
            };
            assert_eq!(
                *target,
                TargetFilter::Typed(TypedFilter::default()),
                "{phrase:?} is the vacuous-filter seam, unchanged by this fix"
            );
        }

        // EXEMPTION 2 — the tail opens a NEW CLAUSE, so it is a second cost and
        // not a narrower object.
        for (fragment, expected_type) in [
            ("sacrifice a creature, discard a card", TypeFilter::Creature),
            (
                "sacrifice all permanents you control and discard your hand",
                TypeFilter::Permanent,
            ),
        ] {
            let cost = parse_single_cost(fragment);
            let AbilityCost::Sacrifice(SacrificeCost { target, .. }) = &cost else {
                panic!("{fragment:?} must keep its Sacrifice cost, got {cost:?}");
            };
            let TargetFilter::Typed(tf) = target else {
                panic!("expected a typed filter for {fragment:?}, got {target:?}");
            };
            assert_eq!(tf.type_filters, vec![expected_type], "{tf:?}");
        }

        // The FOLD's remainder is held to a STRICTER rule than the clause-opener
        // exemption above, and the two must not be confused. Once the union grammar
        // has FIRED it has claimed the whole phrase, so a leftover tail means it ran
        // out of grammar mid-claim — "or a land" opening with "or " does not rescue
        // it. This is the rule `sacrifice_cost_refuses_a_partially_consumed_union`
        // pins, and it is why the exemption below is keyed on the fold having
        // DECLINED rather than on the tail's first word alone.
        let three_leg = parse_oracle_cost("Sacrifice another creature or an artifact or a land");
        assert!(
            matches!(three_leg, AbilityCost::Unimplemented { .. }),
            "a fold that fired but left a tail must decline, got {three_leg:?}"
        );

        // The same tail shape after a DECLINED fold is exempt, which is the
        // distinction under test: "or " opens an alternative clause, and losing an
        // alternative narrows rather than widens.
        let declined_with_or = parse_single_cost("sacrifice a creature or discard a card");
        let AbilityCost::Sacrifice(SacrificeCost { target, .. }) = &declined_with_or else {
            panic!("a declined fold with an alternative clause must keep its Sacrifice cost, got {declined_with_or:?}");
        };
        let TargetFilter::Typed(tf) = target else {
            panic!("expected the unfolded typed filter, got {target:?}");
        };
        assert_eq!(
            tf.type_filters,
            vec![TypeFilter::Creature],
            "the declined fold keeps its own type leg: {tf:?}"
        );

        // Positive reach-guard: the fully consumed union still folds, so the
        // assertion above is about REMAINDER and not about the fold being broken.
        let ok = parse_oracle_cost("Sacrifice another creature or an artifact");
        let AbilityCost::Sacrifice(SacrificeCost { target: ok_t, .. }) = &ok else {
            panic!("expected a Sacrifice cost, got {ok:?}");
        };
        assert!(
            matches!(ok_t, TargetFilter::Or { .. }),
            "reach-guard: the fully consumed union must still fold, got {ok_t:?}"
        );
    }

    /// CR 301.5 + CR 303.4 + CR 601.2h + CR 602.2b: the "attached to ~" rider on a
    /// sacrifice cost survives into the filter as `FilterProp::AttachedTo { to: AttachmentReferent::Source }`.
    ///
    /// Faunsbane Troll ("{1}, Sacrifice an Aura attached to this creature") and
    /// Ronin, Shadow Stalker ("{T}, Sacrifice an Equipment attached to Ronin") —
    /// the corpus's only two instances, one shape after `normalize_card_name_refs`
    /// rewrites both self-references to `~`.
    ///
    /// Revert-failing TWICE OVER, which is the point: drop
    /// `fold_attached_to_source_rider` and the rider becomes an unconsumed
    /// remainder on a filter that WAS built, so the decline turns each cost into
    /// `Unimplemented`; drop `sacrifice_filter_lost_a_restriction` as well and the
    /// property assertion fails against the bare `Typed{[Subtype(Aura)]}` that
    /// shipped before this change, under which any Aura on the battlefield —
    /// including one on an opponent's creature — could pay.
    #[test]
    fn sacrifice_cost_keeps_the_attached_to_source_rider() {
        for (phrase, subtype) in [
            ("Sacrifice an Aura attached to ~", "Aura"),
            ("Sacrifice an Equipment attached to ~", "Equipment"),
        ] {
            let cost = parse_oracle_cost(phrase);
            let AbilityCost::Sacrifice(SacrificeCost { target, .. }) = &cost else {
                panic!("expected a Sacrifice cost for {phrase:?}, got {cost:?}");
            };
            let TargetFilter::Typed(tf) = target else {
                panic!("expected a typed filter for {phrase:?}, got {target:?}");
            };
            assert_eq!(
                tf.type_filters,
                vec![TypeFilter::Subtype(subtype.to_string())],
                "the rider must not disturb the noun phrase: {tf:?}"
            );
            assert!(
                tf.properties.contains(&FilterProp::AttachedTo {
                    to: AttachmentReferent::Source
                }),
                "{phrase:?} must restrict to attachments ON THE SOURCE, got {tf:?}"
            );
        }

        // Discriminator: the rider-free twin must NOT grow the property, so the
        // assertion above is about the rider and not about a blanket stamp.
        let bare = parse_oracle_cost("Sacrifice an Aura");
        let AbilityCost::Sacrifice(SacrificeCost { target: bare_t, .. }) = &bare else {
            panic!("expected a Sacrifice cost, got {bare:?}");
        };
        let TargetFilter::Typed(bare_tf) = bare_t else {
            panic!("expected a typed filter, got {bare_t:?}");
        };
        assert!(
            !bare_tf.properties.contains(&FilterProp::AttachedTo {
                to: AttachmentReferent::Source
            }),
            "a bare \"Sacrifice an Aura\" must stay unrestricted, got {bare_tf:?}"
        );

        // The referent grammar is deliberately just `~`: an unrecognized referent
        // is an unread restriction on a filter that WAS built, so it declines
        // rather than guessing.
        let other = parse_oracle_cost("Sacrifice an Aura attached to target creature");
        assert!(
            matches!(&other, AbilityCost::Unimplemented { .. }),
            "an unmodeled attachment referent must decline, got {other:?}"
        );
    }

    /// CR 205.2a: the union's RIGHT conjunct may be determined by "another"
    /// instead of an indefinite article — Malevolent Noble's
    /// "{2}, Sacrifice an artifact or another creature", the mirror image of Mold
    /// Folk's "another creature or an artifact".
    ///
    /// "another" is filter-BEARING where "a"/"an" are not, so the connector stops
    /// before it and hands the word to `parse_type_phrase_folding`, the single
    /// authority that turns it into `FilterProp::Another`. The asymmetry is
    /// asserted directly below: the artifact leg (its own determiner is "an") must
    /// NOT carry `Another`, while the creature leg must.
    ///
    /// Revert-failing: with the connector accepting only "a "/"an ", the fold
    /// declines and "or another creature" is left unread — a leading-"or"
    /// alternative, so the cost silently keeps a bare `Typed{[Artifact]}` and the
    /// creature leg is unpayable.
    #[test]
    fn sacrifice_cost_unions_an_another_led_right_conjunct() {
        let cost = parse_oracle_cost("Sacrifice an artifact or another creature");
        let AbilityCost::Sacrifice(SacrificeCost { target, .. }) = &cost else {
            panic!("expected a Sacrifice cost, got {cost:?}");
        };
        let TargetFilter::Or { filters } = target else {
            panic!("both legs must survive as a union, got {target:?}");
        };
        assert_eq!(filters.len(), 2, "{filters:?}");
        let legs: Vec<&TypedFilter> = filters
            .iter()
            .map(|f| match f {
                TargetFilter::Typed(tf) => tf,
                other => panic!("expected typed legs, got {other:?}"),
            })
            .collect();
        assert_eq!(legs[0].type_filters, vec![TypeFilter::Artifact], "{legs:?}");
        assert_eq!(legs[1].type_filters, vec![TypeFilter::Creature], "{legs:?}");
        assert!(
            !legs[0].properties.contains(&FilterProp::Another),
            "the artifact leg carries its own \"an\", so the source may pay with \
             itself once it is an artifact: {:?}",
            legs[0]
        );
        assert!(
            legs[1].properties.contains(&FilterProp::Another),
            "the creature leg's \"another\" must survive the fold: {:?}",
            legs[1]
        );
    }

    /// The union is accepted ONLY when it consumes the whole cost phrase, and the
    /// two ways that can fail are deliberately NOT the same failure.
    ///
    /// `fold_article_led_type_union` builds an `Or` only when it actually fired;
    /// every decline path returns `(base, rest)` untouched. So a DECLINE keeps the
    /// base filter — byte-identical to the behaviour before this guard, and the arm
    /// every shipping sacrifice cost takes. But a fold that FIRES and still leaves a
    /// tail means the parser consumed a union leg and then ran out of grammar:
    /// emitting the narrower filter there would reject payments the card plainly
    /// allows while still counting the card as SUPPORTED, so it yields an honest
    /// `Unimplemented` instead.
    ///
    /// That last step is parser COVERAGE POLICY for an unconsumed tail, not a rule
    /// the CR states. The rules premise it rests on is only this: CR 602.2b makes an
    /// activated ability's cost pay like a spell's total cost (rules 601.2b-i), and
    /// CR 601.2h pays that total cost with no partial payments. A cost the parser
    /// could not finish reading cannot be presented as that total cost, so the
    /// honest encoding is `Unimplemented` rather than a filter we cannot justify.
    ///
    /// No shipping card reaches the `Unimplemented` arm: all EIGHT cost-position
    /// union cards (Anje, Elite Headhunter, Mold Folk, Sivriss, Skophos Warleader,
    /// Skullport Merchant, Slaughter-Priest of Mogis, Street Urchin) consume the
    /// whole phrase. The arm is live code all the same — `parse_type_phrase_folding`
    /// readily leaves a tail ("or a land", ", then draw a card", "unless you pay
    /// {1}"), each of which folds successfully with a non-empty remainder.
    ///
    /// Revert-failing: drop the remainder check and the first case below becomes
    /// `Or[Creature+Another, Artifact]`, a false-green cost that silently drops the
    /// third leg. Collapse the two arms into one and the third case below regresses
    /// from a working `Sacrifice` to `Unimplemented`.
    #[test]
    fn sacrifice_cost_refuses_a_partially_consumed_union() {
        // FIRED but incomplete: the union stops after the artifact and leaves
        // "or a land" behind, so the cost is not understood.
        let partial = parse_oracle_cost("Sacrifice another creature or an artifact or a land");
        assert!(
            matches!(partial, AbilityCost::Unimplemented { .. }),
            "a fold that fired but left a tail must stay honestly unimplemented \
             rather than ship a narrower cost, got {partial:?}"
        );

        // DECLINED: no article-led type connector at all, so the fold never fires
        // and the base filter is kept. This is the arm real cards take, and it must
        // NOT be swept into the `Unimplemented` case above.
        //
        // The example moved: this case used to be Faunsbane Troll's "Sacrifice an
        // Aura attached to this creature", chosen because it declined and kept a
        // Sacrifice. That phrase is now the RIDER path — the restriction it was
        // silently dropping is exactly the widening this seam now closes — so it is
        // pinned by `sacrifice_cost_keeps_the_attached_to_source_rider` instead.
        // Radiant Lotus is the replacement: a real shipping cost that declines, and
        // it also pins the vacuous-filter exemption that keeps it out of the
        // `Unimplemented` arm.
        let declined = parse_oracle_cost("Sacrifice one or more artifacts");
        assert!(
            matches!(declined, AbilityCost::Sacrifice(_)),
            "a declined fold must keep its Sacrifice cost, got {declined:?}"
        );

        // Positive reach-guard: the fully consumed surface still folds to both legs,
        // so the assertions above are about REMAINDER, not about the fold being
        // broken outright.
        let ok = parse_oracle_cost("Sacrifice another creature or an artifact");
        let AbilityCost::Sacrifice(SacrificeCost { target: ok_t, .. }) = &ok else {
            panic!("expected a Sacrifice cost, got {ok:?}");
        };
        let TargetFilter::Or { filters } = ok_t else {
            panic!("reach-guard: the fully consumed union must still fold, got {ok_t:?}");
        };
        assert_eq!(filters.len(), 2, "{filters:?}");
    }

    /// CR 205.3a: the article-led right conjunct may be a SUBTYPE rather than a
    /// core type — "Sacrifice another creature or a Blood token" (Anje, Maid of
    /// Dishonor) and "... or a Treasure" (Skullport Merchant). `starts_with_type_word`
    /// already covers subtypes, so the same wrapper serves both axes; these two
    /// cards were not predicted when the fix was scoped and were found by the
    /// corpus parse-diff, so they are pinned rather than left implicit.
    ///
    /// Revert-failing: without the wrapper both collapse to
    /// `Typed{[Creature], Another}` and the token leg is unpayable.
    #[test]
    fn sacrifice_cost_unions_an_article_led_subtype_conjunct() {
        for (phrase, subtype) in [
            ("Sacrifice another creature or a Blood token", "Blood"),
            ("Sacrifice another creature or a Treasure", "Treasure"),
        ] {
            let cost = parse_oracle_cost(phrase);
            let AbilityCost::Sacrifice(SacrificeCost { target, .. }) = &cost else {
                panic!("expected a Sacrifice cost for {phrase:?}, got {cost:?}");
            };
            let TargetFilter::Or { filters } = target else {
                panic!("{phrase:?} must union both legs, got {target:?}");
            };
            assert_eq!(filters.len(), 2, "{filters:?}");
            let legs: Vec<&TypedFilter> = filters
                .iter()
                .map(|f| match f {
                    TargetFilter::Typed(tf) => tf,
                    other => panic!("each leg must be Typed, got {other:?}"),
                })
                .collect();
            assert!(legs[0].type_filters.contains(&TypeFilter::Creature));
            assert!(
                legs[1]
                    .type_filters
                    .contains(&TypeFilter::Subtype(subtype.to_string())),
                "the right leg must be the {subtype} subtype: {:?}",
                legs[1].type_filters
            );
            assert!(
                legs[0].properties.contains(&FilterProp::Another),
                "\"another\" scopes the left conjunct: {:?}",
                legs[0]
            );
            assert!(
                !legs[1].properties.contains(&FilterProp::Another),
                "the article-led right conjunct must NOT carry `Another`: {:?}",
                legs[1]
            );
        }
    }

    /// The opt-in stays opt-in at the cost seam too: a sacrifice cost with a
    /// single filter is untouched, and an article-led BARE-card disjunct does not
    /// become a type union.
    #[test]
    fn sacrifice_cost_article_led_union_does_not_over_fire() {
        let plain = parse_oracle_cost("Sacrifice a creature");
        assert!(
            matches!(
                plain,
                AbilityCost::Sacrifice(SacrificeCost {
                    target: TargetFilter::Typed(_),
                    ..
                })
            ),
            "a single-filter sacrifice cost must not grow an Or, got {plain:?}"
        );

        // Reach-guard: the union path is live on this harness.
        let union = parse_oracle_cost("Sacrifice another creature or an artifact");
        assert!(
            matches!(
                union,
                AbilityCost::Sacrifice(SacrificeCost {
                    target: TargetFilter::Or { .. },
                    ..
                })
            ),
            "reach-guard: the union must still fold, got {union:?}"
        );
    }

    #[test]
    fn cost_tap() {
        assert_eq!(parse_oracle_cost("{T}"), AbilityCost::Tap);
    }

    /// CR 601.2f + CR 118.8: `parse_gerund_cost` de-conjugates the gerund verb
    /// (per ` and `-joined component) and delegates to the single cost
    /// authority, so a gerund cost phrase lowers identically to its imperative
    /// form across the whole verb class — and an unmodeled verb stays honest
    /// `Unimplemented`. Tests the building block, not one card.
    #[test]
    fn gerund_cost_matches_imperative_authority() {
        for (gerund, imperative) in [
            ("discarding a card", "discard a card"),
            ("paying 1 life", "pay 1 life"),
            ("sacrificing a creature", "sacrifice a creature"),
            ("sacrificing a Vehicle", "sacrifice a Vehicle"),
            // CR 118.8 + CR 601.2f: Wickerfolk Indomitable / Demonic Embrace
            // composite riders — each ` and `-joined gerund component
            // de-conjugates before the joined phrase is delegated.
            (
                "paying 2 life and sacrificing an artifact or creature",
                "pay 2 life and sacrifice an artifact or creature",
            ),
            (
                "paying 3 life and discarding a card",
                "pay 3 life and discard a card",
            ),
            // S6 pin: the second component is a bare noun continuation, not a
            // gerund; it must stay verbatim so the imperative authority's
            // `fixup_bare_noun_continuations` rehydrates it onto the first verb.
            (
                "sacrificing an artifact and a creature",
                "sacrifice an artifact and a creature",
            ),
            // CR 701.13a: the exile arm — Demilich / Helbrute cast-from-graveyard
            // riders exile cards as an additional cost.
            (
                "exiling four instant and/or sorcery cards from your graveyard",
                "exile four instant and/or sorcery cards from your graveyard",
            ),
            (
                "exiling another creature card from your graveyard",
                "exile another creature card from your graveyard",
            ),
        ] {
            assert_eq!(
                parse_gerund_cost(gerund),
                parse_oracle_cost(imperative),
                "gerund {gerund:?} must lower like imperative {imperative:?}"
            );
        }
        assert!(matches!(
            parse_gerund_cost("sacrificing a Vehicle"),
            AbilityCost::Sacrifice(SacrificeCost {
                target: TargetFilter::Typed(TypedFilter { type_filters, .. }),
                ..
            }) if type_filters == [TypeFilter::Subtype("Vehicle".to_string())]
        ));
        // The required-for-this-fix arm is concretely a discard-a-card cost.
        assert!(
            matches!(
                parse_gerund_cost("discarding a card"),
                AbilityCost::Discard { .. }
            ),
            "discarding a card must lower to a Discard cost"
        );
        // CR 701.13a: the exile arm lowers to a real graveyard Exile cost — the
        // regression that turned Demilich/Helbrute from castable-with-dropped-cost
        // into declined-and-uncastable is fixed at its root (the missing gerund).
        assert!(
            matches!(
                parse_gerund_cost("exiling four instant and/or sorcery cards from your graveyard"),
                AbilityCost::Exile {
                    count: 4,
                    zone: Some(Zone::Graveyard),
                    filter: Some(_),
                }
            ),
            "Demilich's exile-four rider must lower to an Exile-from-graveyard cost, got {:?}",
            parse_gerund_cost("exiling four instant and/or sorcery cards from your graveyard")
        );
        assert!(
            matches!(
                parse_gerund_cost("exiling another creature card from your graveyard"),
                AbilityCost::Exile {
                    count: 1,
                    zone: Some(Zone::Graveyard),
                    filter: Some(_),
                }
            ),
            "Helbrute's exile-another-creature rider must lower to an Exile-from-graveyard cost, got {:?}",
            parse_gerund_cost("exiling another creature card from your graveyard")
        );
        // A verb the cost authority does not model stays honest.
        assert!(
            matches!(
                parse_gerund_cost("frobnicating a card"),
                AbilityCost::Unimplemented { .. }
            ),
            "an unmodeled gerund verb must lower to Unimplemented"
        );

        // Shape pins for the Wickerfolk Indomitable composite: the pay-life leg
        // is fixed 2 and the sacrifice leg is a count-1 union.
        let wickerfolk = parse_gerund_cost("paying 2 life and sacrificing an artifact or creature");
        let AbilityCost::Composite { costs } = &wickerfolk else {
            panic!("Wickerfolk's composite rider must lower to a Composite, got {wickerfolk:?}");
        };
        assert_eq!(
            costs.len(),
            2,
            "composite must carry exactly two legs: {costs:?}"
        );
        assert_eq!(
            costs[0],
            AbilityCost::PayLife {
                amount: QuantityExpr::Fixed { value: 2 },
            },
        );
        assert!(
            matches!(
                &costs[1],
                AbilityCost::Sacrifice(SacrificeCost {
                    target: TargetFilter::Or { .. },
                    requirement: SacrificeRequirement::ObjectCount {
                        bounds: crate::types::ability::CostObjectCount::Exactly { count: 1 }
                    },
                    ..
                })
            ),
            "the sacrifice leg must union artifact/creature at count 1, got {:?}",
            costs[1]
        );

        // Shape pin for Demonic Embrace's discard leg.
        let demonic = parse_gerund_cost("paying 3 life and discarding a card");
        let AbilityCost::Composite { costs } = &demonic else {
            panic!("Demonic Embrace's composite rider must lower to a Composite, got {demonic:?}");
        };
        assert!(
            matches!(
                &costs[1],
                AbilityCost::Discard {
                    count: QuantityExpr::Fixed { value: 1 },
                    ..
                }
            ),
            "the discard leg must be one card, got {:?}",
            costs[1]
        );

        // S6 pin: the verb-before-bare-noun shape `fixup_bare_noun_continuations`
        // requires survives the per-component split — both legs stay count-1
        // Sacrifices, artifact filter first, creature filter second.
        let s6 = parse_gerund_cost("sacrificing an artifact and a creature");
        let AbilityCost::Composite { costs } = &s6 else {
            panic!("the S6 pair must lower to a two-leg Composite, got {s6:?}");
        };
        assert_eq!(costs.len(), 2, "{costs:?}");
        for (leg, expected) in costs
            .iter()
            .zip([TypeFilter::Artifact, TypeFilter::Creature])
        {
            let AbilityCost::Sacrifice(SacrificeCost {
                target: TargetFilter::Typed(TypedFilter { type_filters, .. }),
                requirement,
                ..
            }) = leg
            else {
                panic!("S6 leg must be a typed Sacrifice, got {leg:?}");
            };
            assert_eq!(type_filters, &[expected]);
            assert_eq!(
                requirement,
                &SacrificeRequirement::ObjectCount {
                    bounds: crate::types::ability::CostObjectCount::Exactly { count: 1 }
                }
            );
        }
    }

    /// CR 118.8 + CR 601.2f: a composite gerund containing an unmodeled leg
    /// collapses to a single top-level `Unimplemented` — never a `Composite`
    /// carrying an unpayable leg. The modeled analogue is the positive
    /// reach-guard.
    #[test]
    fn composite_gerund_with_unmodeled_leg_collapses() {
        assert!(
            matches!(
                parse_gerund_cost("paying 2 life and frobnicating a card"),
                AbilityCost::Unimplemented { .. }
            ),
            "an unmodeled component must collapse the whole composite, got {:?}",
            parse_gerund_cost("paying 2 life and frobnicating a card")
        );
        assert!(
            matches!(
                parse_gerund_cost("paying 2 life and discarding a card"),
                AbilityCost::Composite { .. }
            ),
            "reach-guard: the same shape with a modeled component must stay a Composite"
        );
    }

    #[test]
    fn cost_explicit_count_continuation_with_unmodeled_rider_stays_unimplemented() {
        // Terminal explicit-count guard: a "<N>=2 …" continuation whose object
        // phrase carries an unmodeled rider that `parse_type_phrase_folding` cannot fully
        // consume must stay honest `Unimplemented` — it must NOT fall through to
        // the count-1 fallback, which would emit a broad supported cost that
        // drops both the rider and the real count. The rider here is a
        // deliberately fabricated adjective (mirroring the "frobnicating"
        // pattern above) rather than a real card phrase: "that were dealt
        // damage this turn" used to serve this purpose, but the parser now
        // models the `were` number-agreement sibling of `WasDealtDamageThisTurn`'s
        // "was" row, which is the coverage gain that made this test's old
        // example stop being an unmodeled rider.
        match parse_oracle_cost(
            "Sacrifice a creature and two artifacts that are quantically entangled",
        ) {
            AbilityCost::Composite { costs } => {
                assert!(
                    costs
                        .iter()
                        .any(|c| matches!(c, AbilityCost::Unimplemented { .. })),
                    "explicit-count continuation with an unmodeled rider must stay \
                     Unimplemented, got {costs:#?}"
                );
                assert_eq!(
                    costs
                        .iter()
                        .filter(|c| matches!(c, AbilityCost::Sacrifice(_)))
                        .count(),
                    1,
                    "must not rehydrate the unsupported continuation as a count-1 \
                     sacrifice, got {costs:#?}"
                );
            }
            other => panic!("expected Composite, got {other:#?}"),
        }
    }

    #[test]
    fn cost_single_object_continuation_keeps_count_one_baseline() {
        // Scope guard: a single-object continuation ("a creature") is NOT touched
        // by the multi-count recovery — it keeps its historical `count: 1` parse,
        // so this fix moves no parser surface outside the explicit-multi-count
        // class (only counts >= 2 are recovered).
        match parse_oracle_cost("Sacrifice this creature and a creature you control") {
            AbilityCost::Composite { costs } => {
                assert!(
                    costs.iter().any(|c| matches!(
                        c,
                        AbilityCost::Sacrifice(sc)
                            if matches!(sc.requirement, SacrificeRequirement::ObjectCount { bounds: crate::types::ability::CostObjectCount::Exactly { count: 1 } })
                                && matches!(&sc.target, TargetFilter::Typed(t)
                                    if t.controller == Some(ControllerRef::You))
                    )),
                    "single-object continuation must stay count 1, got {costs:#?}"
                );
            }
            other => panic!("expected Composite, got {other:#?}"),
        }
    }

    #[test]
    fn cost_exile_self_and_count_other_you_control_recovers_count_and_filter() {
        // CR 601.2f: Mechtitan Core — "Exile this Vehicle and four other artifact
        // creatures and/or Vehicles you control" is one exile cost split across a
        // conjunction. The continuation must recover count 4 and the disjunctive
        // "you control" filter, not collapse to `count: 1` with an empty filter.
        match parse_oracle_cost(
            "{5}, Exile this Vehicle and four other artifact creatures and/or Vehicles you control",
        ) {
            AbilityCost::Composite { costs } => {
                assert!(
                    costs.iter().any(|c| matches!(
                        c,
                        AbilityCost::Exile {
                            count: 1,
                            filter: Some(TargetFilter::SelfRef),
                            ..
                        }
                    )),
                    "expected the self-exile conjunct, got {costs:#?}"
                );
                let other = costs
                    .iter()
                    .find_map(|c| match c {
                        AbilityCost::Exile {
                            count,
                            filter: Some(f),
                            ..
                        } if *count == 4 => Some(f),
                        _ => None,
                    })
                    .expect("expected an Exile with count 4 for the continuation");
                match other {
                    TargetFilter::Or { filters } => {
                        assert_eq!(filters.len(), 2);
                        assert!(filters.iter().all(|f| matches!(
                            f,
                            TargetFilter::Typed(t)
                                if t.controller == Some(ControllerRef::You)
                                    && t.properties.contains(&FilterProp::Another)
                        )));
                        // Both disjunction legs preserve their concrete types
                        // through the "and/or" continuation, not just an empty
                        // filter: "artifact creatures" and "Vehicles".
                        assert!(filters.iter().any(|f| matches!(
                            f,
                            TargetFilter::Typed(t)
                                if t.type_filters == [TypeFilter::Artifact, TypeFilter::Creature]
                        )));
                        assert!(filters.iter().any(|f| matches!(
                            f,
                            TargetFilter::Typed(t)
                                if t.type_filters == [TypeFilter::Subtype("Vehicle".to_string())]
                        )));
                    }
                    other => panic!("expected a disjunctive continuation filter, got {other:#?}"),
                }
            }
            other => panic!("expected Composite, got {other:#?}"),
        }
    }

    #[test]
    fn cost_sacrifice_and_count_other_continuation_recovers_count() {
        // CR 601.2b/f: the same split-conjunction pattern for the sacrifice verb.
        // "Sacrifice a creature and two other artifacts you control" must recover
        // count 2 with the "other … you control" filter, not collapse to count 1.
        match parse_oracle_cost("Sacrifice a creature and two other artifacts you control") {
            AbilityCost::Composite { costs } => {
                assert!(
                    costs.iter().any(|c| matches!(
                        c,
                        AbilityCost::Sacrifice(sc)
                            if matches!(sc.requirement, SacrificeRequirement::ObjectCount { bounds: crate::types::ability::CostObjectCount::Exactly { count: 2 } })
                                && matches!(&sc.target, TargetFilter::Typed(t)
                                    if t.controller == Some(ControllerRef::You)
                                        && t.properties.contains(&FilterProp::Another))
                    )),
                    "expected a count-2 'other artifacts you control' sacrifice, got {costs:#?}"
                );
            }
            other => panic!("expected Composite, got {other:#?}"),
        }
    }

    #[test]
    fn cost_sacrifice_article_continuations_stay_count_one() {
        // Regression: "A, B, and C" article continuations must still each parse as
        // independent count-1 sacrifices — the fix must not inflate their count.
        match parse_oracle_cost("Sacrifice a green creature, a white creature, and a blue creature")
        {
            AbilityCost::Composite { costs } => {
                assert_eq!(costs.len(), 3);
                assert!(costs.iter().all(|c| matches!(
                    c,
                    AbilityCost::Sacrifice(sc)
                        if matches!(sc.requirement, SacrificeRequirement::ObjectCount { bounds: crate::types::ability::CostObjectCount::Exactly { count: 1 } })
                )));
            }
            other => panic!("expected Composite, got {other:#?}"),
        }
    }

    // CR 702.24a: `parse_or_separated_mana_costs` building-block tests.
    // Covers disjunctive mana costs used by cumulative upkeep, kicker
    // alternatives, and any other "{X} or {Y}" mana cost class.

    #[test]
    fn parse_or_separated_mana_costs_two_alternatives() {
        let r = parse_or_separated_mana_costs("{G} or {W}").unwrap();
        assert_eq!(r.len(), 2);
    }

    #[test]
    fn parse_or_separated_mana_costs_single_returns_none() {
        assert!(parse_or_separated_mana_costs("{G}").is_none());
    }

    #[test]
    fn parse_or_separated_mana_costs_three_alternatives() {
        let r = parse_or_separated_mana_costs("{G} or {W} or {U}").unwrap();
        assert_eq!(r.len(), 3);
    }

    #[test]
    fn parse_or_separated_mana_costs_multi_symbol_costs() {
        // CR 702.24a: alternatives can be multi-symbol, not just single pips.
        let r = parse_or_separated_mana_costs("{1}{R} or {2}{B}").unwrap();
        assert_eq!(r.len(), 2);
    }

    #[test]
    fn parse_or_separated_mana_costs_trailing_text_rejected() {
        // Trailing non-mana text must cause the helper to return None so the
        // caller can fall through to a more general parser.
        assert!(parse_or_separated_mana_costs("{G} or {W} and pay 1 life").is_none());
    }

    // Tests for issue #2394: Marath, Will of the Wild - variable X counter removal
    #[test]
    fn parse_remove_x_counters_uses_x_sentinel() {
        let (count, counter_type) = parse_remove_counter_quantity_and_kind("X +1/+1 counters")
            .expect("should parse X counter removal");

        assert_eq!(
            count, REMOVE_COUNTER_COST_X,
            "X should be encoded as the X sentinel"
        );
        assert!(matches!(counter_type, CounterMatch::OfType(_)));
    }

    #[test]
    fn parse_remove_numeric_counters_uses_actual_value() {
        let (count, counter_type) = parse_remove_counter_quantity_and_kind("3 +1/+1 counters")
            .expect("should parse numeric counter removal");

        assert_eq!(count, 3, "numeric value should be preserved");
        assert!(matches!(counter_type, CounterMatch::OfType(_)));
    }

    #[test]
    fn parse_any_number_of_counters_uses_any_number_sentinel() {
        let (count, counter_type) =
            parse_remove_counter_quantity_and_kind("any number of +1/+1 counters")
                .expect("should parse 'any number of' counter removal");

        assert_eq!(
            count, REMOVE_COUNTER_COST_ANY_NUMBER,
            "'any number of' should be encoded separately from literal X"
        );
        assert!(matches!(counter_type, CounterMatch::OfType(_)));
    }

    // "Remove one or more [type] counters" is a player-chosen variable count
    // (CR 107.3 / 601.2b), not a literal 1. Before the fix, parse_number ate
    // "one" as 1 and "or more +1/+1" leaked into a Generic counter type.
    #[test]
    fn parse_remove_one_or_more_counters_uses_x_sentinel() {
        let (count, counter_type) =
            parse_remove_counter_quantity_and_kind("one or more +1/+1 counters")
                .expect("should parse 'one or more' counter removal");

        assert_eq!(
            count, REMOVE_COUNTER_COST_X,
            "'one or more' should be encoded as the X sentinel, not literal 1"
        );
        assert_eq!(
            counter_type,
            CounterMatch::OfType(crate::types::counter::CounterType::Plus1Plus1),
            "counter type must be typed +1/+1, not Generic(\"or more +1/+1\")"
        );
    }

    #[test]
    fn parse_remove_one_or_more_generic_counters_uses_x_sentinel() {
        let (count, counter_type) =
            parse_remove_counter_quantity_and_kind("one or more charge counters")
                .expect("should parse 'one or more' generic counter removal");

        assert_eq!(count, REMOVE_COUNTER_COST_X);
        assert_eq!(
            counter_type,
            CounterMatch::OfType(crate::types::counter::CounterType::Generic(
                "charge".to_string()
            )),
        );
    }

    // No-regression: the new tag("one or more ") must NOT over-match a bare
    // singular "one [type] counter", which is a literal count of 1.
    #[test]
    fn parse_remove_one_singular_counter_uses_literal_one() {
        let (count, counter_type) = parse_remove_counter_quantity_and_kind("one +1/+1 counter")
            .expect("should parse singular 'one' counter removal");

        assert_eq!(count, 1, "bare 'one' is a literal count of 1");
        assert_eq!(
            counter_type,
            CounterMatch::OfType(crate::types::counter::CounterType::Plus1Plus1),
        );
    }

    #[test]
    fn cost_untap() {
        assert_eq!(parse_oracle_cost("{Q}"), AbilityCost::Untap);
    }

    #[test]
    fn cost_two_generic_hybrid_mana() {
        assert_eq!(
            parse_oracle_cost("{2/U}{2/B}{2/R}{2/G}"),
            AbilityCost::Mana {
                cost: ManaCost::Cost {
                    generic: 0,
                    shards: vec![
                        ManaCostShard::TwoBlue,
                        ManaCostShard::TwoBlack,
                        ManaCostShard::TwoRed,
                        ManaCostShard::TwoGreen,
                    ],
                },
            }
        );
    }

    #[test]
    fn cost_tapped_four_untapped_humans() {
        assert_eq!(
            parse_oracle_cost("Tapped four untapped Humans you control"),
            AbilityCost::TapCreatures {
                requirement: TapCreaturesRequirement::count(4),
                filter: TargetFilter::Typed(TypedFilter {
                    type_filters: vec![TypeFilter::Subtype("Human".to_string())],
                    controller: Some(ControllerRef::You),
                    properties: Vec::new(),
                }),
                direction: TapStateChange::Tap,
            }
        );
    }

    /// CR 602.2b + CR 601.2h + CR 118.3: the source-exclusion "another" in a
    /// `TapCreatures` activation cost must survive into the cost filter, so the
    /// ability's source cannot pay an activation cost that requires another
    /// untapped creature (Spire Mechcycle, #7522).
    ///
    /// Table-driven over the printed shapes the tap-cost grammar distinguishes,
    /// with both counter-directions: an ordinary article and a plain numeric
    /// count must NOT gain the exclusion (a standalone tap cost with no
    /// "another" does include the source).
    ///
    /// The "two other untapped" row was already green before this fix: the
    /// numeric branch never consumes "other", so the phrase reaches
    /// `parse_type_phrase_folding` intact and it supplies the property. That row pins
    /// the path; it is not evidence for the fix.
    #[test]
    fn tap_cost_another_carries_the_source_exclusion() {
        let cases: &[(&str, bool)] = &[
            ("Tap another untapped Merfolk you control", true),
            (
                "Tap another untapped creature you control with flying",
                true,
            ),
            ("Tap two other untapped artifacts you control", true),
            ("Tap an untapped Merfolk you control", false),
            ("Tap three untapped Merfolk you control", false),
        ];
        for (text, excluded) in cases {
            let AbilityCost::TapCreatures { filter, .. } = parse_oracle_cost(text) else {
                panic!("{text:?} must parse to a TapCreatures cost");
            };
            let TargetFilter::Typed(typed) = &filter else {
                panic!("{text:?} must parse to a typed filter, got {filter:?}");
            };
            assert_eq!(
                typed.properties.contains(&FilterProp::Another),
                *excluded,
                "{text:?} exclusion mismatch, got {:?}",
                typed.properties
            );
        }
    }

    /// Spire Mechcycle (#7522): "Tap another untapped Mount or Vehicle you
    /// control" — the exclusion must land on EVERY leg of the disjunction. The
    /// Mechcycle is itself a Vehicle, so it matches the SECOND leg; marking
    /// only the first would still let it pay its own cost.
    #[test]
    fn tap_cost_another_marks_every_leg_of_a_disjunction() {
        let AbilityCost::TapCreatures { filter, .. } =
            parse_oracle_cost("Tap another untapped Mount or Vehicle you control")
        else {
            panic!("expected a TapCreatures cost");
        };
        let TargetFilter::Or { filters } = &filter else {
            panic!("expected an Or filter for 'Mount or Vehicle', got {filter:?}");
        };
        assert_eq!(filters.len(), 2, "expected two legs, got {filters:?}");
        for leg in filters {
            let TargetFilter::Typed(typed) = leg else {
                panic!("expected typed legs, got {leg:?}");
            };
            assert!(
                typed.properties.contains(&FilterProp::Another),
                "every leg must carry the exclusion, got {typed:?}"
            );
        }
    }

    /// CR 602.2b + CR 118.3: shared source exclusion must flow through the
    /// `And` shape for "creature you control but don't own" without changing
    /// the negated ownership leg.
    #[test]
    fn tap_cost_another_preserves_exclusion_in_conjunctive_filter() {
        let AbilityCost::TapCreatures { filter, .. } =
            parse_oracle_cost("Tap another untapped creature you control but don't own")
        else {
            panic!("expected a TapCreatures cost");
        };
        let TargetFilter::And { filters } = filter else {
            panic!("expected an And filter, got {filter:?}");
        };
        assert!(matches!(
            filters.first(),
            Some(TargetFilter::Typed(TypedFilter { properties, .. }))
                if properties.contains(&FilterProp::Another)
        ));
        assert!(matches!(
            filters.get(1),
            Some(TargetFilter::Not { filter }) if matches!(
                filter.as_ref(),
                TargetFilter::Typed(TypedFilter { properties, .. })
                    if !properties.contains(&FilterProp::Another)
            )
        ));
    }

    #[test]
    fn cost_unattach_this_equipment() {
        assert_eq!(
            parse_oracle_cost("Unattach this Equipment"),
            AbilityCost::Unattach
        );
        assert_eq!(parse_oracle_cost("Unattach ~"), AbilityCost::Unattach);
    }

    #[test]
    fn cost_unattach_a_type_from_self() {
        // CR 701.3d + CR 608.2k: Captain America's Throw cost. The recipient
        // "from Captain America, First Avenger" is normalized to "from ~"
        // upstream by `normalize_card_name_refs`.
        let (expected_filter, remainder) = super::parse_type_phrase_folding("Equipment from ~");
        assert_eq!(remainder, " from ~");
        assert_eq!(
            parse_oracle_cost("Unattach an Equipment from ~"),
            AbilityCost::UnattachFrom {
                filter: expected_filter,
                count: 1,
            }
        );
    }

    #[test]
    fn cost_unattach_self_still_unit_variant() {
        // Negative: the more-specific self-unattach branch must win; it must NOT
        // be captured by the new "unattach a[n] <type> from ~" branch.
        assert_eq!(
            parse_oracle_cost("Unattach this Equipment"),
            AbilityCost::Unattach
        );
        assert!(!matches!(
            parse_oracle_cost("Unattach this Equipment"),
            AbilityCost::UnattachFrom { .. }
        ));
    }

    #[test]
    fn cost_mana() {
        assert_eq!(
            parse_oracle_cost("{2}{W}"),
            AbilityCost::Mana {
                cost: ManaCost::Cost {
                    generic: 2,
                    shards: vec![ManaCostShard::White]
                }
            }
        );
    }

    #[test]
    fn cost_tap_and_mana_composite() {
        match parse_oracle_cost("{T}, {1}") {
            AbilityCost::Composite { costs } => {
                assert_eq!(costs.len(), 2);
                assert_eq!(costs[0], AbilityCost::Tap);
            }
            other => panic!("Expected Composite, got {:?}", other),
        }
    }

    #[test]
    fn cost_zero_mana() {
        assert_eq!(
            parse_oracle_cost("{0}"),
            AbilityCost::Mana {
                cost: ManaCost::Cost {
                    generic: 0,
                    shards: vec![],
                }
            }
        );
    }

    #[test]
    fn cost_sacrifice_self() {
        assert_eq!(
            parse_oracle_cost("Sacrifice ~"),
            AbilityCost::Sacrifice(SacrificeCost::count(TargetFilter::SelfRef, 1))
        );
    }

    /// A printed cost leg whose object phrase is the bare pronoun "it" names
    /// the source the same clause named first, exactly as "~" does. Base
    /// encodes "sacrifice it" as an unrestricted `Typed { type_filters: [] }` —
    /// a different, wider cost that lets the payer pick any permanent.
    #[test]
    fn cost_sacrifice_it_is_self_ref() {
        assert_eq!(
            parse_single_cost("sacrifice it"),
            AbilityCost::Sacrifice(SacrificeCost::count(TargetFilter::SelfRef, 1))
        );
        assert_eq!(
            parse_oracle_cost("Sacrifice it"),
            AbilityCost::Sacrifice(SacrificeCost::count(TargetFilter::SelfRef, 1))
        );
    }

    /// CR 602.1a vs CR 118.12 / CR 603.12: a bare "it" in a sacrifice or exile
    /// leg binds the source only on the source-cost channel. On `ResolutionPayment` (Gorbag of
    /// Minas Morgul's "you may sacrifice it. When you do, choose one —") the
    /// antecedent is an object the trigger introduced, which the cost grammar
    /// cannot know, so the pronoun is left unbound exactly as it was before the
    /// channel existed. Each negative is paired with a reach-guard proving the
    /// input reached the arm under test.
    #[test]
    fn cost_bare_it_binds_the_source_only_on_the_source_channel() {
        // Sacrifice leg.
        let source = AbilityCost::Sacrifice(SacrificeCost::count(TargetFilter::SelfRef, 1));
        assert_eq!(
            parse_oracle_cost_in("Sacrifice it", CostChannel::SourceCost),
            source
        );
        assert_eq!(parse_oracle_cost("Sacrifice it"), source);
        let sacrifice = parse_oracle_cost_in("Sacrifice it", CostChannel::ResolutionPayment);
        assert!(
            matches!(sacrifice, AbilityCost::Sacrifice(_)),
            "reach-guard: the resolution-time phrase must still lower to a sacrifice cost: {sacrifice:?}"
        );
        assert_ne!(sacrifice, source, "the pronoun must not bind the source");
        // Reach-guard: the host token still binds on the resolution channel.
        assert_eq!(
            parse_oracle_cost_in("Sacrifice ~", CostChannel::ResolutionPayment),
            source
        );

        // Exile leg.
        let exile_source = AbilityCost::Exile {
            count: 1,
            zone: None,
            filter: Some(TargetFilter::SelfRef),
        };
        assert_eq!(
            parse_oracle_cost_in("Exile it", CostChannel::SourceCost),
            exile_source
        );
        let exile = parse_oracle_cost_in("Exile it", CostChannel::ResolutionPayment);
        assert!(
            matches!(
                exile,
                AbilityCost::EffectCost { .. } | AbilityCost::Exile { .. }
            ),
            "reach-guard: the resolution-time phrase must lower to a cost leg: {exile:?}"
        );
        assert_ne!(exile, exile_source, "the pronoun must not bind the source");
    }

    fn composite_legs(cost: AbilityCost) -> Vec<AbilityCost> {
        let rendered = format!("{cost:?}");
        let AbilityCost::Composite { costs } = cost else {
            panic!("expected a composite cost, got {rendered}");
        };
        costs
    }

    fn sacrifice_source() -> AbilityCost {
        AbilityCost::Sacrifice(SacrificeCost::count(TargetFilter::SelfRef, 1))
    }

    fn exile_source() -> AbilityCost {
        AbilityCost::Exile {
            count: 1,
            zone: None,
            filter: Some(TargetFilter::SelfRef),
        }
    }

    /// CR 700.7 + CR 201.5 + CR 602.1a: the three printed costs that name the
    /// source in an omitted-verb leg. Every earlier leg keeps its count, filter and zone.
    #[test]
    fn source_spending_costs_bind_the_omitted_verb_source_leg() {
        for noun in ["this artifact", "~"] {
            let legs = composite_legs(parse_activation_cost(&format!(
                "{{T}}, Sacrifice two lands and {noun}"
            )));
            let prefix = composite_legs(parse_activation_cost("{T}, Sacrifice two lands"));
            assert_eq!(legs.len(), 3, "{noun}: {legs:?}");
            assert_eq!(legs[..2], prefix[..], "{noun}");
            assert_eq!(legs[2], sacrifice_source(), "{noun}");
        }

        for noun in ["this creature", "~"] {
            let legs = composite_legs(parse_activation_cost(&format!(
                "{{T}}, Exile two cards from your graveyard and {noun}"
            )));
            assert_eq!(legs.len(), 3, "{noun}: {legs:?}");
            assert!(
                matches!(
                    legs[1],
                    AbilityCost::Exile {
                        count: 2,
                        zone: Some(Zone::Graveyard),
                        ..
                    }
                ),
                "{noun}: {legs:?}"
            );
            assert_eq!(legs[2], exile_source(), "{noun}");

            let legs = composite_legs(parse_activation_cost(&format!(
                "Sacrifice a creature named Feral Shadow, a creature named Breathstealer, \
                 and {noun}"
            )));
            assert_eq!(legs.len(), 3, "{noun}: {legs:?}");
            for named in &legs[..2] {
                assert!(
                    matches!(
                        named,
                        AbilityCost::Sacrifice(SacrificeCost {
                            target: TargetFilter::Typed(_),
                            ..
                        })
                    ),
                    "{noun}: a named leg stays a choice: {legs:?}"
                );
            }
            assert_eq!(legs[2], sacrifice_source(), "{noun}");
        }
    }

    /// CR 201.5a + CR 118.12: the continuation leg reads the same self-reference
    /// authority as an explicit leg, so the granting object stays distinct and a
    /// bare "it" is left unbound on the resolution channel.
    #[test]
    fn source_spending_costs_continuation_respects_granter_and_channel() {
        let granted = composite_legs(parse_activation_cost(&format!(
            "Sacrifice a creature and {GRANTING_SELF_PLACEHOLDER}"
        )));
        assert_eq!(
            granted[1],
            AbilityCost::Sacrifice(SacrificeCost::count(
                TargetFilter::GrantingObject { bound: None },
                1
            ))
        );

        // Grammar control: no printed omitted-verb leg names a granter. The
        // printed explicit-verb siblings are Deconstruction Hammer ("Sacrifice
        // Deconstruction Hammer") and The Dominion Bracelet ("Exile The Dominion
        // Bracelet"), CR 201.5a.
        let exiled = composite_legs(parse_activation_cost(&format!(
            "{{T}}, Exile two cards from your graveyard and {GRANTING_SELF_PLACEHOLDER}"
        )));
        assert_eq!(
            exiled.last(),
            Some(&AbilityCost::Exile {
                count: 1,
                zone: None,
                filter: Some(TargetFilter::GrantingObject { bound: None }),
            })
        );

        // The recognizer takes a whole leg only: each token it accepts is
        // refused once a qualifier follows it.
        for token in ["~", GRANTING_SELF_PLACEHOLDER, "this artifact"] {
            assert!(
                parse_continuation_self_reference(token, CostChannel::SourceCost).is_ok(),
                "{token}"
            );
            let qualified = format!("{token} you control");
            assert!(
                parse_continuation_self_reference(&qualified, CostChannel::SourceCost).is_err(),
                "{qualified}"
            );
        }

        // Grammar control: no printed sacrifice cost uses this omitted-verb "and it" form.
        // Ior Ruin Expedition prints "and sacrifice it" in a cost; Gorbag of Minas Morgul
        // prints "you may sacrifice it" during resolution (CR 113.7 + CR 608.2c).
        let on_source = composite_legs(parse_oracle_cost("Sacrifice a creature and it"));
        assert_eq!(on_source[1], sacrifice_source());

        // Reach-guard: the host token binds on the resolution channel too.
        let host = composite_legs(parse_oracle_cost_in(
            "Sacrifice a creature and ~",
            CostChannel::ResolutionPayment,
        ));
        assert_eq!(host[1], sacrifice_source());
        let pronoun = composite_legs(parse_oracle_cost_in(
            "Sacrifice a creature and it",
            CostChannel::ResolutionPayment,
        ));
        assert_ne!(pronoun[1], sacrifice_source(), "{pronoun:?}");

        // A qualified phrase is not an exact reference to the source.
        let typed = composite_legs(parse_oracle_cost("Sacrifice a creature and an artifact"));
        assert!(
            matches!(
                &typed[1],
                AbilityCost::Sacrifice(SacrificeCost {
                    target: TargetFilter::Typed(filter),
                    ..
                }) if filter.type_filters == [TypeFilter::Artifact]
            ),
            "{typed:?}"
        );
    }

    /// CR 201.5a: the granter arm still wins — a granted body naming its
    /// granting object is `GrantingObject`, never `SelfRef` (Deconstruction
    /// Hammer class). The host token must keep working beside it (reach-guard).
    #[test]
    fn cost_sacrifice_it_does_not_displace_the_granting_object_arm() {
        assert_eq!(
            parse_single_cost(&format!("Sacrifice {GRANTING_SELF_PLACEHOLDER}")),
            AbilityCost::Sacrifice(SacrificeCost::new(
                TargetFilter::GrantingObject { bound: None },
                SacrificeRequirement::count(1),
            ))
        );
        assert_eq!(
            parse_single_cost("sacrifice ~"),
            AbilityCost::Sacrifice(SacrificeCost::count(TargetFilter::SelfRef, 1))
        );
    }

    /// Hostile fixtures, each with a positive reach-guard in the same test: the
    /// pronoun needs a word boundary (`item`, `itself`) and the head position
    /// (Trap Digger's relative-clause "it" keeps its Land+Counters filter).
    #[test]
    fn cost_bare_it_requires_a_word_boundary_and_a_head_position() {
        assert_eq!(
            parse_single_cost("sacrifice it"),
            AbilityCost::Sacrifice(SacrificeCost::count(TargetFilter::SelfRef, 1))
        );
        assert!(!matches!(
            parse_single_cost("sacrifice item"),
            AbilityCost::Sacrifice(SacrificeCost {
                target: TargetFilter::SelfRef,
                ..
            })
        ));
        assert!(!matches!(
            parse_single_cost("sacrifice itself"),
            AbilityCost::Sacrifice(SacrificeCost {
                target: TargetFilter::SelfRef,
                ..
            })
        ));
        let digger = parse_single_cost("sacrifice a land with a trap counter on it");
        assert!(
            matches!(&digger, AbilityCost::Sacrifice(SacrificeCost {
                target: TargetFilter::Typed(tf),
                requirement,
                ..
            }) if requirement.fixed_count() == Some(1)
                && tf.type_filters == vec![TypeFilter::Land]
                && !tf.properties.is_empty()),
            "Trap Digger's filter must keep Land+trap-counter, got {digger:?}"
        );
    }

    #[test]
    fn cost_return_self_to_hand() {
        assert_eq!(
            parse_oracle_cost("Return ~ to its owner's hand"),
            AbilityCost::ReturnToHand {
                count: 1,
                filter: Some(TargetFilter::SelfRef),
                from_zone: None,
            }
        );
    }

    /// The same class's second printed verb — "… and exile it:"
    /// (Hourglass of the Lost, Trenzalore Clocktower). Base encodes it as an
    /// `EffectCost { ChangeZone { target: ParentTarget } }`, which
    /// `supports_effect_cost_payment` refuses, so the ability cannot be
    /// activated at all. This row is RED at base, like the sacrifice rows above
    /// (`cost_sacrifice_it_is_self_ref`); `cost_return_it_to_hand_stays_self_ref`
    /// below and the granter row above
    /// (`cost_sacrifice_it_does_not_displace_the_granting_object_arm`) are green
    /// at base and must stay so.
    #[test]
    fn cost_exile_it_is_self_ref() {
        assert_eq!(
            parse_single_cost("exile it"),
            AbilityCost::Exile {
                count: 1,
                zone: None,
                filter: Some(TargetFilter::SelfRef),
            }
        );
    }

    /// PRESERVATION (Magosi, the Waterveil): this card's cost already lowers to
    /// `SelfRef` through `try_parse_return_to_hand_cost`'s counted-object
    /// fallback at base, so the fix is a no-op here — the value must not move.
    #[test]
    fn cost_return_it_to_hand_stays_self_ref() {
        assert_eq!(
            parse_oracle_cost(
                "Remove an eon counter from this land and return it to its owner's hand"
            ),
            AbilityCost::Composite {
                costs: vec![
                    AbilityCost::RemoveCounter {
                        count: 1,
                        counter_type: CounterMatch::OfType(
                            crate::types::counter::CounterType::Generic("eon".to_string()),
                        ),
                        target: None,
                        selection: CounterCostSelection::SingleObject,
                    },
                    AbilityCost::ReturnToHand {
                        count: 1,
                        filter: Some(TargetFilter::SelfRef),
                        from_zone: None,
                    },
                ],
            }
        );
    }

    #[test]
    fn cost_return_this_land_to_hand_is_self_ref() {
        assert_eq!(
            parse_oracle_cost("Return this land to its owner's hand"),
            AbilityCost::ReturnToHand {
                count: 1,
                filter: Some(TargetFilter::SelfRef),
                from_zone: None,
            }
        );
    }

    #[test]
    fn cost_return_card_name_to_hand_is_self_ref() {
        assert_eq!(
            parse_oracle_cost("Return Recurring Nightmare to its owner's hand"),
            AbilityCost::ReturnToHand {
                count: 1,
                filter: Some(TargetFilter::SelfRef),
                from_zone: None,
            }
        );
    }

    #[test]
    fn cost_recurring_nightmare_activation_cost_parses_self_return() {
        match parse_oracle_cost(
            "{2}{B}, Sacrifice a creature, Return Recurring Nightmare to its owner's hand",
        ) {
            AbilityCost::Composite { costs } => {
                assert!(costs.iter().any(|cost| matches!(
                    cost,
                    AbilityCost::ReturnToHand {
                        filter: Some(TargetFilter::SelfRef),
                        ..
                    }
                )));
            }
            other => panic!("expected composite cost, got {other:?}"),
        }
    }

    #[test]
    fn cost_sacrifice_creature() {
        match parse_oracle_cost("Sacrifice a creature") {
            AbilityCost::Sacrifice(cost) => {
                let target = &cost.target;
                assert!(matches!(
                    target,
                    TargetFilter::Typed(ref tf) if matches!(tf.get_primary_type(), Some(TypeFilter::Creature))
                ));
            }
            other => panic!("Expected Sacrifice, got {:?}", other),
        }
    }

    #[test]
    fn cost_sacrifice_another_permanent() {
        match parse_oracle_cost("Sacrifice another permanent") {
            AbilityCost::Sacrifice(cost) => {
                let TargetFilter::Typed(tf) = &cost.target else {
                    panic!("expected typed sacrifice target, got {:?}", cost.target);
                };
                assert!(
                    tf.type_filters
                        .iter()
                        .any(|t| matches!(t, TypeFilter::Permanent)),
                    "expected permanent filter, got {:?}",
                    tf.type_filters
                );
                assert!(
                    tf.properties.contains(&FilterProp::Another),
                    "another permanent must carry FilterProp::Another, got {:?}",
                    tf.properties
                );
            }
            other => panic!("Expected Sacrifice, got {:?}", other),
        }
    }

    #[test]
    fn cost_sacrifice_any_number_nonland_permanents() {
        match parse_oracle_cost("Sacrifice any number of nonland permanents") {
            AbilityCost::Sacrifice(cost) => {
                assert_eq!(
                    cost.requirement,
                    crate::types::ability::SacrificeRequirement::Variable
                );
                assert!(matches!(
                    cost.target,
                    TargetFilter::Typed(ref tf)
                        if tf.type_filters.iter().any(|f| matches!(f, TypeFilter::Non(_)))
                ));
            }
            other => panic!("Expected Sacrifice any number nonland, got {:?}", other),
        }
    }

    #[test]
    fn cost_sacrifice_all_is_a_determined_set() {
        assert_eq!(
            parse_single_cost("Sacrifice all creatures you control"),
            AbilityCost::Sacrifice(SacrificeCost::new(
                TargetFilter::Typed(TypedFilter::creature().controller(ControllerRef::You)),
                SacrificeRequirement::All,
            ))
        );
        assert_eq!(
            parse_oracle_cost("{2}{B}{B}, {T}, Sacrifice all lands you control"),
            AbilityCost::Composite {
                costs: vec![
                    AbilityCost::Mana {
                        cost: ManaCost::Cost {
                            generic: 2,
                            shards: vec![ManaCostShard::Black, ManaCostShard::Black],
                        },
                    },
                    AbilityCost::Tap,
                    AbilityCost::Sacrifice(SacrificeCost::new(
                        TargetFilter::Typed(TypedFilter::land().controller(ControllerRef::You)),
                        SacrificeRequirement::All,
                    )),
                ],
            }
        );
        let requirement = |text| match parse_single_cost(text) {
            AbilityCost::Sacrifice(cost) => cost.requirement,
            other => panic!("Expected Sacrifice for {text:?}, got {other:?}"),
        };
        assert_eq!(
            requirement("Sacrifice a creature"),
            SacrificeRequirement::ObjectCount {
                bounds: crate::types::ability::CostObjectCount::Exactly { count: 1 }
            }
        );
        assert_eq!(
            requirement("Sacrifice any number of creatures"),
            SacrificeRequirement::Variable
        );
        assert!(matches!(
            parse_single_cost("Sacrifice all creatures you control that are quantically entangled"),
            AbilityCost::Unimplemented { .. }
        ));
    }

    #[test]
    fn cost_sacrifice_x_squirrels() {
        match parse_oracle_cost("Sacrifice X Squirrels") {
            AbilityCost::Sacrifice(cost) => {
                assert_eq!(
                    cost.requirement,
                    crate::types::ability::SacrificeRequirement::Variable
                );
                assert!(matches!(
                    cost.target,
                    TargetFilter::Typed(ref tf)
                        if tf
                            .type_filters
                            .iter()
                            .any(|filter| matches!(filter, TypeFilter::Subtype(name) if name == "Squirrel"))
                ));
            }
            other => panic!("Expected Sacrifice, got {:?}", other),
        }
    }

    #[test]
    fn cost_exile_x_cards_from_graveyard() {
        assert_eq!(
            parse_oracle_cost("Exile X cards from your graveyard"),
            AbilityCost::Exile {
                count: EXILE_COST_X,
                zone: Some(Zone::Graveyard),
                filter: None,
            }
        );
    }

    /// CR 602.1a + CR 107.3a: an activated ability's pre-colon "Exile X <type>
    /// cards from your graveyard" carries the announced-X marker and keeps its
    /// type restriction (Winter, Cursed Rider's Exhaust; Ludevic, Necrogenius).
    #[test]
    fn cost_activation_exile_x_artifact_cards_from_graveyard_announces_x() {
        for (text, card_type) in [
            (
                "{2}{U}{B}, {T}, Exile X artifact cards from your graveyard",
                TypeFilter::Artifact,
            ),
            (
                "{X}{U}{U}{B}{B}, Exile X creature cards from your graveyard",
                TypeFilter::Creature,
            ),
        ] {
            let AbilityCost::Composite { costs } = parse_activation_cost(text) else {
                panic!("expected a composite cost: {text}")
            };
            let Some(AbilityCost::Exile {
                count,
                zone,
                filter,
            }) = costs
                .iter()
                .find(|cost| matches!(cost, AbilityCost::Exile { .. }))
            else {
                panic!("expected the exile leg: {costs:?}")
            };
            assert_eq!(*count, EXILE_COST_X, "{text}");
            assert_eq!(*zone, Some(Zone::Graveyard), "{text}");
            let Some(TargetFilter::Typed(tf)) = filter else {
                panic!("the type restriction must survive as a typed filter: {text}");
            };
            assert!(tf.type_filters.contains(&card_type), "{text}");
            assert!(
                tf.properties.contains(&FilterProp::InZone {
                    zone: Zone::Graveyard
                }),
                "{text}"
            );
        }
    }

    #[test]
    fn cost_exile_x_typed_non_graveyard_keeps_its_existing_parse() {
        // Drives the same input through the channel that owns the typed
        // X-exile gate (CR 107.3a + CR 601.2b), so a dropped graveyard
        // predicate in that gate turns this input into the X/graveyard form
        // and fails the assertions below.
        match parse_single_cost_in(
            "Exile X artifacts you control",
            CostChannel::SpellAdditionalCost,
        ) {
            AbilityCost::Exile {
                count,
                zone,
                filter,
            } => {
                assert_ne!(count, EXILE_COST_X);
                assert_ne!(zone, Some(Zone::Graveyard));
                assert!(matches!(filter, Some(TargetFilter::Typed(_))));
            }
            other => panic!("Expected Exile cost, got {other:?}"),
        }
    }

    #[test]
    fn cost_exile_two_cards_from_graveyard() {
        assert_eq!(
            parse_oracle_cost("Exile two cards from your graveyard"),
            AbilityCost::Exile {
                count: 2,
                zone: Some(Zone::Graveyard),
                filter: None,
            }
        );
    }

    #[test]
    fn cost_tap_untapped_creature_you_control() {
        assert_eq!(
            parse_oracle_cost("Tap an untapped creature you control"),
            AbilityCost::TapCreatures {
                requirement: TapCreaturesRequirement::count(1),
                filter: TargetFilter::Typed(
                    TypedFilter::creature().controller(crate::types::ability::ControllerRef::You)
                ),
                direction: TapStateChange::Tap,
            }
        );
    }

    #[test]
    fn cost_pay_life() {
        assert_eq!(
            parse_oracle_cost("Pay 3 life"),
            AbilityCost::PayLife {
                amount: QuantityExpr::Fixed { value: 3 }
            }
        );
        // Regression: flat "Pay 2 life" is unaffected by the for-each arm.
        assert_eq!(
            parse_oracle_cost("Pay 2 life"),
            AbilityCost::PayLife {
                amount: QuantityExpr::Fixed { value: 2 }
            }
        );
    }

    #[test]
    fn cost_pay_life_for_each_counter() {
        // CR 119.4 + CR 122.1: Tornado — "Pay 3 life for each velocity counter
        // on this enchantment". The per-counter multiplier must be preserved.
        let (_, expected_qty) = nom_quantity::parse_for_each_clause_ref_complete(
            "velocity counter on this enchantment",
        )
        .expect("for-each clause");
        assert!(matches!(
            expected_qty,
            QuantityRef::CountersOn {
                scope: crate::types::ability::ObjectScope::Source,
                counter_type: Some(_),
            }
        ));
        assert_eq!(
            parse_oracle_cost("Pay 3 life for each velocity counter on this enchantment"),
            AbilityCost::PayLife {
                amount: QuantityExpr::Multiply {
                    factor: 3,
                    inner: Box::new(QuantityExpr::Ref { qty: expected_qty }),
                },
            }
        );
    }

    #[test]
    fn cost_pay_life_for_each_creature() {
        // Building-block test: the for-each composition covers any
        // `parse_for_each_clause_ref` form, not just counter scopes. factor: 1 is
        // kept intentionally (resolves identically to a bare Ref).
        let (_, expected_qty) =
            nom_quantity::parse_for_each_clause_ref_complete("creature you control")
                .expect("for-each clause");
        assert_eq!(
            parse_oracle_cost("Pay 1 life for each creature you control"),
            AbilityCost::PayLife {
                amount: QuantityExpr::Multiply {
                    factor: 1,
                    inner: Box::new(QuantityExpr::Ref { qty: expected_qty }),
                },
            }
        );
    }

    /// CR 119.4 + CR 601.2f: a "Pay N life for each <clause>" whose clause the
    /// quantity grammar cannot read — here the counter-kind census of a
    /// pronoun, whose object a cost cannot bind — is an explicit gap, never the
    /// flat "Pay N life" with the multiplier dropped (which under-charges).
    #[test]
    fn cost_pay_life_with_an_unread_for_each_is_a_gap() {
        // Reach guard: Hand of Vecna's printed multiplier still reads.
        let (_, hand) = nom_quantity::parse_for_each_clause_ref_complete("card in your hand")
            .expect("for-each clause");
        assert_eq!(
            parse_oracle_cost("Pay 1 life for each card in your hand"),
            AbilityCost::PayLife {
                amount: QuantityExpr::Multiply {
                    factor: 1,
                    inner: Box::new(QuantityExpr::Ref { qty: hand }),
                },
            }
        );
        for text in [
            "Pay 1 life for each kind of counter on it",
            "Pay 2 life for each kind of counter on them",
        ] {
            assert!(
                matches!(parse_oracle_cost(text), AbilityCost::Unimplemented { .. }),
                "{text:?}: {:?}",
                parse_oracle_cost(text)
            );
        }
    }

    #[test]
    fn equip_pay_mana_or_discard_parses_as_one_of() {
        use crate::types::ability::{CardSelectionMode, DiscardSelfScope};

        assert_eq!(
            parse_oracle_cost("Pay {3} or discard a card"),
            AbilityCost::OneOf {
                costs: vec![
                    AbilityCost::Mana {
                        cost: ManaCost::Cost {
                            generic: 3,
                            shards: vec![],
                        },
                    },
                    AbilityCost::Discard {
                        count: QuantityExpr::Fixed { value: 1 },
                        filter: None,
                        selection: CardSelectionMode::Chosen,
                        self_scope: DiscardSelfScope::FromHand,
                    },
                ],
            }
        );
    }

    #[test]
    fn direct_binary_and_three_way_mana_alternatives_are_full_consuming() {
        let AbilityCost::OneOf { costs } = parse_oracle_cost("Discard a card or pay {2}") else {
            panic!("binary alternatives must produce OneOf");
        };
        assert_eq!(costs.len(), 2);
        assert!(matches!(costs[0], AbilityCost::Discard { .. }));
        assert!(matches!(costs[1], AbilityCost::Mana { .. }));

        for text in ["Pay {G}, {U}, or {R}", "Pay {G}, {U} or {R}"] {
            let AbilityCost::OneOf { costs } = parse_oracle_cost(text) else {
                panic!("three-way mana alternatives must produce OneOf: {text}");
            };
            assert_eq!(costs.len(), 3);
            assert!(costs
                .iter()
                .all(|cost| matches!(cost, AbilityCost::Mana { .. })));
        }

        for malformed in [
            "Pay {G},{U}, or {R}",
            "Pay {G}, {U},or {R}",
            "Pay {G}, {U}, or {R},",
            "Pay {G}, {U}, {R}, or {W}",
            "Pay {G}, discard a card, or {R}",
        ] {
            assert!(
                !matches!(parse_oracle_cost(malformed), AbilityCost::OneOf { .. }),
                "malformed alternative list must fail closed: {malformed}"
            );
        }
    }

    /// The conjunction composes only when BOTH legs are typed costs.
    #[test]
    fn binary_cost_conjunction_declines_a_non_concrete_leg() {
        assert!(
            parse_binary_cost_conjunction_nom("discard a card and sacrifice a creature").is_some(),
            "reach guard: two typed legs compose"
        );
        assert_eq!(
            parse_binary_cost_conjunction_nom(
                "discard a card and put the cards on the bottom of your booster pile in a random order"
            ),
            None
        );
        assert_eq!(
            parse_binary_cost_conjunction_nom("choose a number between 0 and 5"),
            None
        );
        assert_eq!(
            parse_binary_cost_conjunction_nom(
                "exile five instant and/or sorcery cards you own with the same artist and different names from outside the game"
            ),
            None
        );
    }

    #[test]
    fn binary_sacrifice_alternatives_preserve_typed_sibling_filters() {
        use crate::types::ability::{CardSelectionMode, DiscardSelfScope, TypeFilter};

        for text in [
            "Sacrifice an artifact or discard a nonland card",
            "Discard a nonland card or sacrifice an artifact",
        ] {
            let AbilityCost::OneOf { costs } = parse_oracle_cost(text) else {
                panic!("binary payment must produce OneOf: {text}");
            };
            assert_eq!(costs.len(), 2);
            let sacrifice = costs
                .iter()
                .find_map(|cost| match cost {
                    AbilityCost::Sacrifice(cost) => Some(cost),
                    _ => None,
                })
                .expect("artifact sacrifice branch");
            assert!(matches!(
                sacrifice.target,
                TargetFilter::Typed(ref typed)
                    if typed.type_filters.contains(&TypeFilter::Artifact)
            ));
            assert_eq!(sacrifice.requirement.fixed_count(), Some(1));
            assert!(costs.iter().any(|cost| matches!(
                cost,
                AbilityCost::Discard {
                    count: QuantityExpr::Fixed { value: 1 },
                    filter: Some(TargetFilter::Typed(typed)),
                    selection: CardSelectionMode::Chosen,
                    self_scope: DiscardSelfScope::FromHand,
                } if typed.type_filters.iter().any(|filter| matches!(
                    filter,
                    TypeFilter::Non(inner) if **inner == TypeFilter::Land
                ))
            )));
        }

        fn mentions(filter: &TargetFilter, expected: &TypeFilter) -> bool {
            match filter {
                TargetFilter::Typed(typed) => typed.type_filters.iter().any(|candidate| {
                    candidate == expected
                        || matches!(candidate, TypeFilter::AnyOf(filters) if filters.contains(expected))
                }),
                TargetFilter::Or { filters } => filters.iter().any(|filter| mentions(filter, expected)),
                _ => false,
            }
        }

        let noun_level = parse_oracle_cost("Sacrifice an artifact or creature");
        let AbilityCost::Sacrifice(cost) = noun_level else {
            panic!("noun-level 'or' must remain one sacrifice cost, got {noun_level:#?}");
        };
        assert_eq!(cost.requirement.fixed_count(), Some(1));
        assert!(
            mentions(&cost.target, &TypeFilter::Artifact)
                && mentions(&cost.target, &TypeFilter::Creature),
            "noun-level 'or' must retain both type legs: {:#?}",
            cost.target
        );
    }
    #[test]
    fn cost_pay_life_equal_to_commanders_color_identity() {
        // CR 903.4: War Room — "Pay life equal to the number of colors in your
        // commanders' color identity".
        assert_eq!(
            parse_oracle_cost(
                "Pay life equal to the number of colors in your commanders' color identity"
            ),
            AbilityCost::PayLife {
                amount: QuantityExpr::Ref {
                    qty: QuantityRef::ColorsInCommandersColorIdentity
                }
            }
        );
        // Singular possessive variant.
        assert_eq!(
            parse_oracle_cost(
                "Pay life equal to the number of colors in your commander's color identity"
            ),
            AbilityCost::PayLife {
                amount: QuantityExpr::Ref {
                    qty: QuantityRef::ColorsInCommandersColorIdentity
                }
            }
        );
    }

    #[test]
    fn cost_loyalty_positive() {
        assert_eq!(
            parse_oracle_cost("[+2]"),
            AbilityCost::Loyalty { amount: 2 }
        );
    }

    #[test]
    fn cost_loyalty_negative() {
        assert_eq!(
            parse_oracle_cost("[−3]"),
            AbilityCost::Loyalty { amount: -3 }
        );
    }

    #[test]
    fn cost_loyalty_zero() {
        assert_eq!(parse_oracle_cost("[0]"), AbilityCost::Loyalty { amount: 0 });
    }

    #[test]
    fn cost_discard() {
        assert_eq!(
            parse_oracle_cost("Discard a card"),
            AbilityCost::Discard {
                count: QuantityExpr::Fixed { value: 1 },
                filter: None,
                selection: crate::types::ability::CardSelectionMode::Chosen,
                self_scope: crate::types::ability::DiscardSelfScope::FromHand,
            }
        );
    }

    /// CR 701.9a + CR 608.2c: A typed cost-form discard must capture its
    /// card-type filter (Lotleth Troll: "Discard a creature card:"). Before this
    /// the filter was dropped, letting any card pay the cost.
    #[test]
    fn cost_discard_typed_creature_card() {
        assert_eq!(
            parse_oracle_cost("Discard a creature card"),
            AbilityCost::Discard {
                count: QuantityExpr::Fixed { value: 1 },
                filter: Some(TargetFilter::Typed(TypedFilter::creature())),
                selection: crate::types::ability::CardSelectionMode::Chosen,
                self_scope: crate::types::ability::DiscardSelfScope::FromHand,
            }
        );
    }

    /// The typed-filter arm must not swallow plural untyped discards: "Discard
    /// two cards" stays `filter: None, count: 2`.
    #[test]
    fn cost_discard_two_untyped_cards_keeps_no_filter() {
        assert_eq!(
            parse_oracle_cost("Discard two cards"),
            AbilityCost::Discard {
                count: QuantityExpr::Fixed { value: 2 },
                filter: None,
                selection: crate::types::ability::CardSelectionMode::Chosen,
                self_scope: crate::types::ability::DiscardSelfScope::FromHand,
            }
        );
    }

    /// CR 107.3a: an untyped "Discard X cards" keeps X symbolic, so the
    /// announced value is discarded rather than zero cards.
    #[test]
    fn cost_discard_x_untyped_cards_keeps_x_symbolic() {
        assert_eq!(
            parse_oracle_cost("Discard X cards"),
            AbilityCost::Discard {
                count: QuantityExpr::Ref {
                    qty: QuantityRef::Variable {
                        name: "X".to_string(),
                    },
                },
                filter: None,
                selection: crate::types::ability::CardSelectionMode::Chosen,
                self_scope: crate::types::ability::DiscardSelfScope::FromHand,
            }
        );
    }

    #[test]
    fn cost_discard_at_random_is_game_selected() {
        for (text, expected) in [
            ("Discard a card at random", QuantityExpr::Fixed { value: 1 }),
            (
                "Discard two cards at random",
                QuantityExpr::Fixed { value: 2 },
            ),
            (
                "Discard X cards at random",
                QuantityExpr::Ref {
                    qty: QuantityRef::Variable {
                        name: "X".to_string(),
                    },
                },
            ),
        ] {
            assert_eq!(
                parse_oracle_cost(text),
                AbilityCost::Discard {
                    count: expected,
                    filter: None,
                    selection: crate::types::ability::CardSelectionMode::Random,
                    self_scope: crate::types::ability::DiscardSelfScope::FromHand,
                }
            );
        }
    }

    #[test]
    fn random_discard_cost_does_not_fall_back_to_chosen() {
        for text in [
            "Discard a creature card at random",
            "Discard a card at random from your hand",
            "Discard frobnitz at random",
        ] {
            assert!(
                matches!(parse_oracle_cost(text), AbilityCost::Unimplemented { .. }),
                "{text} must fail closed"
            );
        }
        assert!(matches!(
            parse_oracle_cost("Discard a creature card"),
            AbilityCost::Discard {
                selection: crate::types::ability::CardSelectionMode::Chosen,
                ..
            }
        ));
    }

    #[test]
    fn cost_discard_this_card() {
        assert_eq!(
            parse_oracle_cost("Discard this card"),
            AbilityCost::Discard {
                count: QuantityExpr::Fixed { value: 1 },
                filter: None,
                selection: crate::types::ability::CardSelectionMode::Chosen,
                self_scope: crate::types::ability::DiscardSelfScope::SourceCard,
            }
        );
    }

    #[test]
    fn cost_discard_your_hand() {
        assert_eq!(
            parse_oracle_cost("Discard your hand"),
            AbilityCost::Discard {
                count: QuantityExpr::Ref {
                    qty: QuantityRef::HandSize {
                        player: PlayerScope::Controller
                    },
                },
                filter: None,
                selection: crate::types::ability::CardSelectionMode::Chosen,
                self_scope: crate::types::ability::DiscardSelfScope::FromHand,
            }
        );
    }

    #[test]
    fn cost_composite_tap_mana_sacrifice() {
        match parse_oracle_cost("{T}, {2}{B}, Sacrifice a creature") {
            AbilityCost::Composite { costs } => {
                assert_eq!(costs.len(), 3);
                assert_eq!(costs[0], AbilityCost::Tap);
                assert!(matches!(costs[2], AbilityCost::Sacrifice(_)));
            }
            other => panic!("Expected Composite, got {:?}", other),
        }
    }

    #[test]
    fn cost_composite_pay_life_and_exile_card() {
        match parse_oracle_cost("Pay 1 life and exile a blue card from your hand") {
            AbilityCost::Composite { costs } => {
                assert_eq!(costs.len(), 2);
                assert_eq!(
                    costs[0],
                    AbilityCost::PayLife {
                        amount: QuantityExpr::Fixed { value: 1 }
                    }
                );
                assert!(matches!(costs[1], AbilityCost::Exile { .. }));
            }
            other => panic!("Expected Composite, got {:?}", other),
        }
    }

    #[test]
    fn cost_exile_colored_card_with_mana_value_x_from_hand() {
        use crate::types::ability::{Comparator, FilterProp, QuantityExpr, QuantityRef};

        match parse_oracle_cost("Exile a green card with mana value X from your hand") {
            AbilityCost::Exile {
                zone,
                filter: Some(TargetFilter::Typed(typed)),
                ..
            } => {
                assert_eq!(zone, Some(Zone::Hand));
                assert!(typed.properties.iter().any(|p| matches!(
                    p,
                    FilterProp::HasColor {
                        color: crate::types::mana::ManaColor::Green
                    }
                )));
                assert!(typed.properties.iter().any(|p| matches!(
                    p,
                    FilterProp::Cmc {
                        comparator: Comparator::EQ,
                        value: QuantityExpr::Ref {
                            qty: QuantityRef::Variable { name }
                        }
                    } if name == "X"
                )));
            }
            other => panic!("Expected Exile with green + CmcEQ(X), got {:?}", other),
        }
    }

    /// CR 107.3a + CR 701.9a: the shared X in an activated discard cost is
    /// retained as a typed mana-value filter rather than swallowed as "a card".
    #[test]
    fn cost_discard_card_with_mana_value_x() {
        use crate::types::ability::{Comparator, FilterProp, QuantityExpr, QuantityRef};

        match parse_oracle_cost("Discard a card with mana value X") {
            AbilityCost::Discard {
                filter: Some(TargetFilter::Typed(typed)),
                ..
            } => assert!(typed.properties.iter().any(|property| matches!(
                property,
                FilterProp::Cmc {
                    comparator: Comparator::EQ,
                    value: QuantityExpr::Ref {
                        qty: QuantityRef::Variable { name }
                    }
                } if name == "X"
            ))),
            other => panic!("expected discard with CmcEQ(X), got {other:?}"),
        }
    }

    #[test]
    fn cost_exile_colored_card_from_hand() {
        match parse_oracle_cost("Exile a blue card from your hand") {
            AbilityCost::Exile {
                count,
                zone,
                filter,
            } => {
                assert_eq!(count, 1);
                assert_eq!(zone, Some(crate::types::zones::Zone::Hand));
                assert!(matches!(
                    filter,
                    Some(TargetFilter::Typed(TypedFilter {
                        controller: Some(crate::types::ability::ControllerRef::You),
                        ..
                    }))
                ));
            }
            other => panic!("Expected Exile, got {:?}", other),
        }
    }

    #[test]
    fn cost_exile_any_number_of_colored_cards_from_hand() {
        // March of Otherworldly Light's cost phrase, verbatim: the "any
        // number" quantity must survive as the typed sentinel, not fall
        // through to the EffectCost fallback.
        match parse_oracle_cost("Exile any number of white cards from your hand") {
            AbilityCost::Exile {
                count,
                zone,
                filter,
            } => {
                assert_eq!(count, EXILE_COST_ANY_NUMBER);
                assert_eq!(zone, Some(crate::types::zones::Zone::Hand));
                let Some(TargetFilter::Typed(typed)) = filter else {
                    panic!("expected a typed exile filter");
                };
                assert_eq!(
                    typed.controller,
                    Some(crate::types::ability::ControllerRef::You)
                );
                assert!(typed.properties.iter().any(|p| matches!(
                    p,
                    FilterProp::HasColor {
                        color: crate::types::mana::ManaColor::White
                    }
                )));
            }
            other => panic!("Expected Exile, got {:?}", other),
        }
    }

    #[test]
    fn cost_exile_any_number_of_subtype_cards_from_graveyard() {
        // Gorex, the Tombshell's cost phrase, verbatim: the graveyard sibling
        // of the March shape lowers to the same sentinel with its own zone
        // and filter.
        match parse_oracle_cost("Exile any number of creature cards from your graveyard") {
            AbilityCost::Exile {
                count,
                zone,
                filter,
            } => {
                assert_eq!(count, EXILE_COST_ANY_NUMBER);
                assert_eq!(zone, Some(crate::types::zones::Zone::Graveyard));
                let Some(TargetFilter::Typed(typed)) = filter else {
                    panic!("expected a typed exile filter");
                };
                assert!(typed
                    .type_filters
                    .iter()
                    .any(|t| matches!(t, crate::types::ability::TypeFilter::Creature)));
            }
            other => panic!("Expected Exile, got {:?}", other),
        }
    }

    #[test]
    fn cost_exile_any_number_bare_graveyard() {
        // Painbringer's cost, verbatim: the bare-zone sibling lowers with no
        // filter, mirroring the counted bare-graveyard arm.
        match parse_oracle_cost("{T}, Exile any number of cards from your graveyard") {
            AbilityCost::Composite { costs } => {
                assert!(
                    costs.iter().any(|cost| matches!(
                        cost,
                        AbilityCost::Exile {
                            count,
                            zone: Some(crate::types::zones::Zone::Graveyard),
                            filter: None,
                        } if *count == EXILE_COST_ANY_NUMBER
                    )),
                    "expected a bare any-number exile leg, got {costs:?}"
                );
            }
            other => panic!("Expected Composite, got {:?}", other),
        }
    }

    #[test]
    fn cost_exile_any_number_matches_across_cost_channels() {
        // The any-number exile production lives in the shared single-cost
        // authority, so a resolution-time ("unless") phrasing of the March
        // shape lowers identically rather than falling back to EffectCost.
        assert_eq!(
            parse_oracle_cost_in(
                "Exile any number of white cards from your hand",
                CostChannel::ResolutionPayment
            ),
            parse_oracle_cost("Exile any number of white cards from your hand")
        );
    }

    #[test]
    fn cost_blight() {
        assert_eq!(
            parse_oracle_cost("Blight 2"),
            AbilityCost::Blight {
                count: BlightCount::Fixed(2)
            }
        );
    }

    #[test]
    fn cost_blight_one() {
        assert_eq!(
            parse_oracle_cost("Blight 1"),
            AbilityCost::Blight {
                count: BlightCount::Fixed(1)
            }
        );
    }

    #[test]
    fn cost_reduction_legendary_creature_you_control() {
        let result = try_parse_cost_reduction(
            "this ability costs {1} less to activate for each legendary creature you control",
        );
        let reduction = result.expect("should parse cost reduction");
        assert_eq!(reduction.amount_per, 1);
        match &reduction.count {
            QuantityExpr::Ref {
                qty: QuantityRef::ObjectCount { filter },
            } => {
                assert!(matches!(
                    filter,
                    TargetFilter::Typed(TypedFilter {
                        controller: Some(crate::types::ability::ControllerRef::You),
                        ..
                    })
                ));
            }
            other => panic!("Expected ObjectCount, got {:?}", other),
        }
    }

    #[test]
    fn cost_reduction_other_equipment_you_control() {
        let result = try_parse_cost_reduction(
            "this ability costs {1} less to activate for each other equipment you control",
        );
        let reduction = result.expect("should parse cost reduction");
        assert_eq!(reduction.amount_per, 1);
        match &reduction.count {
            QuantityExpr::Ref {
                qty: QuantityRef::ObjectCount { filter },
            } => match filter {
                TargetFilter::Typed(tf) => {
                    assert_eq!(tf.controller, Some(ControllerRef::You));
                    assert!(
                        tf.type_filters.iter().any(
                            |filter| matches!(filter, TypeFilter::Subtype(name) if name == "Equipment")
                        ),
                        "expected Equipment subtype, got {:?}",
                        tf.type_filters
                    );
                    assert!(
                        tf.properties
                            .iter()
                            .any(|property| matches!(property, FilterProp::Another)),
                        "expected Another property, got {:?}",
                        tf.properties
                    );
                }
                other => panic!("Expected typed ObjectCount filter, got {:?}", other),
            },
            other => panic!("Expected ObjectCount, got {:?}", other),
        }
    }

    #[test]
    fn cost_reduction_spell_variant() {
        let result = try_parse_cost_reduction(
            "this spell costs {1} less to cast for each creature you control",
        );
        assert!(result.is_some(), "should parse spell cost reduction");
    }

    #[test]
    fn cost_reduction_unrecognized_returns_none() {
        assert!(try_parse_cost_reduction("something else entirely").is_none());
    }

    /// CR 602.2b + CR 601.2f + CR 102.1: the "during your turn[s]" timing-gated
    /// flat form maps to a `Fixed(1)` reduction gated by `IsYourTurn`, for both
    /// the activate and cast verb axes and both turn-plurality forms. This is the
    /// building-block test behind Hylda's Crown of Winter.
    #[test]
    fn cost_reduction_during_your_turn_maps_to_is_your_turn() {
        use crate::types::ability::ParsedCondition;
        for text in [
            "this ability costs {1} less to activate during your turn",
            "this ability costs {2} less to activate during your turns",
            "this spell costs {1} less to cast during your turn",
        ] {
            let r = try_parse_cost_reduction(text).unwrap_or_else(|| panic!("must parse: {text}"));
            assert_eq!(r.count, QuantityExpr::Fixed { value: 1 }, "{text}");
            assert_eq!(
                r.condition,
                Some(ParsedCondition::IsYourTurn),
                "during-your-turn must gate on IsYourTurn: {text}"
            );
        }
        // "{2} less to activate during your turn" keeps amount_per = 2.
        let two =
            try_parse_cost_reduction("this ability costs {2} less to activate during your turns")
                .unwrap();
        assert_eq!(two.amount_per, 2);
    }

    /// CR 508.1a + CR 601.2f: the conditional flat form gated by "you attacked
    /// with a <filter>" extracts a filtered `AttackedThisTurn` quantity gate
    /// (GE 1). The trailing "this turn" is stripped upstream as a duration
    /// before the reparse, so the bare form is what reaches the reducer
    /// (Thaumaton Torpedo).
    #[test]
    fn cost_reduction_if_attacked_with_filter_gate() {
        use crate::types::ability::{Comparator, CountScope, ParsedCondition, QuantityRef};
        let r = try_parse_cost_reduction(
            "this ability costs {3} less to activate if you attacked with a spacecraft",
        )
        .expect("must parse filtered attacked-with gate");
        assert_eq!(r.amount_per, 3);
        assert_eq!(r.count, QuantityExpr::Fixed { value: 1 });
        match r.condition {
            Some(ParsedCondition::QuantityComparison {
                lhs:
                    QuantityExpr::Ref {
                        qty:
                            QuantityRef::AttackedThisTurn {
                                scope: CountScope::Controller,
                                filter: Some(TargetFilter::Typed(tf)),
                            },
                    },
                comparator: Comparator::GE,
                rhs: QuantityExpr::Fixed { value: 1 },
            }) => assert!(
                tf.type_filters
                    .iter()
                    .any(|f| matches!(f, TypeFilter::Subtype(s) if s == "Spacecraft")),
                "expected Spacecraft subtype filter, got {:?}",
                tf.type_filters
            ),
            other => panic!("expected filtered attacked-with gate, got {other:?}"),
        }
    }

    #[test]
    fn cost_exile_self_from_graveyard() {
        assert_eq!(
            parse_oracle_cost("Exile this card from your graveyard"),
            AbilityCost::Exile {
                count: 1,
                zone: Some(Zone::Graveyard),
                filter: Some(TargetFilter::SelfRef),
            }
        );
    }

    #[test]
    fn cost_exile_self_artifact() {
        assert_eq!(
            parse_oracle_cost("Exile this artifact"),
            AbilityCost::Exile {
                count: 1,
                zone: None,
                filter: Some(TargetFilter::SelfRef),
            }
        );
    }

    #[test]
    fn cost_exile_self_creature() {
        assert_eq!(
            parse_oracle_cost("Exile this creature"),
            AbilityCost::Exile {
                count: 1,
                zone: None,
                filter: Some(TargetFilter::SelfRef),
            }
        );
    }

    #[test]
    fn cost_exile_self_from_hand() {
        assert_eq!(
            parse_oracle_cost("Exile this card from your hand"),
            AbilityCost::Exile {
                count: 1,
                zone: Some(Zone::Hand),
                filter: Some(TargetFilter::SelfRef),
            }
        );
    }

    #[test]
    fn cost_exile_top_of_library() {
        assert_eq!(
            parse_oracle_cost("Exile the top card of your library"),
            AbilityCost::Exile {
                count: 1,
                zone: Some(Zone::Library),
                filter: None,
            }
        );
    }

    #[test]
    fn cost_collect_evidence() {
        assert_eq!(
            parse_oracle_cost("Collect evidence 8"),
            AbilityCost::CollectEvidence { amount: 8 }
        );
    }

    #[test]
    fn cost_pay_energy_single() {
        assert_eq!(
            parse_oracle_cost("Pay {E}"),
            AbilityCost::PayEnergy {
                amount: QuantityExpr::Fixed { value: 1 }
            }
        );
    }

    #[test]
    fn cost_pay_energy_triple() {
        assert_eq!(
            parse_oracle_cost("Pay {E}{E}{E}"),
            AbilityCost::PayEnergy {
                amount: QuantityExpr::Fixed { value: 3 }
            }
        );
    }

    #[test]
    fn cost_return_land_to_hand() {
        match parse_oracle_cost("Return a land you control to its owner's hand") {
            AbilityCost::ReturnToHand {
                count,
                filter,
                from_zone,
            } => {
                assert_eq!(count, 1);
                assert!(filter.is_some());
                assert!(from_zone.is_none());
            }
            other => panic!("Expected ReturnToHand, got {:?}", other),
        }
    }

    #[test]
    fn cost_return_forest_to_hand() {
        match parse_oracle_cost("Return a Forest you control to its owner's hand") {
            AbilityCost::ReturnToHand {
                count,
                filter: Some(TargetFilter::Typed(filter)),
                from_zone: None,
            } => {
                assert_eq!(count, 1);
                assert_eq!(filter.get_subtype(), Some("Forest"));
                // "you control" must be captured — parse_type_phrase_folding delegates to
                // parse_controller_suffix which handles this suffix.
                assert_eq!(filter.controller, Some(ControllerRef::You));
            }
            other => panic!("Expected ReturnToHand Forest filter, got {:?}", other),
        }
    }

    /// Asserts `text` parses as a counted `ReturnToHand` of `subtype` you control.
    fn assert_counted_subtype_return(text: &str, expected_count: u32, subtype: &str) {
        match parse_oracle_cost(text) {
            AbilityCost::ReturnToHand {
                count,
                filter: Some(TargetFilter::Typed(filter)),
                from_zone: None,
            } => {
                assert_eq!(count, expected_count, "{text}");
                assert_eq!(filter.get_subtype(), Some(subtype), "{text}");
                assert_eq!(filter.controller, Some(ControllerRef::You), "{text}");
            }
            other => panic!("Expected counted ReturnToHand for {text:?}, got {other:?}"),
        }
    }

    /// Ensnare / Thwart class: a counted plural return with a plural owner
    /// destination. BASE lowered this to `EffectCost { Bounce }`, which the
    /// spell payer silently skipped.
    #[test]
    fn cost_return_two_islands_to_their_owners_hand() {
        assert_counted_subtype_return(
            "Return two Islands you control to their owner's hand",
            2,
            "Island",
        );
        assert_counted_subtype_return(
            "Return three Islands you control to their owners' hands",
            3,
            "Island",
        );
        // Singular guard: same filter shape, count 1.
        assert_counted_subtype_return(
            "Return an Island you control to its owner's hand",
            1,
            "Island",
        );
        // "another" is not the article "an": count 1 and the Another property kept.
        match parse_oracle_cost("Return another creature you control to its owner's hand") {
            AbilityCost::ReturnToHand {
                count,
                filter: Some(TargetFilter::Typed(filter)),
                ..
            } => {
                assert_eq!(count, 1);
                assert!(filter.properties.contains(&FilterProp::Another));
            }
            other => panic!("Expected ReturnToHand another creature, got {other:?}"),
        }
        // "to your hand" sibling stays a ReturnToHand.
        assert!(matches!(
            parse_oracle_cost("Return a creature card from your graveyard to your hand"),
            AbilityCost::ReturnToHand { count: 1, .. }
        ));
    }

    /// A plural owner destination with no parsed count token must not be
    /// lowered as a count-1 return (r1 M2).
    #[test]
    fn cost_return_x_lands_to_their_owners_hand_declines() {
        // Reach guard: the counted variant of the same destination shape parses.
        assert!(matches!(
            parse_oracle_cost("Return two lands you control to their owner's hand"),
            AbilityCost::ReturnToHand { count: 2, .. }
        ));
        for text in [
            "Return X lands you control to their owner's hand",
            "Return any number of lands you control to their owners' hands",
        ] {
            let cost = parse_oracle_cost(text);
            assert!(
                !matches!(cost, AbilityCost::ReturnToHand { .. }),
                "{text:?} must not lower to ReturnToHand, got {cost:?}"
            );
        }
    }

    /// "your hand" is number-neutral: a non-count quantity must not be lowered
    /// as a count-1 return there either.
    #[test]
    fn cost_return_x_cards_to_your_hand_declines() {
        // Reach guard: the same object phrase and destination with an article.
        assert!(matches!(
            parse_oracle_cost("Return a creature card from your graveyard to your hand"),
            AbilityCost::ReturnToHand { count: 1, .. }
        ));
        for text in [
            "Return X creature cards from your graveyard to your hand",
            "Return any number of creature cards from your graveyard to your hand",
        ] {
            let cost = parse_oracle_cost(text);
            assert!(
                !matches!(cost, AbilityCost::ReturnToHand { .. }),
                "{text:?} must not lower to ReturnToHand, got {cost:?}"
            );
        }
    }

    /// A count token followed by a range tail ("one or more", "two or fewer") is
    /// a quantifier, not an exact count; it must not lower to a count-1 or
    /// self-referential return.
    #[test]
    fn cost_return_range_quantifier_declines() {
        // Reach guard: the exact count of the same destination parses.
        assert!(matches!(
            parse_oracle_cost("Return two lands you control to their owner's hand"),
            AbilityCost::ReturnToHand { count: 2, .. }
        ));
        for text in [
            "Return one or more lands you control to their owner's hand",
            "Return two or more lands you control to their owner's hand",
            "Return 2 or more lands you control to their owner's hand",
            "Return one or fewer lands you control to their owner's hand",
            "Return three or fewer lands you control to their owner's hand",
            "Return one or more lands you control to your hand",
        ] {
            let cost = parse_oracle_cost(text);
            assert!(
                !matches!(cost, AbilityCost::ReturnToHand { .. }),
                "{text:?} must not lower to ReturnToHand, got {cost:?}"
            );
        }
    }

    /// The source-name self-reference fallback names ONE object; CR 201.5 by-name
    /// references never carry an article or count, so an article- or count-led
    /// unreadable object phrase must not lower to `ReturnToHand { filter: SelfRef }`.
    #[test]
    fn cost_counted_return_of_unreadable_phrase_is_not_self_ref() {
        // Reach guard: the bare name reaches the fallback and becomes the self-reference.
        assert_eq!(
            parse_oracle_cost("Return Recurring Nightmare to its owner's hand"),
            AbilityCost::ReturnToHand {
                count: 1,
                filter: Some(TargetFilter::SelfRef),
                from_zone: None,
            }
        );
        for text in [
            "Return a Recurring Nightmare to its owner's hand",
            "Return two Recurring Nightmares to their owner's hand",
        ] {
            let cost = parse_oracle_cost(text);
            assert!(
                !matches!(
                    cost,
                    AbilityCost::ReturnToHand {
                        filter: Some(TargetFilter::SelfRef),
                        ..
                    }
                ),
                "{text:?} must not lower to a SelfRef return, got {cost:?}"
            );
        }
    }

    #[test]
    fn cost_reveal_self_from_hand() {
        for text in [
            "Reveal this card from your hand",
            "Reveal this card in your hand",
            "Reveal ~ from your hand",
        ] {
            assert_eq!(
                parse_oracle_cost(text),
                AbilityCost::Reveal {
                    count: QuantityExpr::Fixed { value: 1 },
                    filter: None,
                    shared_quality: None,
                },
                "{text}"
            );
        }
        assert!(matches!(
            parse_oracle_cost("Reveal a Dragon card from your hand"),
            AbilityCost::Reveal {
                filter: Some(_),
                ..
            }
        ));
    }

    /// CR 701.20a + CR 107.3a: the Martyr cycle's "Reveal X <color> cards
    /// from your hand" keeps X symbolic (the announced value) and restricts
    /// the reveal to the named color. Verbatim cost text for all five cards.
    #[test]
    fn cost_reveal_x_colored_cards_keeps_x_symbolic_and_color() {
        use crate::types::mana::ManaColor;
        let cases = [
            (
                "{2}, Reveal X red cards from your hand, Sacrifice this creature",
                2,
                ManaColor::Red,
            ),
            (
                "{1}, Reveal X black cards from your hand, Sacrifice this creature",
                1,
                ManaColor::Black,
            ),
            (
                "{2}, Reveal X blue cards from your hand, Sacrifice this creature",
                2,
                ManaColor::Blue,
            ),
            (
                "{1}, Reveal X white cards from your hand, Sacrifice this creature",
                1,
                ManaColor::White,
            ),
            (
                "{1}, Reveal X green cards from your hand, Sacrifice this creature",
                1,
                ManaColor::Green,
            ),
        ];
        for (text, generic, color) in cases {
            assert_eq!(
                parse_oracle_cost(text),
                AbilityCost::Composite {
                    costs: vec![
                        AbilityCost::Mana {
                            cost: ManaCost::Cost {
                                shards: vec![],
                                generic,
                            },
                        },
                        AbilityCost::Reveal {
                            count: QuantityExpr::Ref {
                                qty: QuantityRef::Variable { name: "X".into() },
                            },
                            filter: Some(TargetFilter::Typed(
                                TypedFilter::card()
                                    .properties(vec![FilterProp::HasColor { color }]),
                            )),
                            shared_quality: None,
                        },
                        AbilityCost::Sacrifice(SacrificeCost::count(TargetFilter::SelfRef, 1)),
                    ],
                },
                "{text}"
            );
        }
    }

    /// CR 701.20a: a fixed-count typed reveal keeps its count of one and its
    /// type filter through the strict grammar.
    #[test]
    fn cost_reveal_typed_card_from_hand_keeps_fixed_count() {
        assert_eq!(
            parse_oracle_cost("Reveal a Dragon card from your hand"),
            AbilityCost::Reveal {
                count: QuantityExpr::Fixed { value: 1 },
                filter: Some(TargetFilter::Typed(
                    TypedFilter::default().subtype("Dragon".to_string())
                )),
                shared_quality: None,
            }
        );
    }

    /// CR 701.20a: Illuminated Folio's verbatim cost reveals two cards that
    /// must share a color; the clause is read on either side of "from your
    /// hand" and the untyped noun reveals any card.
    #[test]
    fn cost_reveal_cards_that_share_a_quality() {
        use crate::types::ability::SharedQuality;
        let expected = |quality| AbilityCost::Reveal {
            count: QuantityExpr::Fixed { value: 2 },
            filter: Some(TargetFilter::Typed(TypedFilter::card())),
            shared_quality: Some(quality),
        };
        assert_eq!(
            parse_oracle_cost("{1}, {T}, Reveal two cards from your hand that share a color"),
            AbilityCost::Composite {
                costs: vec![
                    AbilityCost::Mana {
                        cost: ManaCost::generic(1),
                    },
                    AbilityCost::Tap,
                    expected(SharedQuality::Color),
                ],
            }
        );
        assert_eq!(
            parse_oracle_cost("Reveal two cards that share a color from your hand"),
            expected(SharedQuality::Color)
        );
        assert_eq!(
            parse_oracle_cost("Reveal two cards from your hand that share a creature type"),
            expected(SharedQuality::CreatureType)
        );
    }

    /// CR 701.20a: a typed reveal keeps its type filter alongside the
    /// shared-quality constraint.
    #[test]
    fn cost_reveal_typed_cards_that_share_a_quality_keep_filter() {
        assert_eq!(
            parse_oracle_cost("Reveal three creature cards from your hand that share a card type"),
            AbilityCost::Reveal {
                count: QuantityExpr::Fixed { value: 3 },
                filter: Some(TargetFilter::Typed(TypedFilter::creature())),
                shared_quality: Some(crate::types::ability::SharedQuality::CardType),
            }
        );
    }

    /// A present shared-quality clause naming an unmodeled quality must stay a
    /// parse gap, never a reveal that ignores the restriction.
    #[test]
    fn cost_reveal_unsupported_shared_quality_is_unimplemented() {
        for text in [
            "Reveal two cards from your hand that share a supertype",
            "Reveal two cards that share a supertype from your hand",
        ] {
            assert!(
                matches!(parse_oracle_cost(text), AbilityCost::Unimplemented { .. }),
                "{text}: {:?}",
                parse_oracle_cost(text)
            );
        }
    }

    #[test]
    fn cost_reveal_black_card_from_hand() {
        assert_eq!(
            parse_oracle_cost("Reveal a black card in your hand"),
            AbilityCost::Reveal {
                count: QuantityExpr::Fixed { value: 1 },
                filter: Some(TargetFilter::Typed(TypedFilter::card().properties(vec![
                    FilterProp::HasColor {
                        color: crate::types::mana::ManaColor::Black
                    }
                ]))),
                shared_quality: None,
            }
        );
    }

    #[test]
    fn cost_exert_creature() {
        assert_eq!(parse_oracle_cost("Exert this creature"), AbilityCost::Exert);
    }

    #[test]
    fn cost_mill_a_card() {
        assert_eq!(
            parse_oracle_cost("Mill a card"),
            AbilityCost::Mill { count: 1 }
        );
    }

    #[test]
    fn cost_remove_counter_from_permanent_you_control() {
        match parse_oracle_cost("Remove a counter from a permanent you control") {
            AbilityCost::RemoveCounter {
                count,
                counter_type,
                target: Some(TargetFilter::Typed(filter)),
                selection,
            } => {
                assert_eq!(count, 1);
                assert_eq!(counter_type, CounterMatch::Any);
                assert_eq!(selection, CounterCostSelection::SingleObject);
                assert_eq!(filter.controller, Some(ControllerRef::You));
                assert!(
                    filter
                        .type_filters
                        .iter()
                        .any(|filter| matches!(filter, TypeFilter::Permanent)),
                    "expected permanent filter, got {:?}",
                    filter.type_filters
                );
            }
            other => panic!("Expected targeted RemoveCounter cost, got {:?}", other),
        }
    }

    #[test]
    fn cost_remove_x_counters_from_among_creatures_you_control() {
        match parse_oracle_cost("Remove X counters from among creatures you control") {
            AbilityCost::RemoveCounter {
                count,
                counter_type,
                target: Some(TargetFilter::Typed(filter)),
                selection,
            } => {
                assert_eq!(count, REMOVE_COUNTER_COST_X);
                assert_eq!(counter_type, CounterMatch::Any);
                assert_eq!(selection, CounterCostSelection::AmongObjects);
                assert_eq!(filter.controller, Some(ControllerRef::You));
                assert!(
                    filter
                        .type_filters
                        .iter()
                        .any(|filter| matches!(filter, TypeFilter::Creature)),
                    "expected creature filter, got {:?}",
                    filter.type_filters
                );
            }
            other => panic!("Expected from-among RemoveCounter cost, got {:?}", other),
        }
    }

    /// Regression: Tekuthal's activation cost is "{1}{U/P}{U/P}, Remove three counters from
    /// among other artifacts, creatures, and planeswalkers you control". The comma-separated
    /// type list is part of a single RemoveCounter cost, not three separate cost parts.
    /// Reverts to three Unimplemented parts (coverage gap) if split_cost_parts incorrectly
    /// breaks on the internal commas.
    #[test]
    fn cost_tekuthal_remove_three_counters_from_among_or_types() {
        match parse_oracle_cost(
            "{1}{U/P}{U/P}, Remove three counters from among other artifacts, creatures, and planeswalkers you control",
        ) {
            AbilityCost::Composite { costs } => {
                assert_eq!(costs.len(), 2, "expected mana + remove-counter, got {:?}", costs);
                assert!(matches!(costs[0], AbilityCost::Mana { .. }), "part 0 should be Mana");
                match &costs[1] {
                    AbilityCost::RemoveCounter { count, counter_type, target: Some(target), selection } => {
                        assert_eq!(*count, 3);
                        assert_eq!(*counter_type, CounterMatch::Any);
                        assert_eq!(*selection, CounterCostSelection::AmongObjects);
                        match target {
                            TargetFilter::Or { filters } => {
                                assert_eq!(filters.len(), 3, "expected 3 OR legs (artifact|creature|planeswalker), got {filters:?}");
                                let types: Vec<_> = filters.iter().filter_map(|f| {
                                    if let TargetFilter::Typed(t) = f { Some(t) } else { None }
                                }).collect();
                                assert_eq!(types.len(), 3, "all legs should be Typed filters");
                                for typed in &types {
                                    assert_eq!(typed.controller, Some(ControllerRef::You), "each leg needs 'you control'");
                                    assert!(typed.properties.contains(&FilterProp::Another), "each leg needs 'other'");
                                }
                                let all_types: Vec<TypeFilter> = types.iter().flat_map(|t| t.type_filters.iter().cloned()).collect();
                                assert!(all_types.iter().any(|t| matches!(t, TypeFilter::Artifact)));
                                assert!(all_types.iter().any(|t| matches!(t, TypeFilter::Creature)));
                                assert!(all_types.iter().any(|t| matches!(t, TypeFilter::Planeswalker)));
                            }
                            other => panic!("expected Or filter for 3-type cost, got {other:?}"),
                        }
                    }
                    other => panic!("expected RemoveCounter with target, got {other:?}"),
                }
            }
            other => panic!("expected Composite cost, got {:?}", other),
        }
    }

    #[test]
    fn cost_from_among_type_list_does_not_swallow_later_cost() {
        match parse_oracle_cost(
            "{1}, Remove three counters from among other artifacts, creatures, and planeswalkers you control, Sacrifice a creature",
        ) {
            AbilityCost::Composite { costs } => {
                assert_eq!(
                    costs.len(),
                    3,
                    "expected mana + remove-counter + sacrifice, got {costs:?}"
                );
                assert!(matches!(costs[0], AbilityCost::Mana { .. }));
                assert!(matches!(
                    costs[1],
                    AbilityCost::RemoveCounter {
                        target: Some(TargetFilter::Or { .. }),
                        selection: CounterCostSelection::AmongObjects,
                        ..
                    }
                ));
                match &costs[2] {
                    AbilityCost::Sacrifice(sacrifice) => {
                        assert_eq!(sacrifice.requirement.fixed_count(), Some(1));
                        match &sacrifice.target {
                            TargetFilter::Typed(filter) => assert!(
                                filter
                                    .type_filters
                                    .iter()
                                    .any(|filter| matches!(filter, TypeFilter::Creature)),
                                "expected creature sacrifice, got {filter:?}"
                            ),
                            other => panic!("expected typed creature sacrifice, got {other:?}"),
                        }
                    }
                    other => panic!("expected trailing Sacrifice cost, got {other:?}"),
                }
            }
            other => panic!("expected Composite cost, got {other:?}"),
        }
    }

    #[test]
    fn cost_remove_counter_from_self_stays_source_cost() {
        assert_eq!(
            parse_oracle_cost("Remove a +1/+1 counter from ~"),
            AbilityCost::RemoveCounter {
                count: 1,
                counter_type: CounterMatch::OfType(crate::types::counter::CounterType::Plus1Plus1),
                target: None,
                selection: CounterCostSelection::SingleObject,
            }
        );
    }

    #[test]
    fn cost_remove_any_number_of_storage_counters_from_self() {
        assert_eq!(
            parse_oracle_cost("Remove any number of storage counters from ~"),
            AbilityCost::RemoveCounter {
                count: REMOVE_COUNTER_COST_ANY_NUMBER,
                counter_type: CounterMatch::OfType(crate::types::counter::CounterType::Generic(
                    "storage".to_string()
                ),),
                target: None,
                selection: CounterCostSelection::SingleObject,
            }
        );
    }

    #[test]
    fn cost_remove_any_number_of_charge_counters_from_self() {
        assert_eq!(
            parse_oracle_cost("Remove any number of charge counters from ~"),
            AbilityCost::RemoveCounter {
                count: REMOVE_COUNTER_COST_ANY_NUMBER,
                counter_type: CounterMatch::OfType(crate::types::counter::CounterType::Generic(
                    "charge".to_string()
                ),),
                target: None,
                selection: CounterCostSelection::SingleObject,
            }
        );
    }

    #[test]
    fn cost_remove_any_number_of_counters_from_self() {
        assert_eq!(
            parse_oracle_cost("Remove any number of counters from ~"),
            AbilityCost::RemoveCounter {
                count: REMOVE_COUNTER_COST_ANY_NUMBER,
                counter_type: CounterMatch::Any,
                target: None,
                selection: CounterCostSelection::SingleObject,
            }
        );
    }

    /// CR 701.21a: the class's canonical printed line (Ior Ruin Expedition,
    /// verbatim Scryfall text). The predicate naming the class is a cost leg
    /// whose object phrase is the bare pronoun `it`
    /// (`\b(sacrifice|exile)\s+it\b` in the pre-colon cost clause), and the
    /// clause names its own source first ("… from this enchantment and sacrifice
    /// it"). The `RemoveCounter::target` leg stays the canonical `None`; only the
    /// sacrifice leg moves, from the unrestricted `Typed { type_filters: [] }`
    /// to the source.
    #[test]
    fn cost_remove_quest_counters_and_sacrifice_it() {
        let expected = AbilityCost::Composite {
            costs: vec![
                AbilityCost::RemoveCounter {
                    count: 3,
                    counter_type: CounterMatch::OfType(
                        crate::types::counter::CounterType::Generic("quest".to_string()),
                    ),
                    target: None,
                    selection: CounterCostSelection::SingleObject,
                },
                AbilityCost::Sacrifice(SacrificeCost::count(TargetFilter::SelfRef, 1)),
            ],
        };
        // The printed text and the `~`-normalized pipeline text lower identically.
        assert_eq!(
            parse_oracle_cost("Remove three quest counters from this enchantment and sacrifice it"),
            expected
        );
        assert_eq!(
            parse_oracle_cost("Remove three quest counters from ~ and sacrifice it"),
            expected
        );
    }

    #[test]
    fn cost_cohort_tap_prefix() {
        assert_eq!(parse_oracle_cost("Cohort — {T}"), AbilityCost::Tap,);
    }

    #[test]
    fn cost_boast_mana_prefix() {
        match parse_oracle_cost("Boast — {1}{W}") {
            AbilityCost::Mana { cost } => {
                assert_eq!(
                    cost,
                    ManaCost::Cost {
                        generic: 1,
                        shards: vec![ManaCostShard::White]
                    }
                );
            }
            other => panic!("Expected Mana, got {:?}", other),
        }
    }

    #[test]
    fn cost_composite_tap_blight() {
        match parse_oracle_cost("{1}{R}, {T}, Blight 1") {
            AbilityCost::Composite { costs } => {
                assert_eq!(costs.len(), 3);
                assert!(matches!(costs[0], AbilityCost::Mana { .. }));
                assert_eq!(costs[1], AbilityCost::Tap);
                assert_eq!(
                    costs[2],
                    AbilityCost::Blight {
                        count: BlightCount::Fixed(1)
                    }
                );
            }
            other => panic!("Expected Composite, got {:?}", other),
        }
    }

    /// CR 118.3: Mirrodin Shard cycle — "{3}, {T} or {R}, {T}" produces
    /// OneOf([Composite([Mana(3), Tap]), Composite([Mana(R), Tap])]).
    /// The " or " splits the entire cost into two alternatives.
    #[test]
    fn cost_tap_or_mana_granite_shard() {
        match parse_oracle_cost("{3}, {T} or {R}, {T}") {
            AbilityCost::OneOf { costs } => {
                assert_eq!(costs.len(), 2, "expected 2 alternatives, got {:?}", costs);
                // Left alternative: {3}, {T}
                match &costs[0] {
                    AbilityCost::Composite { costs: left } => {
                        assert_eq!(left.len(), 2);
                        assert!(matches!(&left[0], AbilityCost::Mana { .. }));
                        assert_eq!(left[1], AbilityCost::Tap);
                    }
                    other => panic!("Expected Composite for left alt, got {:?}", other),
                }
                // Right alternative: {R}, {T}
                match &costs[1] {
                    AbilityCost::Composite { costs: right } => {
                        assert_eq!(right.len(), 2);
                        assert!(matches!(&right[0], AbilityCost::Mana { .. }));
                        assert_eq!(right[1], AbilityCost::Tap);
                    }
                    other => panic!("Expected Composite for right alt, got {:?}", other),
                }
            }
            other => panic!("Expected OneOf, got {:?}", other),
        }
    }

    /// Crystal Shard uses blue: "{3}, {T} or {U}, {T}".
    #[test]
    fn cost_tap_or_mana_crystal_shard() {
        match parse_oracle_cost("{3}, {T} or {U}, {T}") {
            AbilityCost::OneOf { costs } => {
                assert_eq!(costs.len(), 2);
                // Left: {3}, {T}
                assert!(matches!(&costs[0], AbilityCost::Composite { .. }));
                // Right: {U}, {T}
                assert!(matches!(&costs[1], AbilityCost::Composite { .. }));
            }
            other => panic!("Expected OneOf, got {:?}", other),
        }
    }

    /// Standalone "{T} or {G}" — two single-cost alternatives.
    #[test]
    fn cost_tap_or_mana_standalone() {
        match parse_oracle_cost("{T} or {G}") {
            AbilityCost::OneOf { costs } => {
                assert_eq!(costs.len(), 2);
                assert_eq!(costs[0], AbilityCost::Tap);
                assert!(matches!(&costs[1], AbilityCost::Mana { .. }));
            }
            other => panic!("Expected OneOf, got {:?}", other),
        }
    }

    /// CR 118.12a: Bloodthorn Flail — "Pay {3} or discard a card".
    #[test]
    fn cost_pay_mana_or_discard_card() {
        match parse_oracle_cost("Pay {3} or discard a card") {
            AbilityCost::OneOf { costs } => {
                assert_eq!(costs.len(), 2);
                assert!(matches!(
                    &costs[0],
                    AbilityCost::Mana {
                        cost: ManaCost::Cost { generic: 3, .. }
                    }
                ));
                assert!(matches!(
                    &costs[1],
                    AbilityCost::Discard {
                        count: QuantityExpr::Fixed { value: 1 },
                        self_scope: DiscardSelfScope::FromHand,
                        ..
                    }
                ));
            }
            other => panic!("Expected OneOf, got {:?}", other),
        }
    }

    /// CR 602.2b + CR 601.2f: the conditional flat form "costs {N} less to activate if
    /// [condition]" parses to a `CostReduction` with `count = Fixed(1)` and a
    /// `condition` gate (Esquire of the King, Razorlash Transmogrant, …) — the
    /// previously-dropped `Effect:this` clause.
    #[test]
    fn cost_reduction_conditional_flat_form_carries_condition() {
        let def = try_parse_cost_reduction(
            "this ability costs {2} less to activate if you control a legendary creature",
        )
        .expect("conditional cost reduction should parse");
        assert_eq!(def.amount_per, 2);
        assert_eq!(def.count, QuantityExpr::Fixed { value: 1 });
        assert!(
            def.condition.is_some(),
            "the 'if [condition]' gate must be captured, got {:?}",
            def.condition
        );

        // "if you're <something the condition parser doesn't model>" must NOT
        // silently mis-parse: an unrecognized condition yields no reduction
        // (stays a loud gap) rather than an unconditional one.
        assert!(
            try_parse_cost_reduction(
                "this ability costs {2} less to activate if the moon is gibbous"
            )
            .is_none(),
            "unparseable condition must not produce an (unconditional) reduction"
        );
    }

    #[test]
    fn cost_reduction_conditional_opponent_nonbasic_lands() {
        let reduction = try_parse_cost_reduction(
            "this ability costs {4} less to activate if an opponent controls four or more nonbasic lands",
        )
        .expect("opponent nonbasic land gate should parse");
        assert_eq!(reduction.amount_per, 4);
        assert_eq!(reduction.count, QuantityExpr::Fixed { value: 1 });
        // CR 109.4 + CR 109.5: one single opponent must control the four lands.
        assert_eq!(
            reduction.condition,
            Some(ParsedCondition::QuantityComparison {
                lhs: QuantityExpr::Ref {
                    qty: QuantityRef::PlayerCount {
                        filter: PlayerFilter::ControlsCount {
                            relation: PlayerRelation::Opponent,
                            filter: TargetFilter::Typed(TypedFilter::land().properties(vec![
                                FilterProp::NotSupertype {
                                    value: Supertype::Basic,
                                },
                            ])),
                            comparator: Comparator::GE,
                            count: Box::new(QuantityExpr::Fixed { value: 4 }),
                        },
                    },
                },
                comparator: Comparator::GE,
                rhs: QuantityExpr::Fixed { value: 1 },
            })
        );
    }

    /// Regression: the "for each" scaling form is unchanged and carries no
    /// condition.
    #[test]
    fn cost_reduction_for_each_form_unconditional() {
        let def = try_parse_cost_reduction(
            "this ability costs {1} less to activate for each artifact you control",
        )
        .expect("for-each cost reduction should still parse");
        assert_eq!(def.amount_per, 1);
        assert_eq!(def.condition, None, "for-each form is unconditional");
        assert!(
            !matches!(def.count, QuantityExpr::Fixed { .. }),
            "for-each count is a dynamic ref, not Fixed"
        );
    }

    /// CR 305.6 + CR 601.2f: domain-scaled cost reduction — "costs {N} less to
    /// activate/cast for each basic land type among lands you control" — must
    /// resolve to the `BasicLandTypeCount` (domain) quantity. Covers Jodah's
    /// Codex / Wandering Treefolk / Radha's Firebrand (activate) and Scion of
    /// Draco (cast). Regression for the previously-dropped `for each` domain arm.
    #[test]
    fn cost_reduction_for_each_basic_land_type_is_domain() {
        use crate::types::ability::{ControllerRef, QuantityRef};

        // Activated-ability form (Jodah's Codex, Wandering Treefolk).
        let activate = try_parse_cost_reduction(
            "this ability costs {1} less to activate for each basic land type among lands you control",
        )
        .expect("domain cost reduction (activate) should parse");
        assert_eq!(activate.amount_per, 1);
        assert_eq!(activate.condition, None);
        assert_eq!(
            activate.count,
            QuantityExpr::Ref {
                qty: QuantityRef::BasicLandTypeCount {
                    controller: ControllerRef::You,
                },
            },
        );

        // Spell form (Scion of Draco).
        let cast = try_parse_cost_reduction(
            "this spell costs {2} less to cast for each basic land type among lands you control",
        )
        .expect("domain cost reduction (cast) should parse");
        assert_eq!(cast.amount_per, 2);
        assert_eq!(
            cast.count,
            QuantityExpr::Ref {
                qty: QuantityRef::BasicLandTypeCount {
                    controller: ControllerRef::You,
                },
            },
        );
    }

    /// CR 105.1 + CR 601.2f + CR 115.1: Dragonfire Blade — equip cost scales
    /// with the number of colors on the creature chosen as the equip target.
    #[test]
    fn cost_reduction_for_each_color_of_creature_it_targets() {
        use crate::types::ability::{QuantityExpr, QuantityRef};

        let reduction = try_parse_cost_reduction(
            "this ability costs {1} less to activate for each color of the creature it targets",
        )
        .expect("Dragonfire Blade equip discount should parse");
        assert_eq!(reduction.amount_per, 1);
        assert_eq!(reduction.condition, None);
        assert_eq!(
            reduction.count,
            QuantityExpr::Ref {
                qty: QuantityRef::ObjectColorCount {
                    scope: crate::types::ability::ObjectScope::Target,
                },
            },
        );
    }

    /// CR 601.2f + CR 122.1: Deepwood Denizen — the rider counts +1/+1
    /// counters summed over the controlled creature population.
    #[test]
    fn cost_reduction_for_each_counter_on_a_controlled_population() {
        use crate::types::ability::{
            ControllerRef, QuantityExpr, QuantityRef, TargetFilter, TypedFilter,
        };
        use crate::types::counter::CounterType;
        use crate::types::statics::CostModifyMode;

        let reduction = try_parse_cost_reduction(
            "This ability costs {1} less to activate for each +1/+1 counter on creatures you control.",
        )
        .expect("Deepwood Denizen discount should parse");
        assert_eq!(reduction.mode, CostModifyMode::Reduce);
        assert_eq!(reduction.amount_per, 1);
        assert_eq!(reduction.condition, None);
        assert_eq!(
            reduction.count,
            QuantityExpr::Ref {
                qty: QuantityRef::CountersOnObjects {
                    counter_type: Some(CounterType::Plus1Plus1),
                    filter: TargetFilter::Typed(
                        TypedFilter::creature().controller(ControllerRef::You)
                    ),
                },
            },
        );
        // An unanchored population is declined: no cost reduction is produced.
        assert!(
            try_parse_cost_reduction(
                "This ability costs {1} less to activate for each +1/+1 counter on creatures.",
            )
            .is_none(),
            "an unanchored population must not produce a cost reduction"
        );
    }

    /// CR 601.2c + CR 602.2b: Warrior's Blades — the equip discount counts the
    /// +1/+1 counters on the creature the ability targets (Dragonfire Blade's
    /// counter-kind sibling).
    #[test]
    fn cost_reduction_for_each_counter_on_creature_it_targets() {
        use crate::types::ability::{ObjectScope, QuantityExpr, QuantityRef};
        use crate::types::counter::CounterType;

        let reduction = try_parse_cost_reduction(
            "this ability costs {1} less to activate for each +1/+1 counter on the creature it targets",
        )
        .expect("Warrior's Blades equip discount should parse");
        assert_eq!(reduction.amount_per, 1);
        assert_eq!(reduction.condition, None);
        assert_eq!(
            reduction.count,
            QuantityExpr::Ref {
                qty: QuantityRef::CountersOn {
                    scope: ObjectScope::Target,
                    counter_type: Some(CounterType::Plus1Plus1),
                },
            },
        );
    }

    /// CR 122.1 + CR 601.2f: the activated-ability cost-modification rider
    /// never reads a counter-kind census it cannot bind — the pronoun census,
    /// the "different" and "of the kinds of" forms — as a type phrase: no
    /// reduction is produced, so the sentence stays an explicit gap. The
    /// census over a named population still reads.
    #[test]
    fn cost_reduction_declines_an_unbound_counter_kind_census() {
        use crate::types::ability::{ControllerRef, TargetFilter, TypedFilter};

        let population = try_parse_cost_reduction(
            "This ability costs {1} less to activate for each kind of counter among creatures \
             you control.",
        )
        .expect("reach guard: the population census reads on this route");
        assert_eq!(
            population.count,
            QuantityExpr::Ref {
                qty: QuantityRef::DistinctCounterKindsAmong {
                    filter: TargetFilter::Typed(
                        TypedFilter::creature().controller(ControllerRef::You)
                    ),
                },
            },
        );
        for text in [
            "This ability costs {1} less to activate for each kind of counter on it.",
            "This ability costs {1} less to activate for each kind of counter on them.",
            "This ability costs {1} more to activate for each kind of counter on it.",
            "This ability costs {1} less to activate for each different kind of counter on it.",
            "This ability costs {1} less to activate for each of the kinds of counters on it.",
        ] {
            assert_eq!(try_parse_cost_reduction(text), None, "{text:?}");
        }
    }

    /// #3223: the self cost-reduction *head* recognizer matches both the bare
    /// sentence and a sentence carrying a trailing "if [condition]" tail; it
    /// rejects unrelated effect sentences. Drives the upstream
    /// `strip_suffix_conditional` decline that keeps the whole sentence intact.
    #[test]
    fn is_self_cost_reduction_prefix_matches_head_and_full_sentence() {
        assert!(is_self_cost_reduction_prefix(
            "this ability costs {2} less to activate"
        ));
        assert!(is_self_cost_reduction_prefix(
            "this ability costs {2} less to activate if you control a legendary creature"
        ));

        // Scoped to the activated-ability form only. The spell form ("this spell
        // costs {N} less to cast") is parsed through a different path and must
        // NOT be suppressed here (would strand its condition — Lashwhip Predator).
        assert!(!is_self_cost_reduction_prefix(
            "this spell costs {1} less to cast"
        ));
        assert!(!is_self_cost_reduction_prefix(
            "this spell costs {2} less to cast if your opponents control three or more creatures"
        ));

        assert!(!is_self_cost_reduction_prefix("this ability gains haste"));
        assert!(!is_self_cost_reduction_prefix(
            "creatures you control get +1/+1"
        ));
        assert!(!is_self_cost_reduction_prefix("draw a card"));

        // CR 601.2f Raise: "more to activate" is the same self-referential class
        // (Loreseeker's Stone) — keep the sentence intact for the directional parser.
        assert!(is_self_cost_reduction_prefix(
            "this ability costs {1} more to activate for each card in your hand"
        ));
    }

    /// CR 601.2f + CR 602.2b: Loreseeker's Stone class — "costs {1} more to
    /// activate for each card in your hand" parses as Raise × HandSize/zone
    /// card count, not an Unimplemented gap.
    #[test]
    fn cost_increase_for_each_card_in_hand() {
        use crate::types::ability::{QuantityRef, ZoneRef};
        use crate::types::statics::CostModifyMode;

        let reduction = try_parse_cost_reduction(
            "this ability costs {1} more to activate for each card in your hand",
        )
        .expect("hand-size cost increase should parse");
        assert_eq!(reduction.mode, CostModifyMode::Raise);
        assert_eq!(reduction.amount_per, 1);
        assert_eq!(reduction.condition, None);
        match &reduction.count {
            QuantityExpr::Ref {
                qty:
                    QuantityRef::ZoneCardCount {
                        zone: ZoneRef::Hand,
                        ..
                    },
            }
            | QuantityExpr::Ref {
                qty: QuantityRef::HandSize { .. },
            } => {}
            other => panic!("expected hand-size count, got {other:?}"),
        }
    }

    /// CR 601.2f Raise: the spell-form verb follows the same directional
    /// cost-modification grammar as the activated-ability form.
    #[test]
    fn cost_increase_spell_variant_for_each_card_in_hand() {
        use crate::types::ability::{QuantityRef, ZoneRef};
        use crate::types::statics::CostModifyMode;

        let reduction = try_parse_cost_reduction(
            "this spell costs {1} more to cast for each card in your hand",
        )
        .expect("spell-form hand-size cost increase should parse");
        assert_eq!(reduction.mode, CostModifyMode::Raise);
        assert_eq!(reduction.amount_per, 1);
        assert_eq!(reduction.condition, None);
        match &reduction.count {
            QuantityExpr::Ref {
                qty:
                    QuantityRef::ZoneCardCount {
                        zone: ZoneRef::Hand,
                        ..
                    },
            }
            | QuantityExpr::Ref {
                qty: QuantityRef::HandSize { .. },
            } => {}
            other => panic!("expected hand-size count, got {other:?}"),
        }
    }

    /// CR 107.3c: The dynamic-{X} head still routes through the self
    /// cost-reduction prefix recognizer so the upstream suffix splitter keeps
    /// the whole "..., where X is ..." sentence intact (it must reach
    /// `try_parse_cost_reduction`). Verifies the assumption that no change to
    /// `is_self_cost_reduction_prefix` is needed.
    #[test]
    fn is_self_cost_reduction_prefix_matches_dynamic_x_head() {
        assert!(is_self_cost_reduction_prefix(
            "this ability costs {x} less to activate, where x is the number of differently named lands you control"
        ));
        assert!(is_self_cost_reduction_prefix(
            "this ability costs {x} less to activate, where x is this creature's power"
        ));
    }

    /// CR 107.3c: Survey Mechan — "{X} less to activate, where X is the number
    /// of differently named lands you control" maps to a dynamic count
    /// (`amount_per: 1`, `count = Ref(ObjectCountDistinct[Name])`), not a
    /// player-chosen X. Discriminating: a revert (no {X} arm) returns `None`,
    /// flipping the `expect`.
    #[test]
    fn cost_reduction_dynamic_x_differently_named_lands() {
        let reduction = try_parse_cost_reduction(
            "this ability costs {x} less to activate, where x is the number of differently named lands you control",
        )
        .expect("dynamic-X cost reduction should parse");
        assert_eq!(reduction.amount_per, 1);
        assert_eq!(reduction.condition, None);
        match &reduction.count {
            QuantityExpr::Ref {
                qty: QuantityRef::ObjectCountDistinct { qualities, filter },
            } => {
                assert_eq!(qualities.as_slice(), [SharedQuality::Name]);
                assert!(
                    matches!(
                        filter,
                        TargetFilter::Typed(TypedFilter {
                            controller: Some(ControllerRef::You),
                            ..
                        })
                    ),
                    "expected lands you control, got {filter:?}"
                );
            }
            other => panic!("Expected ObjectCountDistinct[Name], got {other:?}"),
        }
    }

    /// CR 107.3c: The Dominion Bracelet (granted ability) — "{X} less to
    /// activate, where X is this creature's power" maps to `Power { scope:
    /// Source }`. Confirms the arm covers the whole `parse_quantity_ref`
    /// vocabulary, not just object counts.
    #[test]
    fn cost_reduction_dynamic_x_this_creatures_power() {
        let reduction = try_parse_cost_reduction(
            "this ability costs {x} less to activate, where x is this creature's power",
        )
        .expect("dynamic-X power cost reduction should parse");
        assert_eq!(reduction.amount_per, 1);
        assert_eq!(reduction.condition, None);
        assert!(
            matches!(
                reduction.count,
                QuantityExpr::Ref {
                    qty: QuantityRef::Power {
                        scope: ObjectScope::Source,
                        ..
                    }
                }
            ),
            "expected Power(Source), got {:?}",
            reduction.count
        );
    }

    /// Honesty: an unrecognized where-X phrase stays an honest gap (`None`),
    /// never a misparse. Discriminating against an "always Some" arm.
    #[test]
    fn cost_reduction_dynamic_x_unrecognized_returns_none() {
        assert!(try_parse_cost_reduction(
            "this ability costs {x} less to activate, where x is the florble"
        )
        .is_none());
    }

    /// The dynamic-X arm also accepts the "less to cast" verb (spell form),
    /// covering both activation and cast cost-reduction families.
    #[test]
    fn cost_reduction_dynamic_x_spell_verb() {
        let reduction = try_parse_cost_reduction(
            "this spell costs {x} less to cast, where x is the number of differently named lands you control",
        )
        .expect("dynamic-X spell cost reduction should parse");
        assert_eq!(reduction.amount_per, 1);
        assert!(matches!(
            reduction.count,
            QuantityExpr::Ref {
                qty: QuantityRef::ObjectCountDistinct { .. }
            }
        ));
    }

    /// CR 608.2h: the bare "the amount of damage dealt" dynamic-X
    /// phrase (no qualifier) binds to `QuantityRef::EventContextAmount`
    /// through the static dynamic-X path (`parse_dynamic_x_clause`), the same
    /// as it does through the where-X effect-quantity path used by Kotis, the
    /// Fangkeeper. Positive control for the rejection tests below: proves the
    /// unqualified phrase still parses once the entry point requires full
    /// consumption.
    #[test]
    fn cost_reduction_dynamic_x_damage_dealt_bare_binds_event_context_amount() {
        let reduction = try_parse_cost_reduction(
            "this ability costs {x} less to activate, where x is the amount of damage dealt",
        )
        .expect("bare damage-dealt dynamic-X cost reduction should parse");
        assert_eq!(reduction.amount_per, 1);
        assert!(matches!(
            reduction.count,
            QuantityExpr::Ref {
                qty: QuantityRef::EventContextAmount
            }
        ));
    }

    /// Regression for the false-green the maintainer flagged on PR #7969:
    /// `parse_dynamic_x_clause` used to call the non-complete
    /// `parse_quantity_ref` and unconditionally discard its remainder, so a
    /// qualified phrase like "the amount of damage dealt this way" would
    /// match only the bare "damage dealt" prefix and silently lose the
    /// "this way" qualifier, misreading it as `EventContextAmount` instead of
    /// the distinct `PreviousEffectAmount` meaning "this way" carries (or
    /// staying an honest unsupported gap, since no arm spans the full
    /// qualified phrase here). The entry point now requires full consumption
    /// via `parse_quantity_ref_complete`, so this must be an honest `None`
    /// gap, never a misparse.
    #[test]
    fn cost_reduction_dynamic_x_damage_dealt_this_way_stays_unsupported() {
        assert!(
            try_parse_cost_reduction(
                "this ability costs {x} less to activate, where x is the amount of damage dealt this way",
            )
            .is_none(),
            "qualified \"this way\" continuation must not truncate to EventContextAmount"
        );
    }

    /// Sibling of the "this way" regression above: a "to <object>" qualifier
    /// after "damage dealt" must not be dropped either.
    #[test]
    fn cost_reduction_dynamic_x_damage_dealt_to_continuation_stays_unsupported() {
        assert!(
            try_parse_cost_reduction(
                "this ability costs {x} less to activate, where x is the amount of damage dealt to that player",
            )
            .is_none(),
            "qualified \"to\" continuation must not truncate to EventContextAmount"
        );
    }

    /// Sibling of the "this way" regression above: a "by <object>" qualifier
    /// after "damage dealt" must not be dropped either.
    #[test]
    fn cost_reduction_dynamic_x_damage_dealt_by_continuation_stays_unsupported() {
        assert!(
            try_parse_cost_reduction(
                "this ability costs {x} less to activate, where x is the amount of damage dealt by that creature",
            )
            .is_none(),
            "qualified \"by\" continuation must not truncate to EventContextAmount"
        );
    }

    fn opponent_gains(value: i32) -> AbilityCost {
        AbilityCost::EffectCost {
            effect: Box::new(crate::types::ability::Effect::GainLife {
                amount: QuantityExpr::Fixed { value },
                player: TargetFilter::Typed(
                    TypedFilter::default().controller(ControllerRef::Opponent),
                ),
            }),
        }
    }

    /// CR 118.3 + CR 119.3 + CR 115.10a: "have an opponent gain N life" is an
    /// effect-as-cost with a payer-chosen opponent recipient (Invigorate).
    #[test]
    fn have_an_opponent_gain_life_cost_parses_to_recipient_effect_cost() {
        for text in [
            "have an opponent gain 3 life",
            "Have an opponent gain 3 life.",
            "have an opponent gains 3 life",
            "have an opponent gain three life",
        ] {
            assert_eq!(parse_oracle_cost(text), opponent_gains(3), "{text}");
        }
    }

    /// CR 118.3 + CR 119.3 + CR 102.3: "have each other player gain N life" is an
    /// effect-as-cost reaching every player but the payer (Reverent Silence,
    /// Skyshroud Cutter), teammates included.
    #[test]
    fn have_each_other_player_gain_life_cost_parses_to_each_recipient_cost() {
        let expected = AbilityCost::EffectCost {
            effect: Box::new(crate::types::ability::Effect::GainLife {
                amount: QuantityExpr::Fixed { value: 6 },
                player: TargetFilter::PlayerMatching {
                    player: Box::new(PlayerFilter::AllExcept {
                        exclude: Box::new(PlayerFilter::Controller),
                        relation: PlayerRelation::All,
                    }),
                },
            }),
        };
        for text in [
            "have each other player gain 6 life",
            "Have each other player gain 6 life.",
            "have each other player gain six life",
        ] {
            assert_eq!(parse_oracle_cost(text), expected, "{text}");
        }
        match expected.player_recipient_cost() {
            Some(crate::types::ability::PlayerRecipientCost::GainLife {
                amount,
                selection,
                ..
            }) => {
                assert_eq!(amount, &QuantityExpr::Fixed { value: 6 });
                assert_eq!(
                    selection,
                    crate::types::ability::CostRecipientSelection::Each
                );
            }
            None => panic!("expected recipient cost, got {expected:?}"),
        }
    }

    /// CR 113.6m + CR 118.3: Daniels, Temporal Agent's explicit-origin
    /// self-to-library cost is a strict failure (the effect AST has no origin),
    /// while Timestream Navigator's battlefield form still parses to the
    /// effect cost the shared `is_self_library_position_cost` predicate admits.
    #[test]
    fn self_library_cost_with_origin_is_strict_failure() {
        let daniels = parse_oracle_cost(
            "{2}, Put this card from your graveyard on the bottom of your library",
        );
        let AbilityCost::Composite { costs } = &daniels else {
            panic!("expected composite cost, got {daniels:?}");
        };
        assert!(
            costs
                .iter()
                .any(|c| matches!(c, AbilityCost::Unimplemented { .. })),
            "explicit-origin self library leg must be Unimplemented: {daniels:?}"
        );

        let navigator = parse_oracle_cost(
            "{2}{U}{U}, {T}, Put this creature on the bottom of its owner's library",
        );
        let AbilityCost::Composite { costs } = &navigator else {
            panic!("expected composite cost, got {navigator:?}");
        };
        let leg = costs
            .iter()
            .find(|c| matches!(c, AbilityCost::EffectCost { .. }))
            .unwrap_or_else(|| panic!("expected an EffectCost leg: {navigator:?}"));
        let AbilityCost::EffectCost { effect } = leg else {
            unreachable!()
        };
        assert_eq!(
            effect.as_ref(),
            &crate::types::ability::Effect::PutAtLibraryPosition {
                target: TargetFilter::SelfRef,
                count: QuantityExpr::Fixed { value: 1 },
                position: crate::types::ability::LibraryPosition::Bottom,
                arranger: None,
            }
        );
        assert!(leg.is_self_library_position_cost());
    }

    /// Only the chosen-opponent gain shape is a recipient cost. The positive
    /// case is the reach-guard for every negative in this test.
    #[test]
    fn player_recipient_cost_recognizes_only_chosen_opponent_gain() {
        let cost = parse_oracle_cost("have an opponent gain 3 life");
        match cost.player_recipient_cost() {
            Some(crate::types::ability::PlayerRecipientCost::GainLife {
                amount,
                recipient,
                selection,
            }) => {
                assert_eq!(
                    selection,
                    crate::types::ability::CostRecipientSelection::ChosenOne
                );
                assert_eq!(amount, &QuantityExpr::Fixed { value: 3 });
                assert_eq!(
                    recipient,
                    &TargetFilter::Typed(
                        TypedFilter::default().controller(ControllerRef::Opponent)
                    )
                );
            }
            None => panic!("expected recipient cost, got {cost:?}"),
        }
        // Unchanged: other payers keep refusing this shape.
        assert!(!cost.supports_effect_cost_payment());
        assert!(!cost.payability_verdict_is_resource_based());

        // CR 115.1: a targeted recipient is not the payer's choice; each-opponent is
        // not a single recipient. Both are refused rather than colliding.
        for text in [
            "have target opponent gain 3 life",
            "have each opponent gain 3 life",
        ] {
            let parsed = parse_oracle_cost(text);
            assert!(
                matches!(parsed, AbilityCost::Unimplemented { .. }),
                "{text} must stay unimplemented, got {parsed:?}"
            );
            assert_eq!(parsed.player_recipient_cost(), None, "{text}");
        }

        // Other effect-costs and life costs are not recipient costs.
        assert_eq!(
            parse_oracle_cost("reveal your hand").player_recipient_cost(),
            None
        );
        let self_counter = AbilityCost::EffectCost {
            effect: Box::new(crate::types::ability::Effect::PutCounter {
                counter_type: crate::types::counter::CounterType::Plus1Plus1,
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::SelfRef,
            }),
        };
        assert_eq!(self_counter.player_recipient_cost(), None);
        let you_gain = AbilityCost::EffectCost {
            effect: Box::new(crate::types::ability::Effect::GainLife {
                amount: QuantityExpr::Fixed { value: 3 },
                player: TargetFilter::Controller,
            }),
        };
        assert_eq!(you_gain.player_recipient_cost(), None);
        assert_eq!(
            parse_oracle_cost("Pay 3 life").player_recipient_cost(),
            None
        );
    }
    fn chosen_discard(filter: Option<TargetFilter>) -> AbilityCost {
        AbilityCost::Discard {
            count: QuantityExpr::Fixed { value: 1 },
            filter,
            selection: crate::types::ability::CardSelectionMode::Chosen,
            self_scope: DiscardSelfScope::FromHand,
        }
    }

    fn typed_card(subtype_or_type: TypeFilter) -> TargetFilter {
        TargetFilter::Typed(TypedFilter {
            type_filters: vec![subtype_or_type],
            controller: None,
            properties: vec![],
        })
    }

    /// CR 601.2b + CR 701.9a: "discard an Island card and another card" is two
    /// chosen hand-discard legs (Foil). The bare continuation is an untyped card.
    #[test]
    fn discard_cost_bare_another_card_continuation_is_a_second_discard_leg() {
        assert_eq!(
            parse_oracle_cost("discard an Island card and another card"),
            AbilityCost::Composite {
                costs: vec![
                    chosen_discard(Some(typed_card(TypeFilter::Subtype("Island".to_string())))),
                    chosen_discard(None),
                ]
            }
        );
        // Typed siblings and article variants of the same grammar.
        assert_eq!(
            parse_oracle_cost("Discard a creature card and another creature card"),
            AbilityCost::Composite {
                costs: vec![
                    chosen_discard(Some(typed_card(TypeFilter::Creature))),
                    chosen_discard(Some(typed_card(TypeFilter::Creature))),
                ]
            }
        );
        assert_eq!(
            parse_oracle_cost("discard an Island card and a card"),
            AbilityCost::Composite {
                costs: vec![
                    chosen_discard(Some(typed_card(TypeFilter::Subtype("Island".to_string())))),
                    chosen_discard(None),
                ]
            }
        );
        // Three legs: every continuation keeps converting.
        let three = parse_oracle_cost("discard an Island card and another card and a Swamp card");
        assert!(matches!(&three, AbilityCost::Composite { costs } if costs.len() == 3));
        assert!(!three.contains_unimplemented());
    }

    /// Hostile continuations stay an honest `Unimplemented` leg (never a swallowed
    /// or re-scoped half-cost). Each is paired with the positive parse above as
    /// its reach guard.
    #[test]
    fn discard_cost_hostile_continuations_stay_unimplemented() {
        // Reach guard: the same shape with a well-formed continuation converts.
        assert!(
            !parse_oracle_cost("discard an Island card and another card").contains_unimplemented()
        );
        for text in [
            // Noun lacks `card`.
            "discard an Island card and another creature",
            // Trailing rider after the noun.
            "discard an Island card and another card you control",
            "discard an Island card and another card at random",
            // Plural / counted continuation.
            "discard an Island card and two other cards",
            "discard an Island card and two cards",
            // Not article-led.
            "discard an Island card and card",
        ] {
            let cost = parse_oracle_cost(text);
            assert!(
                matches!(&cost, AbilityCost::Composite { costs }
                    if costs.len() == 2 && matches!(costs[1], AbilityCost::Unimplemented { .. })),
                "{text:?} must keep an Unimplemented second leg, got {cost:?}"
            );
        }
        // A bare `another card` after a non-discard leg is never a discard.
        let after_life = parse_oracle_cost("pay 1 life and another card");
        assert!(
            matches!(&after_life, AbilityCost::Composite { costs }
                if matches!(costs[1], AbilityCost::Unimplemented { .. })),
            "got {after_life:?}"
        );
    }

    /// Name-comma "Grandeur" costs (Baru, Skoa, ...) split at the comma in the
    /// card name; the trailing name fragment is not an article-led card
    /// continuation and must parse exactly as before.
    #[test]
    fn discard_cost_name_comma_grandeur_fragments_are_unchanged() {
        for (text, fragment) in [
            (
                "Discard another card named Baru, Fist of Krosa",
                "Fist of Krosa",
            ),
            (
                "Discard another card named Korlash, Heir to Blackblade",
                "Heir to Blackblade",
            ),
            (
                "Discard another card named Linessa, Zephyr Mage",
                "Zephyr Mage",
            ),
            (
                "Discard another card named Oriss, Samite Guardian",
                "Samite Guardian",
            ),
            ("Discard another card named Page, Loose Leaf", "Loose Leaf"),
        ] {
            let cost = parse_oracle_cost(text);
            let AbilityCost::Composite { costs } = &cost else {
                panic!("{text:?} must stay composite, got {cost:?}");
            };
            assert_eq!(costs.len(), 2, "{text:?}");
            assert!(matches!(costs[0], AbilityCost::Discard { .. }), "{text:?}");
            assert!(
                matches!(&costs[1], AbilityCost::Unimplemented { description } if description == fragment),
                "{text:?} fragment must stay Unimplemented, got {:?}",
                costs[1]
            );
        }
        let skoa = parse_oracle_cost(
            "Discard another card named Skoa, Embermage, Sacrifice two Mountains",
        );
        assert!(
            matches!(&skoa, AbilityCost::Composite { costs } if costs.len() == 3
                && matches!(&costs[1], AbilityCost::Unimplemented { description } if description == "Embermage")),
            "got {skoa:?}"
        );
    }

    /// Regression: the sacrifice / exile continuations still rehydrate.
    #[test]
    fn discard_continuation_does_not_disturb_other_verb_continuations() {
        let sac =
            parse_oracle_cost("Sacrifice a green creature, a white creature, and a blue creature");
        assert!(matches!(&sac, AbilityCost::Composite { costs } if costs.len() == 3));
        assert!(!sac.contains_unimplemented());
        let fow = parse_oracle_cost("pay 1 life and exile a blue card from your hand");
        assert!(matches!(&fow, AbilityCost::Composite { costs } if costs.len() == 2));
        assert!(!fow.contains_unimplemented());
    }

    #[test]
    fn qualified_reveal_cost_is_rejected_without_dropping_condition() {
        let cost = parse_oracle_cost("Reveal a black card in your hand if you control an artifact");
        assert!(!matches!(cost, AbilityCost::Reveal { .. }));

        let valid = parse_oracle_cost("Reveal a blue card in your hand.");
        assert!(matches!(
            valid,
            AbilityCost::Reveal {
                count: QuantityExpr::Fixed { value: 1 },
                filter: Some(_),
                shared_quality: None,
            }
        ));
    }

    #[test]
    fn incomplete_return_to_hand_cost_filter_is_rejected() {
        // Production strips the leading "return " before this helper runs.
        assert!(try_parse_return_to_hand_cost(
            "two creatures you control with different names to their owners' hands"
        )
        .is_none());
        // Reach guard: the same counted subject without the unmodeled qualifier parses.
        assert!(matches!(
            try_parse_return_to_hand_cost("two creatures you control to their owners' hands"),
            Some(AbilityCost::ReturnToHand {
                count: 2,
                filter: Some(_),
                ..
            })
        ));

        let cost = parse_oracle_cost(
            "Return two creatures you control with different names to their owners' hands",
        );
        assert!(!matches!(cost, AbilityCost::ReturnToHand { .. }));
    }

    #[test]
    fn qualified_pay_life_cost_is_rejected() {
        let cost = parse_oracle_cost("Pay 5 life if you control an artifact");
        assert!(!matches!(cost, AbilityCost::PayLife { .. }));

        let valid = parse_oracle_cost("Pay 5 life");
        assert!(matches!(
            valid,
            AbilityCost::PayLife {
                amount: QuantityExpr::Fixed { value: 5 }
            }
        ));

        // A sentence boundary after the cost word is not a qualifier.
        let sentence = parse_oracle_cost("Pay 3 life. You gain 1 life.");
        assert!(matches!(
            sentence,
            AbilityCost::PayLife {
                amount: QuantityExpr::Fixed { value: 3 }
            }
        ));
    }

    /// CR 107.3a: an announced X is chosen and announced, never a fixed 0.
    /// A standalone X count must decline rather than silently become zero.
    #[test]
    fn x_count_cost_is_declined_instead_of_zero() {
        // CR 107.3a: a reveal count of X stays symbolic (never a fixed 0).
        assert!(matches!(
            parse_oracle_cost("Reveal x blue cards in your hand"),
            AbilityCost::Reveal {
                count: QuantityExpr::Ref {
                    qty: QuantityRef::Variable { ref name },
                },
                filter: Some(_),
                shared_quality: None,
            } if name == "X"
        ));
        // Production strips the leading "return " before this helper runs.
        assert!(
            try_parse_return_to_hand_cost("x creatures you control to their owner's hand")
                .is_none()
        );
        // Reach guard: a fixed count in the same production form parses.
        assert!(matches!(
            try_parse_return_to_hand_cost("two creatures you control to their owner's hand"),
            Some(AbilityCost::ReturnToHand {
                count: 2,
                filter: Some(_),
                ..
            })
        ));

        let valid = parse_oracle_cost("Reveal a blue card in your hand.");
        assert!(matches!(
            valid,
            AbilityCost::Reveal {
                count: QuantityExpr::Fixed { value: 1 },
                filter: Some(_),
                shared_quality: None,
            }
        ));
    }

    /// CR 201.5: a by-name reference ("Return Recurring Nightmare ...") still
    /// resolves to the source, but an article-led subject the grammar cannot
    /// fold must not collapse to SelfRef just because count == 1.
    #[test]
    fn by_name_self_ref_requires_complete_subject_text() {
        let cost = parse_oracle_cost("Return Recurring Nightmare to its owner's hand");
        assert!(matches!(
            cost,
            AbilityCost::ReturnToHand {
                filter: Some(TargetFilter::SelfRef),
                ..
            }
        ));

        assert!(!matches!(
            parse_oracle_cost(
                "Return a nonland card with mana value 3 or less to its owner's hand"
            ),
            AbilityCost::ReturnToHand {
                filter: Some(TargetFilter::SelfRef),
                ..
            }
        ));

        // Reach guard: an article-led subject the grammar can fold still parses
        // to a typed ReturnToHand filter rather than SelfRef.
        assert!(matches!(
            parse_oracle_cost("Return a creature you control to its owner's hand"),
            AbilityCost::ReturnToHand {
                count: 1,
                filter: Some(TargetFilter::Typed(_)),
                ..
            }
        ));
    }
}

#[cfg(test)]
mod untap_cost_class_tests {
    use super::*;
    use crate::parser::oracle::parse_oracle_text;
    use crate::types::ability::{
        is_mana_ability, AbilityDefinition, Effect, ManaProduction, QuantityExpr, TargetFilter,
        TypeFilter,
    };
    use crate::types::mana::{CouldProduceMeasure, ManaColor};

    const HALO_FOUNTAIN_ORACLE: &str = "{W}, {T}, Untap a tapped creature you control: Create a 1/1 green and white Citizen creature token.\n{W}{W}, {T}, Untap two tapped creatures you control: Draw a card.\n{W}{W}{W}{W}{W}, {T}, Untap fifteen tapped creatures you control: You win the game.";
    const CRACKLEBURR_ORACLE: &str = "{U/R}{U/R}, {T}, Tap two untapped red creatures you control: This creature deals 3 damage to any target.\n{U/R}{U/R}, {Q}, Untap two tapped blue creatures you control: Return target creature to its owner's hand.";
    const BENTHIC_EXPLORERS_ORACLE: &str = "{T}, Untap a tapped land an opponent controls: Add one mana of any type that land could produce.";

    fn collect_legs<'a>(
        cost: &'a AbilityCost,
        out: &mut Vec<(
            &'a TapCreaturesRequirement,
            &'a TargetFilter,
            TapStateChange,
        )>,
    ) {
        match cost {
            AbilityCost::Composite { costs } | AbilityCost::OneOf { costs } => {
                for cost in costs {
                    collect_legs(cost, out);
                }
            }
            AbilityCost::TapCreatures {
                requirement,
                filter,
                direction,
            } => out.push((requirement, filter, *direction)),
            _ => {}
        }
    }

    fn legs_of(
        ability: &AbilityDefinition,
    ) -> Vec<(&TapCreaturesRequirement, &TargetFilter, TapStateChange)> {
        let mut legs = Vec::new();
        if let Some(cost) = ability.cost.as_ref() {
            collect_legs(cost, &mut legs);
        }
        legs
    }

    fn cost_has_untap_symbol(cost: &AbilityCost) -> bool {
        match cost {
            AbilityCost::Untap => true,
            AbilityCost::Composite { costs } | AbilityCost::OneOf { costs } => {
                costs.iter().any(cost_has_untap_symbol)
            }
            _ => false,
        }
    }

    #[test]
    fn halo_fountain_untap_costs_parse_direction_count_filter() {
        let parsed = parse_oracle_text(
            HALO_FOUNTAIN_ORACLE,
            "Halo Fountain",
            &[],
            &["Artifact".to_string()],
            &[],
        );
        assert_eq!(
            parsed.abilities.len(),
            3,
            "Halo Fountain must parse three activated abilities: {:#?}",
            parsed.abilities
        );
        for (ability, expected_count) in parsed.abilities.iter().zip([1u32, 2, 15]) {
            let legs = legs_of(ability);
            assert_eq!(legs.len(), 1, "each Halo ability has one set tap-state leg");
            let (requirement, filter, direction) = legs[0];
            assert_eq!(
                direction,
                TapStateChange::Untap,
                "CR 701.26b: Halo's cost is Untap direction"
            );
            assert_eq!(requirement.fixed_count(), Some(expected_count));
            let TargetFilter::Typed(typed) = filter else {
                panic!("Halo filter must be typed, got {filter:?}");
            };
            assert!(typed.type_filters.contains(&TypeFilter::Creature));
            assert_eq!(typed.controller, Some(ControllerRef::You));
        }
    }

    #[test]
    fn crackleburr_and_benthic_untap_costs_parse_typed() {
        let crackleburr = parse_oracle_text(
            CRACKLEBURR_ORACLE,
            "Crackleburr",
            &[],
            &["Creature".to_string()],
            &["Elemental".to_string()],
        );
        assert_eq!(crackleburr.abilities.len(), 2);
        let tap_legs = legs_of(&crackleburr.abilities[0]);
        assert_eq!(tap_legs.len(), 1);
        let (requirement, filter, direction) = tap_legs[0];
        assert_eq!(direction, TapStateChange::Tap);
        assert_eq!(requirement.fixed_count(), Some(2));
        let TargetFilter::Typed(typed) = filter else {
            panic!("Crackleburr tap filter must be typed, got {filter:?}");
        };
        assert!(typed.type_filters.contains(&TypeFilter::Creature));
        assert_eq!(typed.controller, Some(ControllerRef::You));
        assert!(typed.properties.contains(&FilterProp::HasColor {
            color: ManaColor::Red,
        }));

        let untap_legs = legs_of(&crackleburr.abilities[1]);
        assert_eq!(untap_legs.len(), 1);
        let (requirement, filter, direction) = untap_legs[0];
        assert_eq!(direction, TapStateChange::Untap);
        assert_eq!(requirement.fixed_count(), Some(2));
        let TargetFilter::Typed(typed) = filter else {
            panic!("Crackleburr untap filter must be typed, got {filter:?}");
        };
        assert!(typed.type_filters.contains(&TypeFilter::Creature));
        assert_eq!(typed.controller, Some(ControllerRef::You));
        assert!(typed.properties.contains(&FilterProp::HasColor {
            color: ManaColor::Blue,
        }));
        assert!(crackleburr.abilities[1]
            .cost
            .as_ref()
            .is_some_and(cost_has_untap_symbol));

        let benthic = parse_oracle_text(
            BENTHIC_EXPLORERS_ORACLE,
            "Benthic Explorers",
            &[],
            &["Creature".to_string()],
            &["Merfolk".to_string(), "Scout".to_string()],
        );
        assert_eq!(benthic.abilities.len(), 1);
        let legs = legs_of(&benthic.abilities[0]);
        assert_eq!(legs.len(), 1);
        let (requirement, filter, direction) = legs[0];
        assert_eq!(direction, TapStateChange::Untap);
        assert_eq!(requirement.fixed_count(), Some(1));
        let TargetFilter::Typed(typed) = filter else {
            panic!("Benthic filter must be typed, got {filter:?}");
        };
        assert!(typed.type_filters.contains(&TypeFilter::Land));
        assert_eq!(typed.controller, Some(ControllerRef::Opponent));
    }

    /// CR 107.1c + CR 118.8: "any number" survives into the typed cost on the
    /// additional-cost channel (Burn at the Stake). A restriction the filter can't
    /// carry fails the parse instead of being dropped: no additional cost prints
    /// one; the nearest printed card is Mossbridge Troll, an activated ability,
    /// whose "with total power 10 or greater" the second phrase borrows.
    #[test]
    fn tap_any_number_additional_cost_keeps_its_quantity() {
        let creatures_you_control = TargetFilter::Typed(
            TypedFilter::new(TypeFilter::Creature).controller(ControllerRef::You),
        );
        for (text, direction) in [
            (
                "tap any number of untapped creatures you control",
                TapStateChange::Tap,
            ),
            // Not printed as a cost; the head reads both CR 701.26 verbs.
            (
                "untap any number of tapped creatures you control",
                TapStateChange::Untap,
            ),
        ] {
            assert_eq!(
                parse_single_cost_in(text, CostChannel::SpellAdditionalCost),
                AbilityCost::TapCreatures {
                    requirement: TapCreaturesRequirement::AnyNumber,
                    filter: creatures_you_control.clone(),
                    direction,
                },
                "{text}"
            );
        }
        for text in [
            "tap any number of untapped creatures you control with total power 10 or greater",
            "tap any number of untapped creatures you control other than this creature with total power 10 or greater",
        ] {
            let cost = parse_single_cost_in(text, CostChannel::SpellAdditionalCost);
            assert!(
                matches!(cost, AbilityCost::Unimplemented { .. }),
                "{text}: {cost:?}"
            );
        }
        // The state word must be the one the verb changes.
        let cost = parse_single_cost_in(
            "tap any number of tapped creatures you control",
            CostChannel::SpellAdditionalCost,
        );
        assert!(!matches!(
            cost,
            AbilityCost::TapCreatures {
                requirement: TapCreaturesRequirement::AnyNumber,
                ..
            }
        ));
    }

    #[test]
    fn untap_cost_additional_cost_channel_parses_direction() {
        let parsed = parse_single_cost_in(
            "Untap a tapped creature you control",
            CostChannel::SpellAdditionalCost,
        );
        let AbilityCost::TapCreatures {
            requirement,
            filter,
            direction,
        } = parsed
        else {
            panic!("additional-cost channel must route the Untap form to TapCreatures");
        };
        assert_eq!(direction, TapStateChange::Untap);
        assert_eq!(requirement.fixed_count(), Some(1));
        assert!(matches!(
            filter,
            TargetFilter::Typed(ref typed)
                if typed.type_filters.contains(&TypeFilter::Creature)
                    && typed.controller == Some(ControllerRef::You)
        ));
    }

    #[test]
    fn untap_cost_requires_tapped_state_and_count() {
        // Negative siblings: an Untap without the tapped state and a targeted
        // "Untap target creature" must not parse as a set TapCreatures cost.
        assert!(!matches!(
            parse_single_cost("Untap a creature you control"),
            AbilityCost::TapCreatures { .. }
        ));
        assert!(!matches!(
            parse_single_cost("Untap target creature"),
            AbilityCost::TapCreatures { .. }
        ));
        // Positive reach-guard: the printed Halo cost does parse typed.
        assert!(matches!(
            parse_single_cost("Untap a tapped creature you control"),
            AbilityCost::TapCreatures {
                direction: TapStateChange::Untap,
                requirement: TapCreaturesRequirement::Count { count: 1 },
                ..
            }
        ));
        // Tap direction is preserved for its own printed form.
        assert!(matches!(
            parse_single_cost("Tap an untapped creature you control"),
            AbilityCost::TapCreatures {
                direction: TapStateChange::Tap,
                requirement: TapCreaturesRequirement::Count { count: 1 },
                ..
            }
        ));
    }

    #[test]
    fn untap_cost_numeric_other_keeps_source_exclusion() {
        // CR 701.26b: the numeric Untap branch preserves the "other" qualifier
        // for `parse_target` so it becomes `FilterProp::Another`, matching the
        // Tap numeric sibling's source-exclusion behavior.
        let AbilityCost::TapCreatures {
            requirement,
            filter,
            direction,
        } = parse_single_cost("Untap two other tapped artifacts you control")
        else {
            panic!("'other tapped' Untap cost must parse to TapCreatures");
        };
        assert_eq!(direction, TapStateChange::Untap);
        assert_eq!(requirement, TapCreaturesRequirement::count(2));
        let TargetFilter::Typed(typed) = &filter else {
            panic!("expected typed filter, got {filter:?}");
        };
        assert!(typed.type_filters.contains(&TypeFilter::Artifact));
        assert_eq!(typed.controller, Some(ControllerRef::You));
        assert!(
            typed.properties.contains(&FilterProp::Another),
            "source exclusion must survive, got {:?}",
            typed.properties
        );

        // Negative sibling: CR 701.26b requires the tapped state, so the
        // non-tapped "other untapped" phrase must not lower to typed Untap.
        assert!(!matches!(
            parse_single_cost("Untap two other untapped artifacts you control"),
            AbilityCost::TapCreatures { .. }
        ));
    }

    #[test]
    fn benthic_effect_lowers_and_cost_stays_typed() {
        let parsed = parse_oracle_text(
            BENTHIC_EXPLORERS_ORACLE,
            "Benthic Explorers",
            &[],
            &["Creature".to_string()],
            &["Merfolk".to_string(), "Scout".to_string()],
        );
        let ability = &parsed.abilities[0];
        let legs = legs_of(ability);
        assert_eq!(legs.len(), 1, "Benthic cost must stay typed");
        assert_eq!(legs[0].2, TapStateChange::Untap);
        assert_eq!(legs[0].0.fixed_count(), Some(1));
        assert!(
            matches!(
                legs[0].1,
                TargetFilter::Typed(typed)
                    if typed.type_filters.contains(&TypeFilter::Land)
                        && typed.controller == Some(ControllerRef::Opponent)
            ),
            "Benthic cost filters a land an opponent controls"
        );
        assert_eq!(
            ability.effect.as_ref(),
            &Effect::Mana {
                produced: ManaProduction::AnyProduceableBy {
                    count: QuantityExpr::Fixed { value: 1 },
                    measure: CouldProduceMeasure::Types,
                    land_filter: TargetFilter::CostPaidObject,
                },
                restrictions: vec![],
                grants: vec![],
                expiry: None,
                target: None,
            },
            "Benthic's 'that land could produce' must lower to the supported mana effect"
        );
        assert!(is_mana_ability(ability));
    }
}

#[cfg(test)]
mod ranged_spell_sacrifice_tests {
    use super::*;
    use crate::types::ability::TypeFilter;

    #[test]
    fn spell_additional_sacrifice_quantifiers_keep_their_bounds_and_filter() {
        for (quantifier, expected) in [
            (
                "one or more",
                SacrificeRequirement::ObjectCount {
                    bounds: CostObjectCount::at_least(1),
                },
            ),
            // Plumb the Forbidden uses "one or more". The alternate wording
            // is synthetic and checks that the synonym retains the same bounds.
            (
                "at least one",
                SacrificeRequirement::ObjectCount {
                    bounds: CostObjectCount::at_least(1),
                },
            ),
            ("any number of", SacrificeRequirement::Variable), // Torgaar, Famine Incarnate
            ("x", SacrificeRequirement::Variable),             // Eliminate the Competition
        ] {
            let input = format!("sacrifice {quantifier} creatures");
            let AbilityCost::Sacrifice(cost) =
                parse_single_cost_in(&input, CostChannel::SpellAdditionalCost)
            else {
                panic!("expected sacrifice cost for {input}");
            };
            assert_eq!(cost.requirement, expected);
            assert!(matches!(cost.target, TargetFilter::Typed(typed)
                if typed.type_filters == [TypeFilter::Creature]));
        }
    }

    #[test]
    fn ranged_spell_sacrifice_refuses_unread_filters_and_full_sentence_tails() {
        // Plumb the Forbidden supplies the complete printed operand, and its
        // follow-up is parsed at the declaration layer. These malformed inputs
        // isolate rejection of missing or partially read filters and ensure
        // the cost operand parser never consumes a separate sentence.
        for phrase in [
            "sacrifice one or more",
            "sacrifice one or more unknownings",
            "sacrifice one or more creatures chosen at random",
            "sacrifice one or more creatures. When you do, draw two cards",
        ] {
            assert!(
                matches!(
                    parse_single_cost_in(phrase, CostChannel::SpellAdditionalCost),
                    AbilityCost::Unimplemented { .. }
                ),
                "{phrase}"
            );
        }
    }
}
