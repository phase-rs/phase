use crate::parser::oracle_nom::bridge::nom_on_lower;
use crate::parser::oracle_nom::error::{OracleError, OracleResult};
use nom::branch::alt;
use nom::bytes::complete::{tag, tag_no_case, take_until};
use nom::combinator::{all_consuming, map, opt, peek, recognize, rest, value, verify};
use nom::multi::separated_list1;
use nom::sequence::{preceded, separated_pair, terminated};
use nom::Parser;

use super::oracle_classifier::lower_starts_with;
use super::oracle_cost::{
    parse_blight_operand, parse_gerund_cost, parse_minimum_sacrifice_quantifier, parse_oracle_cost,
    parse_ranged_sacrifice_filter, BlightOperand,
};
use super::oracle_modal::{
    label_names_rules_term, split_short_label_prefix, FLAVOR_WORD_COST_LABEL_MAX_WORDS,
};
use super::oracle_nom::condition::parse_you_cast_another_spell_filter_this_turn;
use super::oracle_nom::primitives as nom_primitives;
use super::oracle_nom::target::CostChannel;
use super::oracle_quantity::parse_toughness_cap;
use super::oracle_saga::is_saga_chapter;
use super::oracle_util::{parse_mana_symbols, parse_ordinal, TextPair};
use crate::parser::oracle_condition::parse_restriction_condition;
use crate::types::ability::TurnWindow;
use crate::types::ability::{
    AbilityCost, AbilityDefinition, AbilityKind, AdditionalCost, AdditionalCostOrigin,
    AdditionalCostPaymentMeasure, AdditionalCostPaymentSource, BlightCount, CastingRestriction,
    Comparator, CopyRetargetPermission, CostObjectCount, CountScope, Effect, ParsedCondition,
    QuantityExpr, QuantityRef, SacrificeCost, SacrificeRequirement, SpellCastingOption,
    TargetFilter, TriggerCondition, TriggerDefinition,
};
use crate::types::mana::ManaColor;

/// CR 118.8: the opener of an additional cost on this spell, the prefix
/// `parse_additional_cost_line` reads a cost after.
const THIS_SPELL_ADDITIONAL_COST_PREFIX: &str = "as an additional cost to cast this spell, ";

/// CR 118.8 + CR 207.2c + CR 207.2d: The text of an "As an additional cost …"
/// line, or `None` when the line is not one. A label before a cost on this
/// spell is read past only when it is an ability word or flavor word
/// (CR 207.2c, CR 207.2d): `label_names_rules_term` finds no keyword term in
/// it, and the line is not a Saga chapter line (CR 714.2b).
/// The label is not word-capped: the remainder is re-validated by the
/// additional-cost opener itself, which is what tells a label from an
/// ordinary em-dash sentence (see `FLAVOR_WORD_COST_LABEL_MAX_WORDS`).
pub fn additional_cost_line_text(line: &str) -> Option<&str> {
    const OPENER: &str = "as an additional cost";
    if lower_starts_with(&line.to_lowercase(), OPENER) {
        return Some(line);
    }
    let (label, rest) = split_short_label_prefix(line, FLAVOR_WORD_COST_LABEL_MAX_WORDS)?;
    // CR 118.8: after a label, only a cost on this spell is read; a labeled line that imposes a
    // cost on other spells is left to the later line parsers.
    // CR 207.2c + CR 207.2d: only an ability word or flavor word is read past. A label that
    // names a rules term, or a Saga chapter (CR 714.2b), keeps the line on its own route.
    (lower_starts_with(&rest.to_lowercase(), THIS_SPELL_ADDITIONAL_COST_PREFIX)
        && !is_saga_chapter(line)
        && !label_names_rules_term(&label.to_lowercase()))
    .then_some(rest)
}

/// Split a combined additional-cost line from its trailing self-spell cost
/// reduction (Rottenmouth Viper class: "...sacrifice N. This spell costs {1}
/// less to cast for each permanent sacrificed this way.").
pub(crate) fn split_additional_cost_trailing_spell_reduction<'a>(
    line: &'a str,
    lower: &'a str,
) -> (&'a str, Option<&'a str>) {
    let Some(((), reduction_text)) = nom_on_lower(line, lower, |input| {
        value((), (take_until(". this spell costs "), tag(". "))).parse(input)
    }) else {
        return (line, None);
    };
    let activation_len = line.len() - ". ".len() - reduction_text.len();
    (line[..activation_len].trim(), Some(reduction_text))
}

/// Split a post-payment trigger from its spell additional cost.
pub(super) fn split_additional_cost_when_you_do<'a>(
    line: &'a str,
    lower: &str,
) -> (&'a str, Option<&'a str>) {
    let Some(((), trigger)) = nom_on_lower(line, lower, |input| {
        value(
            (),
            (
                tag(THIS_SPELL_ADDITIONAL_COST_PREFIX),
                tag("you may sacrifice "),
                parse_minimum_sacrifice_quantifier,
                take_until(". "),
                tag(". "),
                peek(tag("when you do, ")),
            ),
        )
        .parse(input)
    }) else {
        return (line, None);
    };
    let cost_len = line.len() - ". ".len() - trigger.len();
    (line[..cost_len].trim(), Some(trigger))
}

/// CR 601.2i: publish the linked copy trigger when the spell becomes cast.
pub(super) fn parse_additional_cost_copy_trigger(
    tail: &str,
    cost: &SacrificeCost,
    ordinal: u32,
) -> Option<TriggerDefinition> {
    if !matches!(
        cost.requirement,
        SacrificeRequirement::ObjectCount {
            bounds: CostObjectCount::AtLeast { .. }
        }
    ) {
        return None;
    }
    let ((), operand) = nom_on_lower(tail, &tail.to_ascii_lowercase(), |input| {
        value((), tag("when you do, copy this spell for each ")).parse(input)
    })?;
    let suffix = " sacrificed this way.";
    let (filter_len, _) = nom_on_lower(operand, &operand.to_ascii_lowercase(), |input| {
        all_consuming(terminated(map(take_until(suffix), str::len), tag(suffix))).parse(input)
    })?;
    if parse_ranged_sacrifice_filter(&operand[..filter_len]).as_ref() != Some(&cost.target) {
        return None;
    }

    let mut execute = AbilityDefinition::new(
        AbilityKind::Spell,
        // CR 707.10: copies inherit the original spell's targets.
        Effect::CopySpell {
            target: TargetFilter::SelfRef,
            retarget: CopyRetargetPermission::KeepOriginalTargets,
            copier: None,
            additional_modifications: Vec::new(),
            starting_loyalty_from_casualty_sacrifice: false,
        },
    );
    let origin = AdditionalCostOrigin::Printed;
    execute.repeat_for = Some(QuantityExpr::Ref {
        qty: QuantityRef::AdditionalCostPaymentCountFor {
            origin,
            origin_ordinal: Some(ordinal),
            measure: AdditionalCostPaymentMeasure::ObjectsPaid,
        },
    });
    Some(
        TriggerDefinition::new(crate::types::triggers::TriggerMode::SpellCast)
            .valid_card(TargetFilter::SelfRef)
            .trigger_zones(vec![crate::types::zones::Zone::Stack])
            .condition(TriggerCondition::AdditionalCostPaid {
                source: AdditionalCostPaymentSource::NonKicker,
                origin: Some(origin),
                origin_ordinal: Some(ordinal),
                variant: None,
                kicker_cost: None,
                min_count: 1,
            })
            .execute(execute)
            .description(tail.to_string()),
    )
}

/// Parse "As an additional cost to cast this spell, ..." into an `AdditionalCost`.
///
/// Recognized patterns:
/// - "you may blight N" → `Optional(Blight { count: N })`
/// - "blight N or pay {M}" → `Choice([Blight { count: N }, Mana { cost: M }])`
/// - General "X or Y or Z..." → `Choice([X, Y, Z])` using `parse_single_cost_in`
///   for each leg
/// - "X and Y" → `Required(Composite[X, Y])`
/// - Anything no arm can read → an honest `Unimplemented` cost (`Optional` for a
///   "you may" body, otherwise `Required`), NOT `None`. CR 601.2f + CR 601.2h:
///   the cost is part of the total cost and cannot be silently dropped. Only a
///   line whose "…to cast this spell, " prefix matched gets this treatment; a
///   line imposing a cost on OTHER spells still answers `None`.
pub fn parse_additional_cost_line(lower: &str, raw: &str) -> Option<AdditionalCost> {
    // Strip the standard additional-cost prefix. `names_this_spell` records
    // whether that prefix actually matched, which the honest-decline tail below
    // depends on: a line that instead imposes a cost on OTHER spells ("As an
    // additional cost to cast creature spells, ..." — Chorus of the Conclave) is
    // not a cost on this object at all, so no cost may be stapled to its face.
    let (after_prefix, names_this_spell) =
        tag::<_, _, OracleError<'_>>(THIS_SPELL_ADDITIONAL_COST_PREFIX)
            .parse(lower)
            .map_or((lower, false), |(rest, _)| (rest, true));
    // Use TextPair for case-preserving parallel slicing, then strip trailing period.
    let tp = TextPair::new(&raw[raw.len() - after_prefix.len()..], after_prefix);
    let tp = tp.trim_end_matches('.');
    let body_lower = tp.lower;
    let body_raw = tp.original;

    // CR 601.2b: Soul Immolation announces the bounded X while casting.
    if names_this_spell && peek(parse_blight_x).parse(after_prefix).is_ok() {
        let parsed = all_consuming(terminated(
            separated_pair(
                parse_blight_x,
                tag(". "),
                preceded(tag("x can't be greater than "), parse_toughness_cap),
            ),
            opt(tag(".")),
        ))
        .parse(after_prefix);
        return Some(AdditionalCost::Required(match parsed {
            Ok((_, (_, maximum))) => AbilityCost::Blight {
                count: BlightCount::AnnouncedX {
                    maximum: Box::new(maximum),
                },
            },
            Err(_) => AbilityCost::Unimplemented {
                description: body_raw.to_string(),
            },
        }));
    }

    // CR 701.4a: A spelled-out "choose … you control or reveal … from your hand"
    // behold cost (Monstrous Emergence) is a single cohesive cost whose internal
    // " or " separates the two legs of ONE behold action — not two independent
    // alternative costs. It must be recognized as a whole BEFORE the general
    // "X or Y" split below would fragment it into a spurious `Choice`.
    let behold =
        super::oracle_cost::parse_single_cost_in(body_raw, CostChannel::SpellAdditionalCost);
    if matches!(behold, AbilityCost::Behold { .. }) {
        return Some(AdditionalCost::Required(behold));
    }

    // CR 701.4a + CR 601.2b/f: A line that unambiguously opens the spelled-out
    // choose-behold cost ("choose a/an <type> you control or ...") but whose
    // alternative leg is NOT a recognized behold-reveal alternative is NOT a real
    // `Behold` (the behold check above declined it) and must not be allowed to
    // misparse. Without this guard the general "X or Y" split below — or the
    // single-cost effect fallback — silently swallows only the "choose ... you
    // control" leg as a `TargetOnly` cost and drops the alternative entirely
    // (Close Encounter's "or a warped creature card you own in exile":
    // exile-zone selection plus the "warped" property are unsupported by
    // `eligible_behold_choices`). That leaves the card falsely green while the
    // damage clause references a chosen object no cost ever produces. Surface an
    // honest unimplemented cost so coverage stays red. Scoped to exactly this
    // prefix shape so ordinary "X or Y" alternative costs are unaffected.
    if is_spelled_out_behold_prefix(body_lower) {
        return Some(AdditionalCost::Required(AbilityCost::Unimplemented {
            description: body_raw.to_string(),
        }));
    }

    // "you may [cost]" → Optional wrapping
    if let Ok((opt_lower, _)) = tag::<_, _, OracleError<'_>>("you may ").parse(body_lower) {
        let opt_raw = &body_raw[body_raw.len() - opt_lower.len()..];
        let cost =
            super::oracle_cost::parse_single_cost_in(opt_raw, CostChannel::SpellAdditionalCost);
        if is_spelled_out_behold_prefix(opt_lower) && !matches!(cost, AbilityCost::Behold { .. }) {
            return Some(AdditionalCost::Optional {
                cost: AbilityCost::Unimplemented {
                    description: opt_raw.to_string(),
                },
                printed_additional_cost_ordinal: None,
                repeatability: crate::types::ability::AdditionalCostRepeatability::Once,
            });
        }
        if !matches!(cost, AbilityCost::Unimplemented { .. })
            || (names_this_spell
                && preceded(
                    tag::<_, _, OracleError<'_>>("sacrifice "),
                    parse_minimum_sacrifice_quantifier,
                )
                .parse(opt_lower)
                .is_ok())
        {
            return Some(AdditionalCost::Optional {
                cost,
                printed_additional_cost_ordinal: None,
                repeatability: crate::types::ability::AdditionalCostRepeatability::Once,
            });
        }
    }

    // "X or pay {M}" → Choice between cost X and a mana payment. The right leg
    // is read from the case-preserving body so mana symbols keep their case, and
    // a trailing reminder sentence is tolerated exactly as before: the mana-leg
    // authority (`parse_mana_symbols`) reads the symbols it is given. Nom owns
    // the split; `parse_single_cost_in` on `SpellAdditionalCost` stays the
    // authority for the other leg.
    if let Ok((_, (left_lower, right_lower))) = all_consuming(separated_pair(
        take_until::<_, _, OracleError<'_>>(" or pay "),
        tag(" or pay "),
        rest,
    ))
    .parse(body_lower)
    {
        let right_raw = &body_raw[body_raw.len() - right_lower.len()..];
        if let Some((mana_cost, _)) = parse_mana_symbols(right_raw.trim()) {
            let cost_a = super::oracle_cost::parse_single_cost_in(
                left_lower.trim(),
                CostChannel::SpellAdditionalCost,
            );
            if !matches!(cost_a, AbilityCost::Unimplemented { .. }) {
                return Some(AdditionalCost::Choice(vec![
                    cost_a,
                    AbilityCost::Mana { cost: mana_cost },
                ]));
            }
        }
    }

    // General alternative-cost choice: an Oxford-comma list ("A, B, or C") or a
    // two-way "A or B". Nom owns the list grammar; `parse_single_cost_in` on
    // `SpellAdditionalCost` stays the authority for each leg's cost.
    if let Some(costs) = parse_additional_cost_alternatives(body_raw) {
        return Some(AdditionalCost::Choice(costs));
    }

    if let Some(cost) = super::oracle_cost::parse_binary_cost_conjunction_nom_in(
        body_lower,
        CostChannel::SpellAdditionalCost,
    ) {
        return Some(AdditionalCost::Required(cost));
    }

    // Mandatory single cost: "sacrifice a creature", "discard a card", "pay 3 life", etc.
    // Delegates to parse_single_cost_in which handles all standard cost patterns.
    let cost = super::oracle_cost::parse_single_cost_in(body_raw, CostChannel::SpellAdditionalCost);
    if !matches!(cost, AbilityCost::Unimplemented { .. }) {
        return Some(AdditionalCost::Required(cost));
    }

    // CR 601.2f + CR 601.2h: every arm above has declined, so this IS an
    // additional-cost line the parser cannot read — not the absence of one. The
    // sole production caller (`oracle.rs`, gated on the "as an additional cost"
    // opener) consumes the line either way, so answering `None` here does not
    // hand it to another arm; it erases the cost from the total cost the spell
    // may never be cast without. Surface the unreadable cost honestly instead,
    // exactly as the choose-behold guard above does: coverage names it, and the
    // cast-time payment authority refuses a cost it has no procedure for
    // ("Unpayable costs can't be paid").
    //
    // Gated on `names_this_spell` so only a cost this object itself must pay is
    // surfaced; an unmatched prefix leaves the `None` untouched.
    if names_this_spell {
        // CR 601.2b: "you may <cost>" is an OPTIONAL additional cost the player
        // announces an intention to pay. Surfacing it as `Required` would make
        // the spell uncastable, which is wrong in the restrictive direction —
        // declining an optional cost is always legal. This runs only after the
        // "you may" arm above has already declined, so it steals no dispatch.
        let (unreadable_raw, optional) = tag::<_, _, OracleError<'_>>("you may ")
            .parse(body_lower)
            .map_or((body_raw, false), |(rest, _)| {
                (&body_raw[body_raw.len() - rest.len()..], true)
            });
        let unreadable = AbilityCost::Unimplemented {
            description: unreadable_raw.to_string(),
        };
        return Some(if optional {
            AdditionalCost::Optional {
                cost: unreadable,
                printed_additional_cost_ordinal: None,
                repeatability: crate::types::ability::AdditionalCostRepeatability::Once,
            }
        } else {
            AdditionalCost::Required(unreadable)
        });
    }

    None
}

fn parse_blight_x(input: &str) -> OracleResult<'_, BlightOperand> {
    verify(parse_blight_operand, |operand| {
        *operand == BlightOperand::AnnouncedX
    })
    .parse(input)
}

/// CR 601.2b + CR 601.2h: Parse an additional-cost body that names alternative
/// costs the caster chooses among, returning every alternative in printed order.
///
/// Two productions, each consuming the whole body:
/// - An Oxford-comma list of three or more alternatives, `A, B, or C` (Dusk
///   Mangler: "sacrifice a creature, discard a card, or pay 4 life"). Commas
///   separate the alternatives, so a leg may itself contain " or " ("sacrifice
///   an artifact or creature").
/// - A two-way `A or B`. " or " also joins the types inside one cost ("pay 5
///   life or sacrifice a creature or enchantment"), so each " or " is tried as
///   the alternative boundary, leftmost first, and the first split whose two
///   sides are both readable costs wins.
///
/// Each leg is read by `parse_single_cost_in` on `SpellAdditionalCost`, the cost
/// authority; a list with any unreadable leg declines rather than emitting a
/// partial choice.
fn parse_additional_cost_alternatives(body: &str) -> Option<Vec<AbilityCost>> {
    fn read_all(legs: &[&str]) -> Option<Vec<AbilityCost>> {
        legs.iter()
            .map(|leg| {
                let cost = super::oracle_cost::parse_single_cost_in(
                    leg.trim(),
                    CostChannel::SpellAdditionalCost,
                );
                (!matches!(cost, AbilityCost::Unimplemented { .. })).then_some(cost)
            })
            .collect()
    }
    fn list_leg(i: &str) -> nom::IResult<&str, &str, OracleError<'_>> {
        nom::combinator::recognize(nom::multi::many1(preceded(
            nom::combinator::not(nom::combinator::peek(tag(", "))),
            nom::character::complete::anychar,
        )))
        .parse(i)
    }
    fn oxford_list(i: &str) -> nom::IResult<&str, Vec<&str>, OracleError<'_>> {
        let (i, first) = list_leg(i)?;
        let (i, middle) = nom::multi::many1(preceded(
            terminated(tag(", "), nom::combinator::not(tag("or "))),
            list_leg,
        ))
        .parse(i)?;
        let (i, last) = preceded(tag(", or "), list_leg).parse(i)?;
        let mut legs = Vec::with_capacity(middle.len() + 2);
        legs.push(first);
        legs.extend(middle);
        legs.push(last);
        Ok((i, legs))
    }

    if let Ok((_, legs)) = all_consuming(oxford_list).parse(body) {
        return read_all(&legs);
    }

    // Two-way: walk each " or " boundary left to right with nom's cursor.
    let mut boundary = 0;
    while let Ok((_, before)) = take_until::<_, _, OracleError<'_>>(" or ").parse(&body[boundary..])
    {
        let split = boundary + before.len();
        let (left, right) = (&body[..split], &body[split + " or ".len()..]);
        if let Some(costs) = read_all(&[left, right]) {
            return Some(costs);
        }
        boundary = split + " or ".len();
    }
    None
}

