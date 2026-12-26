// CR 601.2e — cost modification static abilities.

#[allow(unused_imports)]
use super::prelude::*;
#[allow(unused_imports)]
use super::support::*;
use crate::parser::oracle_nom::error::oracle_err;
use crate::types::ability::CastTimingPermission;
use crate::types::mana::{ManaCost, ManaCostShard};

/// CR 602.1: Parse the leading keyword of a "<Keyword> abilities of …" class-wide
/// activation cost-modification static, returning the canonical keyword string that
/// the runtime gate (`apply_static_activated_ability_cost_reduction`) matches
/// against `AbilityTag::keyword_str()`.
///
/// Restricted to the *tagged activated* keywords — those whose activated
/// abilities carry an `AbilityTag` at parse time and therefore expose a
/// `keyword_str()` the gate can compare. An untagged keyword (e.g. "plot",
/// which is a special action, not an activated ability) would emit a
/// `ReduceAbilityCost` static that never fires at runtime, so it is excluded.
/// `equip` IS tagged (`AbilityTag::Equip`, set at synthesis), so it is included
/// here (Firion class). Ordered longest-first so "power-up" wins before any
/// shorter prefix could.
pub(crate) fn parse_taggable_ability_keyword(input: &str) -> OracleResult<'_, &'static str> {
    parse_taggable_ability_tag(input).map(|(rest, tag)| (rest, tag.keyword_str()))
}

/// Same taggable-keyword grammar as [`parse_taggable_ability_keyword`], but
/// returning the typed `AbilityTag` rather than its string projection — for
/// callers (e.g. `ActivateAsInstant`'s tag-scoped timing permission) that
/// store and compare the tag itself instead of reconstructing it from text.
/// Single authority for the keyword list: the string form now delegates here
/// instead of duplicating the `alt()` arms.
/// Triggered-keyword sibling: [`crate::parser::oracle_nom::primitives::parse_triggered_ability_tag`] (kept separate so activation-cost gates never accept a triggered keyword).
pub(crate) fn parse_taggable_ability_tag(input: &str) -> OracleResult<'_, AbilityTag> {
    alt((
        value(AbilityTag::PowerUp, tag("power-up")),
        value(AbilityTag::Exhaust, tag("exhaust")),
        value(AbilityTag::Outlast, tag("outlast")),
        value(AbilityTag::Boast, tag("boast")),
        value(AbilityTag::Equip, tag("equip")),
    ))
    .parse(input)
}

/// CR 116.2 + CR 118.7a: Parse a special-action cost-reduction static.
///
/// - "Plotting cards from your hand costs {N} less" → `ReduceActionCost { action: Plot }`
///   (Doc Aurlock, CR 116.2k / 702.170). Note the singular verb "costs".
/// - "Unlock costs you pay cost {N} less" → `ReduceActionCost { action: UnlockDoor }`
///   (Inquisitive Glimmer, CR 116.2m / 709.5e).
///
/// Composed end-to-end from nom combinators (no verbatim full-string match):
/// each axis (subject → verb → `{N}` → direction) is its own `tag`/`alt`. The
/// verb axis accepts both "costs" (singular) and "cost" so a future
/// "[special action] cost{,s} you pay cost {N} less" lands without a new arm.
/// The reduction targets generic mana only (CR 118.7a).
pub(crate) fn parse_action_cost_reduction(text: &str, lower: &str) -> Option<StaticDefinition> {
    let trimmed = lower.trim().trim_end_matches('.').trim_end();
    let parsed: OracleResult<'_, (SpecialAction, CostModifyMode, u32)> = (|| {
        let (i, action) = alt((
            value(
                SpecialAction::Plot,
                tag::<_, _, OracleError<'_>>("plotting cards from your hand"),
            ),
            value(
                SpecialAction::UnlockDoor,
                tag::<_, _, OracleError<'_>>("unlock costs you pay"),
            ),
        ))
        .parse(trimmed)?;
        // CR 116.2: Doc Aurlock prints the singular verb "costs"; Inquisitive
        // Glimmer prints "cost". Accept both as one verb axis.
        let (i, _) = alt((
            tag::<_, _, OracleError<'_>>(" costs "),
            tag::<_, _, OracleError<'_>>(" cost "),
        ))
        .parse(i)?;
        let (i, amount) = nom::sequence::delimited(
            tag::<_, _, OracleError<'_>>("{"),
            nom_primitives::parse_number,
            tag::<_, _, OracleError<'_>>("}"),
        )
        .parse(i)?;
        let (i, _) = tag::<_, _, OracleError<'_>>(" ").parse(i)?;
        let (i, mode) = alt((
            value(CostModifyMode::Reduce, tag::<_, _, OracleError<'_>>("less")),
            value(CostModifyMode::Raise, tag::<_, _, OracleError<'_>>("more")),
        ))
        .parse(i)?;
        Ok((i, (action, mode, amount)))
    })();
    let (rest, (action, mode, amount)) = parsed.ok()?;
    // The line must be fully consumed (modulo trailing whitespace) so a longer
    // unrelated cost clause is never silently truncated into a special-action
    // reduction.
    if !rest.trim().is_empty() {
        return None;
    }
    Some(
        StaticDefinition::new(StaticMode::ReduceActionCost {
            action,
            mode,
            amount,
        })
        .description(text.to_string()),
    )
}

/// CR 601.2f + CR 602.1 + CR 606.1 + CR 115.9b + CR 118.7: the parsed head of an
/// activated-ability cost-modifier line, as produced by
/// [`parse_activated_ability_cost_head`].
///
/// A named alias rather than a bare tuple in the signature: the head grew a
/// `targets` axis (the CR 115.9b "that target[s] <X>" clause) and six positional
/// members in a return type is where the shape stops documenting itself.
pub(crate) struct ActivatedAbilityCostHead<'a> {
    /// The ability-tag keyword the runtime gate matches (`"activated"` / `"loyalty"`).
    pub keyword: &'static str,
    /// The source-scope subject phrase, with any target clause already split off.
    pub subject: &'a str,
    /// CR 115.9b: the optional "that target[s] <X>" restriction.
    pub targets: Option<TargetFilter>,
    /// The literal `{N}`; meaningless when `is_x` is true.
    pub amount: u32,
    /// True when the amount was the variable `{X}`, whose referent the caller parses.
    pub is_x: bool,
    /// CR 118.7: the direction of the adjustment.
    pub mode: CostModifyMode,
}

