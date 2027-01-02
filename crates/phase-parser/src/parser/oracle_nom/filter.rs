//! Filter combinators for Oracle text parsing.
//!
//! Parses zone filters ("on the battlefield", "in your graveyard"),
//! property filters ("tapped", "untapped", "attacking", "blocking"),
//! and "with" property clauses ("with flying", "with power 3 or greater").

use nom::branch::alt;
use nom::bytes::complete::tag;
use nom::character::complete::{alphanumeric1, space0, space1};
use nom::combinator::{map, map_res, not, opt, value};
use nom::sequence::{delimited, preceded, terminated};
use nom::Parser;

use super::error::OracleResult;
use super::primitives::{
    parse_article, parse_number, parse_property_keyword, parse_pt_modifier,
    parse_superlative_adjective,
};
use super::quantity::{parse_number_disjunction, parse_quantity_expr_number, parse_quantity_ref};
use crate::types::ability::{
    AggregateFunction, Comparator, FilterProp, ObjectProperty, PtStat, PtValueScope, QuantityExpr,
    SourceExclusion,
};
use crate::types::card_type::CoreType;
#[cfg(test)]
use crate::types::counter::CounterType;
use crate::types::counter::{parse_counter_type, CounterMatch};
use crate::types::zones::Zone;

pub use crate::types::text_grammar::{
    parse_card_type_count_property, parse_color_property, parse_property_filter, parse_zone_filter,
};

/// CR 105.1 + CR 105.2c: "all colors" means five. The shared color grammar
/// handles named colors and count adjectives, including zero for "colorless".
pub(crate) fn parse_color_predicate_atom(input: &str) -> OracleResult<'_, FilterProp> {
    alt((
        value(
            FilterProp::ColorCount {
                comparator: Comparator::EQ,
                count: 5,
            },
            tag("all colors"),
        ),
        parse_color_property,
    ))
    .parse(input)
}

/// CR 608.2c: "not chosen this way" names the objects left out of the
/// preceding instruction's choice. Callers handle the leading space and what follows.
pub(crate) fn parse_not_chosen_this_way(input: &str) -> OracleResult<'_, &str> {
    tag("not chosen this way").parse(input)
}

/// The cost slot an `{X}`-in-cost qualifier names: a spell's mana cost
/// (CR 202.1) or an ability's activation cost (CR 602.1a: everything before
/// the colon). A spell qualifier accepts only `Mana` and an activation
/// qualifier only `Activation`, so the two slots never cross.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CostSlot {
    Mana,
    Activation,
}

pub(crate) fn parse_cost_slot(input: &str) -> OracleResult<'_, CostSlot> {
    alt((
        value(CostSlot::Mana, tag("mana")),
        value(CostSlot::Activation, tag("activation")),
    ))
    .parse(input)
}

/// CR 107.3a + CR 202.1 / CR 602.1a: The shared filter grammar for an `{X}` in a
/// spell's mana cost or in an ability's activation cost, after "with", in both
/// printed forms: "(an) {x} in its/their <slot> cost(s)" (Brass Infiniscope,
/// Magus Lucea Kane, Rosheen) and "a(n) <slot> cost that contains {x}"
/// (Unbound Flourishing). Returns the named slot; callers decide which slot
/// they accept.
pub(crate) fn parse_x_in_cost_predicate(input: &str) -> OracleResult<'_, CostSlot> {
    let cost = || terminated(tag(" cost"), opt(tag("s")));
    terminated(
        alt((
            delimited(
                (
                    opt(tag("an ")),
                    tag("{x} in "),
                    alt((tag("its "), tag("their "))),
                ),
                parse_cost_slot,
                cost(),
            ),
            delimited(
                alt((tag("an "), tag("a "))),
                parse_cost_slot,
                (cost(), tag(" that contains {x}")),
            ),
        )),
        not(alphanumeric1),
    )
    .parse(input)
}

/// CR 201.2 + CR 201.2a: "not named <name>" — a NAME predicate, lowered to
/// `Not(Named)`. It's never a self-exclusion (`Another`): a different object
/// with the excluded name is excluded too, and an object with no name is "not
/// named" anything, so it passes.
///
/// The name span ends at the shared named-filter clause boundary
/// (`oracle_target::named_filter_name_end`), so comma-bearing names survive
/// ("Ebondeath, Dracolich"). Any text after that boundary is returned as the
/// remainder, and a caller that requires the whole subject to be consumed can
/// fail closed on it. The input is the lowercase shadow, so the name is stored
/// lowercase and compared case-insensitively at evaluation.
///
/// Fails on an empty name, and on a name carrying the `~` self-reference token
/// (CR 201.5). `Named{"~"}` would match no object, so its negation would accept
/// every object.
pub(crate) fn parse_not_named_suffix(input: &str) -> OracleResult<'_, FilterProp> {
    let (name_text, _) = tag("not named ").parse(input)?;
    let name_end = crate::parser::oracle_target::named_filter_name_end(name_text);
    let name = name_text[..name_end].trim();
    if name.is_empty() || name.contains('~') {
        return Err(nom::Err::Error(nom::error::Error::new(
            input,
            nom::error::ErrorKind::Verify,
        )));
    }
    Ok((
        &name_text[name_end..],
        FilterProp::Not {
            prop: Box::new(FilterProp::Named {
                name: name.to_string(),
            }),
        },
    ))
}

/// Parse an origin-zone qualifier for ChangesZone triggers — the "from <zone>"
/// suffix on phrases like "enters from your graveyard" / "enters from exile".
///
/// Unlike [`parse_zone_filter`], this combinator only accepts "from X" forms;
/// "in X" / "on X" / "of X" phrasings are not grammatical after a zone-change
/// verb. Keeping the axis tight prevents over-matching on unrelated text.
///
/// "Your" vs "a" graveyard both lower to `Zone::Graveyard`. Per-player origin
/// scope is not currently modeled on ChangesZone triggers.
pub fn parse_enters_origin_zone(input: &str) -> OracleResult<'_, Zone> {
    alt((
        value(Zone::Hand, tag("from your hand")),
        value(Zone::Graveyard, tag("from your graveyard")),
        value(Zone::Graveyard, tag("from a graveyard")),
        value(Zone::Exile, tag("from exile")),
        value(Zone::Library, tag("from your library")),
    ))
    .parse(input)
}

/// Parse a bare zone name with NO preposition lead-in: "exile", "graveyard",
/// "hand", "library", "the stack", and the corresponding battlefield,
/// command-zone, and plural forms.
///
/// Companion to [`parse_zone_filter`] (which requires an "in/on/of/from <zone>"
/// preposition) and [`parse_enters_origin_zone`] (which requires the "from
/// <zone>" suffix). Use this ONLY where the preposition lead-in is supplied
/// separately by the caller AND that lead-in is not a bare "from " — e.g.
/// "or after being cast from <zone>", where `parse_enters_origin_zone`'s bundled
/// `tag("from exile")` does not fit because the grammatical lead-in is "being
/// cast from ". For the plain "would enter from <zone>" suffix, prefer
/// [`parse_enters_origin_zone`] directly. Composed in the same
/// `value(Zone::X, tag(...))` idiom as [`parse_zone_filter`]. Possessives are
/// intentionally not part of this parser; callers that own the grammatical
/// qualifier must parse it before calling this zone-name combinator.
pub fn parse_zone_word(input: &str) -> OracleResult<'_, Zone> {
    alt((
        value(
            Zone::Battlefield,
            alt((
                tag("the battlefield"),
                tag("battlefields"),
                tag("battlefield"),
            )),
        ),
        // CR 408: the command zone is a shared zone and its printed name is
        // commonly preceded by "the".
        value(
            Zone::Command,
            alt((tag("the command zone"), tag("command zone"))),
        ),
        value(Zone::Graveyard, alt((tag("graveyards"), tag("graveyard")))),
        value(
            Zone::Exile,
            alt((
                tag("your exile"),
                tag("their exile"),
                tag("the exile"),
                tag("exiles"),
                tag("exile"),
            )),
        ),
        value(Zone::Hand, alt((tag("hands"), tag("hand")))),
        value(Zone::Library, alt((tag("libraries"), tag("library")))),
        value(Zone::Stack, alt((tag("the stack"), tag("stack")))),
    ))
    .parse(input)
}

/// Parse a "with [property]" clause from Oracle text.
///
/// Matches "with flying", "with power 3 or greater", "with a +1/+1 counter",
/// "with defender", etc. Returns the FilterProp extracted from the clause.
pub fn parse_with_property(input: &str) -> OracleResult<'_, FilterProp> {
    preceded((tag("with"), space1), parse_with_inner).parse(input)
}

/// Parse one "with <property>" clause into the conjoined `FilterProp`s it
/// denotes. Most clauses denote a single property (delegates to
/// [`parse_with_property`]); the base-P/T designation "with base power and
/// toughness N/M" denotes two (CR 208.4b), so callers that accumulate a
/// property list use this entry and `extend` with the result.
pub fn parse_with_properties(input: &str) -> OracleResult<'_, Vec<FilterProp>> {
    alt((
        map(parse_with_base_pt_designation, Vec::from),
        map(parse_with_property, |prop| vec![prop]),
    ))
    .parse(input)
}

/// "with base power and toughness N/M" — see [`parse_base_pt_designation`].
pub fn parse_with_base_pt_designation(input: &str) -> OracleResult<'_, [FilterProp; 2]> {
    preceded((tag("with"), space1), parse_base_pt_designation).parse(input)
}