/// CR 701.4a: Detect the opening of a spelled-out Behold disjunction in
/// either leg order on an already-lowercase body slice.
///
/// `parse_choose_or_reveal_behold_cost` (oracle_cost.rs) recognizes the FULL
/// shape "choose a/an <type> you control or reveal a/an <type> card from your
/// hand" and yields a `Behold`. When only this prefix matches but the full
/// behold parse declined (an unrecognized alternative leg such as Close
/// Encounter's "a warped creature card you own in exile"), the line is
/// unambiguously a choose-behold cost the engine cannot model. This guard lets
/// the caller surface an honest unimplemented cost instead of misparsing the
/// fragment. The guard anchors the first leg to its zone qualifier and the
/// alternative boundary so it leaves standalone reveal and choose costs alone.
fn is_spelled_out_behold_prefix(body_lower: &str) -> bool {
    alt((
        recognize((
            tag::<_, _, OracleError<'_>>("choose "),
            alt((tag("a "), tag("an "))),
            take_until(" you control or "),
            tag(" you control or "),
        )),
        recognize((
            tag("reveal "),
            alt((tag("a "), tag("an "))),
            take_until(" card from your hand or choose "),
            tag(" card from your hand or choose "),
        )),
    ))
    .parse(body_lower)
    .is_ok()
}

/// A conditional payment to cast this spell replaces its mana cost (CR 118.9).
/// Consume the entire line, including the condition and any final punctuation.
pub(super) fn parse_conditional_self_payment(text: &str) -> Option<SpellCastingOption> {
    let (_, (_, condition, _, cost, _, _)) = all_consuming((
        tag_no_case::<_, _, OracleError<'_>>("as long as "),
        take_until(", "),
        tag_no_case(", you may pay "),
        nom_primitives::parse_mana_cost,
        tag_no_case(" to cast this spell"),
        opt(tag(".")),
    ))
    .parse(text)
    .ok()?;
    Some(
        SpellCastingOption::alternative_cost(AbilityCost::Mana { cost })
            .condition(parse_restriction_condition(condition)?),
    )
}

pub fn parse_spell_casting_option_line(text: &str, card_name: &str) -> Option<SpellCastingOption> {
    let trimmed = text.trim().trim_end_matches('.');
    let (condition, body) = split_leading_if_clause(trimmed);
    let primary_body = body.split_once(". ").map_or(body, |(head, _)| head).trim();
    let body_lower = primary_body.to_lowercase();

    parse_self_flash_option(primary_body, &body_lower, card_name)
        .or_else(|| parse_self_has_flash_option(&body_lower))
        .or_else(|| parse_self_alternative_cost_option(primary_body, &body_lower, card_name))
        .and_then(|mut option| {
            if option.condition.is_none() {
                if let Some(condition_text) = condition {
                    // CR 118.9 + CR 601.3d: A leading-if gate on a casting option
                    // (alternative cost / flash permission) must NOT be dropped
                    // silently when the predicate is unrecognized — that would
                    // emit the option unconditionally, strictly more permissive
                    // than the printed text. Refuse to emit the option entirely,
                    // matching the trailing-if `?` contract in
                    // `parse_self_flash_option` / `parse_self_alternative_cost_option`.
                    option.condition = Some(parse_restriction_condition(condition_text)?);
                }
            }
            Some(option)
        })
}

fn split_leading_if_clause(text: &str) -> (Option<&str>, &str) {
    let trimmed = text.trim();
    let lower = trimmed.to_lowercase();
    if tag::<_, _, OracleError<'_>>("if ")
        .parse(lower.as_str())
        .is_err()
    {
        return (None, trimmed);
    }

    if let Some((condition, rest)) = trimmed.split_once(", ") {
        return (
            Some(condition.trim_start_matches("If ").trim()),
            rest.trim(),
        );
    }

    (None, trimmed)
}

fn parse_self_flash_option(
    body: &str,
    body_lower: &str,
    card_name: &str,
) -> Option<SpellCastingOption> {
    let self_ref = self_spell_phrase(body_lower, card_name)?;
    let prefix = format!("you may cast {self_ref} as though it had flash");
    let r = body_lower.strip_prefix(&*prefix)?;
    let rest = body[body.len() - r.len()..].trim();
    let mut option = SpellCastingOption::as_though_had_flash();

    if rest.is_empty() {
        return Some(option);
    }

    if let Ok((after, _)) = tag::<_, _, OracleError<'_>>("if you pay ").parse(rest) {
        if let Some(cost_text) = after.strip_suffix(" more to cast it") {
            option = option.cost(parse_oracle_cost(cost_text));
            return Some(option);
        }
    }

    if let Some(((), after)) = nom_on_lower(rest, &rest.to_lowercase(), |input| {
        value((), tag::<_, _, OracleError<'_>>("by ")).parse(input)
    }) {
        let after = after.trim();
        let after_lower = after.to_lowercase();
        // CR 601.2f: the trailing closer has the same independent axes as the
        // graveyard permission parser: optional "paying " and either possessive
        // pronoun. A malformed closer must decline the whole option rather than
        // fall through to an uncosted flash grant.
        let (cost_len, _) = nom_on_lower(after, &after_lower, |input| {
            all_consuming(map(
                (
                    terminated(
                        take_until::<_, _, OracleError<'_>>(" in addition to "),
                        tag(" in addition to "),
                    ),
                    opt(tag("paying ")),
                    alt((tag("their other costs"), tag("its other costs"))),
                    opt(tag(".")),
                ),
                |(cost, _, _, _)| cost.len(),
            ))
            .parse(input)
        })?;
        // CR 601.2f: the rider names the additional cost as a GERUND ("by
        // discarding a card") — de-gerund via the shared cost authority. A
        // present-but-unmodeled cost declines the whole option, avoiding a
        // strictly-more-permissive cost-less flash permission.
        let cost = parse_gerund_cost(&after[..cost_len]);
        if matches!(cost, AbilityCost::Unimplemented { .. }) {
            return None;
        }
        option = option.cost(cost);
        return Some(option);
    }

    if let Ok((after, _)) = tag::<_, _, OracleError<'_>>("if you ").parse(rest) {
        if let Ok((_, cost_text)) = all_consuming(terminated(
            take_until::<_, _, OracleError<'_>>(" as an additional cost to cast it"),
            tag(" as an additional cost to cast it"),
        ))
        .parse(after)
        {
            let cost = parse_oracle_cost(cost_text);
            if !matches!(cost, AbilityCost::Unimplemented { .. }) {
                option = option.cost(cost);
                return Some(option);
            }
        }
    }

    if let Ok((condition_text, _)) = tag::<_, _, OracleError<'_>>("if ").parse(rest) {
        // CR 702.8a (Flash) + CR 601.3d: a conditional flash permission ("if it
        // targets a commander"; "if it's cast using teamwork" — Quantum Reduction)
        // must NOT degrade to an unconditional permission when the predicate is not
        // recognized — that would let the spell be cast at instant speed against any
        // target, strictly more permissive than the printed text. CR 601.3d only
        // grants flash "if those conditions are met", so an unrecognized predicate
        // must refuse to emit the option entirely (the spell stays sorcery-speed);
        // the SwallowedClause / Condition_If swallow detector then flags the dropped
        // clause for the parser gap-finder rather than fail-silently authorizing an
        // over-permissive cast.
        let parsed = parse_restriction_condition(condition_text.trim())?;
        option = option.condition(parsed);
        return Some(option);
    }

    Some(option)
}

/// CR 702.8a + CR 601.3d: Parse a self-referential conditional flash grant of the
/// form "[~|this spell] has flash as long as <condition>" (Take for a Ride:
/// "Take for a Ride has flash as long as you've committed a crime this turn";
/// Graveyard Shift: "This spell has flash as long as there are five or more
/// mana values among cards in your graveyard"). The spell grants ITSELF
/// flash — a conditional casting permission — rather than the "you may cast ~
/// as though it had flash" framing handled by `parse_self_flash_option`. A
/// card's own printed name normalizes to `~` upstream (an engine
/// self-reference tokenization convention, not itself a numbered CR rule),
/// but the generic self-reference "this spell" is deliberately excluded from that
/// normalization (`SELF_REF_PARSE_ONLY_PHRASES` in `oracle_util.rs`), so both
/// subject spellings are matched here directly — the same
/// `alt((tag("~"), tag("this spell")))` idiom used by the sibling
/// casting-restriction parsers in this file (`parse_cant_spend_mana_restriction`,
/// `parse_negative_self_casting_restriction`). The classifier
/// (`oracle_classifier::is_self_conditional_flash_grant`) defers both
/// spellings past the generic static-line classifier before this function is
/// ever reached — see that call site for why a naive "has " static reading
/// would silently produce an inert grant.
///
/// As with the sibling conditional-flash arm, an unrecognized predicate refuses
/// to emit the option entirely (the `?` on `parse_restriction_condition`): CR
/// 601.3d only grants flash "if those conditions are met", so degrading to an
/// unconditional permission would be strictly more permissive than the printed
/// text. The bare "~ has flash" / "this spell has flash" form (no condition)
/// emits an unconditional permission.
fn parse_self_has_flash_option(body_lower: &str) -> Option<SpellCastingOption> {
    // `body_lower` is already lowercase, so parse it directly with combinators
    // (no `nom_on_lower` case-bridge needed — the condition text is delegated to
    // `parse_restriction_condition`, which lowercases internally).
    //
    // Word-boundary guard on "flash" (mirrors `parse_object_recipient_pronoun`'s
    // idiom): without it, "flash" also matches as a prefix of "flashback",
    // wrongly claiming "~ has flashback {2}{U}" as a bare unconditional grant
    // with garbage leftover text.
    let (rest, _) = preceded(
        nom_primitives::parse_self_spell_has_flash_prefix,
        opt(tag(" as long as ")),
    )
    .parse(body_lower)
    .ok()?;
    let mut option = SpellCastingOption::as_though_had_flash();
    // Strip trailing sentence punctuation so a bare "~ has flash." parses as an
    // unconditional grant (condition empty) and a trailing period on a condition
    // clause does not reach `parse_restriction_condition`.
    let condition_text = rest.trim().trim_end_matches(['.', ',']).trim();
    if condition_text.is_empty() {
        return Some(option);
    }
    option = option.condition(parse_restriction_condition(condition_text)?);
    Some(option)
}

/// CR 118.9: "Some spells have alternative costs. An alternative cost is a cost listed in a
/// spell's text, or applied to it from another effect, that its controller may pay rather
/// than paying the spell's mana cost. Alternative costs are usually phrased, 'You may
/// [action] rather than pay [this object's] mana cost,' or 'You may cast [this object]
/// without paying its mana cost.'"
///
/// Parses both forms. The `"you may [verb-cost] rather than pay this spell's mana cost"`
/// form is verb-agnostic: the cost text (with verb intact) is delegated to `parse_oracle_cost`,
/// the single authority for cost parsing. This composes `pay {N}{C}`, `tap [filter]`,
/// `sacrifice [filter]`, and any future cost verb uniformly without per-verb arms. The
/// swapped clause order "rather than pay this spell's mana cost, you may [verb-cost]"
/// (Invigorate) is recognized by the same extractor.
fn parse_self_alternative_cost_option(
    body: &str,
    body_lower: &str,
    card_name: &str,
) -> Option<SpellCastingOption> {
    if let Some((cost_text, trailing_if)) = extract_rather_than_pay_alt_cost(body, body_lower) {
        let mut option = SpellCastingOption::alternative_cost(parse_oracle_cost(cost_text));
        if let Some(condition_text) = trailing_if {
            // CR 118.9 + CR 601.3d: A conditional alternative cost must NOT be
            // emitted unconditionally when the if-clause predicate is not
            // recognized — that would let the player pay the alt-cost
            // (typically cheaper or zero-mana) without the gating condition
            // holding, strictly more permissive than the printed text. Refuse
            // to emit the option entirely so the spell may only be cast at its
            // printed cost; the SwallowedClause / Condition_If swallow detector
            // then flags the unparsed predicate for the parser gap-finder
            // rather than fail-silently authorizing an over-permissive cast.
            let parsed = parse_restriction_condition(condition_text)?;
            option = option.condition(parsed);
        }
        return Some(option);
    }

    if let Some(self_ref) = self_spell_phrase(body_lower, card_name) {
        let without_cost = format!("you may cast {self_ref} without paying its mana cost");
        if body_lower == without_cost {
            return Some(SpellCastingOption::free_cast());
        }

        let for_cost = format!("you may cast {self_ref} for ");
        if let Some(rest) = body_lower.strip_prefix(&*for_cost) {
            let cost_text = body[body.len() - rest.len()..].trim();
            return Some(SpellCastingOption::alternative_cost(parse_oracle_cost(
                cost_text,
            )));
        }
    }

    None
}

/// CR 118.9: the alternative-cost anchor phrase, shared by both clause orders.
const RATHER_THAN_PAY: &str = "rather than pay this spell's mana cost";
/// `RATHER_THAN_PAY` with its leading word separator (canonical "you may [cost] rather than
/// pay …" order). Rust `const` can't `concat!` a `const`; a unit test pins the equality.
const RATHER_THAN_PAY_SUFFIX: &str = " rather than pay this spell's mana cost";

/// Extract the cost-text and optional trailing-`if` condition from a
/// `"you may [verb-cost] rather than pay this spell's mana cost[ if [condition]]"` line, or
/// from the swapped clause order `"rather than pay this spell's mana cost, you may [verb-cost]"`.
///
/// CR 118.9: alternative costs are usually phrased "You may [action] rather than pay [this
/// object's] mana cost"; Oracle also prints "rather than pay this spell's mana cost, you may
/// [action]" (Invigorate).
///
/// Composed via nom `tag()` + `take_until()`: prefix is verb-agnostic so a single combinator
/// handles `pay`, `tap`, `sacrifice`, and any future cost verb that `parse_oracle_cost`
/// recognizes. The cost text is returned in original case (preserves mana symbol casing for
/// `parse_mana_symbols`); the optional trailing condition is returned as a raw slice for
/// downstream `parse_restriction_condition`.
fn extract_rather_than_pay_alt_cost<'a>(
    body: &'a str,
    body_lower: &str,
) -> Option<(&'a str, Option<&'a str>)> {
    const PREFIX: &str = "you may ";

    // CR 118.9: swapped clause order — "rather than pay this spell's mana cost, you may [cost]".
    // A leading "If …," was already split and gated by the caller. No trailing-`if` slot: in
    // this order a trailing condition would sit inside the cost text.
    if let Ok((cost_lower, _)) = preceded(
        tag::<_, _, OracleError<'_>>(RATHER_THAN_PAY),
        (opt(tag(",")), tag(" you may ")),
    )
    .parse(body_lower)
    {
        let cost_text = body[body.len() - cost_lower.len()..].trim();
        return (!cost_text.is_empty()).then_some((cost_text, None));
    }

    let (after_prefix_lower, _) = tag::<_, _, OracleError<'_>>(PREFIX)
        .parse(body_lower)
        .ok()?;
    let prefix_len = body_lower.len() - after_prefix_lower.len();

    let (after_suffix_lower, _) = take_until::<_, _, OracleError<'_>>(RATHER_THAN_PAY_SUFFIX)
        .parse(after_prefix_lower)
        .ok()?;
    let cost_end = body_lower.len() - after_suffix_lower.len();

    let cost_text = body[prefix_len..cost_end].trim();
    let after_suffix_pos = cost_end + RATHER_THAN_PAY_SUFFIX.len();
    let remainder_lower = &body_lower[after_suffix_pos..];
    let trailing_if =
        if let Ok((cond_lower, _)) = tag::<_, _, OracleError<'_>>(" if ").parse(remainder_lower) {
            let cond_start = body.len() - cond_lower.len();
            Some(body[cond_start..].trim())
        } else {
            None
        };

    Some((cost_text, trailing_if))
}

fn self_spell_phrase(lower: &str, card_name: &str) -> Option<String> {
    let card_name_lower = card_name.to_lowercase();
    if let Ok((_, phrase)) = alt((
        value(
            "this spell",
            tag::<_, _, OracleError<'_>>("you may cast this spell "),
        ),
        value("it", tag("you may cast it ")),
    ))
    .parse(lower)
    {
        return Some(phrase.to_string());
    }
    // Dynamic card name prefix — must use strip_prefix (runtime string)
    let card_prefix = format!("you may cast {card_name_lower} ");
    if lower.strip_prefix(&*card_prefix).is_some() {
        return Some(card_name_lower);
    }

    None
}

fn parse_mana_color_connector(input: &str) -> OracleResult<'_, &str> {
    alt((
        tag(" and/or "),
        tag(", and/or "),
        tag(" or "),
        tag(", or "),
        tag(" and "),
        tag(", and "),
        tag(", "),
    ))
    .parse(input)
}

fn parse_colored_keyword(input: &str) -> OracleResult<'_, Vec<ManaColor>> {
    value(
        vec![
            ManaColor::White,
            ManaColor::Blue,
            ManaColor::Black,
            ManaColor::Red,
            ManaColor::Green,
        ],
        tag("colored"),
    )
    .parse(input)
}

pub(crate) fn parse_mana_colors(input: &str) -> OracleResult<'_, Vec<ManaColor>> {
    alt((
        parse_colored_keyword,
        separated_list1(parse_mana_color_connector, nom_primitives::parse_color),
    ))
    .parse(input)
}

/// CR 601.2b / CR 601.2h: Parse a "Spend only [colors] mana on X" clause using nom combinators.
pub(crate) fn parse_spend_only_on_x_clause(input: &str) -> OracleResult<'_, CastingRestriction> {
    let (rest, _) = tag("spend only ").parse(input)?;
    let (rest, colors) = parse_mana_colors(rest)?;
    let (rest, _) = opt(tag(" mana")).parse(rest)?;
    let (rest, _) = tag(" on x").parse(rest)?;
    let (rest, _) = opt(tag(".")).parse(rest)?;
    Ok((rest, CastingRestriction::SpendOnlyOnX { colors }))
}

/// CR 601.2b / CR 601.2h: Extract a "Spend only ... on X." prefix from a line, returning
/// the remainder of the line and the parsed `CastingRestriction`. Uses `nom_on_lower`
/// to safely map the remainder back across case and Unicode transformations.
pub fn extract_spend_only_on_x_prefix(line: &str) -> Option<(&str, CastingRestriction)> {
    let lower = line.to_lowercase();
    let (restriction, rest) = nom_on_lower(line, &lower, parse_spend_only_on_x_clause)?;
    Some((rest.trim(), restriction))
}

/// CR 601.3: the "Cast this spell only …" casting-restriction frame, printed bare or
/// behind an ability word ("Hellbent — Cast this spell only …"). Returns the lowercased
/// text after the frame, or `None` when the line is not in this frame.
fn cast_this_spell_only_tail(trimmed: &str) -> Option<String> {
    fn frame(input: &str) -> nom::IResult<&str, &str, OracleError<'_>> {
        tag("cast this spell only ").parse(input)
    }
    let lower = trimmed.to_lowercase();
    let effective = if frame(&lower).is_ok() {
        lower
    } else {
        super::oracle_modal::strip_ability_word(trimmed)?.to_lowercase()
    };
    let (rest, _) = frame(&effective).ok()?;
    Some(rest.to_string())
}

/// CR 601.3: whether `text` is printed in the "Cast this spell only …" restriction frame,
/// whether or not `parse_casting_restriction_line` can represent its condition. A line in
/// this frame is a restriction on casting the spell, never a spell-resolution instruction,
/// so a rejected one must end as an honest gap rather than reach the effect parser.
pub(crate) fn is_cast_this_spell_only_line(text: &str) -> bool {
    cast_this_spell_only_tail(text.trim().trim_end_matches('.')).is_some()
}