/// CR 601.2f + CR 602.1 + CR 606.1 + CR 118.7: shared grammar head for
/// "<activated|loyalty> abilities of <subject> [that target[s] <X>] cost {N|X}
/// <less|more> to activate", returned as an [`ActivatedAbilityCostHead`] with the
/// remainder positioned immediately after "activate", so the static caller can
/// continue with `opt(parse_where_x_is_self_stat)` and the transient-effect caller
/// can ignore the tail. Single authority for both the permanent-static form
/// (dispatch.rs) and the transient (this-turn) form, which lowers to a
/// `GenericEffect` carrying the same `StaticMode::ReduceAbilityCost` for a
/// `Duration::UntilEndOfTurn` (oracle_effect, The Dining Car's chaos body).
/// The input must already be lowercase (mana braces are case-stable: `{2}`, `{x}`).
pub(crate) fn parse_activated_ability_cost_head(
    i: &str,
) -> OracleResult<'_, ActivatedAbilityCostHead<'_>> {
    let (i, keyword) = alt((
        value("activated", tag("activated abilities of ")),
        value("loyalty", tag("loyalty abilities of ")),
    ))
    .parse(i)?;
    let (i, subject) = take_until(" cost ").parse(i)?;
    let (_, (subject, targets)) = split_ability_target_restriction(subject)?;
    let (i, _) = tag(" cost ").parse(i)?;
    // CR 107.3 + CR 601.2f: the amount is a fixed `{N}` (Training Grounds) or the
    // variable `{X}` (Agatha), whose value is supplied by a trailing referent the
    // caller parses.
    let (i, (amount_n, is_x)) = nom::sequence::delimited(
        tag("{"),
        alt((
            map(nom_primitives::parse_number, |n| (n, false)),
            value((0u32, true), tag("x")),
        )),
        tag("}"),
    )
    .parse(i)?;
    let (i, _) = tag(" ").parse(i)?;
    let (i, mode) = alt((
        value(CostModifyMode::Reduce, tag("less to activate")),
        value(CostModifyMode::Raise, tag("more to activate")),
    ))
    .parse(i)?;
    Ok((
        i,
        ActivatedAbilityCostHead {
            keyword,
            subject,
            targets,
            amount: amount_n,
            is_x,
            mode,
        },
    ))
}

/// CR 115.9b + CR 602.2b: the optional intervening target restriction on an
/// activated-ability cost modifier — "… that target[s] <subject> …".
/// Returns the source subject and parsed target filter. Input is lowercase.
pub(crate) fn split_ability_target_restriction(
    i: &str,
) -> OracleResult<'_, (&str, Option<TargetFilter>)> {
    let parsed = (
        take_until::<_, _, OracleError<'_>>(" that target"),
        alt((
            tag::<_, _, OracleError<'_>>(" that targets "),
            tag::<_, _, OracleError<'_>>(" that target "),
        )),
        nom::combinator::rest::<_, OracleError<'_>>,
    )
        .parse(i);
    if let Ok((rest, (subject, _, target_text))) = parsed {
        let (_, _) = eof::<_, OracleError<'_>>.parse(rest)?;
        let (filter, remainder) = parse_type_phrase_folding(target_text.trim());
        if remainder.trim().is_empty() && !matches!(filter, TargetFilter::Any) {
            return Ok(("", (subject.trim(), Some(filter))));
        }
        let (filter, remainder) = parse_target(target_text.trim());
        if remainder.trim().is_empty() && !matches!(filter, TargetFilter::Any) {
            return Ok(("", (subject.trim(), Some(filter))));
        }
        return Err(oracle_err(i));
    }
    Ok(("", (i.trim(), None)))
}

/// [`split_ability_target_restriction`] for a phrase that must carry NOTHING
/// but an optional target restriction between its ability subject and ` cost`.
/// Any other qualifier there ("equip abilities you activate OF OTHER
/// EQUIPMENT cost …") restricts which abilities the modifier applies to, and
/// this parser has no field for it, so the line is refused (a nom `Verify`
/// error) rather than emitted as a broader, unrestricted modifier.
pub(crate) fn split_bare_ability_target_restriction(
    i: &str,
) -> OracleResult<'_, Option<TargetFilter>> {
    map(
        nom::combinator::verify(split_ability_target_restriction, |(residue, _)| {
            residue.trim().is_empty()
        }),
        |(_, targets)| targets,
    )
    .parse(i)
}

/// [`split_ability_target_restriction`] for a phrase that may also name the
/// abilities' SOURCES: "equip abilities you activate OF OTHER EQUIPMENT cost …"
/// (Bladehold War-Whip). Returns `(source filter, target restriction)`. The
/// qualifier must be exactly `of <type phrase>`; anything else is refused like
/// [`split_bare_ability_target_restriction`]. Input is lowercase.
pub(crate) fn split_ability_source_and_target_restriction(
    i: &str,
) -> OracleResult<'_, (Option<TargetFilter>, Option<TargetFilter>)> {
    let (rest, (residue, targets)) = split_ability_target_restriction(i)?;
    let residue = residue.trim();
    if residue.is_empty() {
        return Ok((rest, (None, targets)));
    }
    let (subject, _) = tag::<_, _, OracleError<'_>>("of ").parse(residue)?;
    let (_, source) = parse_ability_source_subject(subject)?;
    Ok((rest, (Some(source), targets)))
}