/// CR 208.4 + CR 208.4b: "base power and toughness N/M" used as an OBJECT FILTER
/// ("a creature you control with base power and toughness 2/2" — Duskana, the
/// Rage Mother; "other creatures you control with base power and toughness 1/1"
/// — Bess, Soul Nourisher; "tapped creatures you control with base power and
/// toughness 4/3" — Andrios, Roaming Explorer). Per CR 208.4b the check sees the
/// creature's P/T after characteristic-defining abilities (CR 613.4a) and
/// setting effects (CR 613.4b) but ignores counters and modifying effects
/// (CR 613.4c) — i.e. `PtValueScope::Base`.
///
/// Lowers to two exact base-scope comparisons, one per characteristic — the same
/// two-prop conjunction the leading "N/M creature" designation emits for current
/// P/T (`oracle_target::parse_leading_pt_designation`). The enclosing
/// `TypedFilter.properties` list conjoins them, so no conjunction variant exists.
///
/// This is the FILTER form only. The P/T-SETTING form ("becomes/is a <type> with
/// base power and toughness N/M") is owned by the animation and type-change
/// parsers, which split on that phrase before any type phrase sees it. Distinct
/// from [`parse_pt_comparison`]: a designation has no comparator tail and
/// denotes two props.
fn parse_base_pt_designation(input: &str) -> OracleResult<'_, [FilterProp; 2]> {
    let (input, _) = tag("base power and toughness ").parse(input)?;
    let (input, power) = parse_quantity_expr_number(input)?;
    let (input, _) = tag("/").parse(input)?;
    let (input, toughness) = parse_quantity_expr_number(input)?;
    // Word boundary: "2/2s" or any alphanumeric continuation is not a designation.
    let (input, _) = not(alphanumeric1).parse(input)?;
    let exact_base = |stat, value| FilterProp::PtComparison {
        stat,
        scope: PtValueScope::Base,
        comparator: Comparator::EQ,
        value,
    };
    Ok((
        input,
        [
            exact_base(PtStat::Power, power),
            exact_base(PtStat::Toughness, toughness),
        ],
    ))
}

/// CR 113.1 + CR 113.3: an object with none of the four ability categories
/// (spell, activated, triggered, static) — i.e. "no abilities". Narrow primitive
/// shared by the target-suffix scanner (oracle_target.rs) and the search-library
/// filter scanner (oracle_effect/search.rs); each call site supplies its own
/// surrounding "with " grammar, so this matches the bare predicate only.
pub fn parse_no_abilities(input: &str) -> OracleResult<'_, FilterProp> {
    value(FilterProp::HasNoAbilities, tag("no abilities")).parse(input)
}

/// CR 113.1 + CR 113.3: an object with at least one ability — the complement of
/// [`parse_no_abilities`], so "with abilities" lowers to `Not(HasNoAbilities)`.
/// Narrow primitive shared by the target-suffix scanner (oracle_target.rs); the
/// call site supplies its own surrounding "with " grammar, so this matches the
/// bare predicate only. The trailing word boundary rejects a longer word
/// ("abilitiesX") while leaving any real tail (" of ...") for the caller.
pub fn parse_has_abilities(input: &str) -> OracleResult<'_, FilterProp> {
    value(
        FilterProp::Not {
            prop: Box::new(FilterProp::HasNoAbilities),
        },
        terminated(tag("abilities"), not(alphanumeric1)),
    )
    .parse(input)
}

/// CR 605.1: an object with a mana ability — an activated or triggered ability
/// meeting the mana-ability criteria. Narrow primitive shared by the
/// target-suffix scanner (oracle_target.rs) and the search-library filter
/// scanner (oracle_effect/search.rs); each call site supplies its own
/// surrounding "with " grammar, so this matches the bare predicate only.
/// Both number forms are printed Oracle text: singular "a mana ability"
/// (Raggadragga clause 2) and plural "mana abilities" (Power Sink: "tap all
/// lands with mana abilities they control"). The predicate is "has ≥1 mana
/// ability" regardless of subject number, so both lower to HasManaAbility.
/// The two heads ("a ..." vs "mana ...") are disjoint, so alt order is
/// immaterial.
pub fn parse_mana_ability(input: &str) -> OracleResult<'_, FilterProp> {
    alt((
        value(FilterProp::HasManaAbility, tag("a mana ability")),
        value(FilterProp::HasManaAbility, tag("mana abilities")),
    ))
    .parse(input)
}

/// Parse the inner content of a "with" clause.
fn parse_with_inner(input: &str) -> OracleResult<'_, FilterProp> {
    alt((
        // CR 208.1 self-referential comparisons (a creature's own toughness vs its
        // own power, or own power vs own base power) — must precede the general P/T
        // combinator so they win over a numeric parse. Singular and plural
        // possessives both accepted via the shared `parse_self_referential_pt`
        // helper (also reached through `parse_pt_comparison` for the `parse_target`
        // call sites that bypass `parse_with_inner`).
        parse_self_referential_pt,
        // CR 509.1b: "greater power" — relative to source.
        value(FilterProp::PowerGTSource, tag("greater power")),
        // CR 208: the shared power/toughness comparison combinator (handles
        // "[base ][each ](power|toughness|power or toughness) ... N or less/greater").
        parse_pt_comparison,
        parse_with_counter_property,
    ))
    .parse(input)
}

/// CR 208 + CR 208.4b + CR 613.4b: the single, shared power/toughness comparison
/// combinator. This is the canonical home for the
/// `[base ][each ](power|toughness|power or toughness|total power and toughness)
/// <comparison> N` grammar; every context (target suffixes, "with" clauses,
/// sacrifice filters) delegates here so the grammar lives in exactly one place.
///
/// Axes parsed:
/// - optional leading `each ` — the distributive qualifier in "creatures each
///   with X" (CR 109.1 / natural-language "each"). Has no semantic effect on the
///   filter ("each with X" ≡ "with X" applied per object), so it is consumed and
///   discarded.
/// - optional `base ` → `PtValueScope::Base` (CR 208.4b); otherwise `Current`.
/// - stat selector: `power or toughness` (disjunction → `AnyOf` of two
///   `PtComparison`), `total power and toughness`, `power`, or `toughness`.
/// - comparison tail: either the postfix `N or less` / `N or greater` form, the
///   infix `less than [or equal to] N` / `greater than [or equal to] N` form
///   (resolving to LE/GE with an `Offset` for strict `<`/`>`), or the
///   exact-value list `N or M` / `N, M, ..., or K` (each value an EQ
///   comparison, combined into `AnyOf`).
///
/// The conjunctive designation "base power and toughness N/M" is not a
/// comparison and is parsed by [`parse_base_pt_designation`].
pub fn parse_pt_comparison(input: &str) -> OracleResult<'_, FilterProp> {
    // Optional distributive "each " qualifier (no semantic effect).
    let (input, _) = opt(tag("each ")).parse(input)?;
    let (input, _) = opt((tag("with"), space1)).parse(input)?;
    // CR 208.1: self-referential comparison "(power|toughness) greater than
    // <poss> (power|toughness)" — a creature's own stat versus its own other
    // stat. This MUST precede the general "<stat> greater than <quantity>" tail,
    // which would otherwise resolve the possessive "its/their power" through the
    // quantity grammar as the *source* object's power (wrong scope for a filter
    // applied per candidate). Both possessive forms ("its" singular, "their"
    // plural) and both directions collapse to the dedicated self-referential
    // props the runtime evaluates against each candidate (`ToughnessGTPower`,
    // `PowerExceedsBase`).
    if let Ok((rest, prop)) = parse_self_referential_pt(input) {
        return Ok((rest, prop));
    }
    // Optional "base " scope marker (CR 208.4b).
    let (input, scope) = map(opt(tag("base ")), |b| {
        if b.is_some() {
            PtValueScope::Base
        } else {
            PtValueScope::Current
        }
    })
    .parse(input)?;
    // Stat selector. Longer phrases must be tried before "power".
    let (input, stats): (_, &[PtStat]) = alt((
        value(
            &[PtStat::TotalPowerToughness][..],
            tag("total power and toughness"),
        ),
        value(
            &[PtStat::Power, PtStat::Toughness][..],
            tag("power or toughness"),
        ),
        value(&[PtStat::Power][..], tag("power")),
        value(&[PtStat::Toughness][..], tag("toughness")),
    ))
    .parse(input)?;
    let (rest, thresholds): (_, Vec<(Comparator, QuantityExpr)>) = alt((
        // CR 208.1: "power 4, 5, or 6" — the stat equals any one of the listed
        // values, so each value is its own EQ comparison.
        map(preceded(space0, parse_number_disjunction), |values| {
            values
                .into_iter()
                .map(|value| (Comparator::EQ, value))
                .collect()
        }),
        map(parse_pt_comparison_tail, |threshold| vec![threshold]),
    ))
    .parse(input)?;
    let props: Vec<FilterProp> = stats
        .iter()
        .flat_map(|&stat| {
            thresholds
                .iter()
                .map(move |(comparator, value)| FilterProp::PtComparison {
                    stat,
                    scope,
                    comparator: *comparator,
                    value: value.clone(),
                })
        })
        .collect();
    let prop = if props.len() == 1 {
        props.into_iter().next().unwrap()
    } else {
        FilterProp::AnyOf { props }
    };
    Ok((rest, prop))
}

/// CR 208.1: Parse the source-relative lesser-power/toughness suffix shape
/// without choosing its referent. The enclosing target parser owns that
/// context-sensitive binding; keeping the grammar separate prevents a bare
/// suffix from silently becoming a trigger-source or prior-target reference.
pub fn parse_relative_pt_comparison(input: &str) -> OracleResult<'_, (PtStat, Comparator)> {
    let (input, _) = tag("with").parse(input)?;
    let (input, _) = space1.parse(input)?;
    let (input, inclusive) = opt(terminated(tag("equal or"), space1)).parse(input)?;
    let (input, _) = tag("lesser").parse(input)?;
    let (input, _) = space1.parse(input)?;
    let (input, stat) = alt((
        value(PtStat::Power, tag("power")),
        value(PtStat::Toughness, tag("toughness")),
    ))
    .parse(input)?;
    Ok((
        input,
        (
            stat,
            if inclusive.is_some() {
                Comparator::LE
            } else {
                Comparator::LT
            },
        ),
    ))
}