/// CR 601.3: Parse "Cast this spell only [condition]" into typed restrictions.
/// Handles ability word prefixes (e.g., "Tragic Backstory — Cast this spell only if...").
pub fn parse_casting_restriction_line(text: &str) -> Option<Vec<CastingRestriction>> {
    let trimmed = text.trim().trim_end_matches('.');
    // Try direct match first, then fall back to stripping ability word prefix
    let trimmed_lower = trimmed.to_lowercase();
    if parse_cant_spend_mana_restriction(&trimmed_lower) {
        return Some(vec![CastingRestriction::CantSpendMana]);
    }
    if let Ok((rest, restriction)) = parse_spend_only_on_x_clause(trimmed_lower.as_str()) {
        if rest.trim().is_empty() || rest.trim() == "." {
            return Some(vec![restriction]);
        }
    }
    if let Some(restriction) = parse_negative_self_casting_restriction(&trimmed_lower) {
        return Some(vec![restriction]);
    }
    // Also try after stripping an ability word prefix (e.g., "From the Future — You can't cast ~...").
    if let Some(after_word) = super::oracle_modal::strip_ability_word(trimmed) {
        let after_word_lower = after_word.to_lowercase();
        if let Some(restriction) = parse_negative_self_casting_restriction(&after_word_lower) {
            return Some(vec![restriction]);
        }
    }
    let effective = cast_this_spell_only_tail(trimmed)?;
    let rest = effective.as_str();
    let mut restrictions = scan_timing_restrictions(rest);

    // Extract condition clauses: "if ...", "only if ...", or "... and only if ..."
    //
    // CR 601.3: An unrecognized condition must FAIL this candidate parse (the `?`), not
    // be stored as `RequiresCondition { condition: None }`. A `None` condition consumes
    // the "only if …" clause and then evaluates permissively at runtime
    // (`Option::is_none_or` → true in `restrictions::evaluate_casting_restriction`), so
    // the spell would be castable in exactly the situations its printed text forbids —
    // and the card would still report as fully supported. Failing here leaves the whole
    // line to the ordinary `Effect::Unimplemented` fallback, which is honest.
    //
    // Bailing also discards any timing restrictions already scanned from this line. That
    // is intentional: a line we only half understand must not be applied in half.
    if let Ok((condition, _)) =
        alt((tag::<_, _, OracleError<'_>>("only if "), tag("if "))).parse(rest)
    {
        let condition_text = strip_casting_condition_suffixes(condition);
        restrictions.push(CastingRestriction::RequiresCondition {
            condition: Some(parse_casting_condition(condition_text)?),
        });
    }
    if let Some(condition) = rest.split(" and only if ").nth(1) {
        let condition_text = strip_casting_condition_suffixes(condition);
        restrictions.push(CastingRestriction::RequiresCondition {
            condition: Some(parse_casting_condition(condition_text)?),
        });
    }

    (!restrictions.is_empty()).then_some(restrictions)
}

/// CR 601.3 + CR 109.1: The condition of a "Cast this spell only if …" line.
///
/// "you've cast another [<filter>] spell this turn" (Illusory Angel, Talara's
/// Battalion) is checked BEFORE the spell is cast (CR 601.3), when the spell
/// being cast is not yet in this turn's spell history. The shared condition
/// grammar reads the phrase as `SpellsCast >= 2`, which is right where
/// the condition is evaluated on resolution (the resolving spell is already
/// recorded) but asks for TWO earlier spells here — so the card was never
/// castable. Same shape as the ETB "unless you've cast another spell" route in
/// `oracle_replacement`: the own-cast exclusion marker plus GE 1, which counts
/// one OTHER matching spell whether or not this spell's own cast is recorded.
fn parse_casting_condition(condition_text: &str) -> Option<ParsedCondition> {
    if let Ok((rest, filter)) = parse_you_cast_another_spell_filter_this_turn(condition_text) {
        if rest.trim().is_empty() {
            return Some(ParsedCondition::QuantityComparison {
                lhs: QuantityExpr::Ref {
                    qty: QuantityRef::SpellsCast {
                        scope: CountScope::Controller,
                        filter: Some(TargetFilter::with_own_cast_exclusion(filter)),
                        window: TurnWindow::ThisTurn,
                    },
                },
                comparator: Comparator::GE,
                rhs: QuantityExpr::Fixed { value: 1 },
            });
        }
    }
    parse_restriction_condition(condition_text)
}

/// CR 601.2g / CR 118.3: "You can't spend mana to cast this spell." A payment
/// restriction (Hogaak, Arisen Necropolis) — no mana may leave the pool, so the
/// whole mana cost must be met by alternative payments (convoke/delve).
/// Recognized here so the line is not left to the effect-parser fallback as an
/// `Effect::Unimplemented`. `~` covers the self-name rewrite of the card form.
fn parse_cant_spend_mana_restriction(lower: &str) -> bool {
    fn parser(input: &str) -> nom::IResult<&str, (), OracleError<'_>> {
        all_consuming(value(
            (),
            (
                alt((
                    tag("you can't spend mana to cast "),
                    tag("you can\u{2019}t spend mana to cast "),
                )),
                alt((tag("this spell"), tag("~"))),
            ),
        ))
        .parse(input)
    }
    parser(lower).is_ok()
}

fn parse_negative_self_casting_restriction(text: &str) -> Option<CastingRestriction> {
    // Strip the "you can't cast" prefix first.
    let after_prefix: &str = preceded(
        alt((
            tag::<_, _, OracleError<'_>>("you can't cast "),
            tag("you cannot cast "),
            tag("you can\u{2019}t cast "),
        )),
        nom::combinator::rest,
    )
    .parse(text)
    .map(|(_, rest)| rest)
    .ok()?;

    // "you can't cast ~ during your first[, second, ...] turn[s] of the game"
    // CR 601.3a: The prohibition window is the caster's own first N turns.
    // Uses TurnsTaken (the caster's or their team's, CR 500 + CR 805.4) — NOT turn_number (global), which
    // would incorrectly count opponent turns toward the threshold.
    if let Some(condition) = parse_during_your_nth_turns_of_game_condition(after_prefix) {
        return Some(CastingRestriction::RequiresCondition {
            condition: Some(condition),
        });
    }

    // "you can't cast ~ if/unless [condition]"
    let (condition_text, (subject, negated)) = alt((
        map(
            terminated(take_until::<_, _, OracleError<'_>>(" if "), tag(" if ")),
            |subject| (subject, true),
        ),
        map(
            terminated(
                take_until::<_, _, OracleError<'_>>(" unless "),
                tag(" unless "),
            ),
            |subject| (subject, false),
        ),
    ))
    .parse(after_prefix)
    .ok()?;
    let subject = subject.trim();
    if all_consuming(alt((
        value((), tag::<_, _, OracleError<'_>>("~")),
        value((), tag("this spell")),
    )))
    .parse(subject)
    .is_err()
    {
        return None;
    }
    let condition = parse_restriction_condition(condition_text.trim())?;
    let condition = if negated {
        ParsedCondition::Not {
            condition: Box::new(condition),
        }
    } else {
        condition
    };
    Some(CastingRestriction::RequiresCondition {
        condition: Some(condition),
    })
}

/// Parse `"[~|this spell] during your first[, second, or third] turn[s] of the game"`
/// (where `text` is everything after `"you can't cast "`) and return a condition that
/// is **false** (i.e., blocks casting) while the caster's `turns_taken` ≤ max ordinal.
///
/// CR 500 + CR 601.3a: uses `TurnsTaken` (the caster's or, under CR 805.4, their team's) — NOT `turn_number` (global),
/// which would incorrectly count opponent turns toward the threshold.
///
/// Returns `None` if the phrase doesn't match so the caller falls through to
/// the `if`/`unless` branch.
fn parse_during_your_nth_turns_of_game_condition(text: &str) -> Option<ParsedCondition> {
    // Consume "~" or "this spell", then " during your ".
    let after_subject: &str = alt((tag::<_, _, OracleError<'_>>("~"), tag("this spell")))
        .parse(text)
        .map(|(rest, _)| rest)
        .ok()?;
    let after_during: &str = tag::<_, _, OracleError<'_>>(" during your ")
        .parse(after_subject)
        .map(|(rest, _)| rest)
        .ok()?;

    // Parse a comma/or-separated ordinal list: "first", "first or second",
    // "first, second, or third", etc. Take the maximum ordinal as the threshold.
    let mut max_ordinal: u32 = 0;
    let mut remaining = after_during;
    loop {
        remaining = alt((
            tag::<_, _, OracleError<'_>>(", or "),
            tag(", "),
            tag(" or "),
            tag("or "),
        ))
        .parse(remaining)
        .map_or(remaining, |(rest, _)| rest);
        if let Some((val, rest)) = parse_ordinal(remaining) {
            max_ordinal = max_ordinal.max(val);
            remaining = rest;
        } else {
            break;
        }
    }
    if max_ordinal == 0 {
        return None;
    }

    // Expect "turns" or "turn" (optionally followed by " of the game") and
    // reject trailing conjuncts so they do not become swallowed restrictions.
    all_consuming((
        alt((tag::<_, _, OracleError<'_>>("turns"), tag("turn"))),
        opt(tag(" of the game")),
    ))
    .parse(remaining.trim_start())
    .ok()?;

    // Casting is allowed only when turns_taken > max_ordinal.
    // Represented as Not(turns_taken <= max_ordinal) so RequiresCondition
    // blocks casting while the condition evaluates to false.
    Some(ParsedCondition::Not {
        condition: Box::new(ParsedCondition::QuantityComparison {
            lhs: QuantityExpr::Ref {
                qty: QuantityRef::TurnsTaken,
            },
            comparator: Comparator::LE,
            rhs: QuantityExpr::Fixed {
                value: max_ordinal as i32,
            },
        }),
    })
}

fn strip_casting_condition_suffixes(text: &str) -> &str {
    text.trim()
        .trim_end_matches(" and only as a sorcery")
        .trim_end_matches(" and only during any upkeep step")
        .trim_end_matches(" and only during any upkeep")
        .trim()
}

/// Nom combinator: parse a single timing restriction phrase from the current position.
///
/// Structured by prefix dispatch: `during` → sub-dispatch by possessive/phase,
/// `before`/`after`/`on`/`as` each dispatch independently. This avoids redundant
/// prefix matching across the 15 timing variants.
fn parse_timing_restriction(
    input: &str,
) -> nom::IResult<&str, CastingRestriction, OracleError<'_>> {
    use nom::sequence::preceded;
    alt((
        preceded(tag("during "), parse_during_phrase),
        preceded(tag("before "), parse_before_phrase),
        preceded(tag("after "), parse_after_phrase),
        preceded(
            tag("on "),
            alt((
                parse_opponent_possessive_turn,
                value(CastingRestriction::DuringYourTurn, tag("your turn")),
            )),
        ),
        value(CastingRestriction::AsSorcery, tag("as a sorcery")),
    ))
    .parse(input)
}

/// Sub-dispatch for "during [rest]" — declare steps, opponent/your phases, combat, upkeep.
fn parse_during_phrase(input: &str) -> nom::IResult<&str, CastingRestriction, OracleError<'_>> {
    use nom::sequence::preceded;
    alt((
        // Declare steps (most specific combat sub-phases)
        value(
            CastingRestriction::DeclareAttackersStep,
            alt((
                tag("the declare attackers step"),
                tag("your declare attackers step"),
                tag("declare attackers step"),
            )),
        ),
        value(
            CastingRestriction::DeclareBlockersStep,
            alt((
                tag("the declare blockers step"),
                tag("your declare blockers step"),
                tag("declare blockers step"),
            )),
        ),
        // Opponent phases: "during an opponent's [phase]" — dispatch on phase after possessive
        preceded(parse_opponent_possessive, parse_opponent_phase),
        // Your phases (must try specific phases before generic "your turn")
        value(CastingRestriction::DuringYourUpkeep, tag("your upkeep")),
        value(CastingRestriction::DuringYourEndStep, tag("your end step")),
        value(CastingRestriction::DuringYourTurn, tag("your turn")),
        // Generic upkeep (any player)
        value(
            CastingRestriction::DuringAnyUpkeep,
            alt((tag("any upkeep step"), tag("any upkeep"))),
        ),
        value(CastingRestriction::DuringCombat, tag("combat")),
    ))
    .parse(input)
}

/// Match "an opponent's " / "an opponents " possessive prefix (handles curly apostrophe).
fn parse_opponent_possessive(input: &str) -> nom::IResult<&str, &str, OracleError<'_>> {
    alt((
        tag("an opponent\u{2019}s "),
        tag("an opponent's "),
        tag("an opponents "),
    ))
    .parse(input)
}

/// After "an opponent's", dispatch on the phase keyword.
fn parse_opponent_phase(input: &str) -> nom::IResult<&str, CastingRestriction, OracleError<'_>> {
    alt((
        value(CastingRestriction::DuringOpponentsUpkeep, tag("upkeep")),
        value(CastingRestriction::DuringOpponentsEndStep, tag("end step")),
        value(CastingRestriction::DuringOpponentsTurn, tag("turn")),
    ))
    .parse(input)
}

/// "on an opponent's turn" — reuses the opponent possessive combinator.
fn parse_opponent_possessive_turn(
    input: &str,
) -> nom::IResult<&str, CastingRestriction, OracleError<'_>> {
    use nom::sequence::preceded;
    value(
        CastingRestriction::DuringOpponentsTurn,
        preceded(parse_opponent_possessive, tag("turn")),
    )
    .parse(input)
}

/// Sub-dispatch for "before [rest]" — attackers, blockers, combat damage.
fn parse_before_phrase(input: &str) -> nom::IResult<&str, CastingRestriction, OracleError<'_>> {
    alt((
        value(
            CastingRestriction::BeforeAttackersDeclared,
            tag("attackers are declared"),
        ),
        value(
            CastingRestriction::BeforeBlockersDeclared,
            tag("blockers are declared"),
        ),
        value(
            CastingRestriction::BeforeCombatDamage,
            alt((tag("the combat damage step"), tag("combat damage"))),
        ),
    ))
    .parse(input)
}

/// Sub-dispatch for "after [rest]" — blockers declared, combat. Mirror of
/// `parse_before_phrase`: `after blockers are declared` opens the post-blockers
/// combat window (CR 509.1, CR 510.1, and CR 511.1), while `after combat` (folded in from
/// the former standalone leaf) is the post-combat-phase window. Backs the class
/// printing "Cast this spell only during combat after blockers are declared."
/// (Aleatory, Chaotic Strike, Curtain of Light, Flash Foliage) alongside the
/// separately-scanned `DuringCombat`.
fn parse_after_phrase(input: &str) -> nom::IResult<&str, CastingRestriction, OracleError<'_>> {
    alt((
        value(
            CastingRestriction::AfterBlockersDeclared,
            tag("blockers are declared"),
        ),
        value(CastingRestriction::AfterCombat, tag("combat")),
    ))
    .parse(input)
}