/// CR 602.2: the `<sources>` of an ability-scoped cost modifier ("abilities of
/// other Equipment", "the first activated ability of an artifact"). A subject
/// the type-phrase grammar can't consume whole, or reads as "any object", is
/// refused rather than widened to every ability.
pub(crate) fn parse_ability_source_subject(subject: &str) -> OracleResult<'_, TargetFilter> {
    let (source, remainder) = parse_type_phrase_folding(subject);
    if !remainder.trim().is_empty() || matches!(source, TargetFilter::Any) {
        return Err(nom::Err::Error(OracleError::new(
            subject,
            nom::error::ErrorKind::Verify,
        )));
    }
    Ok((remainder, source))
}

pub(crate) fn parse_activated_cost_reduction_minimum_mana(lower: &str) -> Option<u32> {
    preceded(
        take_until::<_, _, OracleError<'_>>("this effect can't reduce the mana in "),
        preceded(
            (
                tag("this effect can't reduce the mana in "),
                alt((tag("that cost"), tag("that ability's activation cost"))),
                tag(" to less than "),
            ),
            alt((value(1, tag("one mana")), nom_primitives::parse_number)),
        ),
    )
    .parse(lower)
    .ok()
    .map(|(_, minimum)| minimum)
}

pub(crate) fn parse_cost_payment_prohibition_statics(
    tp: &TextPair<'_>,
    text: &str,
) -> Option<Vec<StaticDefinition>> {
    let (who, predicate) = strip_casting_prohibition_subject(tp.lower)?;
    let (rest, _) = tag::<_, _, OracleError<'_>>("can't pay life or sacrifice ")
        .parse(predicate)
        .ok()?;
    let (after_suffix, filter_text) = terminated(
        take_until::<_, _, OracleError<'_>>(" to cast spells or activate abilities"),
        tag::<_, _, OracleError<'_>>(" to cast spells or activate abilities"),
    )
    .parse(rest)
    .ok()?;
    let (_, _) = (opt(tag::<_, _, OracleError<'_>>(".")), eof)
        .parse(after_suffix)
        .ok()?;
    let (filter, filter_remainder) = parse_type_phrase_folding(filter_text.trim());
    if !filter_remainder.trim().is_empty() || matches!(filter, TargetFilter::Any) {
        return None;
    }

    Some(vec![
        StaticDefinition::new(StaticMode::CantPayCost {
            who: who.clone(),
            cost: CostPaymentProhibition::PayLife,
        })
        .description(text.to_string()),
        StaticDefinition::new(StaticMode::CantPayCost {
            who,
            cost: CostPaymentProhibition::Sacrifice { filter },
        })
        .description(text.to_string()),
    ])
}

/// CR 701.21a + CR 101.2: Parse the player-scoped sacrifice prohibition
/// "<subject> can't sacrifice <filter>." (Quark, Humble Proprietor: "You can't
/// sacrifice Treasure tokens."). The subject is the shared prohibition-scope
/// grammar; the object phrase is the shared type-phrase grammar and must be
/// consumed whole.
pub(crate) fn parse_cant_sacrifice_static(
    tp: &TextPair<'_>,
    text: &str,
) -> Option<StaticDefinition> {
    let (who, predicate) = strip_casting_prohibition_subject(tp.lower)?;
    let (filter_text, _) = tag::<_, _, OracleError<'_>>("can't sacrifice ")
        .parse(predicate)
        .ok()?;
    let (filter, filter_remainder) = parse_type_phrase_folding(filter_text.trim());
    let (_, _) = (opt(tag::<_, _, OracleError<'_>>(".")), eof)
        .parse(filter_remainder.trim())
        .ok()?;
    if matches!(filter, TargetFilter::Any) {
        return None;
    }
    Some(
        StaticDefinition::new(StaticMode::CantSacrifice { who, filter })
            .description(text.to_string()),
    )
}

/// CR 107.4f: Parse the K'rrik-class payment-substitution static:
/// "For each {C} in a cost, you may pay 2 life rather than pay that mana."
///
/// The mana symbol `{C}` is a single colored mana symbol (W/U/B/R/G). The
/// life amount must be exactly 2 — no printed exemplar uses any other value,
/// and the Phyrexian-shape infrastructure assumes 2.
///
/// Composed from nom combinators end-to-end; no string matching for dispatch.
pub(crate) fn parse_pay_life_as_colored_mana(text: &str) -> Option<StaticDefinition> {
    let trimmed = text.trim().trim_end_matches('.');
    // Mana symbols are case-preserved in Oracle text — parse against original
    // case, not lowercase. The phrase tail is normalized so case-insensitive
    // matching there is safe; we apply a lowercase shadow only for tail tags.
    let lower_trimmed = trimmed.to_lowercase();

    // Combinator: "for each " + parse_colored_mana_symbol + " in a cost, you may pay " + parse_number(=2) + " life rather than pay that mana"
    // Run nom on a lowercase-prefix view to handle "For each"/"for each" uniformly,
    // but the brace section is case-stable.
    let parser_result: OracleResult<'_, crate::types::mana::ManaColor> = (|| {
        let i = lower_trimmed.as_str();
        let (i, _) = tag::<_, _, OracleError<'_>>("for each ").parse(i)?;
        // The next chars (`{B}`, etc.) are also `{b}` in the lowercased form —
        // accept the lowercase form by mapping each tag.
        let (i, color) = alt((
            value(
                crate::types::mana::ManaColor::White,
                tag::<_, _, OracleError<'_>>("{w}"),
            ),
            value(
                crate::types::mana::ManaColor::Blue,
                tag::<_, _, OracleError<'_>>("{u}"),
            ),
            value(
                crate::types::mana::ManaColor::Black,
                tag::<_, _, OracleError<'_>>("{b}"),
            ),
            value(
                crate::types::mana::ManaColor::Red,
                tag::<_, _, OracleError<'_>>("{r}"),
            ),
            value(
                crate::types::mana::ManaColor::Green,
                tag::<_, _, OracleError<'_>>("{g}"),
            ),
        ))
        .parse(i)?;
        let (i, _) = tag::<_, _, OracleError<'_>>(" in a cost, you may pay ").parse(i)?;
        let (i, n) = nom_primitives::parse_number(i)?;
        if n != 2 {
            // CR 107.4f: only the 2-life Phyrexian shape exists today; any other
            // life value falls through to Unimplemented for hand verification.
            return Err(super::oracle_nom::error::oracle_err(i));
        }
        let (i, _) = tag::<_, _, OracleError<'_>>(" life rather than pay that mana").parse(i)?;
        let (i, _) = all_consuming(opt(tag::<_, _, OracleError<'_>>("."))).parse(i)?;
        Ok((i, color))
    })();

    let (_, color) = parser_result.ok()?;
    Some(
        StaticDefinition::new(StaticMode::PayLifeAsColoredMana { color })
            .affected(TargetFilter::Controller)
            .description(text.to_string()),
    )
}

/// CR 118.9 + CR 601.2f: Parse alternative-cost grant statics that may also
/// carry a flash rider — "You may cast [filter] by paying {X} rather than
/// paying their mana costs. If you cast a spell this way, you may cast it as
/// though it had flash." (Primal Prayers).
pub(crate) fn parse_cast_spells_alternative_cost_multi(text: &str) -> Vec<StaticDefinition> {
    let Some(alt_cost_def) = parse_cast_spells_alternative_cost(text) else {
        return Vec::new();
    };
    vec![alt_cost_def]
}

/// CR 118.9 + CR 601.2f: "You may cast [filter] by paying {cost} rather than
/// paying [their mana costs | its mana cost]." Primal Prayers ({E}, creature
/// MV ≤ 3). The trailing flash rider is carried by the alternative-cost static,
/// not emitted as an unconditional keyword grant.
fn parse_cast_spells_alternative_cost(text: &str) -> Option<StaticDefinition> {
    type VE<'a> = OracleError<'a>;

    let lower = text.to_lowercase();
    let tp = TextPair::new(text, &lower);
    let tp = nom_tag_tp(&tp, "you may cast ")?.trim_start();

    let (after_filter_lower, filter_lower) = take_until::<_, _, VE<'_>>(" by paying ")
        .parse(tp.lower)
        .ok()?;
    let filter_len = filter_lower.len();
    let filter_original = tp.original[..filter_len].trim();
    let after_filter = TextPair::new(&tp.original[filter_len..], after_filter_lower);
    let after_filter = nom_tag_tp(&after_filter, " by paying ")?;

    let (after_cost_lower, cost_lower) = take_until::<_, _, VE<'_>>(" rather than paying ")
        .parse(after_filter.lower)
        .ok()?;
    let cost_len = cost_lower.len();
    let cost_slice = after_filter.original[..cost_len].trim();
    let after_cost = TextPair::new(&after_filter.original[cost_len..], after_cost_lower);
    let after_cost = nom_tag_tp(&after_cost, " rather than paying ")?;

    let (remainder_lower, _) = alt((
        tag::<_, _, VE<'_>>("their mana costs"),
        tag("its mana cost"),
    ))
    .parse(after_cost.lower)
    .ok()?;
    let consumed = after_cost.lower.len() - remainder_lower.len();
    let remainder = after_cost.original[consumed..]
        .trim()
        .trim_start_matches('.')
        .trim();

    let remainder_lower = remainder.to_lowercase();
    let flash_suffix = tag::<_, _, VE<'_>>("if you cast a spell this way")
        .parse(remainder_lower.as_str())
        .is_ok();

    let base_filter = parse_type_phrase_folding(filter_original).0;
    let affected = apply_spell_keyword_subject_constraints(base_filter, None, None, Vec::new());

    let cost = parse_oracle_cost(cost_slice);
    if !supported_alternative_cast_cost(&cost) {
        return None;
    }

    let timing_permission = flash_suffix.then_some(CastTimingPermission::AsThoughHadFlash);

    let def = StaticDefinition::new(StaticMode::CastWithAlternativeCost {
        cost,
        timing_permission,
        // CR 118.9: Primal Prayers grants an unlimited alternative cost.
        frequency: CastFrequency::Unlimited,
    })
    .affected(affected)
    .description(text.to_string())
    .active_zones(vec![Zone::Battlefield]);
    Some(def)
}

/// CR 118.9: Alternative costs the `CastWithAlternativeCost` static supports
/// today. Mana ({0}, {WUBRG}) and energy ({E}) are in; life/discard/free shapes
/// that belong to other cast-permission classes stay deferred.
fn supported_alternative_cast_cost(cost: &AbilityCost) -> bool {
    matches!(
        cost,
        AbilityCost::Mana { .. }
            | AbilityCost::PayEnergy { .. }
            // CR 701.59a + CR 118.9: Collect evidence N — Conspiracy Unraveler class.
            | AbilityCost::CollectEvidence { .. }
            // CR 702.122a: Remove counter as crew alternative cost (Heart of Kiran).
            | AbilityCost::RemoveCounter { .. }
    )
}

/// CR 118.9 + CR 601.2b: Optional once-per-turn frequency prefix on an
/// alternative-cost grant (As Foretold: "Once each turn, you may pay {0} ...").
/// Consumes the phrase (on already-lowercased text) and yields
/// `CastFrequency::OncePerTurn`; callers default to `Unlimited` when it is absent.
/// Single authority shared by the classifier pre-filter and the lowering here.
pub(crate) fn parse_alt_cost_frequency_prefix(input: &str) -> OracleResult<'_, CastFrequency> {
    alt((
        value(CastFrequency::OncePerTurn, tag("once each turn, ")),
        value(
            CastFrequency::OncePerTurn,
            tag("once during each of your turns, "),
        ),
    ))
    .parse(input)
}

/// CR 118.9 + CR 601.2f: Parse a mana-cost-alternative-grant static —
/// "You may [pay] X rather than pay [the/its/this object's] mana cost for
/// [filter] spells you cast." The permanent's controller may pay the
/// alternative cost `X` instead of a matching spell's printed mana cost.
///
/// Class members: Rooftop Storm ({0}, Zombie creature spells), Fist of Suns
/// ({WUBRG}, any spell), Jodah ({WUBRG}, MV 5+ when the qualifier parses).
///
/// Strict-fails to `None` (never misparses) when the payment cannot be parsed
/// as an `AbilityCost` (Dream Halls discard, Bolas's Citadel life-as-MV).
///
/// CR 107.3c + CR 118.9: a trailing "where X is that spell's mana value"
/// defines the alternative-cost X rather than leaving it for the caster to
/// choose. The binding is only valid for the standalone `{X}` mana-cost shape.
fn parse_x_bound_to_spell_mana_value(input: &str) -> OracleResult<'_, ()> {
    let (input, _) = opt(tag(",")).parse(input)?;
    let (input, _) =
        preceded(opt(tag(" ")), tag("where x is that spell's mana value")).parse(input)?;
    let (input, _) = opt(tag(".")).parse(input)?;
    Ok((input, ()))
}

pub(crate) fn parse_spells_alternative_cost(text: &str) -> Option<StaticDefinition> {
    type VE<'a> = OracleError<'a>;

    let lower = text.to_lowercase();
    let tp = TextPair::new(text, &lower);

    // CR 118.9 + CR 601.2b: peel an optional once-per-turn frequency prefix (As
    // Foretold: "Once each turn, you may pay {0} ...") before the grant proper.
    // Absent → `Unlimited` (Rooftop Storm / Fist of Suns / Jodah).
    let (tp, frequency) = match parse_alt_cost_frequency_prefix(tp.lower) {
        Ok((rest_lower, freq)) => {
            let consumed = tp.lower.len() - rest_lower.len();
            (TextPair::new(&tp.original[consumed..], rest_lower), freq)
        }
        Err(_) => (tp, CastFrequency::Unlimited),
    };

    // Prefix: "you may pay " (Rooftop Storm / Fist of Suns / Jodah). The shorter
    // "you may " is accepted as a fallback so a payment verb other than "pay"
    // (e.g. "you may exert ...") still routes here and strict-fails at the cost
    // gate below rather than misparsing.
    let tp = nom_tag_tp(&tp, "you may pay ")
        .or_else(|| nom_tag_tp(&tp, "you may "))?
        .trim_start();

    // Cost slice: everything up to " rather than pay ", preserving original case
    // (mana symbols are case-sensitive).
    let (after_cost_lower, cost_lower) = take_until::<_, _, VE<'_>>(" rather than pay ")
        .parse(tp.lower)
        .ok()?;
    let cost_len = cost_lower.len();
    let cost_slice = tp.original[..cost_len].trim();
    let after_cost = TextPair::new(&tp.original[cost_len..], after_cost_lower);
    let after_cost = nom_tag_tp(&after_cost, " rather than pay ")?;

    // Article/possessive axis as ONE alt — "[the|its|this permanent's|this
    // object's] mana cost for ". CR 118.9: the alternative-cost phrasing names
    // the spell's own mana cost being replaced.
    let (subject_lower, _) = alt((
        tag::<_, _, VE<'_>>("the mana cost for "),
        tag("its mana cost for "),
        tag("this permanent's mana cost for "),
        tag("this object's mana cost for "),
    ))
    .parse(after_cost.lower)
    .ok()?;
    let consumed = after_cost.lower.len() - subject_lower.len();
    let subject = TextPair::new(&after_cost.original[consumed..], subject_lower);

    // Remainder: "<filter> spell[s] you cast[.]". Locate the marker with nom
    // combinators (take_until + tag), not manual string scanning: `terminated`
    // yields the type-prefix slice preceding the marker while consuming the
    // marker itself, leaving the optional mana-value tail as the remainder.
    let subject = subject.trim_end_matches('.').trim_end();
    let (after_spells_lower, type_prefix_lower) = alt((
        terminated(
            take_until::<_, _, VE<'_>>("spells you cast"),
            tag("spells you cast"),
        ),
        terminated(
            take_until::<_, _, VE<'_>>("spell you cast"),
            tag("spell you cast"),
        ),
    ))
    .parse(subject.lower)
    .ok()?;

    let type_prefix_original = subject.original[..type_prefix_lower.len()].trim();
    let after_spells = after_spells_lower.trim();

    // CR 601.2a + CR 118.9: optional origin-zone qualifier on the subject — "a
    // spell you cast from exile" (Warped Space, Dragon's Smile, Tlincalli
    // Hunter), "a colorless spell you cast from your hand" (Darksteel
    // Monolith). Shared zone authority with the keyword-grant subject walk;
    // the runtime filter compares the cast's origin zone.
    let (after_spells, zone_filter) =
        match super::keyword_grant::parse_cast_origin_zone_qualifier(after_spells) {
            Some((rest, prop)) => (rest, Some(prop)),
            None => (after_spells, None),
        };

    let parsed_cost = parse_oracle_cost(cost_slice);
    if !supported_alternative_cast_cost(&parsed_cost) {
        return None;
    }

    // CR 107.3c + CR 118.9: Kentaro-class alternatives bind their lone `{X}`
    // to the spell's mana value. This is distinct from an announced X, which
    // is left as `ManaCostShard::X` by normal cost parsing.
    let spell_mana_value_x = parse_x_bound_to_spell_mana_value(after_spells)
        .is_ok_and(|(rest, _)| rest.trim().is_empty());
    let cost = if spell_mana_value_x {
        match parsed_cost {
            AbilityCost::Mana {
                cost: ManaCost::Cost { shards, generic: 0 },
            } if shards == vec![ManaCostShard::X] => AbilityCost::Mana {
                cost: ManaCost::SelfManaValue,
            },
            _ => return None,
        }
    } else {
        parsed_cost
    };

    // Optional "with mana value N or greater" qualifier (Jodah MV-5+ class). If
    // an MV qualifier is present but does not parse cleanly into FilterProp::Cmc,
    // strict-fail (None) rather than over-broadening to any spell.
    let mv_filter = if after_spells.is_empty() || spell_mana_value_x {
        None
    } else {
        let (prop, consumed) = parse_mana_value_suffix(after_spells, &mut ParseContext::default())?;
        let FilterProp::Cmc { .. } = prop else {
            return None;
        };
        // CR 202.3 + CR 107.3a: strict-fail if the MV suffix leaves an unconsumed
        // tail (e.g. an unbound "where X is ..." clause `parse_mana_value_suffix`
        // could not bind) rather than silently dropping it and mis-scoping the
        // grant to MV ≤ 0.
        let remainder = after_spells[consumed..].trim().trim_end_matches('.').trim();
        if !remainder.is_empty() {
            return None;
        }
        Some(prop)
    };

    // CR 118.9: a bare leading article ("a"/"an") with no type word — "a spell you
    // cast" (As Foretold) — scopes to any spell, same as the no-prefix case.
    let (base_filter, color_props) = if matches!(type_prefix_lower.trim(), "" | "a" | "an") {
        (TargetFilter::Typed(TypedFilter::card()), Vec::new())
    } else {
        // CR 601.2a: singular subjects carry an article before the type word —
        // "a creature spell", "a colorless spell" — peel it before the type
        // phrase so the article is not read as a type word. Grammar tokens are
        // matched on the LOWERCASE view (mixed-case input must not skip the
        // peel); only the preserved type tail hands the original-case slice on.
        let prefix_lower = type_prefix_lower.trim();
        let after_article = opt(alt((tag::<_, _, VE<'_>>("a "), tag("an "))))
            .parse(prefix_lower)
            .map_or(prefix_lower, |(rest, _)| rest);
        // CR 105.2: peel a color-quality prefix ("colorless spell" — Darksteel
        // Monolith) via the shared authority — `parse_type_phrase_folding` drops the
        // word, which would silently over-broaden the grant to any spell. The
        // helper expects the word with its trailing space, so re-pad the
        // trimmed prefix slice.
        let padded = format!("{after_article} ");
        let (rest_padded, color_prop) = super::shared::peel_color_quality_prefix(&padded);
        let rest = rest_padded.trim();
        let base = if rest.is_empty() {
            TargetFilter::Typed(TypedFilter::card())
        } else {
            // End-anchored original tail: the peels only removed a prefix, so
            // the remaining type words are the last `rest.len()` bytes of the
            // trimmed original slice (the TextPair length-mapping convention).
            let tail = &type_prefix_original[type_prefix_original.len() - rest.len()..];
            parse_type_phrase_folding(tail).0
        };
        (base, color_prop.into_iter().collect::<Vec<_>>())
    };
    let affected =
        apply_spell_keyword_subject_constraints(base_filter, zone_filter, mv_filter, color_props);

    Some(
        StaticDefinition::new(StaticMode::CastWithAlternativeCost {
            cost,
            timing_permission: None,
            frequency,
        })
        .affected(affected)
        .description(text.to_string())
        .active_zones(vec![Zone::Battlefield]),
    )
}

/// CR 118.9 + CR 701.59a: Parse a collect-evidence alternative-cost grant static —
/// "You may collect evidence N rather than pay the mana cost for [filter] spells
/// you cast." (Conspiracy Unraveler class).
/// Structural sibling of `parse_spells_alternative_cost` — same output shape
/// (`CastWithAlternativeCost`), different cost verb prefix.
/// Verified: CR 118.9, CR 701.59a.
pub(crate) fn parse_collect_evidence_alt_cost(text: &str) -> Option<StaticDefinition> {
    type VE<'a> = OracleError<'a>;

    let lower = text.to_lowercase();
    let tp = TextPair::new(text, &lower);

    // Prefix: "you may collect evidence N " — strip and capture amount.
    let tp = nom_tag_tp(&tp, "you may collect evidence ")?;

    // Parse the evidence amount (integer).
    let (i_lower, amount) = nom_primitives::parse_number(tp.lower).ok()?;
    let consumed = tp.lower.len() - i_lower.len();
    // `trim_start` drops the leading space after the number, so the next tag
    // matches "rather than pay " without a leading space.
    let tp = TextPair::new(&tp.original[consumed..], i_lower).trim_start();

    let cost = AbilityCost::CollectEvidence { amount };

    // "rather than pay [the/its] mana cost for [filter] spells you cast".
    let tp = nom_tag_tp(&tp, "rather than pay ")?;
    let (subject_lower, _) = alt((
        tag::<_, _, VE<'_>>("the mana cost for "),
        tag("its mana cost for "),
    ))
    .parse(tp.lower)
    .ok()?;
    let consumed = tp.lower.len() - subject_lower.len();
    let subject = TextPair::new(&tp.original[consumed..], subject_lower)
        .trim_end_matches('.')
        .trim_end();

    let (_, type_prefix_lower) = alt((
        terminated(
            take_until::<_, _, VE<'_>>("spells you cast"),
            tag("spells you cast"),
        ),
        terminated(
            take_until::<_, _, VE<'_>>("spell you cast"),
            tag("spell you cast"),
        ),
    ))
    .parse(subject.lower)
    .ok()?;

    let type_prefix_original = subject.original[..type_prefix_lower.len()].trim();
    let base_filter = if type_prefix_original.is_empty() {
        TargetFilter::Typed(TypedFilter::card())
    } else {
        parse_type_phrase_folding(type_prefix_original).0
    };
    let affected = apply_spell_keyword_subject_constraints(base_filter, None, None, Vec::new());

    Some(
        StaticDefinition::new(StaticMode::CastWithAlternativeCost {
            cost,
            timing_permission: None,
            // CR 118.9 + CR 701.59a: Conspiracy Unraveler grants an unlimited
            // collect-evidence alternative cost.
            frequency: CastFrequency::Unlimited,
        })
        .affected(affected)
        .description(text.to_string())
        .active_zones(vec![Zone::Battlefield]),
    )
}

/// CR 118.9 + CR 702.29a + CR 702.122a: Parse alternative-keyword-cost grant static.
/// "[As long as <cond>, ]You may [cost] rather than pay [card-ref's] [keyword] cost[s]."
/// An optional leading "As long as <cond>," gate (New Perspectives) is split off via
/// `try_split_inverted_as_long_as` and attached as a `StaticCondition`.
/// Verified: CR 702.29a,
///           CR 702.122a,
///           CR 118.9.
pub(crate) fn parse_alternative_keyword_cost(text: &str) -> Option<StaticDefinition> {
    let lower = text.to_lowercase();
    let tp = TextPair::new(text, &lower);

    // CR 611.3a: An optional leading "As long as <cond>, <body>" gate (New
    // Perspectives) — split it off, parse the body, then attach the condition.
    if let Some(split) = try_split_inverted_as_long_as(&tp) {
        let def = parse_alternative_keyword_cost_body(&split.effect_text)?;
        // CR 601.3d: refuse to emit an unconditional grant when the gate is
        // unrecognized — that would be strictly more permissive than printed.
        let gate = parse_static_condition(&split.condition_text)?;
        // The body may carry its own timing gate ("during each of your turns");
        // both must hold.
        let condition = match def.condition.clone() {
            Some(timing) => StaticCondition::And {
                conditions: vec![gate, timing],
            },
            None => gate,
        };
        return Some(def.condition(condition).description(text.to_string()));
    }

    parse_alternative_keyword_cost_body(text)
}

/// Parse the body of an alternative-keyword-cost grant (no leading conditional):
/// "You may [cost] rather than pay [card-ref's] [keyword] cost[s]."
fn parse_alternative_keyword_cost_body(text: &str) -> Option<StaticDefinition> {
    type VE<'a> = OracleError<'a>;

    let lower = text.to_lowercase();
    let tp = TextPair::new(text, &lower);

    // Must start with "you may ".
    let tp = nom_tag_tp(&tp, "you may ")?;

    // Cost text: everything up to " rather than pay ".
    let (after_cost_lower, cost_lower) = take_until::<_, _, VE<'_>>(" rather than pay ")
        .parse(tp.lower)
        .ok()?;
    let cost_len = cost_lower.len();
    let cost_text = tp.original[..cost_len].trim();
    // Strip optional "pay " prefix (e.g., "pay {0}" → "{0}") using a nom combinator.
    let cost_text_clean = opt(tag::<_, _, VE<'_>>("pay "))
        .parse(cost_text)
        .map(|(rest, _)| rest)
        .unwrap_or(cost_text);

    let cost = parse_oracle_cost(cost_text_clean);
    if matches!(cost, AbilityCost::Unimplemented { .. }) {
        return None;
    }

    // Position after " rather than pay ".
    let after_cost = TextPair::new(&tp.original[cost_len..], after_cost_lower);
    let after_cost = nom_tag_tp(&after_cost, " rather than pay ")?;

    // Keyword remainder, parsed to end of input so a trailing clause this
    // grammar does not model fails the whole static instead of being dropped.
    let (_, (keyword, frequency, timing_condition)) = all_consuming(terminated(
        parse_alternative_keyword_cost_reference,
        opt(tag(".")),
    ))
    .parse(after_cost.lower.trim())
    .ok()?;

    let def = StaticDefinition::new(StaticMode::AlternativeKeywordCost {
        keyword,
        cost,
        frequency,
    })
    .description(text.to_string())
    .active_zones(vec![Zone::Battlefield]);
    Some(match timing_condition {
        Some(condition) => def.condition(condition),
        None => def,
    })
}

/// CR 702.29a + CR 702.6a + CR 702.122a: the keyword-cost reference after
/// "rather than pay ":
/// `[<name>'s | the ]<keyword> cost[s][ of the first <keyword-action> you <verb>[ each turn | during each of your turns]]`.
/// Returns the keyword, its first-use frequency, and the timing gate the phrase
/// carries ("during each of your turns" gates the grant to the controller's turn).
fn parse_alternative_keyword_cost_reference(
    i: &str,
) -> OracleResult<'_, (KeywordKind, Option<CastFrequency>, Option<StaticCondition>)> {
    // Optional possessive ("Heart of Kiran's ") or article ("the ").
    let (i, _) = opt(alt((
        terminated(take_until("'s "), tag("'s ")),
        tag("the "),
    )))
    .parse(i)?;
    let (i, keyword) = alt((
        value(KeywordKind::Cycling, tag("cycling cost")),
        value(KeywordKind::Crew, tag("crew cost")),
        value(KeywordKind::Equip, tag("equip cost")),
    ))
    .parse(i)?;
    // Plural form ("cycling costs") applies to every activation of the keyword.
    let (i, plural) = opt(tag("s")).parse(i)?;
    if plural.is_some() {
        return Ok((i, (keyword, None, None)));
    }
    let (i, first_use) = opt(preceded(
        tag(" of the first "),
        alt((
            value(KeywordKind::Cycling, tag("card you cycle")),
            value(KeywordKind::Equip, tag("equip ability you activate")),
        )),
    ))
    .parse(i)?;
    let Some(first_use_keyword) = first_use else {
        return Ok((i, (keyword, None, None)));
    };
    if first_use_keyword != keyword {
        return Err(oracle_err(i));
    }
    let (i, condition) = alt((
        value(None, tag(" each turn")),
        value(
            Some(StaticCondition::DuringYourTurn),
            tag(" during each of your turns"),
        ),
    ))
    .parse(i)?;
    Ok((i, (keyword, Some(CastFrequency::OncePerTurn), condition)))
}

/// CR 118.9 + CR 601.2b: Parse a "cast [filter] by paying life equal to its
/// mana value rather than paying its mana cost" alternative-cost grant static.
/// Demon of Fate's Design class. Structural sibling of
/// `parse_cast_spells_alternative_cost` — same output shape
/// (`CastWithAlternativeCost`), but with a once-per-turn frequency prefix and a
/// life-as-mana-value cost instead of a fixed mana/energy payment.
///
/// Pattern: "[Once during each of your turns, ]you may cast [filter] by paying
/// life equal to its mana value rather than paying its mana cost."
///
/// Verified: CR 118.9 (alternative costs), CR 601.2b (casting permissions).
pub(crate) fn parse_cast_by_paying_life_alt_cost(text: &str) -> Option<StaticDefinition> {
    type VE<'a> = OracleError<'a>;

    let lower = text.to_lowercase();
    let tp = TextPair::new(text, &lower);

    // CR 118.9 + CR 601.2b: peel an optional once-per-turn frequency prefix
    // ("Once during each of your turns, " / "Once each turn, ") before the
    // "you may cast" grant proper. Absent → `Unlimited`.
    //
    // "once during each of your turns, " carries an explicit DuringYourTurn
    // timing gate (the grant only functions on the controller's turn).
    // "once each turn, " (As Foretold) has no such restriction.
    let your_turn_prefix =
        tag::<_, _, OracleError<'_>>("once during each of your turns, ").parse(tp.lower);
    let (tp, frequency, condition) = if let Ok((rest_lower, _)) = your_turn_prefix {
        let consumed = tp.lower.len() - rest_lower.len();
        (
            TextPair::new(&tp.original[consumed..], rest_lower),
            CastFrequency::OncePerTurn,
            Some(StaticCondition::DuringYourTurn),
        )
    } else if let Ok((rest_lower, freq)) = parse_alt_cost_frequency_prefix(tp.lower) {
        let consumed = tp.lower.len() - rest_lower.len();
        (
            TextPair::new(&tp.original[consumed..], rest_lower),
            freq,
            None,
        )
    } else {
        (tp, CastFrequency::Unlimited, None)
    };

    // Prefix: "you may cast ".
    let tp = nom_tag_tp(&tp, "you may cast ")?.trim_start();

    // Filter slice: everything up to " by paying life equal to ".
    let (after_filter_lower, filter_lower) =
        take_until::<_, _, VE<'_>>(" by paying life equal to ")
            .parse(tp.lower)
            .ok()?;
    let filter_len = filter_lower.len();
    let filter_original = tp.original[..filter_len].trim();
    let after_filter = TextPair::new(&tp.original[filter_len..], after_filter_lower);
    let after_filter = nom_tag_tp(&after_filter, " by paying life equal to ")?;

    // Quantity reference: "its mana value" → SelfManaValue.
    let after_qty = nom_tag_tp(&after_filter, "its mana value")?;

    // Tail: " rather than paying its mana cost" (with optional trailing period).
    let after_tail = nom_tag_tp(&after_qty, " rather than paying its mana cost")?;
    let remainder = after_tail.lower.trim().trim_end_matches('.');
    if !remainder.is_empty() {
        return None;
    }

    // Build the type filter from the filter phrase (e.g. "an enchantment spell").
    // Strip leading article before parsing — "an enchantment spell" → "enchantment spell".
    let filter_lower_trimmed = filter_original.to_lowercase();
    let filter_for_parse = if let Ok((rest, _)) =
        alt((tag::<_, _, VE<'_>>("an "), tag("a "))).parse(filter_lower_trimmed.as_str())
    {
        // Use original-case text past the article for type parsing.
        let article_len = filter_lower_trimmed.len() - rest.len();
        filter_original[article_len..].trim()
    } else {
        filter_original
    };

    // Optional zone qualifier: "from your hand" (Access Maze: "a spell from your
    // hand"). Strip it before the spell-noun suffix so "spell from your hand" →
    // "spell" → "" (card filter). Uses nom `tag` on the lowercased text to find
    // the suffix " from your hand" at the end of the filter phrase.
    let filter_lower_for_zone = filter_for_parse.to_lowercase();
    let (filter_for_parse, zone_filter) =
        // allow-noncombinator: structural suffix removal on a pre-lowered filter phrase.
        if let Some(before) = filter_lower_for_zone.strip_suffix(" from your hand") {
            (
                filter_for_parse[..before.len()].trim(),
                Some(FilterProp::InZone { zone: Zone::Hand }),
            )
        } else {
            (filter_for_parse, None)
        };

    // Strip trailing "spell" / "spells" before type parsing — "enchantment spell" →
    // "enchantment". `parse_type_phrase_folding` expects bare type words.
    let filter_for_parse = strip_cost_mod_spell_noun_suffix(filter_for_parse);

    let base_filter = if filter_for_parse.is_empty() {
        TargetFilter::Typed(TypedFilter::card())
    } else {
        let (filter, remainder) = parse_type_phrase_folding(filter_for_parse);
        if !remainder.trim().is_empty() {
            return None;
        }
        filter
    };
    let affected =
        apply_spell_keyword_subject_constraints(base_filter, zone_filter, None, Vec::new());

    let cost = AbilityCost::PayLife {
        amount: QuantityExpr::Ref {
            qty: QuantityRef::SelfManaValue,
        },
    };

    let mut def = StaticDefinition::new(StaticMode::CastWithAlternativeCost {
        cost,
        timing_permission: None,
        frequency,
    })
    .affected(affected)
    .description(text.to_string())
    .active_zones(vec![Zone::Battlefield]);

    if let Some(cond) = condition {
        def = def.condition(cond);
    }

    Some(def)
}