/// CR 202.3: Parse the numeric mana-value comparison tail after the shared
/// `mana value ` / `converted mana cost ` head. This is deliberately limited to
/// literal/X numeric grammar; contextual and superlative mana-value phrases
/// remain owned by `oracle_target`.
pub(crate) fn parse_mana_value_comparison_tail(input: &str) -> OracleResult<'_, FilterProp> {
    if let Ok((after, values)) = parse_number_disjunction(input) {
        let props = values
            .into_iter()
            .map(|value| FilterProp::Cmc {
                comparator: Comparator::EQ,
                value,
            })
            .collect();
        return Ok((after, FilterProp::AnyOf { props }));
    }

    let (after_num_raw, value) = parse_quantity_expr_number(input)?;
    let after_num = after_num_raw.trim_start();
    // CR 202.3: a trailing "plus N" offsets the bound ("mana value X plus 1" —
    // Sidisi, Regent of the Mire; Next Iteration). Composes over any head the
    // quantity grammar reads; absent, non-numeric, or out of `i32` range →
    // falls through untouched and the comparator arms below see today's input
    // byte-for-byte.
    let (after_offset, value) =
        match opt(preceded(tag("plus "), map_res(parse_number, i32::try_from))).parse(after_num)? {
            (rest, Some(offset)) => (
                rest,
                QuantityExpr::Offset {
                    inner: Box::new(value),
                    offset,
                },
            ),
            (rest, None) => (rest, value),
        };
    let after_num = after_offset.trim_start();
    let (after, (comparator, value)) = alt((
        map(terminated(tag("or greater"), not(alphanumeric1)), {
            let value = value.clone();
            move |_| (Comparator::GE, value.clone())
        }),
        map(terminated(tag("or less"), not(alphanumeric1)), {
            let value = value.clone();
            move |_| (Comparator::LE, value.clone())
        }),
        map(not(tag("or")), move |_| (Comparator::EQ, value.clone())),
    ))
    .parse(after_num)?;
    Ok((after, FilterProp::Cmc { comparator, value }))
}

/// CR 208.1 (power and toughness) + CR 202.3 (mana value): the HEAD of a
/// postnominal superlative property qualifier — "with the `<superlative>`
/// `<property>`".
///
/// SINGLE AUTHORITY for that head. The trailing eligible-set clause is the
/// caller's business: an explicit "among `<set>`" (CR 109.2, owned by
/// `oracle_target::parse_superlative_property_suffix`), or the enclosing noun
/// phrase itself (CR 109.2, owned by the bare-form pass in
/// `parse_type_phrase_folding_with_ctx`).
///
/// The `not(alphanumeric1)` tail guard enforces a word boundary so "mana values"
/// or "powerstone" cannot half-match the property word. The `among`-form caller
/// gets that boundary implicitly from its following `tag(" among ")`; the
/// bare-form caller has none. The guard lives HERE rather than inside
/// `parse_property_keyword`, because narrowing that shared atom would silently
/// change the ten existing condition-layer call sites.
pub(crate) fn parse_superlative_property_head(
    input: &str,
) -> OracleResult<'_, (AggregateFunction, ObjectProperty)> {
    let (input, _) = tag("with the ").parse(input)?;
    let (input, function) = parse_superlative_adjective(input)?;
    let (input, _) = space1.parse(input)?;
    let (input, property) = parse_property_keyword(input)?;
    let (input, _) = not(alphanumeric1).parse(input)?;
    Ok((input, (function, property)))
}

/// CR 208.1: Possessive phrase introducing a creature's *own* stat in a
/// self-referential P/T comparison — "its", "their", or "that creature's".
/// All refer to the candidate object itself, not the ability source.
pub(crate) fn parse_pt_possessive(input: &str) -> OracleResult<'_, &str> {
    alt((tag("its "), tag("their "), tag("that creature's "))).parse(input)
}

/// Peel a trailing spell P/T qualifier from a cost-modifier subject.
/// A recognized stat with an invalid comparison is an error.
pub fn split_spell_pt_qualifier(
    subject: &str,
) -> Result<(&str, Option<FilterProp>), nom::Err<super::error::OracleError<'_>>> {
    use super::primitives::split_once_on;
    use nom::combinator::{all_consuming, eof, peek};

    let Ok((_, (prefix, tail))) = split_once_on(subject, " with ") else {
        return Ok((subject, None));
    };
    if peek((
        opt(tag::<_, _, super::error::OracleError<'_>>("base ")),
        alt((
            tag("power"),
            tag("toughness"),
            tag("total power and toughness"),
        )),
        alt((space1, eof)),
    ))
    .parse(tail)
    .is_err()
    {
        return Ok((subject, None));
    }
    let (_, prop) = all_consuming(parse_pt_comparison).parse(tail)?;
    Ok((prefix, Some(prop)))
}

/// CR 208.1: "toughness greater than <poss> power" → [`FilterProp::ToughnessGTPower`]
/// and "power greater than <poss> base power" → [`FilterProp::PowerExceedsBase`].
/// These are the self-referential P/T comparisons (a creature's own stat vs its
/// own other stat), distinct from the numeric/quantity-threshold comparisons the
/// rest of `parse_pt_comparison` handles. Accepts pronoun and demonstrative
/// possessives.
fn parse_self_referential_pt(input: &str) -> OracleResult<'_, FilterProp> {
    alt((
        value(
            FilterProp::ToughnessGTPower,
            (
                tag("toughness greater than "),
                parse_pt_possessive,
                tag("power"),
            ),
        ),
        value(
            FilterProp::PowerExceedsBase,
            (
                tag("power greater than "),
                parse_pt_possessive,
                tag("base power"),
            ),
        ),
    ))
    .parse(input)
}

/// CR 208.1 + CR 107.3a: Parse the comparison tail of a P/T constraint, after the
/// stat word has been consumed. Returns `(Comparator, QuantityExpr)`.
///
/// Supports two grammatical forms:
/// - infix: `less than [or equal to] N` / `greater than [or equal to] N`
///   (dynamic `QuantityRef` thresholds; strict `<`/`>` lower to LE/GE with an
///   `Offset` of -1/+1).
/// - postfix: `N or less` / `N or greater` (literal or X thresholds).
fn parse_pt_comparison_tail(input: &str) -> OracleResult<'_, (Comparator, QuantityExpr)> {
    let input = input.trim_start();
    alt((
        parse_pt_infix_tail,
        parse_pt_postfix_tail,
        parse_pt_exact_tail,
    ))
    .parse(input)
}

/// Infix form: "less than [or equal to] <qty>" / "greater than [or equal to] <qty>".
fn parse_pt_infix_tail(input: &str) -> OracleResult<'_, (Comparator, QuantityExpr)> {
    let (rest, base_cmp) = alt((
        value(Comparator::LT, tag("less than")),
        value(Comparator::GT, tag("greater than")),
    ))
    .parse(input)?;
    let rest = rest.trim_start();
    let (rest, includes_equal) = map(opt(tag("or equal to")), |e| e.is_some()).parse(rest)?;
    let rest = rest.trim_start();
    // CR 208.1: Power and toughness are creature characteristics, so this
    // grammar preserves their comparison threshold as a typed quantity.
    // The threshold may be a dynamic quantity ("less than the number of …") OR a
    // literal number / X ("power less than 3", Wasp, Shrinking Savior). The
    // postfix form ("3 or less") already accepts literals via
    // `parse_quantity_expr_number`; the infix form must too, so try the dynamic
    // ref first (unchanged behavior) and fall back to the literal/X parser.
    let (rest, value) = alt((
        map(parse_quantity_ref, |qty| QuantityExpr::Ref { qty }),
        parse_quantity_expr_number,
    ))
    .parse(rest)?;
    // Strict `<`/`>` lower to LE/GE by shifting the threshold by ∓1 (CR 107.1:
    // integers only, so "less than N" ≡ "≤ N-1").
    let (comparator, value) = match (base_cmp, includes_equal) {
        (Comparator::LT, true) => (Comparator::LE, value),
        (Comparator::GT, true) => (Comparator::GE, value),
        (Comparator::LT, false) => (
            Comparator::LE,
            QuantityExpr::Offset {
                inner: Box::new(value),
                offset: -1,
            },
        ),
        (Comparator::GT, false) => (
            Comparator::GE,
            QuantityExpr::Offset {
                inner: Box::new(value),
                offset: 1,
            },
        ),
        _ => unreachable!("base_cmp is only LT or GT"),
    };
    Ok((rest, (comparator, value)))
}

/// Postfix form: "<qty> or less" / "<qty> or greater".
fn parse_pt_postfix_tail(input: &str) -> OracleResult<'_, (Comparator, QuantityExpr)> {
    let input = input.trim_start();
    let (rest, value) = parse_quantity_expr_number(input)?;
    let rest = rest.trim_start();
    alt((
        map(tag("or less"), {
            let value = value.clone();
            move |_| (Comparator::LE, value.clone())
        }),
        map(tag("or greater"), move |_| (Comparator::GE, value.clone())),
    ))
    .parse(rest)
}

/// Exact form: "<qty>".
fn parse_pt_exact_tail(input: &str) -> OracleResult<'_, (Comparator, QuantityExpr)> {
    let input = input.trim_start();
    let (rest, value) = parse_quantity_expr_number(input)?;
    Ok((rest, (Comparator::EQ, value)))
}

/// Parse "a +1/+1 counter" / "a -1/-1 counter" from a "with" clause.
fn parse_with_counter_property(input: &str) -> OracleResult<'_, FilterProp> {
    let (rest, _) = parse_article(input)?;
    let (rest, (p, t)) = parse_pt_modifier(rest)?;
    let (rest, _) = tag(" counter").parse(rest)?;
    // Consume optional "s" for plural
    let rest = rest.strip_prefix('s').unwrap_or(rest);
    let counter_type = parse_counter_type(&format!("{p:+}/{t:+}"));
    Ok((
        rest,
        FilterProp::Counters {
            counters: CounterMatch::OfType(counter_type),
            comparator: Comparator::GE,
            count: QuantityExpr::Fixed { value: 1 },
        },
    ))
}