/// Walk `text` word-by-word, collecting all timing restrictions found via nom combinators.
/// Tries `parse_timing_restriction` at each word boundary — on match, consumes the phrase
/// and advances; on miss, skips to the next word.
fn scan_timing_restrictions(text: &str) -> Vec<CastingRestriction> {
    let mut results = Vec::new();
    let mut remaining = text;
    while !remaining.is_empty() {
        if let Ok((rest, restriction)) = parse_timing_restriction(remaining) {
            if !results.contains(&restriction) {
                results.push(restriction);
            }
            remaining = rest.trim_start();
        } else {
            // Advance past the current word to the next word boundary
            remaining = remaining
                .find(' ')
                .map_or("", |i| remaining[i + 1..].trim_start());
        }
    }
    results
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::ability::{
        AdditionalCostRepeatability, AggregateFunction, BeholdCostAction, CardSelectionMode,
        ChoiceType, Comparator, ControllerRef, CountScope, DiscardSelfScope, Effect, FilterProp,
        ParsedCondition, PlayerScope, QuantityExpr, QuantityRef, SacrificeCost,
        SacrificeRequirement, TargetFilter, TypeFilter, TypedFilter,
    };
    use crate::types::keywords::Keyword;
    use crate::types::mana::{ManaColor, ManaCost};
    use crate::types::zones::Zone;

    #[test]
    fn conditional_self_payment_reads_the_full_condition_price_and_sentence() {
        assert!(parse_conditional_self_payment(
            "As long as you've discarded a card this turn, you may pay {B/R} to cast this spell."
        )
        .is_some());
        for line in [
            "As long as you've discarded a card this turn and the moon is full, you may pay {B/R} to cast this spell.",
            "As long as you've discarded a card this turn, you may pay {B/R}{unknown} to cast this spell.",
            "As long as you've discarded a card this turn, you may pay {B/R} to cast this spell from exile.",
            "As long as you've discarded a card this turn, you may pay {B/R} to cast this spell. Draw a card.",
        ] {
            assert!(parse_conditional_self_payment(line).is_none(), "{line}");
        }
    }

    #[test]
    fn cant_spend_mana_to_cast_this_spell_parses() {
        // Hogaak, Arisen Necropolis (issue #1095).
        let restrictions =
            parse_casting_restriction_line("You can't spend mana to cast this spell.")
                .expect("restriction should parse");
        assert_eq!(restrictions, vec![CastingRestriction::CantSpendMana]);
    }

    #[test]
    fn cant_spend_mana_accepts_curly_apostrophe_and_self_name_form() {
        assert_eq!(
            parse_casting_restriction_line("You can\u{2019}t spend mana to cast this spell."),
            Some(vec![CastingRestriction::CantSpendMana]),
        );
        // `~` is the self-name rewrite of the card form.
        assert_eq!(
            parse_casting_restriction_line("You can't spend mana to cast ~."),
            Some(vec![CastingRestriction::CantSpendMana]),
        );
    }

    #[test]
    fn cant_spend_mana_does_not_overmatch_other_mana_lines() {
        // A superficially similar but distinct line must not be swallowed.
        assert_eq!(
            parse_casting_restriction_line("You can't spend mana to activate abilities."),
            None,
        );
    }

    #[test]
    fn hogaak_full_card_records_restriction_and_drops_no_unimplemented_line() {
        // Issue #1095: the "can't spend mana" line previously fell through to the
        // effect parser as an `Effect::Unimplemented` ("effect_structure"). It must
        // now be captured as a structured casting restriction instead.
        let hogaak = "You can't spend mana to cast this spell.\n\
Convoke, delve (Each creature you tap while casting this spell pays for {1} or one mana of that creature's color. Each card you exile from your graveyard pays for {1}.)\n\
You may cast this card from your graveyard.\n\
Trample";
        let parsed = crate::parser::oracle::parse_oracle_text(
            hogaak,
            "Hogaak, Arisen Necropolis",
            &[],
            &[],
            &[],
        );
        assert!(
            parsed
                .casting_restrictions
                .contains(&CastingRestriction::CantSpendMana),
            "Hogaak must record CastingRestriction::CantSpendMana, got {:?}",
            parsed.casting_restrictions
        );
        let dump = format!("{:#?}", parsed);
        assert!(
            // allow-noncombinator: test assertion scanning a Debug dump, not parse dispatch
            !dump.to_lowercase().contains("spend mana to cast"),
            "the 'can't spend mana to cast' line must not remain as an Unimplemented effect"
        );
    }

    #[test]
    fn spell_cast_restriction_condition_is_preserved() {
        let restrictions = parse_casting_restriction_line(
            "Cast this spell only during the declare attackers step and only if you've been attacked this step.",
        )
        .expect("restrictions should parse");
        assert_eq!(
            restrictions,
            vec![
                CastingRestriction::DeclareAttackersStep,
                CastingRestriction::RequiresCondition {
                    condition: Some(ParsedCondition::BeenAttackedThisStep),
                },
            ]
        );
    }

    /// CR 601.3: the restriction frame is recognized bare and behind an ability word,
    /// independent of whether its condition can be represented.
    #[test]
    fn cast_this_spell_only_frame_is_recognized_with_and_without_ability_word() {
        for line in [
            "Cast this spell only if you control fewer creatures than each opponent.",
            "Cast this spell only during your end step.",
            "Hellbent — Cast this spell only if you have no cards in hand.",
        ] {
            assert!(is_cast_this_spell_only_line(line), "{line:?}");
        }
        for line in [
            "You may cast this spell as though it had flash.",
            "Cast this spell.",
            "Create three 1/1 white Soldier creature tokens.",
        ] {
            assert!(!is_cast_this_spell_only_line(line), "{line:?}");
        }
    }

    /// Reach-guard for the gap above: a representable restriction still lands as a
    /// casting restriction with no gap.
    #[test]
    fn representable_cast_only_restriction_still_parses_as_restriction() {
        let parsed = crate::parser::oracle::parse_oracle_text(
            "Cast this spell only during your end step.\nDraw a card.",
            "Test End Step Draw",
            &[],
            &["Instant".to_string()],
            &[],
        );
        assert_eq!(
            parsed.casting_restrictions,
            vec![CastingRestriction::DuringYourEndStep]
        );
        for ability in &parsed.abilities {
            let _ = crate::types::ability_visit::visit_ability_def(ability, &mut |effect| {
                assert!(
                    !matches!(effect, Effect::Unimplemented { .. }),
                    "{effect:?}"
                );
                std::ops::ControlFlow::Continue(())
            });
        }
    }

    #[test]
    fn spell_cast_restriction_parses_end_step_window() {
        let restrictions =
            parse_casting_restriction_line("Cast this spell only during your end step.")
                .expect("restrictions should parse");
        assert_eq!(restrictions, vec![CastingRestriction::DuringYourEndStep]);
    }

    #[test]
    fn spell_cast_restriction_parses_opponent_upkeep_window() {
        let restrictions =
            parse_casting_restriction_line("Cast this spell only during an opponent's upkeep.")
                .expect("restrictions should parse");
        assert_eq!(
            restrictions,
            vec![CastingRestriction::DuringOpponentsUpkeep]
        );
    }

    #[test]
    fn spell_cast_restriction_parses_any_upkeep_window() {
        let restrictions =
            parse_casting_restriction_line("Cast this spell only during any upkeep step.")
                .expect("restrictions should parse");
        assert_eq!(restrictions, vec![CastingRestriction::DuringAnyUpkeep]);
    }

    #[test]
    fn spell_cast_restriction_parses_plain_only_if_condition() {
        let restrictions = parse_casting_restriction_line(
            "Cast this spell only if you control two or more Vampires.",
        )
        .expect("restrictions should parse");
        // CR 601.3: the shared static-condition grammar owns this phrase, so the
        // restriction is the generic ObjectCount comparison — the same reading a
        // static ability with these words produces.
        assert!(
            matches!(
                restrictions.as_slice(),
                [CastingRestriction::RequiresCondition {
                    condition: Some(ParsedCondition::QuantityComparison {
                        lhs: QuantityExpr::Ref {
                            qty: QuantityRef::ObjectCount {
                                filter: TargetFilter::Typed(tf)
                            }
                        },
                        comparator: Comparator::GE,
                        rhs: QuantityExpr::Fixed { value: 2 },
                    }),
                }] if tf.controller == Some(ControllerRef::You)
                    && tf.type_filters.iter().any(|t| matches!(t, TypeFilter::Subtype(s) if s == "Vampire"))
            ),
            "got {restrictions:?}"
        );
    }

    #[test]
    fn spell_cast_restriction_splits_as_sorcery_from_condition() {
        let restrictions = parse_casting_restriction_line(
            "Cast this spell only if there are four or more card types among cards in your graveyard and only as a sorcery.",
        )
        .expect("restrictions should parse");
        assert!(
            matches!(
                restrictions.as_slice(),
                [
                    CastingRestriction::AsSorcery,
                    CastingRestriction::RequiresCondition {
                        condition: Some(ParsedCondition::QuantityComparison {
                            lhs: QuantityExpr::Ref {
                                qty: QuantityRef::DistinctCardTypes { .. }
                            },
                            comparator: Comparator::GE,
                            rhs: QuantityExpr::Fixed { value: 4 },
                        }),
                    },
                ]
            ),
            "got {restrictions:?}"
        );
    }

    #[test]
    fn spell_cast_restriction_parses_your_declare_attackers_step_variant() {
        let restrictions = parse_casting_restriction_line(
            "Cast this spell only during your declare attackers step.",
        )
        .expect("restrictions should parse");
        assert_eq!(restrictions, vec![CastingRestriction::DeclareAttackersStep]);
    }

    #[test]
    fn spell_cast_restriction_handles_on_your_turn_variant() {
        // "on your turn" (vs "during your turn") appears in compound restrictions
        let restrictions =
            parse_casting_restriction_line("Cast this spell only during combat on your turn.")
                .expect("restrictions should parse");
        assert!(restrictions.contains(&CastingRestriction::DuringCombat));
        assert!(restrictions.contains(&CastingRestriction::DuringYourTurn));
    }

    #[test]
    fn spell_cast_restriction_handles_ability_word_prefix() {
        // Ability word prefixed casting restrictions (e.g., Tragic Backstory)
        let restrictions = parse_casting_restriction_line(
            "Tragic Backstory \u{2014} Cast this spell only if a creature died this turn.",
        )
        .expect("restrictions should parse");
        // CR 700.4: "died" = moved from the battlefield to a graveyard. The shared
        // grammar spells that out as a zone-change count rather than an opaque leaf.
        assert!(
            matches!(
                restrictions.as_slice(),
                [CastingRestriction::RequiresCondition {
                    condition: Some(ParsedCondition::QuantityComparison {
                        lhs: QuantityExpr::Ref {
                            qty: QuantityRef::ZoneChangeCountThisTurn {
                                from: Some(Zone::Battlefield),
                                to: Some(Zone::Graveyard),
                                ..
                            }
                        },
                        comparator: Comparator::GE,
                        rhs: QuantityExpr::Fixed { value: 1 },
                    }),
                }]
            ),
            "got {restrictions:?}"
        );
    }

    /// The "another [<filter>] spell" condition this restriction must produce:
    /// own-cast exclusion marker + GE 1 (`parse_casting_condition`).
    fn assert_another_spell_restriction(text: &str) -> Option<TargetFilter> {
        let restrictions = parse_casting_restriction_line(text).expect("restrictions should parse");
        let [CastingRestriction::RequiresCondition {
            condition:
                Some(ParsedCondition::QuantityComparison {
                    lhs:
                        QuantityExpr::Ref {
                            qty:
                                QuantityRef::SpellsCast {
                                    scope: CountScope::Controller,
                                    filter: Some(filter),
                                    window: TurnWindow::ThisTurn,
                                },
                        },
                    comparator: Comparator::GE,
                    rhs: QuantityExpr::Fixed { value: 1 },
                }),
        }] = restrictions.as_slice()
        else {
            panic!("got {restrictions:?}");
        };
        filter
            .peel_own_cast_exclusion()
            .expect("\"another\" must carry the own-cast exclusion marker")
    }

    #[test]
    fn spell_cast_restriction_cast_another_spell_this_turn() {
        // CR 601.3: checked before the spell is cast, so "another spell" is one
        // OTHER spell (GE 1), with this spell's own cast excluded (CR 109.1) —
        // never "two spells including this one", which needed two earlier spells
        // (Illusory Angel was never castable).
        let peeled = assert_another_spell_restriction(
            "Cast this spell only if you've cast another spell this turn.",
        );
        assert_eq!(peeled, None, "any spell — no filter beyond the marker");
    }

    #[test]
    fn spell_cast_restriction_cast_another_green_spell_this_turn() {
        // Talara's Battalion: the colour filter survives inside the marker.
        let peeled = assert_another_spell_restriction(
            "Cast this spell only if you've cast another green spell this turn.",
        )
        .expect("green filter");
        let TargetFilter::Typed(typed) = peeled else {
            panic!("expected a typed filter, got {peeled:?}");
        };
        assert!(
            typed.properties.iter().any(|p| matches!(
                p,
                FilterProp::HasColor {
                    color: ManaColor::Green
                }
            )),
            "got {typed:?}"
        );
    }

    #[test]
    fn spell_cast_restriction_two_or_more_spells_keeps_threshold_two() {
        // No "another": two EARLIER spells, the plain count — unchanged.
        let restrictions = parse_casting_restriction_line(
            "Cast this spell only if you've cast two or more spells this turn.",
        )
        .expect("restrictions should parse");
        assert!(
            matches!(
                restrictions.as_slice(),
                [CastingRestriction::RequiresCondition {
                    condition: Some(ParsedCondition::QuantityComparison {
                        lhs: QuantityExpr::Ref {
                            qty: QuantityRef::SpellsCast {
                                scope: CountScope::Controller,
                                filter: None,
                                window: TurnWindow::ThisTurn
                            }
                        },
                        comparator: Comparator::GE,
                        rhs: QuantityExpr::Fixed { value: 2 },
                    }),
                }]
            ),
            "got {restrictions:?}"
        );
    }

    #[test]
    fn spell_cast_restriction_parses_negative_self_condition() {
        for text in [
            "You can't cast ~ if you've played a land this turn.",
            "You cannot cast this spell if you have played a land this turn.",
            "You can\u{2019}t cast ~ if you played a land this turn.",
        ] {
            let restrictions =
                parse_casting_restriction_line(text).expect("restrictions should parse");
            assert!(
                matches!(
                    restrictions.as_slice(),
                    [CastingRestriction::RequiresCondition {
                        condition: Some(ParsedCondition::Not { condition }),
                    }] if matches!(**condition, ParsedCondition::QuantityComparison {
                        lhs: QuantityExpr::Ref {
                            qty: QuantityRef::LandsPlayedThisTurn { .. }
                        },
                        comparator: Comparator::GE,
                        rhs: QuantityExpr::Fixed { value: 1 },
                    })
                ),
                "text={text:?} got {restrictions:?}"
            );
        }
    }

    #[test]
    fn spell_cast_restriction_does_not_consume_generic_spell_subject() {
        assert_eq!(
            parse_casting_restriction_line(
                "You can't cast creature spells if you've played a land this turn.",
            ),
            None
        );
        assert_eq!(
            parse_casting_restriction_line(
                "You can't cast cards from graveyards if you've played a land this turn.",
            ),
            None
        );
    }

    #[test]
    fn spell_cast_restriction_parses_negative_self_unless_condition() {
        let restrictions = parse_casting_restriction_line(
            "You can't cast ~ unless an opponent lost life this turn.",
        )
        .expect("restrictions should parse");

        assert!(
            matches!(
                restrictions.as_slice(),
                [CastingRestriction::RequiresCondition {
                    condition: Some(ParsedCondition::QuantityComparison {
                        lhs: QuantityExpr::Ref {
                            qty: QuantityRef::LifeLost { .. }
                        },
                        comparator: Comparator::GE,
                        rhs: QuantityExpr::Fixed { value: 1 },
                    }),
                }]
            ),
            "got {restrictions:?}"
        );
    }

    #[test]
    fn spell_cast_restriction_handles_combat_on_your_turn_before_blockers() {
        let restrictions = parse_casting_restriction_line(
            "Cast this spell only during combat on your turn before blockers are declared.",
        )
        .expect("restrictions should parse");
        assert!(restrictions.contains(&CastingRestriction::DuringCombat));
        assert!(restrictions.contains(&CastingRestriction::DuringYourTurn));
        assert!(restrictions.contains(&CastingRestriction::BeforeBlockersDeclared));
    }

    /// CR 509.1 + CR 510.1 + CR 511.1: the "after blockers are declared" window
    /// used to be dropped — `during combat` matched and stranded the remainder,
    /// leaving the spell castable during all of combat. The line must now emit
    /// both `DuringCombat` and `AfterBlockersDeclared` (and NOT the opposite
    /// `BeforeBlockersDeclared` window). Backs Aleatory, Chaotic Strike, Curtain
    /// of Light, and Flash Foliage, which all print this exact line.
    #[test]
    fn spell_cast_restriction_handles_combat_after_blockers() {
        let restrictions = parse_casting_restriction_line(
            "Cast this spell only during combat after blockers are declared.",
        )
        .expect("restrictions should parse");
        assert!(restrictions.contains(&CastingRestriction::DuringCombat));
        assert!(restrictions.contains(&CastingRestriction::AfterBlockersDeclared));
        assert!(!restrictions.contains(&CastingRestriction::BeforeBlockersDeclared));
    }

    /// Regression: folding the former standalone `after combat` leaf into the
    /// `after` prefix sub-dispatch (`parse_after_phrase`) must preserve the
    /// post-combat-phase window.
    #[test]
    fn spell_cast_restriction_after_combat_still_parses() {
        let restrictions =
            parse_casting_restriction_line("Cast this spell only after combat on your turn.")
                .expect("restrictions should parse");
        assert!(restrictions.contains(&CastingRestriction::AfterCombat));
    }

    /// The blight count is parameterized, not enumerated — every count parses to the
    /// same `Optional` shape with `AbilityCost::Blight { count }`.
    #[test]
    fn parse_additional_cost_optional_blight_counts() {
        for count in [1, 2] {
            let lower =
                format!("as an additional cost to cast this spell, you may blight {count}.");
            let raw = format!("As an additional cost to cast this spell, you may blight {count}.");
            let result = parse_additional_cost_line(&lower, &raw);
            assert_eq!(
                result,
                Some(AdditionalCost::Optional {
                    cost: AbilityCost::Blight {
                        count: BlightCount::Fixed(count),
                    },
                    printed_additional_cost_ordinal: None,
                    repeatability: crate::types::ability::AdditionalCostRepeatability::Once,
                }),
                "blight {count}"
            );
        }
    }

    #[test]
    fn parse_additional_cost_optional_behold() {
        let lower =
            "as an additional cost to cast this spell, you may behold a dragon. (you may choose a dragon you control or reveal a dragon card from your hand.)";
        let raw =
            "As an additional cost to cast this spell, you may behold a Dragon. (You may choose a Dragon you control or reveal a Dragon card from your hand.)";
        let result = parse_additional_cost_line(lower, raw);
        match result {
            Some(AdditionalCost::Optional {
                cost:
                    AbilityCost::Behold {
                        count: 1,
                        filter: TargetFilter::Typed(filter),
                        action: BeholdCostAction::ChooseOrReveal,
                        ..
                    },
                printed_additional_cost_ordinal: None,
                repeatability: AdditionalCostRepeatability::Once,
            }) => {
                assert!(filter
                    .type_filters
                    .iter()
                    .any(|tf| matches!(tf, TypeFilter::Subtype(name) if name == "Dragon")));
            }
            other => panic!("Expected Optional(Behold Dragon), got {other:?}"),
        }
    }

    #[test]
    fn parse_additional_cost_behold_or_pay() {
        let lower =
            "as an additional cost to cast this spell, behold an elf or pay {2}. (to behold an elf, choose an elf you control or reveal an elf card from your hand.)";
        let raw =
            "As an additional cost to cast this spell, behold an Elf or pay {2}. (To behold an Elf, choose an Elf you control or reveal an Elf card from your hand.)";
        let result = parse_additional_cost_line(lower, raw);
        match result {
            Some(AdditionalCost::Choice(costs)) => {
                assert_eq!(costs.len(), 2);
                match &costs[0] {
                    AbilityCost::Behold {
                        count: 1,
                        filter: TargetFilter::Typed(filter),
                        action: BeholdCostAction::ChooseOrReveal,
                        ..
                    } => {
                        assert!(filter
                            .type_filters
                            .iter()
                            .any(|tf| matches!(tf, TypeFilter::Subtype(name) if name == "Elf")));
                    }
                    _ => panic!("Expected Behold as first choice"),
                }
                match &costs[1] {
                    AbilityCost::Mana { cost } => {
                        assert_eq!(*cost, ManaCost::generic(2));
                    }
                    _ => panic!("Expected Mana as second choice"),
                }
            }
            other => panic!("Expected Choice(Behold Elf, Mana {{2}}), got {other:?}"),
        }
    }

    #[test]
    fn parse_additional_cost_mandatory_behold_and_exile() {
        let lower =
            "as an additional cost to cast this spell, behold an elemental and exile it. (exile an elemental you control or an elemental card from your hand.)";
        let raw =
            "As an additional cost to cast this spell, behold an Elemental and exile it. (Exile an Elemental you control or an Elemental card from your hand.)";
        let result = parse_additional_cost_line(lower, raw);
        match result {
            Some(AdditionalCost::Required(AbilityCost::Behold {
                count: 1,
                filter: TargetFilter::Typed(filter),
                action: BeholdCostAction::ExileChosen,
                ..
            })) => {
                assert!(filter
                    .type_filters
                    .iter()
                    .any(|tf| matches!(tf, TypeFilter::Subtype(name) if name == "Elemental")));
            }
            other => panic!("Expected Required(Behold Elemental exile), got {other:?}"),
        }
    }

    /// CR 701.4a + CR 601.2b/f: the SPELLED-OUT choose-or-reveal behold cost
    /// printed without the "behold" keyword (Monstrous Emergence) parses to the
    /// same `Behold { ChooseOrReveal }` shape as the keyword form.
    #[test]
    fn parse_additional_cost_spelled_out_choose_or_reveal_behold() {
        let lower =
            "as an additional cost to cast this spell, choose a creature you control or reveal a creature card from your hand.";
        let raw =
            "As an additional cost to cast this spell, choose a creature you control or reveal a creature card from your hand.";
        let result = parse_additional_cost_line(lower, raw);
        match result {
            Some(AdditionalCost::Required(AbilityCost::Behold {
                count: 1,
                filter: TargetFilter::Typed(filter),
                action: BeholdCostAction::ChooseOrReveal,
                ..
            })) => {
                assert!(
                    filter
                        .type_filters
                        .iter()
                        .any(|tf| matches!(tf, TypeFilter::Creature)),
                    "spelled-out behold must carry the bare creature type filter: {filter:?}"
                );
            }
            other => panic!("Expected Required(Behold creature ChooseOrReveal), got {other:?}"),
        }
    }

    #[test]
    fn additional_cost_instead_declines_mismatched_reveal_or_choose() {
        // Synthetic: every printed choose-or-reveal cost names the same quality in
        // both legs (nearest: Dragon's Fire). A mismatched Goblin leg tests that
        // the grammar rejects different filters instead of dropping one leg.
        let raw = "As an additional cost to cast this spell, you may reveal a Dragon card from your hand or choose a Goblin you control.";
        let cost = parse_additional_cost_line(&raw.to_ascii_lowercase(), raw);
        assert!(
            matches!(
                cost,
                Some(AdditionalCost::Optional {
                    cost: AbilityCost::Unimplemented { .. },
                    ..
                })
            ),
            "{cost:?}"
        );
    }

    /// CR 701.4a + CR 601.2b/f (coverage honesty): a choose-behold cost whose
    /// alternative leg is NOT a recognized behold-reveal alternative (Close
    /// Encounter: "or a warped creature card you own in exile") must surface an
    /// honest unimplemented cost — NOT silently drop the alternative leg and
    /// misparse only "choose a creature you control" as a `TargetOnly` cost.
    /// Reverting the prefix guard regresses this assertion: the line would parse
    /// to `Required(EffectCost { TargetOnly { .. } })` (false green).
    #[test]
    fn parse_additional_cost_choose_behold_unrecognized_alternative_is_unimplemented() {
        let lower =
            "as an additional cost to cast this spell, choose a creature you control or a warped creature card you own in exile.";
        let raw =
            "As an additional cost to cast this spell, choose a creature you control or a warped creature card you own in exile.";
        let result = parse_additional_cost_line(lower, raw);
        match result {
            Some(AdditionalCost::Required(AbilityCost::Unimplemented { description })) => {
                assert_eq!(
                    description,
                    "choose a creature you control or a warped creature card you own in exile",
                    "unimplemented cost must preserve the full unrecognized line"
                );
            }
            other => panic!("Close Encounter must surface Required(Unimplemented), got {other:?}"),
        }
    }

    #[test]
    fn parse_additional_cost_behold_multiple_objects() {
        let lower = "as an additional cost to cast this spell, behold three elementals.";
        let raw = "As an additional cost to cast this spell, behold three Elementals.";
        let result = parse_additional_cost_line(lower, raw);
        match result {
            Some(AdditionalCost::Required(AbilityCost::Behold {
                count: 3,
                filter: TargetFilter::Typed(filter),
                action: BeholdCostAction::ChooseOrReveal,
                ..
            })) => {
                assert!(filter
                    .type_filters
                    .iter()
                    .any(|tf| matches!(tf, TypeFilter::Subtype(name) if name == "Elemental")));
            }
            other => panic!("Expected Required(Behold three Elementals), got {other:?}"),
        }
    }

    /// Both the blight count and the generic-mana alternative are parameterized —
    /// the `(blight N, pay {M})` pair varies independently of the `Choice` shape.
    #[test]
    fn parse_additional_cost_choice_blight_or_pay_counts() {
        for (blight, generic) in [(2, 1), (1, 3)] {
            let lower = format!(
                "as an additional cost to cast this spell, blight {blight} or pay {{{generic}}}."
            );
            let raw = format!(
                "As an additional cost to cast this spell, blight {blight} or pay {{{generic}}}."
            );
            let result = parse_additional_cost_line(&lower, &raw);
            match result {
                Some(AdditionalCost::Choice(costs)) => {
                    assert_eq!(costs.len(), 2);
                    match &costs[0] {
                        AbilityCost::Blight {
                            count: BlightCount::Fixed(count),
                        } => {
                            assert_eq!(*count, blight);
                        }
                        _ => panic!("Expected Blight as first choice"),
                    }
                    match &costs[1] {
                        AbilityCost::Mana { cost } => {
                            assert_eq!(
                                *cost,
                                ManaCost::Cost {
                                    generic,
                                    shards: vec![]
                                }
                            );
                        }
                        _ => panic!("Expected Mana as second choice"),
                    }
                }
                other => {
                    panic!("blight {blight} or pay {{{generic}}}: expected Choice, got {other:?}")
                }
            }
        }
    }

    #[test]
    fn parse_additional_cost_mandatory_blight() {
        let lower = "as an additional cost to cast this spell, blight 2.";
        let raw = "As an additional cost to cast this spell, blight 2.";
        let result = parse_additional_cost_line(lower, raw);
        assert_eq!(
            result,
            Some(AdditionalCost::Required(AbilityCost::Blight {
                count: BlightCount::Fixed(2),
            }))
        );
    }

    #[test]
    fn parse_additional_cost_discard_or_pay_life() {
        let lower = "as an additional cost to cast this spell, discard a card or pay 3 life.";
        let raw = "As an additional cost to cast this spell, discard a card or pay 3 life.";
        let result = parse_additional_cost_line(lower, raw);
        match result {
            Some(AdditionalCost::Choice(costs)) => {
                assert_eq!(costs.len(), 2);
                match &costs[0] {
                    AbilityCost::Discard {
                        count: QuantityExpr::Fixed { value: 1 },
                        selection: CardSelectionMode::Chosen,
                        ..
                    } => {}
                    _ => panic!("Expected Discard as first choice"),
                }
                match &costs[1] {
                    AbilityCost::PayLife {
                        amount: QuantityExpr::Fixed { value: 3 },
                    } => {}
                    _ => panic!("Expected PayLife as second choice"),
                }
            }
            other => panic!("Expected Choice(Discard, PayLife), got {:?}", other),
        }
    }

    /// CR 601.2f + CR 601.2h: Ruthless Disposal's two " and "-joined costs are
    /// both required, so neither leg may be dropped.
    #[test]
    fn parse_additional_cost_and_joined_costs_are_both_required() {
        let raw =
            "As an additional cost to cast this spell, discard a card and sacrifice a creature.";
        let lower = raw.to_lowercase();
        assert_eq!(
            parse_additional_cost_line(&lower, raw),
            Some(AdditionalCost::Required(AbilityCost::Composite {
                costs: vec![
                    AbilityCost::Discard {
                        count: QuantityExpr::Fixed { value: 1 },
                        filter: None,
                        selection: CardSelectionMode::Chosen,
                        self_scope: DiscardSelfScope::FromHand,
                    },
                    AbilityCost::Sacrifice(SacrificeCost::count(
                        TargetFilter::Typed(TypedFilter::creature()),
                        1,
                    )),
                ],
            }))
        );
    }

    /// The conjunction arm must not capture a line whose " and " is inside a
    /// single cost (Liquid Fire's number range).
    #[test]
    fn parse_additional_cost_and_inside_one_cost_keeps_its_parse() {
        let raw = "As an additional cost to cast this spell, choose a number between 0 and 5.";
        let lower = raw.to_lowercase();
        let Some(AdditionalCost::Required(AbilityCost::EffectCost { effect })) =
            parse_additional_cost_line(&lower, raw)
        else {
            panic!("Liquid Fire must stay a Required EffectCost");
        };
        assert!(
            matches!(
                *effect,
                Effect::Choose {
                    choice_type: ChoiceType::NumberRange {
                        min: 0,
                        max: Some(5),
                        ..
                    },
                    ..
                }
            ),
            "{effect:?}"
        );
    }

    #[test]
    fn parse_additional_cost_sacrifice_or_mana() {
        let lower = "as an additional cost to cast this spell, sacrifice a creature or pay {2}.";
        let raw = "As an additional cost to cast this spell, sacrifice a creature or pay {2}.";
        let result = parse_additional_cost_line(lower, raw);
        match result {
            Some(AdditionalCost::Choice(costs)) => {
                assert_eq!(costs.len(), 2);
                match &costs[0] {
                    AbilityCost::Sacrifice(_) => {}
                    _ => panic!("Expected Sacrifice as first choice"),
                }
                match &costs[1] {
                    AbilityCost::Mana { .. } => {}
                    _ => panic!("Expected Mana as second choice"),
                }
            }
            other => panic!("Expected Choice(Sacrifice, Mana), got {:?}", other),
        }
    }

    #[test]
    fn parse_additional_cost_sacrifice_compound_type_not_choice() {
        // "sacrifice an artifact or creature" is a single sacrifice cost, not a choice.
        // The " or " split fails because "creature" alone is Unimplemented, correctly
        // falling through to the mandatory single-cost path which parses the full filter.
        let lower = "as an additional cost to cast this spell, sacrifice an artifact or creature.";
        let raw = "As an additional cost to cast this spell, sacrifice an artifact or creature.";
        let result = parse_additional_cost_line(lower, raw);
        match result {
            Some(AdditionalCost::Required(AbilityCost::Sacrifice(ref sac))) => {
                assert_eq!(sac.requirement.fixed_count(), Some(1));
                assert!(
                    matches!(&sac.target, TargetFilter::Or { .. }),
                    "Expected Or filter, got {:?}",
                    sac.target
                );
            }
            other => panic!("Expected Required(Sacrifice {{ Or, 1 }}), got {:?}", other),
        }
    }

    #[test]
    fn parse_additional_cost_sacrifice_creature() {
        let lower = "as an additional cost to cast this spell, sacrifice a creature.";
        let raw = "As an additional cost to cast this spell, sacrifice a creature.";
        let result = parse_additional_cost_line(lower, raw);
        match result {
            Some(AdditionalCost::Required(AbilityCost::Sacrifice(ref sac)))
                if sac.requirement.fixed_count() == Some(1) => {}
            other => panic!("Expected Required(Sacrifice), got {:?}", other),
        }
    }

    #[test]
    fn parse_additional_cost_discard_card() {
        let lower = "as an additional cost to cast this spell, discard a card.";
        let raw = "As an additional cost to cast this spell, discard a card.";
        let result = parse_additional_cost_line(lower, raw);
        match result {
            Some(AdditionalCost::Required(AbilityCost::Discard {
                count: QuantityExpr::Fixed { value: 1 },
                ..
            })) => {}
            other => panic!("Expected Required(Discard), got {:?}", other),
        }
    }

    /// CR 107.3a + CR 601.2b: the X of an additional discard cost is announced
    /// while casting, so the count stays symbolic (Firestorm, Devastating Dreams).
    #[test]
    fn parse_additional_cost_discard_x_cards_keeps_x() {
        let x = QuantityExpr::Ref {
            qty: QuantityRef::Variable {
                name: "X".to_string(),
            },
        };
        for (lower, raw, selection) in [
            (
                "as an additional cost to cast this spell, discard x cards.",
                "As an additional cost to cast this spell, discard X cards.",
                CardSelectionMode::Chosen,
            ),
            (
                "as an additional cost to cast this spell, discard x cards at random.",
                "As an additional cost to cast this spell, discard X cards at random.",
                CardSelectionMode::Random,
            ),
        ] {
            match parse_additional_cost_line(lower, raw) {
                Some(AdditionalCost::Required(AbilityCost::Discard {
                    count,
                    filter: None,
                    selection: parsed,
                    ..
                })) if count == x && parsed == selection => {}
                other => panic!("Expected Required(Discard X) for {raw:?}, got {other:?}"),
            }
        }
    }

    #[test]
    fn parse_additional_cost_pay_life() {
        let lower = "as an additional cost to cast this spell, pay 3 life.";
        let raw = "As an additional cost to cast this spell, pay 3 life.";
        let result = parse_additional_cost_line(lower, raw);
        assert_eq!(
            result,
            Some(AdditionalCost::Required(AbilityCost::PayLife {
                amount: QuantityExpr::Fixed { value: 3 }
            }))
        );
    }

    #[test]
    fn parse_additional_cost_pay_x_life() {
        let lower = "as an additional cost to cast this spell, pay x life.";
        let raw = "As an additional cost to cast this spell, pay X life.";
        let result = parse_additional_cost_line(lower, raw);
        assert_eq!(
            result,
            Some(AdditionalCost::Required(AbilityCost::PayLife {
                amount: QuantityExpr::Ref {
                    qty: QuantityRef::Variable {
                        name: "X".to_string()
                    }
                }
            }))
        );
    }

    #[test]
    fn parse_additional_cost_exile_x_cards_from_graveyard() {
        let lower = "as an additional cost to cast this spell, exile x cards from your graveyard.";
        let raw = "As an additional cost to cast this spell, exile X cards from your graveyard.";
        let result = parse_additional_cost_line(lower, raw);
        assert_eq!(
            result,
            Some(AdditionalCost::Required(AbilityCost::Exile {
                count: crate::types::ability::EXILE_COST_X,
                zone: Some(crate::types::zones::Zone::Graveyard),
                filter: None,
            }))
        );
    }

    #[test]
    fn parse_additional_cost_exile_x_typed_creature_cards_from_graveyard() {
        let lower =
            "as an additional cost to cast this spell, exile x creature cards from your graveyard.";
        let raw =
            "As an additional cost to cast this spell, exile X creature cards from your graveyard.";
        match parse_additional_cost_line(lower, raw) {
            Some(AdditionalCost::Required(AbilityCost::Exile {
                count,
                zone,
                filter,
            })) => {
                assert_eq!(count, crate::types::ability::EXILE_COST_X);
                assert_eq!(zone, Some(Zone::Graveyard));
                let Some(TargetFilter::Typed(tf)) = filter else {
                    panic!("the creature restriction must survive as a typed filter");
                };
                assert!(tf.type_filters.contains(&TypeFilter::Creature));
                assert!(tf.properties.contains(&FilterProp::InZone {
                    zone: Zone::Graveyard
                }));
            }
            other => panic!("Expected Required(Exile X creature cards), got {other:?}"),
        }
    }

    #[test]
    fn parse_additional_cost_optional_sacrifice() {
        let lower = "as an additional cost to cast this spell, you may sacrifice an artifact.";
        let raw = "As an additional cost to cast this spell, you may sacrifice an artifact.";
        let result = parse_additional_cost_line(lower, raw);
        match result {
            Some(AdditionalCost::Optional {
                cost: AbilityCost::Sacrifice(ref sac),
                printed_additional_cost_ordinal: None,
                repeatability: AdditionalCostRepeatability::Once,
            }) if sac.requirement.fixed_count() == Some(1) => {}
            other => panic!("Expected Optional(Sacrifice), got {:?}", other),
        }
    }

    /// Issue #2415: Rottenmouth Viper — optional sacrifice any number + trailing reduction.
    #[test]
    fn parse_additional_cost_optional_sacrifice_any_number_nonland() {
        let lower = "as an additional cost to cast this spell, you may sacrifice any number of nonland permanents.";
        let raw =
            "As an additional cost to cast this spell, you may sacrifice any number of nonland permanents.";
        let result = parse_additional_cost_line(lower, raw);
        match result {
            Some(AdditionalCost::Optional {
                cost: AbilityCost::Sacrifice(ref sac),
                printed_additional_cost_ordinal: None,
                repeatability: AdditionalCostRepeatability::Once,
            }) if sac.requirement == SacrificeRequirement::Variable => {}
            other => panic!("Expected Optional(Sacrifice any number), got {:?}", other),
        }
    }

    #[test]
    fn parse_additional_cost_optional_exile_any_number_from_hand() {
        // March of Otherworldly Light, verbatim: the "any number" quantity
        // lowers to the typed exile sentinel instead of the EffectCost
        // fallback, so card data records the quantity the Oracle text prints.
        let raw = "As an additional cost to cast this spell, you may exile any number of white cards from your hand.";
        let lower = raw.to_lowercase();
        match parse_additional_cost_line(&lower, raw) {
            Some(AdditionalCost::Optional {
                cost:
                    AbilityCost::Exile {
                        count,
                        zone,
                        filter,
                    },
                printed_additional_cost_ordinal: None,
                repeatability: AdditionalCostRepeatability::Once,
            }) if count == crate::types::ability::EXILE_COST_ANY_NUMBER => {
                assert_eq!(zone, Some(crate::types::zones::Zone::Hand));
                assert!(filter.is_some());
            }
            other => panic!("Expected Optional(Exile any number), got {:?}", other),
        }
    }

    #[test]
    fn parse_additional_cost_optional_exile_any_number_from_graveyard() {
        // Gorex, the Tombshell, verbatim: the graveyard sibling of the March
        // shape lowers to the same sentinel with its own zone and filter.
        let raw = "As an additional cost to cast this spell, you may exile any number of creature cards from your graveyard.";
        let lower = raw.to_lowercase();
        match parse_additional_cost_line(&lower, raw) {
            Some(AdditionalCost::Optional {
                cost:
                    AbilityCost::Exile {
                        count,
                        zone,
                        filter,
                    },
                printed_additional_cost_ordinal: None,
                repeatability: AdditionalCostRepeatability::Once,
            }) if count == crate::types::ability::EXILE_COST_ANY_NUMBER => {
                assert_eq!(zone, Some(crate::types::zones::Zone::Graveyard));
                assert!(filter.is_some());
            }
            other => panic!("Expected Optional(Exile any number), got {:?}", other),
        }
    }

    #[test]
    fn split_rottenmouth_additional_cost_trailing_reduction() {
        let raw = "As an additional cost to cast this spell, you may sacrifice any number of nonland permanents. This spell costs {1} less to cast for each permanent sacrificed this way.";
        let lower = raw.to_lowercase();
        let (cost_line, trailing) = split_additional_cost_trailing_spell_reduction(raw, &lower);
        let trailing = trailing.expect("trailing cost-reduction sentence");
        assert_eq!(
            cost_line,
            "As an additional cost to cast this spell, you may sacrifice any number of nonland permanents"
        );
        assert_eq!(
            trailing,
            "This spell costs {1} less to cast for each permanent sacrificed this way."
        );
    }

    /// CR 207.2c + CR 207.2d: the additional-cost recognizer reads the text
    /// after a label of any length, and nothing that is not an additional cost.
    #[test]
    fn additional_cost_line_text_reads_the_cost_after_a_label() {
        const COST: &str = "As an additional cost to cast this spell, discard a card.";
        assert_eq!(
            additional_cost_line_text(
                "One Two Three Four Five — As an additional cost to cast this spell, discard a card."
            ),
            Some(COST)
        );
        assert_eq!(additional_cost_line_text(COST), Some(COST));
        assert_eq!(
            additional_cost_line_text(
                "Raid — If you attacked this turn, you may pay {U} rather than pay this spell's mana cost."
            ),
            None
        );
        assert_eq!(
            additional_cost_line_text(
                "+ {1} — As an additional cost to cast this spell, discard a card."
            ),
            None,
            "a prefix with a mana symbol is not a label"
        );
        assert_eq!(additional_cost_line_text("Trample"), None);
    }

    /// CR 118.8: after any label, only a cost on this spell is read; an unlabeled line keeps its
    /// route.
    #[test]
    fn additional_cost_line_text_reads_only_a_cost_on_this_spell_after_a_label() {
        const COST: &str = "As an additional cost to cast this spell, discard a card.";
        assert_eq!(
            additional_cost_line_text(
                "Threshold — As an additional cost to cast this spell, discard a card."
            ),
            Some(COST),
            "an ability word with a mapped condition is still stripped"
        );
        assert_eq!(
            additional_cost_line_text(
                "Fallen Warrior — As an additional cost to cast this spell, discard a card."
            ),
            Some(COST),
            "a flavor word is still stripped"
        );
        assert_eq!(
            additional_cost_line_text(
                "Rally — As an additional cost to cast creature spells, sacrifice a creature."
            ),
            None
        );
        assert_eq!(
            additional_cost_line_text(
                "As an additional cost to cast creature spells, you may pay any amount of mana."
            ),
            Some("As an additional cost to cast creature spells, you may pay any amount of mana."),
            "an unlabeled line keeps its existing route"
        );
    }

    // CR 207.2c + CR 207.2d: only a label that names no keyword term is read past (see
    // label_names_rules_term).
    #[test]
    fn additional_cost_line_text_reads_past_only_a_label_that_names_no_rules_term() {
        const COST: &str = "As an additional cost to cast this spell, discard a card.";
        const REFUSED: &[&str] = &[
            "Companion",
            "Partner",
            "Suspend 4",
            "Awaken 3",
            "Impending 4",
            "Reinforce 2",
            "Prize",
            "Solved",
            "To solve",
            "Boast",
            "Exhaust",
            "Power-up",
            "Forecast",
            "Visit",
            "Max speed",
            "∞",
            "Ward",
            "Echo",
            "Equip",
            "Cumulative upkeep",
            "Morph",
            "Ninjutsu",
            "Kicker",
            "Cycling",
            "Flashback",
            "Escape",
            "Crew 3",
            "Flying",
            "Trample",
            "First strike",
            "Protection from red",
            "Partner with Pir",
            "Affinity",
            "Affinity for artifacts",
            "Enchant creature",
            "Hexproof from black",
            "Swampcycling",
            "Islandwalk",
            "Desertwalk",
            "Champion a Faerie",
            "Goblin offering",
            "Bands with other Legends",
            "Friends forever",
            "Character select",
            "Father & son",
            "Survivors",
            "Megamorph",
            "Multikicker",
            "Double agenda",
            "Choose a Background",
            "Basic landcycling",
            "Commander ninjutsu",
            "Totem armor",
            "Discover 3",
            "Adapt 2",
            "Scry 2",
            "Collect evidence 4",
            "Venture into Undercity",
            "Specialize",
            "Augment",
            "Double team",
            "Starting intensity",
            "Level 2",
            "I",
            "I, II",
            "• Khans",
            "Increment",
            "Echo of the Lost",
            "Echo of the First Murder",
        ];
        const READ_PAST: &[&str] = &[
            "Fallen Warrior",
            "Frenzied Metabolism",
            "Titanic",
            "Tragic Backstory",
            "One Two Three Four Five",
            "Threshold",
            "Rally",
            "Landfall",
            "Strive",
            "Channel",
            "Descend 4",
            "Opus",
            "Grant an Advantage",
            "Wardens Unite",
            "Flashpoint",
            "Echoing Call",
            "Wind Walk",
        ];
        let mut mismatches = Vec::new();
        for label in REFUSED {
            let line = format!("{label} — {COST}");
            if let Some(read) = additional_cost_line_text(&line) {
                mismatches.push(format!("{label}: read {read:?}"));
            }
        }
        for label in READ_PAST {
            let line = format!("{label} — {COST}");
            let read = additional_cost_line_text(&line);
            if read != Some(COST) {
                mismatches.push(format!("{label}: read {read:?}"));
            }
        }
        assert!(mismatches.is_empty(), "{mismatches:?}");
    }

    #[test]
    fn parse_additional_cost_reveal_type_or_pay() {
        let lower =
            "as an additional cost to cast this spell, reveal a dragon card from your hand or pay {1}.";
        let raw =
            "As an additional cost to cast this spell, reveal a Dragon card from your hand or pay {1}.";
        let result = parse_additional_cost_line(lower, raw);
        match result {
            Some(AdditionalCost::Choice(costs)) => {
                assert_eq!(costs.len(), 2);
                match &costs[0] {
                    AbilityCost::Reveal {
                        count: QuantityExpr::Fixed { value: 1 },
                        filter: Some(_),
                        shared_quality: _,
                    } => {}
                    _ => panic!("Expected Reveal as first choice"),
                }
                match &costs[1] {
                    AbilityCost::Mana { .. } => {}
                    _ => panic!("Expected Mana as second choice"),
                }
            }
            other => panic!("Expected Choice(Reveal, Mana), got {:?}", other),
        }
    }

    #[test]
    fn parse_additional_cost_reveal_type_mandatory() {
        let lower =
            "as an additional cost to cast this spell, reveal a creature card from your hand.";
        let raw =
            "As an additional cost to cast this spell, reveal a creature card from your hand.";
        let result = parse_additional_cost_line(lower, raw);
        match result {
            Some(AdditionalCost::Required(AbilityCost::Reveal {
                count: QuantityExpr::Fixed { value: 1 },
                filter: Some(_),
                shared_quality: _,
            })) => {}
            other => panic!("Expected Required(Reveal with filter), got {:?}", other),
        }
    }

    #[test]
    fn parse_additional_cost_sacrifice_land() {
        let lower = "as an additional cost to cast this spell, sacrifice a land.";
        let raw = "As an additional cost to cast this spell, sacrifice a land.";
        let result = parse_additional_cost_line(lower, raw);
        match result {
            Some(AdditionalCost::Required(AbilityCost::Sacrifice(ref sac)))
                if sac.requirement.fixed_count() == Some(1) => {}
            other => panic!("Expected Required(Sacrifice), got {:?}", other),
        }
    }

    /// Dusk Mangler — three-way additional cost choice: sacrifice a creature,
    /// discard a card, or pay 4 life. This tests the multi-option Choice path
    /// (issue #10442).
    #[test]
    fn parse_additional_cost_dusk_mangler_three_options() {
        let lower =
            "as an additional cost to cast this spell, sacrifice a creature, discard a card, or pay 4 life.";
        let raw =
            "As an additional cost to cast this spell, sacrifice a creature, discard a card, or pay 4 life.";
        let result = parse_additional_cost_line(lower, raw);
        match result {
            Some(AdditionalCost::Choice(costs)) => {
                assert_eq!(costs.len(), 3, "Dusk Mangler has three options");
                // Option 0: sacrifice a creature
                match &costs[0] {
                    AbilityCost::Sacrifice(ref sac) => {
                        assert_eq!(sac.requirement.fixed_count(), Some(1));
                        let TargetFilter::Typed(tf) = &sac.target else {
                            panic!("expected Typed filter for sacrifice");
                        };
                        assert!(tf
                            .type_filters
                            .iter()
                            .any(|t| matches!(t, TypeFilter::Creature)));
                    }
                    _ => panic!("Expected Sacrifice as first choice"),
                }
                // Option 1: discard a card
                match &costs[1] {
                    AbilityCost::Discard {
                        count: QuantityExpr::Fixed { value: 1 },
                        selection: CardSelectionMode::Chosen,
                        self_scope: DiscardSelfScope::FromHand,
                        ..
                    } => {}
                    _ => panic!("Expected Discard as second choice"),
                }
                // Option 2: pay 4 life
                match &costs[2] {
                    AbilityCost::PayLife {
                        amount: QuantityExpr::Fixed { value: 4 },
                    } => {}
                    _ => panic!("Expected PayLife as third choice"),
                }
            }
            other => panic!("Expected Choice with 3 options, got {other:?}"),
        }
    }

    /// CR 601.2b: in a two-way choice whose second leg joins types with " or "
    /// (Annihilating Glare / Deadly Precision: "pay {4} or sacrifice an
    /// artifact or creature"; Final Payment: "pay 5 life or sacrifice a
    /// creature or enchantment"), that " or " stays inside the sacrifice leg —
    /// the line is still a two-way `Choice`, not three legs or one cost.
    #[test]
    fn parse_additional_cost_two_way_choice_keeps_type_disjunction_in_leg() {
        for (raw, first_is_mana, second_types) in [
            (
                "As an additional cost to cast this spell, pay {4} or sacrifice an artifact or creature.",
                true,
                [TypeFilter::Artifact, TypeFilter::Creature],
            ),
            (
                "As an additional cost to cast this spell, pay 5 life or sacrifice a creature or enchantment.",
                false,
                [TypeFilter::Creature, TypeFilter::Enchantment],
            ),
        ] {
            let lower = raw.to_lowercase();
            let Some(AdditionalCost::Choice(costs)) = parse_additional_cost_line(&lower, raw)
            else {
                panic!("{raw}: expected a two-way Choice");
            };
            assert_eq!(costs.len(), 2, "{raw}: {costs:?}");
            if first_is_mana {
                assert!(
                    matches!(&costs[0], AbilityCost::Mana { cost } if cost.mana_value() == 4),
                    "{raw}: {:?}",
                    costs[0]
                );
            } else {
                assert!(
                    matches!(
                        costs[0],
                        AbilityCost::PayLife {
                            amount: QuantityExpr::Fixed { value: 5 }
                        }
                    ),
                    "{raw}: {:?}",
                    costs[0]
                );
            }
            let AbilityCost::Sacrifice(sac) = &costs[1] else {
                panic!("{raw}: expected a sacrifice leg, got {:?}", costs[1]);
            };
            let rendered = format!("{:?}", sac.target);
            for type_filter in &second_types {
                assert!(
                    rendered.contains(&format!("{type_filter:?}")),
                    "{raw}: sacrifice leg must keep {type_filter:?}, got {rendered}"
                );
            }
        }
    }

    /// A single cost whose object joins types with " or " ("sacrifice an
    /// artifact or creature") is not a choice: no split yields two readable costs.
    #[test]
    fn parse_additional_cost_type_disjunction_alone_is_required() {
        let raw = "As an additional cost to cast this spell, sacrifice an artifact or creature.";
        let lower = raw.to_lowercase();
        assert!(
            matches!(
                parse_additional_cost_line(&lower, raw),
                Some(AdditionalCost::Required(AbilityCost::Sacrifice(_)))
            ),
            "got {:?}",
            parse_additional_cost_line(&lower, raw)
        );
    }

    // CR 118.9: Alternative-cost arms — verb-agnostic prefix delegates to `parse_oracle_cost`.
    //
    // Class: ~23 cards in card-data.json including Ramosian Rally, Lashknife, Orim's Cure,
    // Angelic Favor, Sivvi's Valor, The Lady of Otaria (tap arm); Fireblast, Pulverize,
    // Mogg Alarm, Crash, Hand of Emrakul, Delraich, Dark Triumph, Flare of Denial, Salvage
    // Titan, Mind Swords, Mine Collapse, Thunderclap, Downhill Charge, Flare of Cultivation,
    // Flare of Duplication, Flare of Fortitude, Flare of Malice (sacrifice arm); the
    // pre-existing pay-mana arm covers Archive Trap, Force of Will, etc.

    #[test]
    fn alt_cost_tap_creature_arm() {
        let option = parse_spell_casting_option_line(
            "you may tap an untapped creature you control rather than pay this spell's mana cost.",
            "Ramosian Rally",
        )
        .expect("alt-cost should parse");
        match option {
            SpellCastingOption {
                kind: crate::types::ability::SpellCastingOptionKind::AlternativeCost,
                cost:
                    Some(AbilityCost::TapCreatures {
                        ref requirement, ..
                    }),
                condition: None,
            } if requirement.fixed_count() == Some(1) => {}
            other => panic!("expected TapCreatures alt-cost, got {other:?}"),
        }
    }

    #[test]
    fn alt_cost_tap_creature_arm_with_count() {
        // The Lady of Otaria — "tap three untapped Dwarves you control"
        let option = parse_spell_casting_option_line(
            "You may tap three untapped Dwarves you control rather than pay this spell's mana cost.",
            "The Lady of Otaria",
        )
        .expect("alt-cost should parse");
        match option {
            SpellCastingOption {
                kind: crate::types::ability::SpellCastingOptionKind::AlternativeCost,
                cost:
                    Some(AbilityCost::TapCreatures {
                        ref requirement, ..
                    }),
                condition: None,
            } if requirement.fixed_count() == Some(3) => {}
            other => panic!("expected TapCreatures(count=3) alt-cost, got {other:?}"),
        }
    }

    #[test]
    fn alt_cost_sacrifice_arm() {
        // Fireblast — "sacrifice two Mountains"
        let option = parse_spell_casting_option_line(
            "You may sacrifice two Mountains rather than pay this spell's mana cost.",
            "Fireblast",
        )
        .expect("alt-cost should parse");
        match option {
            SpellCastingOption {
                kind: crate::types::ability::SpellCastingOptionKind::AlternativeCost,
                cost: Some(AbilityCost::Sacrifice(ref sac)),
                condition: None,
            } if sac.requirement.fixed_count() == Some(2) => {}
            other => panic!("expected Sacrifice(count=2) alt-cost, got {other:?}"),
        }
    }

    /// CR 601.2f: a self-flash rider that names its additional cost as a GERUND
    /// ("as though it had flash by discarding a card in addition to paying its
    /// other costs") must de-gerund the cost via the shared authority and carry a
    /// concrete Discard cost — not the `Unimplemented` the old imperative-only
    /// `parse_oracle_cost(cost_text)` produced. Class completeness for the
    /// "cast … by <gerund> in addition to …" family alongside the graveyard rider.
    #[test]
    fn self_flash_by_gerund_additional_cost_carries_discard() {
        for closer in [
            "its other costs",
            "their other costs",
            "paying its other costs",
            "paying their other costs",
        ] {
            let option = parse_spell_casting_option_line(
                &format!(
                    "You may cast this spell as though it had flash by discarding a card in addition to {closer}."
                ),
                "Test Card",
            )
            .expect("self-flash rider should parse");
            match option {
                SpellCastingOption {
                    kind: crate::types::ability::SpellCastingOptionKind::AsThoughHadFlash,
                    cost: Some(AbilityCost::Discard { .. }),
                    condition: None,
                } => {}
                other => panic!("expected AsThoughHadFlash with a Discard cost, got {other:?}"),
            }
        }
    }

    /// The paired negative: an unmodeled gerund cost on the self-flash rider must
    /// DECLINE the whole option (return `None`), mirroring the graveyard
    /// `AdditionalCostRider::Unmodeled` decline — NOT emit a cost-less flash grant
    /// (which coverage would falsely mark supported). Asserting `is_none()` is the
    /// load-bearing, discriminating check: it flips to failure the instant the
    /// guard falls through to the cost-less `Some(option)` tail. A `!matches!(cost,
    /// Some(Unimplemented))` assertion would pass vacuously for that exact
    /// (dishonest) `cost == None` outcome, so it cannot catch the regression.
    #[test]
    fn self_flash_by_unmodeled_gerund_declines_option() {
        let option = parse_spell_casting_option_line(
            "You may cast this spell as though it had flash by frobnicating a card in addition to paying its other costs.",
            "Test Card",
        );
        assert!(
            option.is_none(),
            "an unmodeled gerund additional cost must decline the whole self-flash \
             option (honest coverage gap), not emit a cost-less flash grant: {option:?}"
        );
    }

    /// CR 601.2f + CR 702.8a: Tegwyll's Scouring — the self-flash rider's
    /// additional cost is a single-component "tapping three untapped creatures
    /// you control with flying" phrase, so the per-component split must leave it
    /// byte-identical to the pre-split lowering and the option must still carry
    /// `TapCreatures { count: 3, …flying… }`. Sibling regression guard for
    /// `parse_gerund_cost`'s component split.
    #[test]
    fn tegwyll_self_flash_gerund_survives_component_split() {
        let option = parse_spell_casting_option_line(
            "You may cast this spell as though it had flash by tapping three untapped creatures you control with flying in addition to paying its other costs.",
            "Tegwyll's Scouring",
        )
        .expect("Tegwyll's single-component flash rider must survive the component split");
        match option {
            SpellCastingOption {
                kind: crate::types::ability::SpellCastingOptionKind::AsThoughHadFlash,
                cost:
                    Some(AbilityCost::TapCreatures {
                        ref requirement,
                        ref filter,
                        ..
                    }),
                condition: None,
            } => {
                assert_eq!(
                    requirement.fixed_count(),
                    Some(3),
                    "Tegwyll taps three creatures, got {requirement:?}"
                );
                let TargetFilter::Typed(typed) = filter else {
                    panic!("expected a Typed creature filter, got {filter:?}");
                };
                assert!(
                    typed.type_filters.contains(&TypeFilter::Creature),
                    "expected a Creature filter, got {typed:?}"
                );
                assert!(
                    typed.properties.contains(&FilterProp::WithKeyword {
                        value: Keyword::Flying
                    }),
                    "the flying restriction must survive the split, got {typed:?}"
                );
            }
            other => panic!("expected AsThoughHadFlash with a TapCreatures cost, got {other:?}"),
        }
    }

    #[test]
    fn alt_cost_sacrifice_typed_creature_arm() {
        // Delraich — "sacrifice three black creatures"
        let option = parse_spell_casting_option_line(
            "You may sacrifice three black creatures rather than pay this spell's mana cost.",
            "Delraich",
        )
        .expect("alt-cost should parse");
        match option {
            SpellCastingOption {
                kind: crate::types::ability::SpellCastingOptionKind::AlternativeCost,
                cost: Some(AbilityCost::Sacrifice(ref sac)),
                condition: None,
            } if sac.requirement.fixed_count() == Some(3) => {}
            other => panic!("expected Sacrifice(count=3) alt-cost, got {other:?}"),
        }
    }

    /// Issue #3677: Flare of Denial — "sacrifice a nontoken blue creature" must
    /// keep BOTH the `NonToken` negation and the `blue creature` type/color
    /// filter. Before the fix to `parse_type_phrase_folding`'s color-prefix scan (which
    /// only ran before the `non-` negation loop), the color and creature type
    /// were silently dropped, leaving a filter that matched any nontoken
    /// permanent — including a land — as a valid alternative-cost payment.
    #[test]
    fn alt_cost_sacrifice_nontoken_colored_creature_arm() {
        let option = parse_spell_casting_option_line(
            "You may sacrifice a nontoken blue creature rather than pay this spell's mana cost.",
            "Flare of Denial",
        )
        .expect("alt-cost should parse");
        match option {
            SpellCastingOption {
                kind: crate::types::ability::SpellCastingOptionKind::AlternativeCost,
                cost: Some(AbilityCost::Sacrifice(ref sac)),
                condition: None,
            } if sac.requirement.fixed_count() == Some(1) => match &sac.target {
                TargetFilter::Typed(tf) => {
                    assert!(
                        tf.type_filters.contains(&TypeFilter::Creature),
                        "expected Creature type filter, got {tf:?}"
                    );
                    assert!(
                        tf.properties.contains(&FilterProp::NonToken),
                        "expected NonToken property, got {tf:?}"
                    );
                    assert!(
                        tf.properties.contains(&FilterProp::HasColor {
                            color: ManaColor::Blue
                        }),
                        "expected blue HasColor property, got {tf:?}"
                    );
                }
                other => panic!("expected Typed sacrifice target, got {other:?}"),
            },
            other => panic!("expected Sacrifice(count=1) alt-cost, got {other:?}"),
        }
    }

    #[test]
    fn alt_cost_tap_with_leading_if_condition_binds() {
        // Ramosian Rally — leading "If you control a Plains, " binds via the outer
        // `split_leading_if_clause` + `parse_restriction_condition` pipeline.
        let option = parse_spell_casting_option_line(
            "If you control a Plains, you may tap an untapped creature you control rather than pay this spell's mana cost.",
            "Ramosian Rally",
        )
        .expect("alt-cost should parse with leading-if condition");
        match option {
            SpellCastingOption {
                kind: crate::types::ability::SpellCastingOptionKind::AlternativeCost,
                cost:
                    Some(AbilityCost::TapCreatures {
                        ref requirement, ..
                    }),
                condition:
                    Some(ParsedCondition::QuantityComparison {
                        lhs:
                            QuantityExpr::Ref {
                                qty:
                                    QuantityRef::ObjectCount {
                                        filter: TargetFilter::Typed(ref tf),
                                    },
                            },
                        comparator: Comparator::GE,
                        rhs: QuantityExpr::Fixed { value: 1 },
                    }),
            } if requirement.fixed_count() == Some(1)
                && tf.controller == Some(ControllerRef::You)
                && tf
                    .type_filters
                    .iter()
                    .any(|t| matches!(t, TypeFilter::Subtype(s) if s == "Plains")) => {}
            other => panic!("expected TapCreatures + Plains-control condition, got {other:?}"),
        }
    }

    /// CR 118.9: the swapped clause order "rather than pay this spell's mana cost,
    /// you may [cost]" (Invigorate, verbatim Oracle line 1) is an alternative cost,
    /// gated by the leading "If you control a Forest," and costing
    /// "have an opponent gain 3 life".
    #[test]
    fn alt_cost_swapped_clause_order_with_leading_if_invigorate() {
        let option = parse_spell_casting_option_line(
            "If you control a Forest, rather than pay this spell's mana cost, you may have an opponent gain 3 life.",
            "Invigorate",
        )
        .expect("swapped-order alt-cost should parse");
        assert_eq!(
            option.kind,
            crate::types::ability::SpellCastingOptionKind::AlternativeCost
        );
        assert_eq!(
            option.condition,
            Some(
                parse_restriction_condition("you control a Forest")
                    .expect("Forest-control condition parses")
            )
        );
        assert_eq!(
            option.cost,
            Some(AbilityCost::EffectCost {
                effect: Box::new(crate::types::ability::Effect::GainLife {
                    amount: QuantityExpr::Fixed { value: 3 },
                    player: TargetFilter::Typed(
                        crate::types::ability::TypedFilter::default()
                            .controller(ControllerRef::Opponent)
                    ),
                }),
            })
        );
    }

    /// CR 118.9: the swapped order composes with any cost verb, unconditioned.
    #[test]
    fn alt_cost_swapped_clause_order_unconditioned_mana() {
        let option = parse_spell_casting_option_line(
            "Rather than pay this spell's mana cost, you may pay {0}.",
            "Test Spell",
        )
        .expect("swapped-order alt-cost should parse");
        assert_eq!(
            option.kind,
            crate::types::ability::SpellCastingOptionKind::AlternativeCost
        );
        assert_eq!(option.condition, None);
        assert!(
            matches!(
                option.cost,
                Some(AbilityCost::Mana {
                    cost: ManaCost::Cost { generic: 0, ref shards },
                }) if shards.is_empty()
            ),
            "expected Mana {{0}}, got {:?}",
            option.cost
        );
    }

    /// CR 118.9 + CR 601.2b: an unrecognized leading-if predicate refuses the
    /// swapped-order option (reach-guard: the unconditioned sibling above parses).
    #[test]
    fn alt_cost_swapped_clause_order_unrecognized_leading_if_refused() {
        assert!(parse_spell_casting_option_line(
            "Rather than pay this spell's mana cost, you may pay {0}.",
            "Test Spell",
        )
        .is_some());
        assert_eq!(
            parse_spell_casting_option_line(
                "If the sky is green, rather than pay this spell's mana cost, you may pay {0}.",
                "Test Spell",
            ),
            None
        );
    }

    /// The swapped order needs a cost after "you may"; the bare anchor phrase is not a cost.
    #[test]
    fn alt_cost_swapped_clause_order_without_cost_refused() {
        assert_eq!(
            parse_spell_casting_option_line(
                "rather than pay this spell's mana cost, you may.",
                "Test Spell",
            ),
            None
        );
        assert_eq!(
            parse_spell_casting_option_line("rather than pay this spell's mana cost", "Test Spell"),
            None
        );
    }

    #[test]
    fn rather_than_pay_suffix_is_space_plus_anchor() {
        assert_eq!(RATHER_THAN_PAY_SUFFIX, [" ", RATHER_THAN_PAY].concat());
    }

    #[test]
    fn alt_cost_pay_mana_regression_unchanged() {
        // Existing class — Archive Trap shape. Verifies the verb-agnostic prefix still
        // routes "pay {N}" through `parse_oracle_cost` to `Mana { cost }`.
        let option = parse_spell_casting_option_line(
            "you may pay {0} rather than pay this spell's mana cost.",
            "Archive Trap",
        )
        .expect("alt-cost should parse");
        match option {
            SpellCastingOption {
                kind: crate::types::ability::SpellCastingOptionKind::AlternativeCost,
                cost:
                    Some(AbilityCost::Mana {
                        cost:
                            ManaCost::Cost {
                                generic: 0,
                                ref shards,
                            },
                    }),
                condition: None,
            } if shards.is_empty() => {}
            other => panic!("expected Mana(0) alt-cost, got {other:?}"),
        }
    }

    #[test]
    fn alt_cost_opponent_had_artifact_enter_condition() {
        let option = parse_spell_casting_option_line(
            "If an opponent had an artifact enter the battlefield under their control this turn, you may pay {1}{G} rather than pay this spell's mana cost.",
            "Baloth Cage Trap",
        )
        .expect("trap alt-cost should parse");
        match option.condition {
            Some(ParsedCondition::QuantityComparison {
                lhs:
                    QuantityExpr::Ref {
                        qty:
                            QuantityRef::BattlefieldEntriesThisTurn {
                                player:
                                    PlayerScope::Opponent {
                                        aggregate: AggregateFunction::Max,
                                    },
                                filter: TargetFilter::Typed(filter),
                            },
                    },
                comparator: Comparator::GE,
                rhs: QuantityExpr::Fixed { value: 1 },
            }) => {
                // The per-opponent scope carries "under their control" (the
                // resolver counts entries whose recorded controller is the
                // scoped opponent), so the filter itself must stay type-only.
                assert_eq!(filter.controller, None);
                assert!(filter.type_filters.contains(&TypeFilter::Artifact));
            }
            other => panic!("expected opponent artifact entry condition, got {other:?}"),
        }
    }

    #[test]
    fn alt_cost_opponent_had_two_lands_enter_condition() {
        let option = parse_spell_casting_option_line(
            "If an opponent had two or more lands enter the battlefield under their control this turn, you may pay {3}{R}{R} rather than pay this spell's mana cost.",
            "Lavaball Trap",
        )
        .expect("trap alt-cost should parse");
        match option.condition {
            Some(ParsedCondition::QuantityComparison {
                lhs:
                    QuantityExpr::Ref {
                        qty:
                            QuantityRef::BattlefieldEntriesThisTurn {
                                player:
                                    PlayerScope::Opponent {
                                        aggregate: AggregateFunction::Max,
                                    },
                                filter: TargetFilter::Typed(filter),
                            },
                    },
                comparator: Comparator::GE,
                rhs: QuantityExpr::Fixed { value: 2 },
            }) => {
                // Per-opponent Max is the semantic fix: "an opponent had two or
                // more lands enter" means ONE opponent with 2+, never two
                // opponents with 1 each (which a summed count would accept).
                assert_eq!(filter.controller, None);
                assert!(filter.type_filters.contains(&TypeFilter::Land));
            }
            other => panic!("expected opponent land entry condition, got {other:?}"),
        }
    }

    #[test]
    fn alt_cost_nourishing_shoal_exile_green_card_with_mana_value_x() {
        use crate::types::ability::{
            Comparator, FilterProp, QuantityExpr, QuantityRef, TargetFilter,
        };

        let option = parse_spell_casting_option_line(
            "You may exile a green card with mana value X from your hand rather than pay this spell's mana cost.",
            "Nourishing Shoal",
        )
        .expect("Nourishing Shoal alt-cost should parse (#2372)");
        match option {
            SpellCastingOption {
                kind: crate::types::ability::SpellCastingOptionKind::AlternativeCost,
                cost:
                    Some(AbilityCost::Exile {
                        filter: Some(filter),
                        zone,
                        ..
                    }),
                condition: None,
            } => {
                assert_eq!(zone, Some(crate::types::zones::Zone::Hand));
                let TargetFilter::Typed(typed) = filter else {
                    panic!("expected typed exile filter, got {filter:?}");
                };
                assert!(typed.properties.iter().any(|p| matches!(
                    p,
                    FilterProp::Cmc {
                        comparator: Comparator::EQ,
                        value: QuantityExpr::Ref {
                            qty: QuantityRef::Variable { name },
                        },
                    } if name == "X"
                )));
            }
            other => panic!("expected AlternativeCost(Exile), got {other:?}"),
        }
    }

    #[test]
    fn alt_cost_pay_mana_composite_regression_unchanged() {
        // Force of Will shape — composite cost via " and " split.
        let option = parse_spell_casting_option_line(
            "You may pay 1 life and exile a blue card from your hand rather than pay this spell's mana cost.",
            "Force of Will",
        )
        .expect("alt-cost should parse");
        match option {
            SpellCastingOption {
                kind: crate::types::ability::SpellCastingOptionKind::AlternativeCost,
                cost: Some(AbilityCost::Composite { .. }),
                condition: None,
            } => {}
            other => panic!("expected Composite alt-cost, got {other:?}"),
        }
    }

    #[test]
    fn alt_cost_trailing_if_battlefield_creature_count_condition_binds() {
        use crate::types::mana::ManaCostShard;
        // Blasphemous Edict (FDN) — the only dataset card with a trailing
        // "if there are N or more <type> on the battlefield" alt-cost gate.
        // CR 118.9 + CR 601.3: the {B} alternative cost is offered only when the
        // shared, controller-agnostic battlefield creature count reaches 13.
        // Before the `parse_type_count_on_battlefield` arm this predicate was
        // unrecognized and the WHOLE option was fail-closed dropped (this test
        // historically asserted `is_none()`); recognizing it flips the option to
        // Some — the on-resolution bogus `Effect::PayCost` ability disappears as a
        // side effect. Revert-probe: remove the `parse_type_count_on_battlefield`
        // arm → the option returns to `None`.
        let option = parse_spell_casting_option_line(
            "You may pay {B} rather than pay this spell's mana cost if there are thirteen or more creatures on the battlefield.",
            "Blasphemous Edict",
        )
        .expect("recognized battlefield-count if-clause must bind the alt-cost option");
        // The condition MUST be the runtime-supported `QuantityComparison{ObjectCount}`
        // (battlefield-aware, any controller), NOT `ZoneCoreTypeCardCountAtLeast`
        // (whose evaluator is battlefield-blind and would silently brick the gate).
        let SpellCastingOption {
            kind: crate::types::ability::SpellCastingOptionKind::AlternativeCost,
            cost: Some(AbilityCost::Mana { cost }),
            condition:
                Some(ParsedCondition::QuantityComparison {
                    lhs:
                        QuantityExpr::Ref {
                            qty: QuantityRef::ObjectCount { filter },
                        },
                    comparator: Comparator::GE,
                    rhs: QuantityExpr::Fixed { value: 13 },
                }),
        } = option
        else {
            panic!(
                "expected AlternativeCost(Mana {{B}}) gated on ObjectCount >= 13, got {option:?}"
            );
        };
        assert_eq!(
            cost,
            ManaCost::Cost {
                generic: 0,
                shards: vec![ManaCostShard::Black],
            },
            "the alternative cost must be exactly {{B}}"
        );
        let TargetFilter::Typed(typed) = &filter else {
            panic!("expected a Typed creature filter, got {filter:?}");
        };
        assert!(
            typed.type_filters.contains(&TypeFilter::Creature),
            "the counted objects must be creatures (any controller), got {:?}",
            typed.type_filters
        );
    }

    #[test]
    fn alt_cost_leading_if_not_your_turn_condition_binds() {
        // Force of Despair — leading "If it's not your turn, " gates the alt-cost.
        // CR 102.1: the active player is the player whose turn it is. Nom parses
        // "it's not your turn" → `StaticCondition::Not(DuringYourTurn)`, which the
        // restriction bridge maps to `Not(IsYourTurn)`.
        let option = parse_spell_casting_option_line(
            "If it's not your turn, you may exile a black card from your hand rather than pay this spell's mana cost.",
            "Force of Despair",
        )
        .expect("alt-cost should parse with leading-if not-your-turn condition");
        match option {
            SpellCastingOption {
                kind: crate::types::ability::SpellCastingOptionKind::AlternativeCost,
                condition: Some(ParsedCondition::Not { condition }),
                ..
            } if matches!(*condition, ParsedCondition::IsYourTurn) => {}
            other => panic!("expected Not(IsYourTurn) condition, got {other:?}"),
        }
    }

    /// CR 508.1 + CR 118.9: Lethargy Trap — leading "If three or more creatures
    /// are attacking, " gates the {U} alternative casting cost.
    #[test]
    fn alt_cost_leading_if_attacking_creatures_count_ge_binds() {
        let option = parse_spell_casting_option_line(
            "If three or more creatures are attacking, you may pay {U} rather than pay this spell's mana cost.",
            "Lethargy Trap",
        )
        .expect("alt-cost should parse with leading-if attacking-creatures gate");
        match option {
            SpellCastingOption {
                kind: crate::types::ability::SpellCastingOptionKind::AlternativeCost,
                condition:
                    Some(ParsedCondition::QuantityComparison {
                        lhs:
                            QuantityExpr::Ref {
                                qty: QuantityRef::ObjectCount { filter },
                            },
                        comparator: Comparator::GE,
                        rhs: QuantityExpr::Fixed { value: 3 },
                    }),
                ..
            } => {
                if let TargetFilter::Typed(tf) = filter {
                    assert!(
                        tf.properties
                            .iter()
                            .any(|p| matches!(p, FilterProp::Attacking { defender: None, .. })),
                        "expected Attacking filter, got {tf:?}"
                    );
                } else {
                    panic!("expected Typed creature filter, got {filter:?}");
                }
            }
            other => panic!("expected QuantityComparison GE 3 attacking creatures, got {other:?}"),
        }
    }

    /// CR 508.1k + CR 118.9: Pitfall Trap — leading "If exactly one creature is
    /// attacking, " (singular copula, EQ comparator) gates the {W} alternative
    /// casting cost on an attacking-creature count of exactly one.
    #[test]
    fn alt_cost_leading_if_exactly_one_creature_attacking_binds() {
        let option = parse_spell_casting_option_line(
            "If exactly one creature is attacking, you may pay {W} rather than pay this spell's mana cost.",
            "Pitfall Trap",
        )
        .expect("alt-cost should parse with leading-if exactly-one attacking gate");
        assert_eq!(
            option.kind,
            crate::types::ability::SpellCastingOptionKind::AlternativeCost
        );
        assert_eq!(
            option.condition,
            Some(ParsedCondition::QuantityComparison {
                lhs: QuantityExpr::Ref {
                    qty: QuantityRef::ObjectCount {
                        filter: TargetFilter::Typed(
                            crate::types::ability::TypedFilter::creature().properties(vec![
                                FilterProp::Attacking {
                                    scope: Default::default(),
                                    defender: None
                                }
                            ]),
                        ),
                    },
                },
                comparator: Comparator::EQ,
                rhs: QuantityExpr::Fixed { value: 1 },
            })
        );
        assert_eq!(
            option.cost,
            Some(AbilityCost::Mana {
                cost: ManaCost::Cost {
                    generic: 0,
                    shards: vec![crate::types::mana::ManaCostShard::White],
                },
            }),
            "the alternative cost must be exactly {{W}}"
        );
    }

    /// CR 508.1 + CR 105.1 + CR 118.9: Nemesis Trap — leading "If a white
    /// creature is attacking, " gates the {B}{B} alternative casting cost on a
    /// color-filtered attacker presence check (not a bare/count one).
    #[test]
    fn alt_cost_leading_if_filtered_attacking_creature_color_binds() {
        let option = parse_spell_casting_option_line(
            "If a white creature is attacking, you may pay {B}{B} rather than pay this spell's mana cost.",
            "Nemesis Trap",
        )
        .expect("alt-cost should parse with leading-if filtered-attacker gate");
        match option {
            SpellCastingOption {
                kind: crate::types::ability::SpellCastingOptionKind::AlternativeCost,
                condition:
                    Some(ParsedCondition::QuantityComparison {
                        lhs:
                            QuantityExpr::Ref {
                                qty: QuantityRef::ObjectCount { filter },
                            },
                        comparator: Comparator::GE,
                        rhs: QuantityExpr::Fixed { value: 1 },
                    }),
                ..
            } => {
                if let TargetFilter::Typed(tf) = filter {
                    assert!(
                        tf.properties.iter().any(|p| matches!(
                            p,
                            FilterProp::HasColor {
                                color: ManaColor::White
                            }
                        )),
                        "expected HasColor(White) filter, got {tf:?}"
                    );
                    assert!(
                        tf.properties
                            .iter()
                            .any(|p| matches!(p, FilterProp::Attacking { defender: None, .. })),
                        "expected Attacking filter, got {tf:?}"
                    );
                } else {
                    panic!("expected Typed creature filter, got {filter:?}");
                }
            }
            other => {
                panic!("expected QuantityComparison GE 1 white attacking creature, got {other:?}")
            }
        }
    }

    /// CR 508.1 + CR 702.9 + CR 118.9: Slingbow Trap — leading "If a black
    /// creature with flying is attacking, " stacks a color filter and a
    /// keyword filter onto the {G} alternative casting cost's gate.
    #[test]
    fn alt_cost_leading_if_filtered_attacking_creature_color_and_keyword_binds() {
        let option = parse_spell_casting_option_line(
            "If a black creature with flying is attacking, you may pay {G} rather than pay this spell's mana cost.",
            "Slingbow Trap",
        )
        .expect("alt-cost should parse with leading-if filtered-attacker gate");
        match option {
            SpellCastingOption {
                kind: crate::types::ability::SpellCastingOptionKind::AlternativeCost,
                condition:
                    Some(ParsedCondition::QuantityComparison {
                        lhs:
                            QuantityExpr::Ref {
                                qty: QuantityRef::ObjectCount { filter },
                            },
                        comparator: Comparator::GE,
                        rhs: QuantityExpr::Fixed { value: 1 },
                    }),
                ..
            } => {
                if let TargetFilter::Typed(tf) = filter {
                    assert!(
                        tf.properties.iter().any(|p| matches!(
                            p,
                            FilterProp::HasColor {
                                color: ManaColor::Black
                            }
                        )),
                        "expected HasColor(Black) filter, got {tf:?}"
                    );
                    assert!(
                        tf.properties.iter().any(|p| matches!(
                            p,
                            FilterProp::WithKeyword {
                                value: Keyword::Flying
                            }
                        )),
                        "expected WithKeyword(Flying) filter, got {tf:?}"
                    );
                    assert!(
                        tf.properties
                            .iter()
                            .any(|p| matches!(p, FilterProp::Attacking { defender: None, .. })),
                        "expected Attacking filter, got {tf:?}"
                    );
                } else {
                    panic!("expected Typed creature filter, got {filter:?}");
                }
            }
            other => panic!(
                "expected QuantityComparison GE 1 black flying attacking creature, got {other:?}"
            ),
        }
    }

    #[test]
    fn alt_cost_leading_if_unrecognized_predicate_drops_option() {
        // CR 118.9 + CR 601.3d: when the leading-if predicate cannot decompose
        // into a typed `ParsedCondition`, the casting option must be dropped
        // entirely — not emitted unconditionally. This mirrors the trailing-if
        // `?` contract; the prior `.map()` silently assigned `None` and emitted
        // the alt-cost regardless of the gate.
        let option = parse_spell_casting_option_line(
            "If the sky is green, you may exile a black card from your hand rather than pay this spell's mana cost.",
            "Test Card",
        );
        assert!(
            option.is_none(),
            "unrecognized leading-if predicate must drop the alt-cost option, got: {option:?}"
        );
    }

    /// Take for a Ride (std long-tail): "~ has flash as long as you've committed
    /// a crime this turn" — a self-referential conditional flash grant. The line
    /// (self-ref normalized to `~` upstream) must emit an `AsThoughHadFlash`
    /// casting option gated on the crime condition, not `Effect::Unimplemented`.
    /// Revert-discriminating: removing `parse_self_has_flash_option` makes
    /// `parse_spell_casting_option_line` return `None`.
    /// CR 702.8a (Flash); CR 601.3d (conditional flash); CR 700.13 (crime).
    #[test]
    fn spell_self_has_flash_conditional_on_crime() {
        let option = parse_spell_casting_option_line(
            "~ has flash as long as you've committed a crime this turn.",
            "Take for a Ride",
        )
        .expect("self conditional-flash grant should parse");
        assert!(matches!(
            option.kind,
            crate::types::ability::SpellCastingOptionKind::AsThoughHadFlash
        ));
        match option.condition {
            Some(ParsedCondition::QuantityComparison {
                lhs:
                    QuantityExpr::Ref {
                        qty: QuantityRef::CrimesCommittedThisTurn,
                    },
                comparator: Comparator::GE,
                rhs: QuantityExpr::Fixed { value: 1 },
            }) => {}
            other => panic!("expected CrimesCommittedThisTurn GE 1 condition, got {other:?}"),
        }
    }

    /// Bare "~ has flash" (no condition) emits an unconditional flash option.
    #[test]
    fn spell_self_has_flash_unconditional() {
        let option = parse_spell_casting_option_line("~ has flash.", "Some Spell")
            .expect("bare self-flash grant should parse");
        assert!(matches!(
            option.kind,
            crate::types::ability::SpellCastingOptionKind::AsThoughHadFlash
        ));
        assert!(
            option.condition.is_none(),
            "bare '~ has flash' must be unconditional, got {:?}",
            option.condition
        );
    }

    /// Word-boundary regression: "flash" is a literal prefix of "flashback",
    /// so a naive `tag(" has flash")` would wrongly match "~ has flashback"
    /// and try to parse the leftover "back {2}{u}" as a restriction condition
    /// instead of declining so the real flashback-keyword-grant static parser
    /// handles the line.
    #[test]
    fn spell_self_has_flash_word_boundary_excludes_flashback() {
        assert!(
            parse_spell_casting_option_line("~ has flashback {2}{u}.", "Some Spell").is_none(),
            "'~ has flashback' must NOT be claimed as a bare self-flash grant"
        );
    }

    /// Graveyard Shift: "This spell has flash as long as there are five or more
    /// mana values among cards in your graveyard." The generic "this spell"
    /// subject (not the card's own name, so it is NOT normalized to `~` — see
    /// `SELF_REF_PARSE_ONLY_PHRASES`) must be matched directly, and the
    /// graveyard-mana-value-diversity condition must attach as a
    /// `QuantityComparison` over `ObjectCountDistinct[ManaValue]`.
    /// CR 702.8a (Flash); CR 601.3d (conditional flash); CR 202.3 (mana value).
    #[test]
    fn spell_this_spell_has_flash_conditional_on_graveyard_mana_values() {
        let option = parse_spell_casting_option_line(
            "This spell has flash as long as there are five or more mana values among cards in your graveyard.",
            "Graveyard Shift",
        )
        .expect("'this spell has flash as long as ...' should parse");
        assert!(matches!(
            option.kind,
            crate::types::ability::SpellCastingOptionKind::AsThoughHadFlash
        ));
        match option.condition {
            Some(ParsedCondition::QuantityComparison {
                lhs:
                    QuantityExpr::Ref {
                        qty: QuantityRef::ObjectCountDistinct { filter, qualities },
                    },
                comparator: Comparator::GE,
                rhs: QuantityExpr::Fixed { value: 5 },
            }) => {
                assert_eq!(
                    qualities,
                    vec![crate::types::ability::SharedQuality::ManaValue]
                );
                let crate::types::ability::TargetFilter::Typed(filter) = filter else {
                    panic!("expected Typed graveyard filter");
                };
                assert_eq!(
                    filter.controller,
                    Some(crate::types::ability::ControllerRef::You)
                );
            }
            other => {
                panic!("expected ObjectCountDistinct[ManaValue] GE 5 condition, got {other:?}")
            }
        }
    }

    #[test]
    fn spell_flash_option_targets_commander_condition_attaches() {
        // CR 601.3d + CR 702.8a: "as though it had flash if it targets a commander"
        // — Timely Ward class. The if-clause must populate the option's `condition`
        // slot with a typed `SpellTargetsFilter` rather than being dropped.
        let option = parse_spell_casting_option_line(
            "You may cast this spell as though it had flash if it targets a commander.",
            "Timely Ward",
        )
        .expect("flash-conditional should parse");
        assert!(matches!(
            option.kind,
            crate::types::ability::SpellCastingOptionKind::AsThoughHadFlash
        ));
        match option.condition {
            Some(ParsedCondition::SpellTargetsFilter {
                filter: TargetFilter::Typed(ref f),
            }) => {
                assert!(f.properties.contains(&FilterProp::IsCommander));
            }
            other => panic!("expected SpellTargetsFilter(IsCommander), got {other:?}"),
        }
    }

    #[test]
    fn spell_flash_option_behold_additional_cost_attaches() {
        let option = parse_spell_casting_option_line(
            "You may cast this spell as though it had flash if you behold a Dragon as an additional cost to cast it.",
            "Molten Exhale",
        )
        .expect("behold flash option should parse");
        assert!(matches!(
            option.kind,
            crate::types::ability::SpellCastingOptionKind::AsThoughHadFlash
        ));
        match option.cost {
            Some(AbilityCost::Behold {
                count: 1,
                filter: TargetFilter::Typed(filter),
                action: BeholdCostAction::ChooseOrReveal,
                ..
            }) => {
                assert!(filter
                    .type_filters
                    .iter()
                    .any(|tf| matches!(tf, TypeFilter::Subtype(name) if name == "Dragon")));
            }
            other => panic!("expected Behold Dragon flash cost, got {other:?}"),
        }
    }

    #[test]
    fn spell_flash_option_unrecognized_if_clause_drops_option() {
        // CR 601.3d: when the if-clause predicate cannot be parsed, the flash option
        // is dropped so the spell stays sorcery-speed. A fail-silent unconditional
        // flash emission would let the player cast at instant speed regardless of
        // the printed gating condition — strictly more permissive than the text.
        let option = parse_spell_casting_option_line(
            "You may cast this spell as though it had flash if frob is wobble.",
            "Imaginary Card",
        );
        assert!(
            option.is_none(),
            "unrecognized if-clause must drop the flash option, got: {option:?}"
        );
    }

    // CR 500 + CR 601.3a: "You can't cast ~ during your first[, second, or third] turn[s] of
    // the game" must use per-player TurnsTaken, NOT the global turn_number.
    // Regression for issue #2002: Spider-Man 2099 was castable on the player's 3rd turn
    // because the global turn counter counts both players' turns (my turn 3 = global turn 5).
    #[test]
    fn spell_cast_restriction_parses_first_n_turns_of_game_per_player() {
        // Each row is a distinct English form, not just a different ordinal: the
        // Spider-Man 2099 row carries an ability-word prefix, a curly apostrophe, and
        // "~" after card-name normalization; the singular row uses "this spell".
        for (max_ordinal, text) in [
            (
                3,
                "From the Future \u{2014} You can\u{2019}t cast ~ during your first, second, or third turns of the game.",
            ),
            (
                2,
                "You can't cast ~ during your first or second turns of the game.",
            ),
            (
                1,
                "You can't cast this spell during your first turn of the game.",
            ),
        ] {
            let restrictions = parse_casting_restriction_line(text)
                .unwrap_or_else(|| panic!("{text:?} should parse"));
            assert_eq!(
                restrictions,
                vec![CastingRestriction::RequiresCondition {
                    condition: Some(ParsedCondition::Not {
                        condition: Box::new(ParsedCondition::QuantityComparison {
                            lhs: QuantityExpr::Ref {
                                qty: QuantityRef::TurnsTaken,
                            },
                            comparator: Comparator::LE,
                            rhs: QuantityExpr::Fixed { value: max_ordinal },
                        }),
                    }),
                }],
                "must block casting on turns 1–{max_ordinal} using per-player TurnsTaken, \
                 not global turn_number: {text:?}"
            );
        }
    }

    #[test]
    fn spell_cast_restriction_rejects_trailing_turn_clause_text() {
        let restrictions = parse_casting_restriction_line(
            "You can't cast ~ during your first turn of the game and only if you control a Forest.",
        );
        assert_eq!(
            restrictions, None,
            "trailing conjunct must not be swallowed into an unconditional turn restriction"
        );
    }

    /// CR 601.2f + CR 601.2h (#8701): an additional-cost line whose body no arm
    /// can read must surface an honest `Unimplemented` cost, not vanish. The
    /// old tail answered `None` — "this spell has NO additional cost" — which
    /// erased a printed cost from the total cost and left the spell castable
    /// without it. One line per unreadable shape.
    #[test]
    fn unreadable_required_additional_cost_is_surfaced_not_dropped() {
        for (lower, raw, expected_description) in [
            (
                "as an additional cost to cast this spell, gobble x.",
                "As an additional cost to cast this spell, gobble X.",
                "gobble X",
            ),
            (
                "as an additional cost to cast this spell, choose a through m or n through z.",
                "As an additional cost to cast this spell, choose A through M or N through Z.",
                "choose A through M or N through Z",
            ),
        ] {
            match parse_additional_cost_line(lower, raw) {
                Some(AdditionalCost::Required(AbilityCost::Unimplemented { description })) => {
                    assert_eq!(
                        description, expected_description,
                        "the description must be the prefix-stripped body, not the whole line"
                    );
                }
                other => panic!("Expected Required(Unimplemented) for {raw:?}, got {other:?}"),
            }
        }
    }

    /// CR 601.2b: an unreadable "you may <cost>" additional cost is OPTIONAL.
    /// Surfacing it as `Required` would make the spell uncastable, which is
    /// wrong in the restrictive direction — declining an optional additional
    /// cost is always legal (Myntasha, Honored One).
    #[test]
    fn unreadable_optional_additional_cost_stays_optional() {
        let lower = "as an additional cost to cast this spell, you may open a sealed magic booster pack and put the cards on the bottom of your booster pile in a random order.";
        let raw = "As an additional cost to cast this spell, you may open a sealed Magic booster pack and put the cards on the bottom of your booster pile in a random order.";
        match parse_additional_cost_line(lower, raw) {
            Some(AdditionalCost::Optional {
                cost: AbilityCost::Unimplemented { description },
                printed_additional_cost_ordinal: None,
                repeatability: crate::types::ability::AdditionalCostRepeatability::Once,
            }) => {
                assert_eq!(
                    description,
                    "open a sealed Magic booster pack and put the cards on the bottom of your booster pile in a random order",
                    "the \"you may \" opener is the optionality marker, not part of the cost"
                );
            }
            other => panic!("Expected Optional(Unimplemented, Once), got {other:?}"),
        }
    }

    /// CR 601.2b: "As an additional cost to cast creature SPELLS, ..." (Chorus
    /// of the Conclave) is a static ability imposing a cost on OTHER spells —
    /// it is not a cost on this object. The honest-decline tail is gated on the
    /// "...to cast this spell, " prefix having actually matched precisely so
    /// this line keeps answering `None` instead of stapling a required cost
    /// onto Chorus's own face.
    #[test]
    fn additional_cost_imposed_on_other_spells_is_not_a_cost_on_this_face() {
        let lower = "as an additional cost to cast creature spells, you may pay any amount of mana. if you do, that creature enters with that many additional +1/+1 counters on it";
        let raw = "As an additional cost to cast creature spells, you may pay any amount of mana. If you do, that creature enters with that many additional +1/+1 counters on it";
        assert_eq!(
            parse_additional_cost_line(lower, raw),
            None,
            "a cost imposed on other spells must not become this object's own additional cost"
        );
    }

    /// Anti-vacuity guard for the two tests above: a READABLE body must still
    /// reach the typed single-cost fallback and never the new honest-decline
    /// tail. If the tail ever started swallowing readable lines, the
    /// `Unimplemented` assertions above would pass for the wrong reason.
    #[test]
    fn readable_additional_cost_still_parses_to_a_typed_cost() {
        let lower = "as an additional cost to cast this spell, sacrifice a creature.";
        let raw = "As an additional cost to cast this spell, sacrifice a creature.";
        match parse_additional_cost_line(lower, raw) {
            Some(AdditionalCost::Required(AbilityCost::Sacrifice(_))) => {}
            other => panic!("a readable body must stay a typed cost, got {other:?}"),
        }
    }

    #[test]
    fn extract_spend_only_on_x_prefix_handles_expanding_unicode_and_colored_mana() {
        // CR 601.2b / CR 601.2h: "Spend only colored mana on X." (Emblazoned Golem)
        let line = "Spend only colored mana on X. No more than one mana of each color may be spent this way.";
        let (rest, restriction) =
            extract_spend_only_on_x_prefix(line).expect("colored mana on X should extract");
        assert_eq!(
            rest,
            "No more than one mana of each color may be spent this way."
        );
        assert_eq!(
            restriction,
            CastingRestriction::SpendOnlyOnX {
                colors: vec![
                    ManaColor::White,
                    ManaColor::Blue,
                    ManaColor::Black,
                    ManaColor::Red,
                    ManaColor::Green,
                ]
            }
        );

        // Expanding Unicode in remainder (\u{0130} / İ expands from 2 to 3 bytes under to_lowercase())
        let expanding = "Spend only black mana on X. \u{0130}deal test";
        let (rest_expanding, restriction_expanding) =
            extract_spend_only_on_x_prefix(expanding).expect("prefix extraction should succeed");
        assert_eq!(rest_expanding, "\u{0130}deal test");
        assert_eq!(
            restriction_expanding,
            CastingRestriction::SpendOnlyOnX {
                colors: vec![ManaColor::Black]
            }
        );

        // Soul Burn: "Spend only black and/or red mana on X."
        let soul_burn = "Spend only black and/or red mana on X. Soul Burn deals X damage.";
        let (rest_sb, restriction_sb) =
            extract_spend_only_on_x_prefix(soul_burn).expect("Soul Burn prefix should extract");
        assert_eq!(rest_sb, "Soul Burn deals X damage.");
        assert_eq!(
            restriction_sb,
            CastingRestriction::SpendOnlyOnX {
                colors: vec![ManaColor::Black, ManaColor::Red]
            }
        );
    }

    /// CR 601.2f + CR 601.2h: Kaervek's Spite's "sacrifice all" and "discard
    /// your hand" are both required.
    #[test]
    fn parse_additional_cost_sacrifice_all_and_discard_hand() {
        let raw = "As an additional cost to cast this spell, sacrifice all permanents you control and discard your hand.";
        let lower = raw.to_lowercase();
        assert_eq!(
            parse_additional_cost_line(&lower, raw),
            Some(AdditionalCost::Required(AbilityCost::Composite {
                costs: vec![
                    AbilityCost::Sacrifice(SacrificeCost::new(
                        TargetFilter::Typed(
                            TypedFilter::permanent().controller(ControllerRef::You)
                        ),
                        SacrificeRequirement::All,
                    )),
                    AbilityCost::Discard {
                        count: QuantityExpr::Ref {
                            qty: QuantityRef::HandSize {
                                player: PlayerScope::Controller,
                            },
                        },
                        filter: None,
                        selection: CardSelectionMode::Chosen,
                        self_scope: DiscardSelfScope::FromHand,
                    },
                ],
            }))
        );
    }
}