/// CR 105.4: the trailing "of the color of your choice" object-filter
/// qualifier — the clause PRINTS its own colour choice (Wash Out,
/// Root Greevil).
///
/// The tag is SPACE-FREE: the caller trims and tracks the separating
/// whitespace itself, exactly as the sibling chosen-TYPE arm in
/// `oracle_target.rs` does, so an upstream suffix arm that already consumed
/// the space cannot silently defeat this one.
///
/// The ANAPHOR forms ("of the chosen color", "of that color") are
/// deliberately NOT recognized here. Their referent is a colour chosen by an
/// EARLIER clause, and no in-chain "Choose a color." currently persists that
/// colour onto its source (`ChoiceType::Color` is absent from the `persist:`
/// match in `oracle_effect/imperative.rs`), so `FilterProp::IsChosenColor`
/// would be a fail-closed match-NOTHING filter. They stay with the existing
/// count-phrase recognizer `parse_pre_controller_chosen_filter_suffix`
/// (`oracle_nom/quantity.rs`), unchanged, until that gap is fixed.
pub(crate) fn parse_printed_color_choice_qualifier(input: &str) -> OracleResult<'_, FilterProp> {
    value(FilterProp::CHOSEN_COLOR, tag("of the color of your choice")).parse(input)
}

/// CR 607.2d + CR 608.2d: which KIND of chosen-colour reference a
/// KEYWORD GRANT printed. CR 607.2d links only a reader saying "the chosen
/// [value]", "the last chosen [value]", "or similar"; "the color of your choice"
/// is a FRESH CR 608.2d choice the player announces while applying the effect.
/// `types/keywords.rs::parse_protection_target` / `parse_hexproof_filter` map both
/// onto `ProtectionTarget::ChosenColor` / `HexproofFilter::ChosenColor`, which is
/// correct at RUNTIME (the layer applier bakes either identically) and lossy for
/// CR 607.2d LINKAGE. This recovers the lost axis at parse time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub(crate) enum ChosenColorGrantReference {
    /// Every chosen-colour grant phrase in this clause is a CR 607.2d anaphor.
    AnaphoricOnly,
    /// At least one grant phrase printed a fresh CR 608.2d "the color of your
    /// choice", so this clause must keep a chooser of its own.
    IncludesIndependentChoice,
}

/// The GRANT prefix, shared by both forms.
///
/// DOMAIN, stated exactly. This text classifier's domain is a strict SUPERSET of
/// the injector's: `oracle_effect/mod.rs::effect_grants_chosen_color_keyword`
/// destructures `Effect::GenericEffect { static_abilities, .. }` and returns
/// `false` for everything else, so a clause whose printed text carries the grant
/// phrase inside, say, a `ReturnAsAura { grants }` quoted body is classified here
/// and never visited there. The excess is EMPTY today — measured: 16 pool cards
/// print an "…Aura enchantment with enchant…" quoted-grant body and NONE contains
/// a chosen-colour grant phrase — but the excess direction is
/// `IncludesIndependentChoice`, i.e. suppression WITHHELD, the unsafe direction.
/// That is why phase 1's `floating_shield_sacrifice_grant_reads_the_as_enters_color`
/// is the load-bearing regression guard for this file.
///
/// "becomes the color of your choice" (`AddChosenColor`, Mondo Gecko) is
/// deliberately NOT in the prefix — the injector never visits that modification.
fn parse_chosen_color_grant_prefix(input: &str) -> OracleResult<'_, ()> {
    value((), alt((tag("protection from "), tag("hexproof from ")))).parse(input)
}

/// CR 607.2d's own phrase list. `the last chosen color` is DEFENSIVE ONLY: no
/// `ChosenColor` keyword is ever produced from it — `parse_protection_target` has
/// no such arm and `grep -rn "last chosen color" crates/engine/src/` returns zero
/// — so the alternative can never fire on a grant the injector visits. It is kept
/// because it is CR 607.2d's own wording and because its failure direction is
/// `AnaphoricOnly`, i.e. suppression preserved.
fn parse_anaphoric_chosen_color_grant(input: &str) -> OracleResult<'_, ()> {
    value(
        (),
        preceded(
            parse_chosen_color_grant_prefix,
            alt((
                tag("the last chosen color"),
                tag("the chosen color"),
                tag("chosen color"),
                tag("that color"),
            )),
        ),
    )
    .parse(input)
}

/// CR 608.2d: a fresh choice this clause's own text offers.
fn parse_independent_chosen_color_grant(input: &str) -> OracleResult<'_, ()> {
    value(
        (),
        preceded(
            parse_chosen_color_grant_prefix,
            alt((
                tag("the color of your choice"),
                tag("a color of your choice"),
                tag("color of your choice"),
            )),
        ),
    )
    .parse(input)
}

/// SINGLE AUTHORITY for a clause's chosen-colour grant provenance. `None` = the
/// clause prints no chosen-colour keyword grant at all.
///
/// Clause `source_text` is ORIGINAL-CASED (the committed Mother of Runes IR
/// snapshot's fragment begins "Target creature you control gains …") and every
/// `tag()` above is lowercase and case-sensitive, so the scan runs over an
/// explicitly lowercased copy. This is the same shape
/// `oracle_replacement.rs::parse_as_enters_choose` already uses
/// (`scan_at_word_boundaries(norm_lower, …)`); `bridge::nom_on_lower` is NOT
/// applicable — it applies its parser ONCE at offset 0 and maps the consumed
/// length back onto original-cased text, so it cannot wrap a scanner.
pub(crate) fn classify_chosen_color_grant(clause_text: &str) -> Option<ChosenColorGrantReference> {
    let lower = clause_text.to_ascii_lowercase();
    let independent =
        super::primitives::scan_at_word_boundaries(&lower, parse_independent_chosen_color_grant)
            .is_some();
    let anaphoric =
        super::primitives::scan_at_word_boundaries(&lower, parse_anaphoric_chosen_color_grant)
            .is_some();
    match (independent, anaphoric) {
        (true, _) => Some(ChosenColorGrantReference::IncludesIndependentChoice),
        (false, true) => Some(ChosenColorGrantReference::AnaphoricOnly),
        (false, false) => None,
    }
}

/// CR 608.2c: the simultaneity adverb as a whole word. The trailing word
/// boundary rejects a longer word while leaving any real tail for the caller
/// (same idiom as [`parse_has_abilities`]).
fn parse_simultaneity_adverb(input: &str) -> OracleResult<'_, ()> {
    value((), terminated(tag("simultaneously"), not(alphanumeric1))).parse(input)
}

/// SINGLE AUTHORITY for whether a clause's printed text carries the
/// simultaneity adverb — trailing-subject ("that player simultaneously untaps
/// ..." — Sands of Time, Goblin Welder) or sentence-initial ("Simultaneously
/// untap ..." — Breaking Wave). Scanned over an explicitly lowercased copy
/// because clause `source_text` is original-cased and `tag()` is
/// case-sensitive (same shape as [`classify_chosen_color_grant`]).
///
/// This is the same adverb the subject parser strips in
/// `oracle_effect/subject.rs`; the strip keeps the subject anaphor resolving
/// identically, while this stamp preserves the chain-level timing signal the
/// strip erases, for assembly's simultaneous-pair synthesis.
pub(crate) fn clause_carries_simultaneity_adverb(clause_text: &str) -> bool {
    let lower = clause_text.to_ascii_lowercase();
    super::primitives::scan_at_word_boundaries(&lower, parse_simultaneity_adverb).is_some()
}

/// CR 614.1a + CR 109.1: the parsed "\[other\] `<plural-type>` you control" tail
/// of a compound damage recipient. A named struct rather than a tuple so both
/// axes are explicit at every call site.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ControlledPermanentsConjunct {
    /// CR 614.1a: restriction on the permanent leg — `None` for bare
    /// "permanents", `Some(ct)` for a plural type word.
    pub permanent_type: Option<CoreType>,
    /// CR 109.1: whether the leading "other" article excluded the ability's own
    /// source object.
    pub source_scope: SourceExclusion,
}

/// CR 205.2a + CR 110.1: the plural core-type noun that heads a bare plural
/// permanent population ("creatures", "lands", ..., "permanents"). `None` is the
/// bare "permanents" (no card-type restriction). Matches the noun only, with no
/// word-boundary check: callers that need one compose it themselves. Shared by
/// `parse_controlled_permanents_conjunct` and the counter-removal population
/// classifier, so the plural-noun list lives in one place.
pub fn parse_plural_core_type_noun(input: &str) -> OracleResult<'_, Option<CoreType>> {
    alt((
        value(Some(CoreType::Planeswalker), tag("planeswalkers")),
        value(Some(CoreType::Creature), tag("creatures")),
        value(Some(CoreType::Artifact), tag("artifacts")),
        value(Some(CoreType::Enchantment), tag("enchantments")),
        value(Some(CoreType::Land), tag("lands")),
        value(None, tag("permanents")),
    ))
    .parse(input)
}