#[cfg(test)]
mod ranged_additional_cost_tests {
    use super::*;
    use crate::parser::oracle::parse_oracle_text;
    use crate::types::oracle_diagnostic::OracleDiagnostic;

    #[test]
    fn spell_ranged_sacrifice_keeps_an_unrecognized_follow_up_unsupported() {
        // Plumb the Forbidden supplies the printed ranged sacrifice. Its own
        // follow-up binds, so an invented follow-up tests that an unrecognized
        // action stays visible as a diagnostic.
        let follow_up = "When you do, reveal the top card of your library.";
        let raw = format!(
            "As an additional cost to cast this spell, you may sacrifice one or more creatures. {follow_up}"
        );
        let lower = raw.to_lowercase();
        assert!(matches!(
            parse_additional_cost_line(&lower, &raw),
            Some(AdditionalCost::Optional {
                cost: AbilityCost::Unimplemented { .. },
                ..
            })
        ));

        let parsed = parse_oracle_text(&raw, "Test", &[], &["Instant".to_string()], &[]);
        let Some(AdditionalCost::Optional {
            cost: AbilityCost::Sacrifice(cost),
            ..
        }) = parsed.additional_cost
        else {
            panic!("expected optional sacrifice");
        };
        assert_eq!(
            cost.requirement,
            SacrificeRequirement::ObjectCount {
                bounds: CostObjectCount::at_least(1)
            }
        );
        assert!(parsed.parse_warnings.iter().any(|warning| matches!(
            warning,
            OracleDiagnostic::SwallowedClause { detector, description, .. }
                if detector == "AdditionalCostFollowUp"
                    && description == follow_up
        )));
        assert!(parsed.triggers.is_empty());
    }