/// CR 614.1a + CR 109.1: SINGLE AUTHORITY for the controlled-permanent noun
/// phrase that follows "…to you and " in a compound damage recipient.
///
/// Both damage surfaces compose this one combinator rather than re-spelling the
/// noun list:
/// * `oracle_effect::imperative::parse_compound_you_and_permanents` →
///   `TargetFilter::ControllerAndControlledPermanents` (the `Effect::PreventDamage`
///   half: Comeuppance, Channel Harm, Blessed Sanctuary, Safe Passage, The
///   Wanderer).
/// * `oracle_replacement::parse_damage_target_phrase` →
///   `DamageTargetFilter::PlayerOrPermanentsControlledBy` (the replacement half:
///   Palisade Giant, Ancient Adamantoise, Heroic Sacrifice, Gideon's Sacrifice).
///
/// They previously kept two hand-rolled copies that had already drifted apart in
/// both directions — one knew six nouns but not "other", the other knew "other"
/// but only three nouns. One combinator with composable cardinality and article
/// axes keeps those noun forms in one authority.
///
/// Composed one axis per combinator: plural cardinality (including "other" and
/// "one or more") or singular article ("a"/"another"), the corresponding type
/// noun, and the fixed " you control" suffix. Singular nouns must retain their
/// article; accepting bare "creature you control" here would make this shared
/// authority claim ungrammatical recipient text.
pub fn parse_controlled_permanents_conjunct(
    input: &str,
) -> OracleResult<'_, ControlledPermanentsConjunct> {
    let (input, (permanent_type, source_scope)) = alt((
        map(
            (
                opt(tag("one or more ")),
                opt(tag("other ")),
                parse_plural_core_type_noun,
            ),
            |(_, other, permanent_type)| {
                (
                    permanent_type,
                    if other.is_some() {
                        SourceExclusion::Exclude
                    } else {
                        SourceExclusion::Include
                    },
                )
            },
        ),
        map(
            (
                alt((
                    value(SourceExclusion::Include, tag("a ")),
                    value(SourceExclusion::Exclude, tag("another ")),
                )),
                alt((
                    value(Some(CoreType::Planeswalker), tag("planeswalker")),
                    value(Some(CoreType::Creature), tag("creature")),
                    value(Some(CoreType::Artifact), tag("artifact")),
                    value(Some(CoreType::Enchantment), tag("enchantment")),
                    value(Some(CoreType::Land), tag("land")),
                    value(None, tag("permanent")),
                )),
            ),
            |(source_scope, permanent_type)| (permanent_type, source_scope),
        ),
    ))
    .parse(input)?;
    let (input, _) = tag(" you control").parse(input)?;
    Ok((
        input,
        ControlledPermanentsConjunct {
            permanent_type,
            source_scope,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::mana::ManaColor;

    #[test]
    fn parse_relative_pt_comparison_lesser_and_equal() {
        assert_eq!(
            parse_relative_pt_comparison("with lesser power, return it"),
            Ok((", return it", (PtStat::Power, Comparator::LT),))
        );
        assert_eq!(
            parse_relative_pt_comparison("with equal or lesser toughness."),
            Ok((".", (PtStat::Toughness, Comparator::LE)))
        );
    }

    /// CR 614.1a + CR 109.1: the single authority must cover every plural noun
    /// BOTH former copies knew, and must carry the "other" article rather than
    /// discarding it.
    #[test]
    fn controlled_permanents_conjunct_covers_every_noun_and_the_other_article() {
        for (phrase, expected_type) in [
            ("permanents you control", None),
            ("creatures you control", Some(CoreType::Creature)),
            ("planeswalkers you control", Some(CoreType::Planeswalker)),
            ("artifacts you control", Some(CoreType::Artifact)),
            ("enchantments you control", Some(CoreType::Enchantment)),
            ("lands you control", Some(CoreType::Land)),
        ] {
            let (rest, plain) = parse_controlled_permanents_conjunct(phrase)
                .unwrap_or_else(|_| panic!("{phrase} must parse"));
            assert!(rest.is_empty(), "{phrase} must be fully consumed");
            assert_eq!(plain.permanent_type, expected_type);
            assert_eq!(
                plain.source_scope,
                SourceExclusion::Include,
                "no \"other\" article means the source is included"
            );

            let othered = format!("other {phrase}");
            let (rest, excluded) = parse_controlled_permanents_conjunct(&othered)
                .unwrap_or_else(|_| panic!("{othered} must parse"));
            assert!(rest.is_empty());
            assert_eq!(excluded.permanent_type, expected_type);
            assert_eq!(
                excluded.source_scope,
                SourceExclusion::Exclude,
                "the \"other\" article must reach the caller, not be opt()-discarded"
            );
        }

        for (phrase, expected_type, expected_scope) in [
            ("a permanent you control", None, SourceExclusion::Include),
            (
                "another permanent you control",
                None,
                SourceExclusion::Exclude,
            ),
            (
                "one or more creatures you control",
                Some(CoreType::Creature),
                SourceExclusion::Include,
            ),
            (
                "a creature you control",
                Some(CoreType::Creature),
                SourceExclusion::Include,
            ),
        ] {
            let (rest, parsed) = parse_controlled_permanents_conjunct(phrase)
                .unwrap_or_else(|_| panic!("{phrase} must parse"));
            assert!(rest.is_empty(), "{phrase} must be fully consumed");
            assert_eq!(parsed.permanent_type, expected_type);
            assert_eq!(parsed.source_scope, expected_scope);
        }
    }

    /// Hostile: the combinator must not claim a phrase whose controller clause is
    /// absent or inverted, and must leave the remainder untouched on failure.
    #[test]
    fn controlled_permanents_conjunct_fails_closed_off_grammar() {
        for phrase in [
            "permanents an opponent controls",
            "creatures",
            "other stuff you control",
            "creature you control",
            "other creature you control",
            "a creatures you control",
            "another creatures you control",
            "one or more creature you control",
        ] {
            assert!(
                parse_controlled_permanents_conjunct(phrase).is_err(),
                "{phrase} must not be claimed by the conjunct authority"
            );
        }
    }

    #[test]
    fn test_parse_zone_filter_battlefield() {
        let (rest, z) = parse_zone_filter("on the battlefield this turn").unwrap();
        assert_eq!(z, Zone::Battlefield);
        assert_eq!(rest, " this turn");
    }

    #[test]
    fn test_parse_zone_filter_graveyard() {
        let (rest, z) = parse_zone_filter("in your graveyard").unwrap();
        assert_eq!(z, Zone::Graveyard);
        assert_eq!(rest, "");
    }

    #[test]
    fn test_parse_zone_filter_exile() {
        let (rest, z) = parse_zone_filter("in exile").unwrap();
        assert_eq!(z, Zone::Exile);
        assert_eq!(rest, "");
    }

    #[test]
    fn test_parse_zone_filter_from_variants() {
        let (rest, z) = parse_zone_filter("from your hand and").unwrap();
        assert_eq!(z, Zone::Hand);
        assert_eq!(rest, " and");

        let (rest2, z2) = parse_zone_filter("from exile").unwrap();
        assert_eq!(z2, Zone::Exile);
        assert_eq!(rest2, "");

        let (rest3, z3) = parse_zone_filter("from your graveyard").unwrap();
        assert_eq!(z3, Zone::Graveyard);
        assert_eq!(rest3, "");
    }

    #[test]
    fn test_parse_zone_filter_failure() {
        assert!(parse_zone_filter("under the rug").is_err());
    }

    /// The zone-token vocabulary is shared by target type suffixes and
    /// cast-origin suffixes; grammatical possessives belong to the caller's
    /// qualifier parser rather than to this zone-name combinator.
    #[test]
    fn test_parse_zone_word_shared_vocabulary() {
        for (text, expected) in [
            ("battlefield", Zone::Battlefield),
            ("the battlefield", Zone::Battlefield),
            ("hands", Zone::Hand),
            ("graveyard", Zone::Graveyard),
            ("exiles", Zone::Exile),
            ("libraries", Zone::Library),
            ("the command zone", Zone::Command),
            ("the stack", Zone::Stack),
        ] {
            let (rest, actual) = parse_zone_word(text).unwrap_or_else(|_| panic!("{text}"));
            assert!(rest.is_empty(), "{text} left remainder: {rest:?}");
            assert_eq!(actual, expected, "{text}");
        }
    }

    #[test]
    fn test_parse_property_filter_tapped() {
        let (rest, p) = parse_property_filter("tapped creatures").unwrap();
        assert_eq!(p, FilterProp::Tapped);
        assert_eq!(rest, " creatures");
    }

    // CR 702.171b: "saddled Mount/creature" selector → FilterProp::IsSaddled.
    #[test]
    fn test_parse_property_filter_saddled() {
        let (rest, p) = parse_property_filter("saddled Mount you control").unwrap();
        assert_eq!(p, FilterProp::IsSaddled);
        assert_eq!(rest, " Mount you control");
    }

    #[test]
    fn test_parse_property_filter_attacking() {
        let (rest, p) = parse_property_filter("attacking").unwrap();
        assert_eq!(
            p,
            FilterProp::Attacking {
                scope: Default::default(),
                defender: None
            }
        );
        assert_eq!(rest, "");
    }

    #[test]
    fn test_parse_property_filter_face_down() {
        let (rest, p) = parse_property_filter("face down").unwrap();
        assert_eq!(p, FilterProp::FaceDown);
        assert_eq!(rest, "");
    }

    #[test]
    fn test_parse_property_filter_transformed() {
        // CR 701.27h: "transformed permanent" selector (Mutagen Connoisseur).
        let (rest, p) = parse_property_filter("transformed permanent").unwrap();
        assert_eq!(p, FilterProp::Transformed);
        assert_eq!(rest, " permanent");
    }

    #[test]
    fn test_parse_property_filter_suspected() {
        let (rest, p) = parse_property_filter("suspected creature").unwrap();
        assert_eq!(p, FilterProp::Suspected);
        assert_eq!(rest, " creature");
    }

    #[test]
    fn test_parse_property_filter_renowned() {
        let (rest, p) = parse_property_filter("renowned creature").unwrap();
        assert_eq!(p, FilterProp::Renowned);
        assert_eq!(rest, " creature");
    }

    #[test]
    fn test_parse_property_filter_goaded() {
        // CR 701.15b/c: standalone "goaded" designation property token (Gap A, site 14).
        let (rest, p) = parse_property_filter("goaded creature").unwrap();
        assert_eq!(p, FilterProp::Goaded);
        assert_eq!(rest, " creature");
    }

    #[test]
    fn test_parse_property_filter_failure() {
        assert!(parse_property_filter("flying").is_err());
    }

    #[test]
    fn test_parse_no_abilities() {
        // CR 113.1 + CR 113.3: bare "no abilities" predicate → HasNoAbilities,
        // fully consumed.
        let (rest, prop) = parse_no_abilities("no abilities").unwrap();
        assert_eq!(prop, FilterProp::HasNoAbilities);
        assert_eq!(rest, "");
    }

    #[test]
    fn test_parse_no_abilities_residual() {
        // Only the bare predicate is consumed; trailing grammar is left for the
        // call site's scanner.
        let (rest, prop) = parse_no_abilities("no abilities and more").unwrap();
        assert_eq!(prop, FilterProp::HasNoAbilities);
        assert_eq!(rest, " and more");
    }

    #[test]
    fn test_parse_no_abilities_failure() {
        assert!(parse_no_abilities("flying").is_err());
    }

    #[test]
    fn test_parse_has_abilities() {
        // CR 113.1 + CR 113.3: bare "abilities" predicate is the complement of
        // "no abilities" → Not(HasNoAbilities), fully consumed.
        let (rest, prop) = parse_has_abilities("abilities").unwrap();
        assert_eq!(
            prop,
            FilterProp::Not {
                prop: Box::new(FilterProp::HasNoAbilities),
            }
        );
        assert_eq!(rest, "");
    }

    #[test]
    fn test_parse_has_abilities_residual() {
        // Only the bare predicate is consumed; trailing grammar is left for the
        // call site's scanner.
        let (rest, prop) = parse_has_abilities("abilities of that type").unwrap();
        assert_eq!(
            prop,
            FilterProp::Not {
                prop: Box::new(FilterProp::HasNoAbilities),
            }
        );
        assert_eq!(rest, " of that type");
    }

    #[test]
    fn test_parse_has_abilities_failure() {
        // Word boundary: a longer word that merely starts with "abilities" is
        // not the bare predicate.
        assert!(parse_has_abilities("abilitiesx").is_err());
        assert!(parse_has_abilities("flying").is_err());
    }

    #[test]
    fn test_parse_mana_ability() {
        // CR 605.1: bare "a mana ability" predicate → HasManaAbility,
        // fully consumed.
        let (rest, prop) = parse_mana_ability("a mana ability").unwrap();
        assert_eq!(prop, FilterProp::HasManaAbility);
        assert_eq!(rest, "");
    }

    #[test]
    fn test_parse_mana_ability_residual() {
        // Only the bare predicate is consumed; trailing grammar is left for the
        // call site's scanner.
        let (rest, prop) = parse_mana_ability("a mana ability and more").unwrap();
        assert_eq!(prop, FilterProp::HasManaAbility);
        assert_eq!(rest, " and more");
    }

    #[test]
    fn test_parse_mana_ability_failure() {
        assert!(parse_mana_ability("flying").is_err());
    }

    #[test]
    fn test_parse_mana_ability_plural() {
        // CR 605.1: plural "mana abilities" (Power Sink: "tap all lands with
        // mana abilities they control") lowers to the same HasManaAbility
        // predicate; trailing grammar is left for the call site's scanner.
        let (rest, prop) = parse_mana_ability("mana abilities").unwrap();
        assert_eq!(prop, FilterProp::HasManaAbility);
        assert_eq!(rest, "");
        let (rest, prop) = parse_mana_ability("mana abilities they control").unwrap();
        assert_eq!(prop, FilterProp::HasManaAbility);
        assert_eq!(rest, " they control");
    }

    #[test]
    fn test_parse_with_power() {
        let (rest, p) = parse_with_property("with power 3 or greater").unwrap();
        assert_eq!(
            p,
            FilterProp::PtComparison {
                stat: PtStat::Power,
                scope: PtValueScope::Current,
                comparator: Comparator::GE,
                value: QuantityExpr::Fixed { value: 3 }
            }
        );
        assert_eq!(rest, "");

        let (rest2, p2) = parse_with_property("with power 2 or less and").unwrap();
        assert_eq!(
            p2,
            FilterProp::PtComparison {
                stat: PtStat::Power,
                scope: PtValueScope::Current,
                comparator: Comparator::LE,
                value: QuantityExpr::Fixed { value: 2 }
            }
        );
        assert_eq!(rest2, " and");
    }

    #[test]
    fn test_parse_with_power_x_or_greater() {
        // CR 107.3a + CR 601.2b: `with power X or greater` emits `QuantityRef::Variable`
        // — resolves against `chosen_x` at effect time via `FilterContext::from_ability`.
        use crate::types::ability::QuantityRef;
        let (rest, p) = parse_with_property("with power x or greater").unwrap();
        assert_eq!(
            p,
            FilterProp::PtComparison {
                stat: PtStat::Power,
                scope: PtValueScope::Current,
                comparator: Comparator::GE,
                value: QuantityExpr::Ref {
                    qty: QuantityRef::Variable {
                        name: "X".to_string()
                    }
                }
            }
        );
        assert_eq!(rest, "");
    }

    #[test]
    fn test_parse_with_self_referential_base_power_demonstrative() {
        // CR 208.4b: the demonstrative possessive names the candidate creature's
        // base power, not the ability source's power.
        let (rest, prop) =
            parse_with_property("with power greater than that creature's base power").unwrap();
        assert_eq!(rest, "");
        assert_eq!(prop, FilterProp::PowerExceedsBase);
    }

    #[test]
    fn test_parse_pt_comparison_base_disjunction() {
        // CR 208.4b: "base power or toughness 1 or less" → AnyOf of two
        // Base-scope PtComparison props (the Angelic Aberration sacrifice filter).
        let (rest, p) = parse_pt_comparison("base power or toughness 1 or less").unwrap();
        assert_eq!(rest, "");
        assert_eq!(
            p,
            FilterProp::AnyOf {
                props: vec![
                    FilterProp::PtComparison {
                        stat: PtStat::Power,
                        scope: PtValueScope::Base,
                        comparator: Comparator::LE,
                        value: QuantityExpr::Fixed { value: 1 },
                    },
                    FilterProp::PtComparison {
                        stat: PtStat::Toughness,
                        scope: PtValueScope::Base,
                        comparator: Comparator::LE,
                        value: QuantityExpr::Fixed { value: 1 },
                    },
                ]
            }
        );
    }

    #[test]
    fn test_parse_pt_comparison_total_power_toughness() {
        let (rest, p) = parse_pt_comparison("total power and toughness 5 or less").unwrap();
        assert_eq!(rest, "");
        assert_eq!(
            p,
            FilterProp::PtComparison {
                stat: PtStat::TotalPowerToughness,
                scope: PtValueScope::Current,
                comparator: Comparator::LE,
                value: QuantityExpr::Fixed { value: 5 },
            }
        );
    }

    #[test]
    fn test_parse_pt_comparison_exact_base_power() {
        let (rest, p) = parse_with_property("with base power 1").unwrap();
        assert_eq!(rest, "");
        assert_eq!(
            p,
            FilterProp::PtComparison {
                stat: PtStat::Power,
                scope: PtValueScope::Base,
                comparator: Comparator::EQ,
                value: QuantityExpr::Fixed { value: 1 },
            }
        );
    }

    /// The two exact base-scope props a "base power and toughness N/M"
    /// designation lowers to (CR 208.4b).
    fn exact_base_pt(power: QuantityExpr, toughness: QuantityExpr) -> [FilterProp; 2] {
        [
            FilterProp::PtComparison {
                stat: PtStat::Power,
                scope: PtValueScope::Base,
                comparator: Comparator::EQ,
                value: power,
            },
            FilterProp::PtComparison {
                stat: PtStat::Toughness,
                scope: PtValueScope::Base,
                comparator: Comparator::EQ,
                value: toughness,
            },
        ]
    }

    /// CR 208.4b: the base-P/T designation lowers to one exact base-scope prop
    /// per characteristic, for symmetric (Duskana 2/2) and asymmetric
    /// (Andrios 4/3) values, and leaves the following predicate unconsumed.
    #[test]
    fn parse_base_pt_designation_symmetric_and_asymmetric() {
        let (rest, props) = parse_base_pt_designation("base power and toughness 2/2").unwrap();
        assert_eq!(rest, "");
        assert_eq!(
            props,
            exact_base_pt(
                QuantityExpr::Fixed { value: 2 },
                QuantityExpr::Fixed { value: 2 }
            )
        );

        let (rest, props) = parse_with_base_pt_designation(
            "with base power and toughness 4/3 have base power and toughness 16/9",
        )
        .unwrap();
        assert_eq!(rest, " have base power and toughness 16/9");
        assert_eq!(
            props,
            exact_base_pt(
                QuantityExpr::Fixed { value: 4 },
                QuantityExpr::Fixed { value: 3 }
            )
        );
    }

    /// CR 107.3: an X designation keeps X as a variable on both stats.
    #[test]
    fn parse_base_pt_designation_x() {
        let x = || QuantityExpr::Ref {
            qty: crate::types::ability::QuantityRef::Variable {
                name: "X".to_string(),
            },
        };
        let (rest, props) = parse_base_pt_designation("base power and toughness x/x").unwrap();
        assert_eq!(rest, "");
        assert_eq!(props, exact_base_pt(x(), x()));
    }

    /// The designation must not swallow the P/T-setting "each equal to" form,
    /// an alphanumeric continuation, or the single-stat comparison.
    #[test]
    fn parse_base_pt_designation_rejects_non_designations() {
        // Positive reach-guard: the well-formed designation parses.
        assert!(parse_base_pt_designation("base power and toughness 1/1").is_ok());

        assert!(parse_base_pt_designation(
            "base power and toughness each equal to the number of creatures you control"
        )
        .is_err());
        assert!(parse_base_pt_designation("base power and toughness 2/2s").is_err());
        assert!(parse_with_base_pt_designation("with base power 2").is_err());
    }

    /// `parse_with_properties` returns both props for the designation and the
    /// single existing prop for every other "with" clause.
    #[test]
    fn parse_with_properties_arity() {
        let (rest, props) = parse_with_properties("with base power and toughness 1/1").unwrap();
        assert_eq!(rest, "");
        assert_eq!(
            props,
            Vec::from(exact_base_pt(
                QuantityExpr::Fixed { value: 1 },
                QuantityExpr::Fixed { value: 1 }
            ))
        );

        let (rest, props) = parse_with_properties("with base power 1").unwrap();
        assert_eq!(rest, "");
        let (_, single) = parse_with_property("with base power 1").unwrap();
        assert_eq!(props, vec![single]);
    }

    #[test]
    fn test_parse_pt_comparison_each_with_qualifier() {
        // The distributive "each with" qualifier is consumed; the emitted prop
        // is identical to the plain "with" form.
        let (rest, p) = parse_pt_comparison("each with base toughness 3 or greater").unwrap();
        assert_eq!(rest, "");
        assert_eq!(
            p,
            FilterProp::PtComparison {
                stat: PtStat::Toughness,
                scope: PtValueScope::Base,
                comparator: Comparator::GE,
                value: QuantityExpr::Fixed { value: 3 },
            }
        );
    }

    #[test]
    fn test_parse_pt_comparison_plain_current() {
        // No "base" → Current scope; single-stat "power 2 or less".
        let (rest, p) = parse_pt_comparison("power 2 or less").unwrap();
        assert_eq!(rest, "");
        assert_eq!(
            p,
            FilterProp::PtComparison {
                stat: PtStat::Power,
                scope: PtValueScope::Current,
                comparator: Comparator::LE,
                value: QuantityExpr::Fixed { value: 2 },
            }
        );
    }

    /// CR 208.1: Sarkhan's Unsealing — "power 4, 5, or 6" is an exact-value
    /// list, one EQ comparison per value, and the clause comma after it stays
    /// in the remainder.
    #[test]
    fn pt_comparison_value_list_power() {
        let (rest, p) =
            parse_pt_comparison("power 4, 5, or 6, this enchantment deals 4 damage to any target.")
                .unwrap();
        assert_eq!(rest, ", this enchantment deals 4 damage to any target.");
        let power_eq = |value| FilterProp::PtComparison {
            stat: PtStat::Power,
            scope: PtValueScope::Current,
            comparator: Comparator::EQ,
            value: QuantityExpr::Fixed { value },
        };
        assert_eq!(
            p,
            FilterProp::AnyOf {
                props: vec![power_eq(4), power_eq(5), power_eq(6)],
            }
        );

        // Arrogant Bloodlord: a comparator tail before a clause comma is not a
        // list and keeps its LE reading and the comma.
        let (rest, p) =
            parse_pt_comparison("power 1 or less, destroy this creature at end of combat.")
                .unwrap();
        assert_eq!(rest, ", destroy this creature at end of combat.");
        assert_eq!(
            p,
            FilterProp::PtComparison {
                stat: PtStat::Power,
                scope: PtValueScope::Current,
                comparator: Comparator::LE,
                value: QuantityExpr::Fixed { value: 1 },
            }
        );
    }

    #[test]
    fn test_parse_pt_comparison_infix_less_than_literal() {
        // CR 208.1 + CR 107.1: "power less than 3" (infix form with a LITERAL
        // threshold) must parse, not just the postfix "3 or less" form. Wasp,
        // Shrinking Savior: "for each creature with power less than 0". Strict
        // "less than N" lowers to LE (N-1).
        let (rest, p) = parse_pt_comparison("power less than 3").unwrap();
        assert_eq!(rest, "");
        assert_eq!(
            p,
            FilterProp::PtComparison {
                stat: PtStat::Power,
                scope: PtValueScope::Current,
                comparator: Comparator::LE,
                value: QuantityExpr::Offset {
                    inner: Box::new(QuantityExpr::Fixed { value: 3 }),
                    offset: -1,
                },
            }
        );
    }

    #[test]
    fn test_parse_pt_comparison_infix_greater_than_literal() {
        // "toughness greater than 4" → GE (4+1) with a literal threshold.
        let (rest, p) = parse_pt_comparison("toughness greater than 4").unwrap();
        assert_eq!(rest, "");
        assert_eq!(
            p,
            FilterProp::PtComparison {
                stat: PtStat::Toughness,
                scope: PtValueScope::Current,
                comparator: Comparator::GE,
                value: QuantityExpr::Offset {
                    inner: Box::new(QuantityExpr::Fixed { value: 4 }),
                    offset: 1,
                },
            }
        );
    }

    /// CR 208.1 + CR 107.1: inclusive-literal boundary — "power less than or equal
    /// to 0" keeps the LITERAL threshold with NO offset (the "or equal to" clause
    /// makes it a non-strict `LE 0`), proving the `0` boundary and the optional
    /// equal clause on the newly-admitted literal axis.
    #[test]
    fn test_parse_pt_comparison_infix_less_than_or_equal_literal() {
        let (rest, p) = parse_pt_comparison("power less than or equal to 0").unwrap();
        assert_eq!(rest, "");
        assert_eq!(
            p,
            FilterProp::PtComparison {
                stat: PtStat::Power,
                scope: PtValueScope::Current,
                comparator: Comparator::LE,
                value: QuantityExpr::Fixed { value: 0 },
            }
        );
    }

    /// CR 107.3a: the newly-admitted `X` threshold on the infix form — "power less
    /// than X" lowers to `LE` of `Offset(Variable("X"), -1)`, proving the literal/X
    /// parser (not only `parse_quantity_ref`) feeds the infix tail.
    #[test]
    fn test_parse_pt_comparison_infix_less_than_x() {
        let (rest, p) = parse_pt_comparison("power less than x").unwrap();
        assert_eq!(rest, "");
        assert_eq!(
            p,
            FilterProp::PtComparison {
                stat: PtStat::Power,
                scope: PtValueScope::Current,
                comparator: Comparator::LE,
                value: QuantityExpr::Offset {
                    inner: Box::new(QuantityExpr::Ref {
                        qty: crate::types::ability::QuantityRef::Variable {
                            name: "X".to_string(),
                        },
                    }),
                    offset: -1,
                },
            }
        );
    }

    /// CR 208.1 + CR 107.1 — production-path regression (Wasp, Shrinking Savior).
    /// Parsing the FULL card through `parse_oracle_text` must retain the
    /// `power < 0` filter on the draw count: "draw a card for each creature with
    /// power less than 0" lowers to a Draw whose count is an `ObjectCount` over
    /// creatures carrying a `PtComparison(Power, …)`, not a flat draw of one.
    /// Reverting the infix-literal parser fix collapses the count to `Fixed(1)`,
    /// which makes this assertion fail — proving the whole card-conversion path,
    /// not just the isolated grammar branch, depends on the change.
    #[test]
    fn wasp_shrinking_savior_draw_count_retains_power_filter() {
        use crate::types::ability::{
            AbilityDefinition, Effect, FilterProp, PtStat, QuantityRef, TargetFilter,
        };
        fn find_draw_count(def: &AbilityDefinition) -> Option<QuantityExpr> {
            if let Effect::Draw { count, .. } = &*def.effect {
                return Some(count.clone());
            }
            def.sub_ability.as_deref().and_then(find_draw_count)
        }
        let parsed = crate::parser::parse_oracle_text(
            "Whenever Wasp attacks, up to one other target creature gets -3/-0 until your next turn. Then draw a card for each creature with power less than 0 on the battlefield.",
            "Wasp, Shrinking Savior",
            &[],
            &["Creature".to_string()],
            &[],
        );
        let count = parsed
            .triggers
            .iter()
            .filter_map(|t| t.execute.as_deref())
            .find_map(find_draw_count)
            .expect("Wasp's attack trigger must contain a Draw effect");
        let QuantityExpr::Ref {
            qty: QuantityRef::ObjectCount { filter },
        } = &count
        else {
            panic!("draw count must be a dynamic ObjectCount, got {count:?}");
        };
        let TargetFilter::Typed(tf) = filter else {
            panic!("ObjectCount filter must be a Typed creature filter, got {filter:?}");
        };
        assert!(
            tf.properties.iter().any(|p| matches!(
                p,
                FilterProp::PtComparison {
                    stat: PtStat::Power,
                    ..
                }
            )),
            "the draw-count filter must retain the power comparison, got {:?}",
            tf.properties
        );
    }

    #[test]
    fn test_parse_with_counter() {
        let (rest, p) = parse_with_property("with a +1/+1 counter on it").unwrap();
        assert_eq!(rest, " on it");
        match p {
            FilterProp::Counters {
                counters,
                comparator,
                count,
            } => {
                assert_eq!(counters, CounterMatch::OfType(CounterType::Plus1Plus1));
                assert_eq!(comparator, Comparator::GE);
                assert_eq!(count, QuantityExpr::Fixed { value: 1 });
            }
            _ => panic!("expected Counters"),
        }
    }

    /// SHAPE — CR 105.1 + CR 105.2c: all five colors or none. The caller owns punctuation.
    #[test]
    fn color_predicate_atom_leaves_the_period() {
        for (text, count) in [("all colors.", 5), ("colorless.", 0)] {
            assert_eq!(
                parse_color_predicate_atom(text),
                Ok((
                    ".",
                    FilterProp::ColorCount {
                        comparator: Comparator::EQ,
                        count
                    }
                ))
            );
        }
    }

    #[test]
    fn test_parse_color_property() {
        let (rest, p) = parse_color_property("white creature").unwrap();
        assert_eq!(
            p,
            FilterProp::HasColor {
                color: ManaColor::White
            }
        );
        assert_eq!(rest, " creature");

        let (rest2, p2) = parse_color_property("multicolored").unwrap();
        assert_eq!(
            p2,
            FilterProp::ColorCount {
                comparator: Comparator::GE,
                count: 2,
            }
        );
        assert_eq!(rest2, "");

        let (rest3, p3) = parse_color_property("monocolored").unwrap();
        assert_eq!(
            p3,
            FilterProp::ColorCount {
                comparator: Comparator::EQ,
                count: 1,
            }
        );
        assert_eq!(rest3, "");
    }

    #[test]
    fn test_parse_card_type_count_property() {
        // Positive (reach-guard for the rejections below): the printed form.
        let (rest, p) = parse_card_type_count_property("with two or more card types").unwrap();
        assert_eq!(
            p,
            FilterProp::CardTypeCount {
                comparator: Comparator::GE,
                count: 2,
            }
        );
        assert_eq!(rest, "");

        // The digit form parses identically (same `parse_number` axis).
        let (rest, p) = parse_card_type_count_property("with 2 or more card types").unwrap();
        assert_eq!(
            p,
            FilterProp::CardTypeCount {
                comparator: Comparator::GE,
                count: 2,
            }
        );
        assert_eq!(rest, "");

        // Trailing text is left unconsumed for the caller (the play-subject
        // arm's effect-comma check relies on this).
        let (rest, _) =
            parse_card_type_count_property("with two or more card types, draw a card").unwrap();
        assert_eq!(rest, ", draw a card");

        // Unprinted forms are rejected (fail closed, never partial).
        assert!(parse_card_type_count_property("with two card types").is_err());
        assert!(parse_card_type_count_property("with exactly two card types").is_err());
        assert!(parse_card_type_count_property("with two or fewer card types").is_err());
        assert!(parse_card_type_count_property("with two or more card type").is_err());
    }

    /// V-FORMS (SHAPE) — CR 105.4. The printed chosen-colour qualifier must
    /// CHOMP (not peek) its text and must reject every adjacent form.
    ///
    /// The anaphor rejections are load-bearing, not incidental: the anaphor
    /// referent is a colour chosen by an EARLIER clause, and no in-chain
    /// "Choose a color." persists that colour onto its source today, so
    /// stamping `IsChosenColor` for them would produce a fail-closed
    /// match-NOTHING filter.
    #[test]
    fn printed_color_choice_qualifier_chomps_and_rejects_adjacent_forms() {
        // Positive reach-guards, in this same test, so the negatives below
        // cannot pass vacuously on a combinator that matches nothing at all.
        let (rest, prop) =
            parse_printed_color_choice_qualifier("of the color of your choice").unwrap();
        assert_eq!(prop, FilterProp::CHOSEN_COLOR);
        assert_eq!(rest, "", "the bare form must be fully consumed, not peeked");

        let (rest, prop) = parse_printed_color_choice_qualifier(
            "of the color of your choice to their owners' hands",
        )
        .unwrap();
        assert_eq!(prop, FilterProp::CHOSEN_COLOR);
        assert_eq!(rest, " to their owners' hands");

        for adjacent in [
            "of the chosen color",
            "of that color",
            "of the same color",
            "of your choice",
            "of the chosen type",
            "of the colors of your choice",
        ] {
            assert!(
                parse_printed_color_choice_qualifier(adjacent).is_err(),
                "{adjacent:?} must NOT be recognized as the printed chosen-colour qualifier"
            );
        }
    }

    /// CR 607.2d vs CR 608.2d: `classify_chosen_color_grant`'s single-authority
    /// contract. Cases 1-8 are positive reach-guards (real or synthetic clauses
    /// that DO print a chosen-colour grant); cases 9-12 are the negatives, so
    /// they cannot pass vacuously on a classifier that matches nothing.
    ///
    /// Case 1 is the committed Mother of Runes IR-snapshot fragment, verbatim
    /// and original-cased — exactly the string production hands the classifier.
    /// Cases 2 and 3 are SYNTHETIC and exist only to pin the lowercase step:
    /// zero pool cards print a capitalised chosen-colour grant phrase at a line
    /// or sentence start (measured: 0 of 35,961 faces, against a reach-guard of
    /// 150 faces printing a capitalised `Protection from ` / `Hexproof from ` at
    /// a line or sentence start), so no real-cased pool fragment can catch a
    /// dropped `to_ascii_lowercase()` — only these two synthetic rows can.
    #[test]
    fn classify_chosen_color_grant_distinguishes_anaphoric_from_independent() {
        let cases: &[(&str, Option<ChosenColorGrantReference>)] = &[
            (
                "Target creature you control gains protection from the color of your choice until end of turn",
                Some(ChosenColorGrantReference::IncludesIndependentChoice),
            ),
            (
                "Protection from the color of your choice",
                Some(ChosenColorGrantReference::IncludesIndependentChoice),
            ),
            (
                "Hexproof from the chosen color",
                Some(ChosenColorGrantReference::AnaphoricOnly),
            ),
            (
                "gains protection from the chosen color until end of turn",
                Some(ChosenColorGrantReference::AnaphoricOnly),
            ),
            (
                "gains protection from the color of your choice until end of turn",
                Some(ChosenColorGrantReference::IncludesIndependentChoice),
            ),
            (
                "gains hexproof from that color",
                Some(ChosenColorGrantReference::AnaphoricOnly),
            ),
            (
                "gains protection from a color of your choice",
                Some(ChosenColorGrantReference::IncludesIndependentChoice),
            ),
            (
                "gains protection from the chosen color and hexproof from the color of your choice",
                Some(ChosenColorGrantReference::IncludesIndependentChoice),
            ),
            ("gains protection from red", None),
            ("gains protection from the chosen card type", None),
            ("becomes the color of your choice", None),
            ("draw a card", None),
        ];

        for (i, (input, want)) in cases.iter().enumerate() {
            let got = classify_chosen_color_grant(input);
            assert_eq!(
                got,
                *want,
                "case {} ({input:?}): got {got:?}, want {want:?}",
                i + 1
            );
        }
    }

    #[test]
    fn simultaneity_adverb_matches_both_grammatical_positions_as_a_whole_word() {
        let cases: &[(&str, bool)] = &[
            (
                "that player simultaneously untaps each tapped artifact",
                true,
            ),
            ("Simultaneously untap all tapped creatures", true),
            ("that player simultaneously sacrifices an artifact", true),
            (
                "tap all lands that player controls and untap all lands",
                false,
            ),
            ("draw a card", false),
            // Trailing word boundary: a longer word is not the adverb.
            ("they act nonsimultaneously", false),
            ("simultaneouslyx untap all lands", false),
        ];
        for (i, (input, want)) in cases.iter().enumerate() {
            assert_eq!(
                clause_carries_simultaneity_adverb(input),
                *want,
                "case {} ({input:?})",
                i + 1
            );
        }
    }

    /// CR 202.3: the shared numeric mana-value tail covers threshold,
    /// exact-value-list, and malformed-tail behavior without accepting a
    /// partially parsed comparator.
    #[test]
    fn mana_value_comparison_tail_is_shared_and_fails_closed() {
        let fixed = |value| QuantityExpr::Fixed { value };
        assert_eq!(
            parse_mana_value_comparison_tail("4 or greater, rest"),
            Ok((
                ", rest",
                FilterProp::Cmc {
                    comparator: Comparator::GE,
                    value: fixed(4),
                },
            ))
        );
        assert_eq!(
            parse_mana_value_comparison_tail("5 or less"),
            Ok((
                "",
                FilterProp::Cmc {
                    comparator: Comparator::LE,
                    value: fixed(5),
                },
            ))
        );
        assert_eq!(
            parse_mana_value_comparison_tail("4, 5, or 6, rest"),
            Ok((
                ", rest",
                FilterProp::AnyOf {
                    props: vec![
                        FilterProp::Cmc {
                            comparator: Comparator::EQ,
                            value: fixed(4),
                        },
                        FilterProp::Cmc {
                            comparator: Comparator::EQ,
                            value: fixed(5),
                        },
                        FilterProp::Cmc {
                            comparator: Comparator::EQ,
                            value: fixed(6),
                        },
                    ],
                },
            ))
        );
        assert!(parse_mana_value_comparison_tail("4 or blue").is_err());
        assert!(parse_mana_value_comparison_tail("4 or").is_err());
        assert!(parse_mana_value_comparison_tail("4 or greaterish").is_err());
    }

    /// CR 202.3: a trailing "plus N" offsets the bound ("mana value X plus 1" —
    /// Sidisi, Regent of the Mire; Next Iteration). A non-numeric "plus"
    /// continuation falls through untouched, preserving today's remainder.
    #[test]
    fn mana_value_comparison_tail_reads_plus_offset() {
        use crate::types::ability::QuantityRef;

        let x = || QuantityExpr::Ref {
            qty: QuantityRef::Variable {
                name: "X".to_string(),
            },
        };
        assert_eq!(
            parse_mana_value_comparison_tail("x plus 1, rest"),
            Ok((
                ", rest",
                FilterProp::Cmc {
                    comparator: Comparator::EQ,
                    value: QuantityExpr::Offset {
                        inner: Box::new(x()),
                        offset: 1,
                    },
                },
            ))
        );
        assert_eq!(
            parse_mana_value_comparison_tail("x plus one or less"),
            Ok((
                "",
                FilterProp::Cmc {
                    comparator: Comparator::LE,
                    value: QuantityExpr::Offset {
                        inner: Box::new(x()),
                        offset: 1,
                    },
                },
            ))
        );
        // Non-numeric "plus" keeps today's shape: EQ over the bare head with
        // the continuation left in the remainder.
        assert_eq!(
            parse_mana_value_comparison_tail("x plus the sacrificedMV, rest"),
            Ok((
                "plus the sacrificedMV, rest",
                FilterProp::Cmc {
                    comparator: Comparator::EQ,
                    value: x(),
                },
            ))
        );
        // Out-of-`i32`-range offsets fall through the same way instead of
        // wrapping to a negative bound.
        assert_eq!(
            parse_mana_value_comparison_tail("x plus 4294967295, rest"),
            Ok((
                "plus 4294967295, rest",
                FilterProp::Cmc {
                    comparator: Comparator::EQ,
                    value: x(),
                },
            ))
        );
    }
}