    #[test]
    fn spell_ranged_sacrifice_copy_follow_up_requires_the_same_filter_and_full_sentence() {
        // Plumb the Forbidden has a matching creature filter and ends the
        // copy instruction at the sentence boundary. These altered tails
        // isolate rejection of a mismatched filter and unconsumed text.
        for tail in [
            "When you do, copy this spell for each artifact sacrificed this way.",
            "When you do, copy this spell for each creature sacrificed this way. Draw a card.",
        ] {
            let raw = format!(
                "As an additional cost to cast this spell, you may sacrifice one or more creatures. {tail}"
            );
            let parsed = parse_oracle_text(&raw, "Test", &[], &["Instant".to_string()], &[]);
            assert!(matches!(
                parsed.additional_cost,
                Some(AdditionalCost::Optional {
                    cost: AbilityCost::Sacrifice(_),
                    printed_additional_cost_ordinal: None,
                    ..
                })
            ));
            assert!(parsed.triggers.is_empty());
            assert!(parsed.parse_warnings.iter().any(|warning| matches!(
                warning,
                OracleDiagnostic::SwallowedClause { detector, description, .. }
                    if detector == "AdditionalCostFollowUp" && description == tail
            )));
        }
    }

    #[test]
    fn spell_ranged_sacrifice_links_only_a_bound_follow_up() {
        // Plumb the Forbidden is the printed analogue and binds its copy
        // action. An altered tail keeps the operand and quantity to test that
        // changing only the action prevents creation of a linked cost key.
        let cost =
            "As an additional cost to cast this spell, you may sacrifice one or more creatures.";
        let printed = "When you do, copy this spell for each creature sacrificed this way.";
        let unsupported = "When you do, draw a card for each creature sacrificed this way.";
        for (tail, expected_ordinal) in [(printed, Some(0)), (unsupported, None)] {
            let raw = format!("{cost} {tail}\nYou draw a card and lose 1 life.");
            let parsed = parse_oracle_text(
                &raw,
                "Plumb the Forbidden",
                &[],
                &["Instant".to_string()],
                &[],
            );
            let Some(AdditionalCost::Optional {
                cost: AbilityCost::Sacrifice(_),
                printed_additional_cost_ordinal,
                ..
            }) = &parsed.additional_cost
            else {
                panic!("expected the optional sacrifice declaration");
            };
            assert_eq!(*printed_additional_cost_ordinal, expected_ordinal);
            let declaration = serde_json::to_value(&parsed.additional_cost).unwrap();
            assert_eq!(
                declaration["data"]
                    .get("printed_additional_cost_ordinal")
                    .and_then(serde_json::Value::as_u64),
                expected_ordinal.map(u64::from),
            );
            assert_eq!(
                parsed.triggers.len(),
                usize::from(expected_ordinal.is_some())
            );
            assert_eq!(
                parsed.parse_warnings.iter().any(|warning| matches!(
                    warning,
                    OracleDiagnostic::SwallowedClause { detector, description, .. }
                        if detector == "AdditionalCostFollowUp" && description == tail
                )),
                expected_ordinal.is_none(),
            );
        }
    }

    #[test]
    fn radiant_lotus_retains_its_legacy_activation_sacrifice_parse() {
        let raw = "{T}, Sacrifice one or more artifacts: Choose a color. Target player adds three mana of the chosen color for each artifact sacrificed this way. (Activate only as an instant.)";
        let parsed = parse_oracle_text(raw, "Radiant Lotus", &[], &["Artifact".to_string()], &[]);
        assert!(parsed.additional_cost.is_none());
        let [ability] = parsed.abilities.as_slice() else {
            panic!("expected one activated ability");
        };
        let Some(AbilityCost::Composite { costs }) = ability.cost.as_ref() else {
            panic!("expected composite activation cost");
        };
        let [AbilityCost::Tap, AbilityCost::Sacrifice(cost)] = costs.as_slice() else {
            panic!("expected tap and sacrifice legs");
        };
        assert_eq!(cost.requirement, SacrificeRequirement::count(1));
        assert_eq!(
            cost.target,
            TargetFilter::Typed(crate::types::ability::TypedFilter::default())
        );
    }
}
