//! Atomic parsing combinators for numbers, mana symbols, colors, counters, and P/T modifiers.

use std::borrow::Cow;

use nom::branch::alt;
use nom::bytes::complete::{tag, take_till1, take_until};
use nom::character::complete::{alphanumeric1, char, digit1, multispace0, satisfy, space0};
use nom::combinator::{all_consuming, eof, map, map_res, not, opt, peek, recognize, value, verify};
use nom::multi::many1;
use nom::sequence::{delimited, preceded, terminated};
use nom::Parser;

use super::error::{OracleError, OracleResult};
use crate::parser::oracle_ir::ast::AnaphorNumber;
use crate::types::ability::{AbilityTag, AggregateFunction, ObjectProperty, PtValue};
use crate::types::card_type::CoreType;
use crate::types::counter::{CounterType, KEYWORD_COUNTERS};
use crate::types::keywords::{Keyword, KeywordKind};
use crate::types::mana::{ManaCost, ManaCostShard, ManaType};
use crate::types::player::PlayerCounterKind;

pub use crate::types::text_grammar::parse_color;
use crate::types::text_grammar::parse_digit_number;
pub use crate::types::text_grammar::parse_number;
pub(crate) use crate::types::text_grammar::parse_your_commanders_color_identity;

/// CR 106.1b: a mana type word names one of the five colors or colorless.
pub(crate) fn parse_mana_type_word(input: &str) -> OracleResult<'_, ManaType> {
    alt((
        value(ManaType::Colorless, tag("colorless")),
        map(parse_color, ManaType::from),
    ))
    .parse(input)
}

/// CR 702.8a: Flash is a static ability that functions in every zone from
/// which its card could be played.
///
/// Parse the shared self-spell flash prefix, preserving the remaining condition
/// text for the caller. The boundary guard keeps `flashback` on its own parser
/// path rather than treating its `flash` prefix as a flash grant.
pub(crate) fn parse_self_spell_has_flash_prefix(input: &str) -> OracleResult<'_, ()> {
    value(
        (),
        (
            alt((tag::<_, _, OracleError<'_>>("~"), tag("this spell"))),
            terminated(
                tag(" has flash"),
                peek(alt((
                    value((), eof),
                    value((), satisfy(|c: char| !c.is_alphanumeric())),
                ))),
            ),
        ),
    )
    .parse(input)
}

/// Parse article "a " or "an " (including trailing space), returning `()`.
///
/// Word-boundary-safe because the trailing space acts as a boundary check.
/// Longest match first: "an " is tried before "a " to avoid partial matches.
pub fn parse_article(input: &str) -> OracleResult<'_, ()> {
    value((), alt((tag("an "), tag("a ")))).parse(input)
}

/// Grammatical number carried by a possessive apostrophe mark.
///
/// `'s` / `’s` is singular (`"that player's"`); a bare `'` / `’` is plural
/// (`"your opponents'"`). Shared by the life-lock possessor grammar and the
/// battlefield-entry owner clause, and the single axis later duration
/// possessives consume, so singular and plural spellings cannot drift.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PossessiveMark {
    Singular,
    Plural,
}

/// Strict SINGULAR possessive view (`'s` / `’s`). Rejects a bare
/// apostrophe, which belongs to [`parse_plural_possessive_mark`].
pub(crate) fn parse_singular_possessive_mark(input: &str) -> OracleResult<'_, PossessiveMark> {
    value(
        PossessiveMark::Singular,
        alt((tag::<_, _, OracleError<'_>>("'s"), tag("\u{2019}s"))),
    )
    .parse(input)
}

/// Strict PLURAL possessive view (bare `'` / `’`). The `not(tag("s"))`
/// lookahead makes the rejection of `'s` / `’s` explicit, so a plural stem can
/// never silently consume a singular mark (`"opponents's"` fails closed).
pub(crate) fn parse_plural_possessive_mark(input: &str) -> OracleResult<'_, PossessiveMark> {
    value(
        PossessiveMark::Plural,
        terminated(
            alt((tag::<_, _, OracleError<'_>>("'"), tag("\u{2019}"))),
            not(tag("s")),
        ),
    )
    .parse(input)
}

/// Shared longest-first possessive-mark axis: `'s` / `’s` singular
/// first, then bare `'` / `’` plural. Used by `enters_under.rs`; the strict
/// views above are consumed by the life-lock possessor arms.
pub(crate) fn parse_possessive_mark(input: &str) -> OracleResult<'_, PossessiveMark> {
    alt((parse_singular_possessive_mark, parse_plural_possessive_mark)).parse(input)
}

/// Parse a bare anaphoric object pronoun that names a previously-referenced
/// object: `it`, `them`, `him`, or `her`. Returns the matched pronoun slice.
///
/// The parser maps the supported grammatical forms to the caller's established
/// object referent. The pronoun itself does not encode a separate runtime axis.
///
/// This is the single authority for the object-recipient pronoun set. Every
/// site that matches "… on it/them/him/her" (enters-with counter replacements,
/// `has … counter on <pronoun>` conditions, begin-game battlefield placement,
/// the `is_it_pronoun` classifier) routes through this combinator so the set
/// cannot drift between modules. Callers that also accept the self-reference
/// token `~` compose it as an outer `alt((tag("~"), parse_object_recipient_pronoun))`.
pub fn parse_object_recipient_pronoun(input: &str) -> OracleResult<'_, &str> {
    recognize(parse_object_recipient_pronoun_number).parse(input)
}

/// The same object-recipient pronoun set as [`parse_object_recipient_pronoun`],
/// reporting the pronoun's grammatical number instead of its slice: "them" is
/// plural, "it" / "him" / "her" are singular. Callers whose referent depends on
/// the number (a singular pronoun can name one antecedent object; a plural one
/// cannot) read it here rather than re-matching the recognized word.
pub(crate) fn parse_object_recipient_pronoun_number(
    input: &str,
) -> OracleResult<'_, AnaphorNumber> {
    terminated(
        alt((
            value(
                AnaphorNumber::Singular,
                alt((tag("it"), tag("him"), tag("her"))),
            ),
            value(AnaphorNumber::Plural, tag("them")),
        )),
        peek(alt((
            value((), eof),
            value((), satisfy(|c| !c.is_alphanumeric() && c != '\'')),
        ))),
    )
    .parse(input)
}

/// Parse a number OR "x" (as 0). Use for costs, P/T, counter amounts where
/// X represents a variable that resolves to 0 at parse time.
///
/// For effect quantities where X should remain as `Variable("X")`, use
/// [`parse_number`] instead — it does not match "x".
pub fn parse_number_or_x(input: &str) -> OracleResult<'_, u32> {
    alt((parse_number, value(0u32, tag("x")))).parse(input)
}

/// Parse a single mana symbol: `{W}`, `{U}`, `{B}`, `{R}`, `{G}`, `{C}`, `{S}`, `{X}`, `{Z}`,
/// hybrid symbols `{W/U}`, phyrexian `{W/P}`, two-generic hybrid `{2/W}`,
/// or generic `{N}` (digit inside braces).
pub fn parse_mana_symbol(input: &str) -> OracleResult<'_, ManaCostShard> {
    delimited(char('{'), parse_mana_symbol_inner, char('}')).parse(input)
}

/// Parse the inner content of a mana symbol (between `{` and `}`).
fn parse_mana_symbol_inner(input: &str) -> OracleResult<'_, ManaCostShard> {
    alt((
        // Phyrexian-hybrid symbols (longest match first). These 3-part `{C1/C2/P}`
        // symbols must be tried before the 2-part hybrid arms below — otherwise
        // `alt` matches the `W/U` prefix of `{W/U/P}` and the trailing `/P`
        // breaks the `}` delimiter, silently dropping the pip (issue #1416).
        parse_phyrexian_hybrid_symbol_inner,
        // Hybrid symbols (longest match first)
        value(ManaCostShard::WhiteBlue, tag("W/U")),
        value(ManaCostShard::WhiteBlack, tag("W/B")),
        value(ManaCostShard::PhyrexianWhite, tag("W/P")),
        value(ManaCostShard::BlueBlack, tag("U/B")),
        value(ManaCostShard::BlueRed, tag("U/R")),
        value(ManaCostShard::PhyrexianBlue, tag("U/P")),
        value(ManaCostShard::BlackRed, tag("B/R")),
        value(ManaCostShard::BlackGreen, tag("B/G")),
        value(ManaCostShard::PhyrexianBlack, tag("B/P")),
        value(ManaCostShard::RedWhite, tag("R/W")),
        value(ManaCostShard::RedGreen, tag("R/G")),
        value(ManaCostShard::PhyrexianRed, tag("R/P")),
        value(ManaCostShard::GreenWhite, tag("G/W")),
        value(ManaCostShard::GreenBlue, tag("G/U")),
        value(ManaCostShard::PhyrexianGreen, tag("G/P")),
        parse_two_generic_hybrid_symbol_inner,
        // Basic colored and special
        value(ManaCostShard::White, tag("W")),
    ))
    .or(alt((
        // CR 107.4e: Colorless-hybrid symbols. `{C/X}` may be paid with
        // one colorless mana or one mana of color X. The only printed
        // exemplar to date is Ulalek, Fused Atrocity (Foundations) whose
        // cost `{C/W}{C/U}{C/B}{C/R}{C/G}` parsed as empty without these
        // arms, making it freely castable (issue #493).
        value(ManaCostShard::ColorlessWhite, tag("C/W")),
        value(ManaCostShard::ColorlessBlue, tag("C/U")),
        value(ManaCostShard::ColorlessBlack, tag("C/B")),
        value(ManaCostShard::ColorlessRed, tag("C/R")),
        value(ManaCostShard::ColorlessGreen, tag("C/G")),
        value(ManaCostShard::Blue, tag("U")),
        value(ManaCostShard::Black, tag("B")),
        value(ManaCostShard::Red, tag("R")),
        value(ManaCostShard::Green, tag("G")),
        value(ManaCostShard::Colorless, tag("C")),
        value(ManaCostShard::Snow, tag("S")),
        value(ManaCostShard::X, tag("X")),
        value(ManaCostShard::TwoOrMoreColorSource, tag("Z")),
        // Generic mana: digit(s) inside braces → Colorless placeholder
        // Note: generic mana is accumulated as u32 in ManaCost, not as shards.
        // For the symbol-level combinator we return Colorless as a sentinel;
        // parse_mana_cost handles proper generic accumulation.
        map_res(digit1, |_s: &str| -> Result<ManaCostShard, &str> {
            Ok(ManaCostShard::Colorless)
        }),
    )))
    .parse(input)
}

/// Parse a sequence of mana symbols into a `ManaCost`.
///
/// Handles generic mana accumulation: `{1}{W}{U}` -> ManaCost::Cost { shards: [W, U], generic: 1 }.
pub fn parse_mana_cost(input: &str) -> OracleResult<'_, ManaCost> {
    let (rest, symbols) = many1(parse_mana_cost_element).parse(input)?;
    let mut shards = Vec::new();
    let mut generic = 0u32;
    for elem in symbols {
        match elem {
            ManaElement::Shard(s) => shards.push(s),
            ManaElement::Generic(n) => {
                generic = generic.checked_add(n).ok_or_else(|| {
                    nom::Err::Error(OracleError::new(input, nom::error::ErrorKind::TooLarge))
                })?;
            }
        }
    }
    Ok((rest, ManaCost::Cost { shards, generic }))
}

/// Internal enum to distinguish shards from generic mana during accumulation.
enum ManaElement {
    Shard(ManaCostShard),
    Generic(u32),
}

/// Parse a single mana cost element (shard or generic number).
fn parse_mana_cost_element(input: &str) -> OracleResult<'_, ManaElement> {
    delimited(char('{'), parse_mana_cost_inner, char('}')).parse(input)
}

/// Parse inner mana cost element, properly distinguishing generic numbers from shards.
fn parse_mana_cost_inner(input: &str) -> OracleResult<'_, ManaElement> {
    alt((
        map(parse_two_generic_hybrid_symbol_inner, ManaElement::Shard),
        map(
            map_res(digit1, |s: &str| s.parse::<u32>()),
            ManaElement::Generic,
        ),
        map(parse_mana_symbol_inner, ManaElement::Shard),
    ))
    .parse(input)
}

fn parse_two_generic_hybrid_symbol_inner(input: &str) -> OracleResult<'_, ManaCostShard> {
    alt((
        value(ManaCostShard::TwoWhite, tag("2/W")),
        value(ManaCostShard::TwoBlue, tag("2/U")),
        value(ManaCostShard::TwoBlack, tag("2/B")),
        value(ManaCostShard::TwoRed, tag("2/R")),
        value(ManaCostShard::TwoGreen, tag("2/G")),
    ))
    .parse(input)
}

/// CR 107.4f: Phyrexian-hybrid symbols `{C1/C2/P}` may be paid with one mana of
/// either color or 2 life. Mirrors the 10 such symbols in
/// `ManaCostShard::from_str`. Kept as a dedicated combinator (like
/// `parse_two_generic_hybrid_symbol_inner`) so the 3-part forms can be matched
/// ahead of the 2-part hybrid arms in `parse_mana_symbol_inner` — `alt` does not
/// backtrack, so the longer form must be tried first.
fn parse_phyrexian_hybrid_symbol_inner(input: &str) -> OracleResult<'_, ManaCostShard> {
    alt((
        value(ManaCostShard::PhyrexianWhiteBlue, tag("W/U/P")),
        value(ManaCostShard::PhyrexianWhiteBlack, tag("W/B/P")),
        value(ManaCostShard::PhyrexianBlueBlack, tag("U/B/P")),
        value(ManaCostShard::PhyrexianBlueRed, tag("U/R/P")),
        value(ManaCostShard::PhyrexianBlackRed, tag("B/R/P")),
        value(ManaCostShard::PhyrexianBlackGreen, tag("B/G/P")),
        value(ManaCostShard::PhyrexianRedWhite, tag("R/W/P")),
        value(ManaCostShard::PhyrexianRedGreen, tag("R/G/P")),
        value(ManaCostShard::PhyrexianGreenWhite, tag("G/W/P")),
        value(ManaCostShard::PhyrexianGreenBlue, tag("G/U/P")),
    ))
    .parse(input)
}

/// CR 205.2a: Parse a single printed card-type word into its [`CoreType`].
///
/// Enumerates the CR 205.2a card-type list ("artifact, battle, conspiracy,
/// creature, dungeon, enchantment, instant, kindred, land, phenomenon, plane,
/// planeswalker, scheme, sorcery, and vanguard") plus the errata'd legacy
/// "tribal" spelling of kindred (CR 308.3). Operates on already-lowercased text.
///
/// "vanguard" is absent because [`CoreType`] models no Vanguard variant — the
/// Vanguard variant's avatar cards are out of scope for the engine, so there is
/// nothing to map the word onto.
///
/// Ordering note: "planeswalker" MUST precede "plane" — they share a prefix and
/// `alt` commits to the first success, so the reverse order would parse
/// "planeswalker" as `Plane` with a stray "swalker" remainder.
///
/// This combinator matches a bare word with no trailing word-boundary check, so
/// callers that parse a full phrase must verify the remainder themselves (e.g.
/// via `all_consuming`) rather than accepting a prefix match.
pub fn parse_core_type(input: &str) -> OracleResult<'_, CoreType> {
    alt((
        value(CoreType::Artifact, tag("artifact")),
        value(CoreType::Battle, tag("battle")),
        value(CoreType::Conspiracy, tag("conspiracy")),
        value(CoreType::Creature, tag("creature")),
        value(CoreType::Dungeon, tag("dungeon")),
        value(CoreType::Enchantment, tag("enchantment")),
        value(CoreType::Instant, tag("instant")),
        value(CoreType::Kindred, tag("kindred")),
        value(CoreType::Tribal, tag("tribal")),
        value(CoreType::Land, tag("land")),
        value(CoreType::Phenomenon, tag("phenomenon")),
        value(CoreType::Planeswalker, tag("planeswalker")),
        value(CoreType::Plane, tag("plane")),
        value(CoreType::Scheme, tag("scheme")),
        value(CoreType::Sorcery, tag("sorcery")),
    ))
    .parse(input)
}

/// CR 205.2a + CR 205.2b: Parse a disjunction of printed card-type words into
/// the set of types that satisfy the gate — "instant or sorcery", "artifact or
/// enchantment", "artifact, creature, or enchantment".
///
/// CR 205.2b ("objects satisfy the criteria for any effect that applies to any
/// of their card types") is why a disjunction lowers to a *set*: consumers such
/// as `AbilityCondition::RevealedHasCardType` match with `any`, so listing every
/// printed leg is exactly the OR semantics the Oracle text prints.
///
/// An explicit `or` boundary is REQUIRED for a multi-leg result, because CR
/// 205.2b describes TWO different things this grammar must not conflate. Its
/// first sentence — "Some objects have more than one card type (for example, an
/// artifact creature)" — is a CONJUNCTIVE type stack: ONE object bearing every
/// listed type. Its second sentence — "Such objects satisfy the criteria for any
/// effect that applies to any of their card types" — is the `any` match that
/// makes a printed DISJUNCTION lower to a set.
///
/// Only the printed "or" tells the two apart. A bare comma list ("land,
/// instant") or a printed "and" ("artifact and creature") is the conjunctive
/// reading, so lowering it to a set that consumers evaluate with `any` would
/// silently widen a both-types gate into an either-type gate. Comma legs are
/// therefore buffered and only committed once a terminal `", or "` / `" or "`
/// leg proves the list really was disjunctive:
///
/// - `"instant or sorcery"` → `[Instant, Sorcery]`
/// - `"artifact, creature, or enchantment"` → `[Artifact, Creature, Enchantment]`
/// - `"land, instant"` → `[Land]`, remainder `", instant"` (rejected upstream by
///   the caller's `all_consuming`)
/// - `"artifact and creature"` → `[Artifact]`, remainder `" and creature"`
///
/// A single type word is a well-formed one-element disjunction, so this is a
/// drop-in superset of [`parse_core_type`].
pub fn parse_core_type_disjunction(input: &str) -> OracleResult<'_, Vec<CoreType>> {
    let (after_first, first) = parse_core_type(input)?;

    // Comma legs are provisional until an `or` boundary appears. `pending` holds
    // them; `probe` walks the candidate list without committing the remainder.
    let mut pending: Vec<CoreType> = Vec::new();
    let mut probe = after_first;

    loop {
        // Terminal disjunctive leg — commits every buffered comma leg with it.
        // ", or " is tried before " or " because the Oxford comma must be
        // consumed whole rather than leaving a dangling ", ".
        if let Ok((after_last, last)) = alt((
            preceded(tag::<_, _, OracleError<'_>>(", or "), parse_core_type),
            preceded(tag(" or "), parse_core_type),
        ))
        .parse(probe)
        {
            let mut types = Vec::with_capacity(pending.len() + 2);
            types.push(first);
            types.append(&mut pending);
            types.push(last);
            return Ok((after_last, types));
        }

        // Intermediate ", " leg — buffer it and keep looking for the `or`.
        match preceded(tag::<_, _, OracleError<'_>>(", "), parse_core_type).parse(probe) {
            Ok((after_mid, mid)) => {
                pending.push(mid);
                probe = after_mid;
            }
            // No `or` boundary anywhere in the list — not a disjunction. Yield
            // the single leading type and leave the comma tail unconsumed so a
            // full-consumption caller rejects the phrase outright.
            Err(_) => return Ok((after_first, vec![first])),
        }
    }
}

/// CR 122.1: Combinator mapping a player-counter kind word to its typed
/// [`PlayerCounterKind`].
///
/// Poison, experience, rad, and ticket are the counters a *player* accumulates
/// (CR 122.1 — a counter is a marker placed on an object or player). Energy is
/// deliberately EXCLUDED: energy is spent/gained through the dedicated
/// `Effect::GainEnergy` path, not `GivePlayerCounter`. Any object-counter word
/// (`+1/+1`, `charge`, …) fails the `alt`, so callers reject it as a player
/// counter.
///
/// Single authority shared by the imperative "get N <kind> counters" parser
/// (`oracle_effect::imperative::try_parse_player_counter`) and the oracle_nom
/// threshold rider (`oracle_nom::player_counter_difference`). Operates on
/// already-lowercased text.
pub fn parse_player_counter_kind(input: &str) -> OracleResult<'_, PlayerCounterKind> {
    alt((
        value(PlayerCounterKind::Poison, tag("poison")),
        value(PlayerCounterKind::Experience, tag("experience")),
        value(PlayerCounterKind::Rad, tag("rad")),
        value(PlayerCounterKind::Ticket, tag("ticket")),
    ))
    .parse(input)
}

/// CR 122.1: The counter-KIND quantifier "kind of" / "kinds of" — the head of
/// a counter-kind census ("for each kind of counter on …", "the number of
/// different kinds of counters among …"). It quantifies over counter kinds; it
/// never names one (no counter is called "kind"). Lowercase input.
pub fn parse_counter_kind_quantifier(input: &str) -> OracleResult<'_, ()> {
    value((), (tag("kind"), opt(tag("s")), tag(" of"))).parse(input)
}

/// CR 122.1: Guard for open-ended counter-NAME readers — those that slice an
/// arbitrary phrase before " counter[s]" and map it to `CounterType::Generic`.
/// Succeeds without consuming unless the input opens with the counter-kind
/// quantifier (optionally after the "different " determiner) at a word
/// boundary, so "kind of counter on ~" can never be read as a count of a
/// counter named "kind of". Lowercase input.
pub fn not_counter_kind_quantifier(input: &str) -> OracleResult<'_, ()> {
    not((
        opt(tag("different ")),
        parse_counter_kind_quantifier,
        alt((eof, tag(" "))),
    ))
    .parse(input)
}

/// Parse a counter type: power/toughness counter notation (`+1/+1`,
/// `-0/-1`, etc.) or one of the named counter types recognized by Oracle text
/// (`loyalty`, `charge`, `lore`, …).
///
/// Returns the canonical `CounterType` enum via the single authoritative
/// mapping in `crate::types::counter::parse_counter_type`. Unrecognized
/// tokens from the named-type branch fall through to `CounterType::Generic`
/// through that mapping — so callers never re-parse the same token.
pub fn parse_counter_type_typed(input: &str) -> OracleResult<'_, CounterType> {
    alt((
        map(parse_pt_modifier, |(power, toughness)| {
            crate::types::counter::parse_counter_type(&format!("{power:+}/{toughness:+}"))
        }),
        map(parse_keyword_counter_name, |raw| {
            crate::types::counter::parse_counter_type(raw)
        }),
        map(parse_named_counter_type, |raw| {
            crate::types::counter::parse_counter_type(raw)
        }),
        // CR 122.1b: custom Oracle-named counter types ("hunger", "oil", "page",
        // "feather", …) are open-ended. Consume one whitespace-delimited token
        // and let `types::counter::parse_counter_type` map it to
        // `CounterType::Generic`. Must be the LAST arm so the enumerated
        // alternatives win when they apply.
        map(take_till1(|c: char| c.is_whitespace()), |raw: &str| {
            crate::types::counter::parse_counter_type(raw)
        }),
    ))
    .parse(input)
}

/// Parse a *recognized* counter type, rejecting unknown tokens.
///
/// This is `parse_counter_type_typed` MINUS the open-ended `take_till1 →
/// Generic` fallback arm. Only the three enumerated arms (P/T modifier,
/// keyword counter, named counter) are tried, so an unrecognized token such as
/// "red" or "blue creature" fails the parse instead of mapping to
/// `CounterType::Generic`. Callers use this to validate that a list item names
/// a real counter type before classifying a disjunctive list as a counter
/// choice.
///
/// CR 122.1b: keyword counters.
/// CR 122.1: named counters.
pub(crate) fn parse_strict_counter_type(input: &str) -> OracleResult<'_, CounterType> {
    alt((
        map(parse_pt_modifier, |(power, toughness)| {
            crate::types::counter::parse_counter_type(&format!("{power:+}/{toughness:+}"))
        }),
        map(parse_keyword_counter_name, |raw| {
            crate::types::counter::parse_counter_type(raw)
        }),
        map(parse_named_counter_type, |raw| {
            crate::types::counter::parse_counter_type(raw)
        }),
    ))
    .parse(input)
}

/// Parse a keyword counter name: "flying", "first strike", "double strike", etc.
///
/// CR 122.1b: A keyword counter on a permanent causes that object to gain the
/// named keyword (flying, first strike, double strike, deathtouch, decayed,
/// exalted, haste, hexproof, indestructible, lifelink, menace, reach, shadow,
/// trample, vigilance).
///
/// SOURCE OF TRUTH: `crate::types::counter::KEYWORD_COUNTERS`
/// (`crates/phase-ast/src/types/counter.rs`). The parser iterates that table
/// and applies nom `tag()` to each entry, so additions to the table
/// automatically become parseable keyword counters.
///
/// Multi-word entries (`first strike`, `double strike`) MUST come before any
/// single-word entry whose name could be a prefix of them — nom `alt` commits
/// to the first arm that matches. No current single-word keyword name is a
/// prefix of `first` or `double`, but the ordering is preserved as a
/// non-negotiable invariant for future additions.
fn parse_keyword_counter_name(input: &str) -> OracleResult<'_, &str> {
    for (name, _) in KEYWORD_COUNTERS {
        let parsed: OracleResult<'_, &str> = tag(*name).parse(input);
        if parsed.is_ok() {
            return parsed;
        }
    }

    Err(nom::Err::Error(nom::error::Error::new(
        input,
        nom::error::ErrorKind::Tag,
    )))
}

/// Parse a named counter type: "loyalty", "charge", "lore", "defense", etc.
///
/// CR 122.1b + CR 122.6: counter names are arbitrary strings; this list enumerates
/// the names that appear in printed Oracle text (as of current MTG releases).
/// Returns the matched slice verbatim so the caller can canonicalize it through
/// `types::counter::parse_counter_type` (single authority). Names without a
/// dedicated `CounterType` variant map to `CounterType::Generic(name)`.
///
/// CR 122.1: a counter is identified by its name, so a named tag must match the whole word ("lorem" is not a lore counter).
/// Because the boundary guard runs after the combined alt commits, no entry in either alt group may be a prefix of any later entry in either group; list longer names first.
fn parse_named_counter_type(input: &str) -> OracleResult<'_, &str> {
    // Split into two alt groups to stay within nom's 21-arm tuple limit.
    let named = alt((
        // CR 122.1: multi-word counter names must be enumerated — the open
        // fallback consumes one token; 'acquired taste' is the only multi-word
        // non-keyword name in the corpus.
        tag("acquired taste"),
        tag("loyalty"),
        tag("charge"),
        tag("lore"),
        tag("defense"),
        tag("time"),
        tag("quest"),
        tag("energy"),
        tag("valor"),
        tag("verse"),
        tag("level"),
        tag("vitality"),
        // `vigilance` lives in `parse_keyword_counter_name` per CR 122.1b
        // (keyword counters) — it is NOT a named counter. Listing it in both
        // alt branches would be dead code: the keyword-counter combinator runs
        // first in `parse_counter_type_typed`.
        tag("bounty"),
    ))
    .or(alt((
        tag("oil"),
        tag("divinity"),
        tag("shield"),
        tag("judgment"),
        tag("depletion"),
        tag("feather"),
        tag("flood"),
        tag("slumber"),
        tag("sleep"),
        tag("phyresis"),
        tag("fire"),
        tag("shell"),
        tag("pupa"),
        tag("net"),
        tag("stun"),
        tag("ore"),
    )));
    terminated(
        named,
        peek(alt((
            value((), eof),
            value((), satisfy(|c: char| !c.is_alphanumeric())),
        ))),
    )
    .parse(input)
}

/// Parse a P/T modifier: "+N/+M", "-N/-M", or mixed signs like "+N/-M".
pub fn parse_pt_modifier(input: &str) -> OracleResult<'_, (i32, i32)> {
    (parse_signed_number, char('/'), parse_signed_number)
        .map(|(power, _, toughness)| (power, toughness))
        .parse(input)
}

/// Parse a signed integer: "+N" or "-N".
fn parse_signed_number(input: &str) -> OracleResult<'_, i32> {
    alt((
        preceded(char('+'), map(parse_digit_number, |n| n as i32)),
        preceded(char('-'), map(parse_digit_number, |n| -(n as i32))),
    ))
    .parse(input)
}

/// Parse a loyalty symbol written in effect text: `[+N]` or `[−N]` with a nonzero
/// count. Returns the signed delta, the sign convention of
/// `AbilityCost::Loyalty { amount }`: a positive symbol puts loyalty counters on the
/// permanent and a negative one removes them.
///
/// CR 107.7: "[+N] means 'Put N loyalty counters on this permanent,' [-N] means
/// 'Remove N loyalty counters from this permanent,' and [0] means 'Put zero loyalty
/// counters on this permanent.'" CR 122.1e + CR 306.5c: a planeswalker's loyalty is
/// the number of loyalty counters on it. The rule frames the symbol as part of an
/// activation cost, and CR 606.4 governs that cost only; a printed effect that
/// writes the symbol in its own text (the result rows of Comet, Stellar Pup) gives
/// it the same meaning on its own authority, which is the card's ruling and not CR
/// text.
///
/// All three minus glyphs are accepted (U+2212, U+2013 and the ASCII hyphen). The
/// sign is required and the count must be a nonzero digit string, so `[0]` (which
/// puts zero counters and is used by no printed effect), `[+X]`, `[−X]`, an
/// unsigned `[1]` and number words are declined and stay visibly unparsed. The
/// combinator leaves any tail; a caller that wants the whole clause checks the end.
pub(crate) fn parse_loyalty_symbol_delta(input: &str) -> OracleResult<'_, i32> {
    delimited(
        char('['),
        alt((
            preceded(char('+'), loyalty_symbol_magnitude),
            preceded(
                alt((char('\u{2212}'), char('\u{2013}'), char('-'))),
                map(loyalty_symbol_magnitude, |n| -n),
            ),
        )),
        char(']'),
    )
    .parse(input)
}

/// The count of a loyalty symbol: a digit string that fits an `i32` and is nonzero.
fn loyalty_symbol_magnitude(input: &str) -> OracleResult<'_, i32> {
    verify(map_res(parse_digit_number, i32::try_from), |n: &i32| *n > 0).parse(input)
}

/// Parse a P/T value pair from a token like "3/3", "X/X", "0/0", or "*/*".
///
/// Each component is either a fixed integer, `X` (variable, resolves later), or
/// `*` (CDA-defined). Returns the pair as `(PtValue, PtValue)`.
///
/// This is the shared building block for token description and animation spec
/// parsing — both need the same P/T tokenization.
pub fn parse_pt_value(input: &str) -> OracleResult<'_, (PtValue, PtValue)> {
    let input = input.trim_start();
    let word_end = input.find(char::is_whitespace).unwrap_or(input.len());
    let token = &input[..word_end];
    let Some(slash) = token.find('/') else {
        return Err(nom::Err::Error(nom::error::Error::new(
            input,
            nom::error::ErrorKind::Fail,
        )));
    };
    let power_str = token[..slash].trim();
    let toughness_str = token[slash + 1..].trim();
    let power = parse_pt_component(power_str).ok_or_else(|| {
        nom::Err::Error(nom::error::Error::new(input, nom::error::ErrorKind::Fail))
    })?;
    let toughness = parse_pt_component(toughness_str).ok_or_else(|| {
        nom::Err::Error(nom::error::Error::new(input, nom::error::ErrorKind::Fail))
    })?;
    Ok((&input[word_end..], (power, toughness)))
}

fn parse_pt_component(text: &str) -> Option<PtValue> {
    if text.eq_ignore_ascii_case("x") {
        return Some(PtValue::Variable("X".to_string()));
    }
    if text == "*" {
        return Some(PtValue::Variable("*".to_string()));
    }
    text.parse::<i32>().ok().map(PtValue::Fixed)
}

/// Parse a roman numeral (I through XX) from Oracle text.
///
/// Consumes one or more roman numeral characters (I, V, X) and converts to u32.
/// Used by saga chapter headers and class level parsing.
pub fn parse_roman_numeral(input: &str) -> OracleResult<'_, u32> {
    let end = input
        .find(|c: char| !matches!(c.to_ascii_uppercase(), 'I' | 'V' | 'X'))
        .unwrap_or(input.len());
    if end == 0 {
        return Err(nom::Err::Error(nom::error::Error::new(
            input,
            nom::error::ErrorKind::Fail,
        )));
    }
    let roman_str = &input[..end];
    let upper = roman_str.to_uppercase();
    let mut total: u32 = 0;
    let mut prev = 0u32;
    for ch in upper.chars().rev() {
        let val = match ch {
            'I' => 1,
            'V' => 5,
            'X' => 10,
            _ => {
                return Err(nom::Err::Error(nom::error::Error::new(
                    input,
                    nom::error::ErrorKind::Fail,
                )));
            }
        };
        if val < prev {
            total = match total.checked_sub(val) {
                Some(t) => t,
                None => {
                    return Err(nom::Err::Error(nom::error::Error::new(
                        input,
                        nom::error::ErrorKind::Fail,
                    )));
                }
            };
        } else {
            total += val;
        }
        prev = val;
    }
    if total == 0 {
        return Err(nom::Err::Error(nom::error::Error::new(
            input,
            nom::error::ErrorKind::Fail,
        )));
    }
    Ok((&input[end..], total))
}

/// Parse optional whitespace, consuming zero or more spaces/tabs.
pub fn ws(input: &str) -> OracleResult<'_, &str> {
    space0.parse(input)
}

/// Parse optional whitespace then a specific tag.
pub fn ws_tag(t: &str) -> impl Parser<&str, Output = &str, Error = OracleError<'_>> {
    preceded(opt(space0), tag(t))
}

/// Canonical registry of evergreen keyword names in longest-match-first order
/// (e.g. "first strike" before "flash"). Used both by `parse_keyword_name` for
/// Oracle-text dispatch and by `is_keyword_word` for vocabulary-guard checks
/// in self-reference normalization.
pub(crate) const KEYWORDS: &[&str] = &[
    "first strike",
    "double strike",
    "trample over planeswalkers",
    "trample",
    "flying",
    "deathtouch",
    "lifelink",
    "vigilance",
    "haste",
    "reach",
    "defender",
    "menace",
    "indestructible",
    "hexproof",
    "shroud",
    "flash",
    "fear",
    "intimidate",
    "skulk",
    "shadow",
    "horsemanship",
    "wither",
    "infect",
    "prowess",
    "undying",
    "persist",
    "cascade",
    "exalted",
    "flanking",
    "evolve",
    "extort",
    "exploit",
    "explore",
    "ascend",
    "convoke",
    "delve",
    "devoid",
    "changeling",
    "phasing",
    "decayed",
    "unleash",
    "riot",
    "ward",
    "protection",
    "landwalk",
    "islandwalk",
    "swampwalk",
    "mountainwalk",
    "forestwalk",
    "plainswalk",
];

/// Test whether a lowercased candidate word matches a registered evergreen
/// keyword name. Used by `normalize_card_name_refs` strategy-5 guard to reject
/// card-name first-word replacements that would corrupt keyword recognition
/// (e.g. `Changeling Berserker` must not replace `changeling` in its own text).
///
/// Uses `all_consuming(parse_keyword_name)` so only keyword entries that fully
/// match the candidate return true. Multi-word entries like "first strike"
/// cannot fully-consume a single token, so this predicate is semantically
/// restricted to single-word keywords by construction.
pub(crate) fn is_keyword_word(candidate_lower: &str) -> bool {
    all_consuming(parse_keyword_name)
        .parse(candidate_lower)
        .is_ok()
}

/// Parse an evergreen keyword name from Oracle text.
///
/// Uses a table lookup (longest-match-first within shared prefixes) to avoid
/// deep nom `alt` nesting which causes stack overflow in debug builds.
/// Returns the keyword string as matched (lowercase).
pub fn parse_keyword_name(input: &str) -> OracleResult<'_, &str> {
    for &kw in KEYWORDS {
        if let Some(rest) = input.strip_prefix(kw) {
            // Require word boundary after keyword
            match rest.chars().next() {
                None | Some(' ' | ',' | ';' | '.' | ':' | ')' | '/' | '\'' | '"' | '\n') => {
                    return Ok((rest, kw));
                }
                _ => continue,
            }
        }
    }

    Err(nom::Err::Error(nom::error::Error::new(
        input,
        nom::error::ErrorKind::Fail,
    )))
}

/// A bare keyword name read as a presence test, "[object] has <keyword>".
/// CR 702.11e, CR 702.16a, CR 702.124n: variants sharing the keyword's kind count.
/// Trample over planeswalkers (CR 702.19c) has a separate kind and does not.
pub(crate) fn parse_keyword_presence_kind(input: &str) -> OracleResult<'_, KeywordKind> {
    // `Keyword::from_str` reads bare "protection" as `Unknown`, and "partner" is
    // deliberately absent from `KEYWORDS`.
    let bare: OracleResult<'_, KeywordKind> = terminated(
        alt((
            value(KeywordKind::Protection, tag("protection")),
            value(KeywordKind::Partner, tag("partner")),
        )),
        not(peek(alphanumeric1)),
    )
    .parse(input);
    if bare.is_ok() {
        return bare;
    }
    let (rest, name) = parse_keyword_name(input)?;
    let Ok(keyword) = name.parse::<Keyword>();
    match keyword.kind() {
        KeywordKind::Unknown => Err(nom::Err::Error(OracleError::new(
            input,
            nom::error::ErrorKind::Fail,
        ))),
        kind => Ok((rest, kind)),
    }
}

/// CR 702.43a: keyword names whose keyword defines a triggered ability that
/// carries an `AbilityTag` at synthesis, as printed in "a <keyword> triggered
/// ability would …" (Zabaz, the Glimmerwasp). Only keywords a printed card
/// names in that grammar are listed (one today: Modular). The caller
/// supplies the trailing word boundary (" triggered ability …"), as
/// `oracle_static::cost_mod::parse_taggable_ability_tag` (the activated-keyword
/// sibling) does.
pub(crate) fn parse_triggered_ability_tag(input: &str) -> OracleResult<'_, AbilityTag> {
    value(AbilityTag::Modular, tag("modular")).parse(input)
}

/// Parse an alt-cost keyword name (lowercase Oracle text) into its `KeywordKind`
/// discriminant. Used by rider parsers that refer to a named alt-cost keyword
/// (e.g., "using its blitz ability", "using their sneak abilities"). Extend the
/// `alt` below with new keyword names as new alt-cost mechanics are supported.
///
/// CR 118.9: alternative costs are often named via keywords; this combinator
/// bridges Oracle-text names to the engine's `KeywordKind` enum.
pub fn parse_alt_cost_keyword_name_to_kind(input: &str) -> OracleResult<'_, KeywordKind> {
    alt((
        value(KeywordKind::Flashback, tag("flashback")),
        value(KeywordKind::Escape, tag("escape")),
        value(KeywordKind::Sneak, tag("sneak")),
        value(KeywordKind::Blitz, tag("blitz")),
        value(KeywordKind::Warp, tag("warp")),
        value(KeywordKind::Mutate, tag("mutate")),
        value(KeywordKind::Bestow, tag("bestow")),
        value(KeywordKind::Harmonize, tag("harmonize")),
        value(KeywordKind::Madness, tag("madness")),
    ))
    .parse(input)
}

/// Parse an imperative verb from Oracle text.
///
/// Matches common Oracle text action verbs: "destroy", "exile", "draw",
/// "create", "sacrifice", "discard", "return", "put", "counter", "gain",
/// "lose", "deal", "tap", "untap", "search", "shuffle", "reveal", "mill",
/// "scry", "surveil", "fight", "seek", "choose", "double".
/// Returns the matched verb as a string slice.
pub fn parse_verb(input: &str) -> OracleResult<'_, &str> {
    static VERBS: &[&str] = &[
        // Longest-match-first within shared prefixes
        "destroys",
        "destroy",
        "exiles",
        "exile",
        "draws",
        "draw",
        "creates",
        "create",
        "sacrifices",
        "sacrifice",
        "discards",
        "discard",
        "returns",
        "return",
        "puts",
        "put",
        "counters",
        "counter",
        "gains",
        "gain",
        "loses",
        "lose",
        "deals",
        "deal",
        "taps",
        "tap",
        "untaps",
        "untap",
        "searches",
        "search",
        "shuffles",
        "shuffle",
        "reveals",
        "reveal",
        "mills",
        "mill",
        "scry",
        "surveil",
        "fights",
        "fight",
        "prevents",
        "prevent",
        "regenerate",
        "attach",
        "detach",
        "transform",
        "investigate",
        "populate",
        "proliferate",
        "bolster",
        "explore",
        "adapt",
        "seeks",
        "seek",
        "chooses",
        "choose",
        "doubles",
        "double",
    ];

    for &verb in VERBS {
        if let Some(rest) = input.strip_prefix(verb) {
            // Require word boundary after verb
            match rest.chars().next() {
                None | Some(' ' | ',' | ';' | '.' | ':' | ')' | '/' | '\'' | '"' | '\n') => {
                    return Ok((rest, verb));
                }
                _ => continue,
            }
        }
    }

    Err(nom::Err::Error(nom::error::Error::new(
        input,
        nom::error::ErrorKind::Fail,
    )))
}

/// Test whether a lowercased candidate word is a complete Oracle-text imperative
/// verb (e.g. `search`, `destroy`, `return`). Used by `normalize_card_name_refs`
/// strategy-5 guard to reject single-word card-name first-word replacements that
/// would corrupt a sentence-initial instruction verb (e.g. `Search for Tomorrow`
/// must not rewrite `Search your library...` to `~ your library...`).
///
/// Uses `all_consuming(parse_verb)` so only a candidate that *is* a verb in its
/// entirety returns true; a card-name prefix that merely starts with a verb does
/// not. CR 201.5: self-references are by name, never by an instruction verb, so
/// no genuine self-reference is ever an imperative verb.
pub(crate) fn is_verb_word(candidate_lower: &str) -> bool {
    all_consuming(parse_verb).parse(candidate_lower).is_ok()
}

/// Parse common Oracle phrase fragments.
///
/// Matches "you may", "choose one", "choose two", "up to", "each",
/// "each player", "each opponent", "target player".
pub fn parse_phrase_fragment(input: &str) -> OracleResult<'_, &str> {
    static FRAGMENTS: &[&str] = &[
        "you may",
        "choose one",
        "choose two",
        "choose three",
        "choose one or more",
        "choose one or both",
        "up to",
        "each player",
        "each opponent",
        "target player",
        "target opponent",
        "any target",
    ];

    for &frag in FRAGMENTS {
        if let Some(rest) = input.strip_prefix(frag) {
            return Ok((rest, frag));
        }
    }

    Err(nom::Err::Error(nom::error::Error::new(
        input,
        nom::error::ErrorKind::Fail,
    )))
}

/// CR 608.2c consume-on-success: a subordinate clause has genuinely ENDED here.
///
/// A relative-clause combinator that succeeds while leaving unconsumed words
/// behind has not modelled the sentence — it has modelled a PREFIX of it, and
/// the caller that discards that remainder silently drops the rest of the
/// restriction. ("attacks a player who has more life than you AND CONTROLS A
/// FOREST" binding only the life half is strictly wrong; "…more life than YOU
/// HAVE" is a different phrasing entirely.) The honest answer for both is to
/// decline the clause, not to bind an under-restricted filter.
///
/// The clause ends when the remainder is exhausted, or when the next character
/// opens a new clause (`,`) or ends the sentence (`.`). Non-consuming (`peek`),
/// so callers use it purely as a guard. Object-axis sibling:
/// `oracle_target::parse_attacking_status_clause_boundary`, which adds
/// conjunction/conditional lookahead specific to that suffix chain.
pub fn peek_clause_terminator(input: &str) -> OracleResult<'_, ()> {
    peek(alt((
        value((), tag(",")),
        value((), tag(".")),
        // `space0` makes this cover both "" and a trailing-whitespace tail.
        value((), (space0, eof)),
    )))
    .parse(input)
}

// ── Word-boundary scanning primitives ─────────────────────────────────
//
// These are the shared building blocks for scanning Oracle text at word
// boundaries.  All per-file `scan_*` functions should delegate to these
// rather than re-implementing the scanning loop.

/// Try a nom combinator at every word boundary in `text`, returning the
/// first successful match.  This is the generic primitive behind all
/// `scan_for_*` helpers.
///
/// The combinator is tried at the start of `text`, then after each word break
/// (whitespace or punctuation, but not a hyphen or apostrophe, so a hyphenated
/// or possessive word stays whole). Returns `Some(value)` on the first match,
/// `None` if no word boundary produces a match.
///
/// # Example
/// ```ignore
/// use nom::bytes::complete::tag;
/// use nom::combinator::value;
/// let found = scan_at_word_boundaries("the creature dies", |i| {
///     value("dies", tag("dies")).parse(i)
/// });
/// assert_eq!(found, Some("dies"));
/// ```
/// Whether `c` separates words for a word-boundary scan. A space, a line
/// break, or punctuation does; a hyphen or apostrophe stays inside its word,
/// so "non-combat" and "you're" are never split into scan candidates. A tab
/// is not a boundary: the scanner's positions are the spaces and line breaks
/// of Oracle text, so an indented fragment never reads as a new word start.
fn is_word_break(c: char) -> bool {
    if c.is_whitespace() {
        return matches!(c, ' ' | '\n' | '\r');
    }
    !c.is_alphanumeric() && c != '-' && c != '\'' && c != '\u{2019}'
}

fn word_boundary_candidates(text: &str) -> impl Iterator<Item = (usize, &str)> {
    text.char_indices()
        .filter(move |&(i, _)| i == 0 || text[..i].chars().next_back().is_some_and(is_word_break))
        .map(move |(i, _)| (i, &text[i..]))
}

pub fn scan_at_word_boundaries<'a, O, F>(text: &'a str, mut combinator: F) -> Option<O>
where
    F: FnMut(&'a str) -> nom::IResult<&'a str, O, OracleError<'a>>,
{
    for (_, candidate) in word_boundary_candidates(text) {
        if let Ok((_, val)) = combinator(candidate) {
            return Some(val);
        }
    }
    None
}

/// Like [`scan_at_word_boundaries`] but returns the **first** successful match,
/// together with the byte offset where that match began. The offset indexes
/// `text`, so `&text[..offset]` is the text before the match.
pub fn scan_at_word_boundaries_with_offset<'a, O, F>(
    text: &'a str,
    mut combinator: F,
) -> Option<(usize, O, &'a str)>
where
    F: FnMut(&'a str) -> nom::IResult<&'a str, O, OracleError<'a>>,
{
    for (offset, candidate) in word_boundary_candidates(text) {
        if let Ok((rest, val)) = combinator(candidate) {
            return Some((offset, val, rest));
        }
    }
    None
}

/// Like [`scan_at_word_boundaries`] but returns the **last** successful match,
/// together with the byte offset where that match began. As with
/// [`scan_at_word_boundaries_with_offset`], the offset indexes `text`.
pub fn scan_last_at_word_boundaries_with_offset<'a, O, F>(
    text: &'a str,
    mut combinator: F,
) -> Option<(usize, O, &'a str)>
where
    F: FnMut(&'a str) -> nom::IResult<&'a str, O, OracleError<'a>>,
{
    let mut last = None;
    for (offset, candidate) in word_boundary_candidates(text) {
        if let Ok((rest, val)) = combinator(candidate) {
            last = Some((offset, val, rest));
        }
    }
    last
}

/// Like [`scan_last_at_word_boundaries_with_offset`] but only retains matches
/// whose offset passes `accept_offset`. The offset indexes `text`, so an
/// `accept_offset` predicate sees original-text positions.
pub fn scan_last_valid_at_word_boundaries_with_offset<'a, O, F, P>(
    text: &'a str,
    mut combinator: F,
    mut accept_offset: P,
) -> Option<(usize, O, &'a str)>
where
    F: FnMut(&'a str) -> nom::IResult<&'a str, O, OracleError<'a>>,
    P: FnMut(usize) -> bool,
{
    let mut last = None;
    for (offset, candidate) in word_boundary_candidates(text) {
        if let Ok((rest, val)) = combinator(candidate) {
            if accept_offset(offset) {
                last = Some((offset, val, rest));
            }
        }
    }
    last
}

/// Like [`scan_at_word_boundaries`] but returns the **last** successful match.
///
/// Use for terminal riders ("... if <condition>", "... as long as <condition>")
/// where an earlier `as if` phrase must not steal the gate.
pub fn scan_last_at_word_boundaries<'a, O, F>(
    text: &'a str,
    mut combinator: F,
) -> Option<(O, &'a str)>
where
    F: FnMut(&'a str) -> nom::IResult<&'a str, O, OracleError<'a>>,
{
    let mut last = None;
    for (_, candidate) in word_boundary_candidates(text) {
        if let Ok((rest, val)) = combinator(candidate) {
            last = Some((val, rest));
        }
    }
    last
}

/// Recognize one period-terminated sentence.
///
/// The recognized slice INCLUDES the trailing '.' and EXCLUDES any leading
/// whitespace (`multispace0` is consumed by `preceded`, outside `recognize`).
///
/// This is the single authority for period-sentence segmentation, and every
/// consumer that decides "is THIS sentence the represented CR 608.2c rider?"
/// delegates here, directly or through [`parse_period_sentences`] /
/// [`split_sentence_units`], so they cannot develop divergent sentence models.
/// Today's delegating consumers:
///   * the replacement-line dispatcher (`oracle::parse_replacement_sentences`,
///     which feeds `is_replacement_pattern` at its only sentence-scoped call
///     site, `parse_replacement_sentence_sequence_ir`);
///   * the classifier's rider head-scoper
///     (`oracle_classifier::strip_entry_this_way_riders`), itself shared by the
///     replacement, static and Priority 5-pre classification gates;
///   * the entry-rider and cast-rider swallow residual builders
///     (`swallow_check::{conditional_enter_counters_if_is_only_if_marker,
///     enters_with_finality_this_way_is_only_if_marker}`).
///
/// A `split('.')`-based model would diverge in three ways that all matter to the
/// classifier: it keeps the leading space, drops the terminal '.', and emits an
/// empty tail element.
///
/// Scope of the claim, stated exactly so it stays checkable: older
/// `swallow_check` strip/residual builders that predate this authority still
/// carry their own `split('.')` model — today
/// `enters_modified_if_is_only_if_marker`,
/// `cast_this_way_alt_cost_is_only_if_marker`,
/// `strip_represented_replacement_instead_sentences`,
/// `strip_represented_search_guard_sentences` and `strip_represented_tiered_pairs_from_line`
/// (`rg "split\('\.'\)" crates/phase-parser/src/parser/swallow_check.rs` enumerates
/// them). They are the known remaining drift surface, NOT a claim of delegation;
/// converting one is a behavior-affecting change (a newline directly after a
/// period becomes a space, so a post-newline " if " starts being seen) and must
/// be done deliberately, not incidentally.
pub fn parse_period_sentence(input: &str) -> OracleResult<'_, &str> {
    preceded(
        multispace0,
        recognize(terminated(take_until("."), tag("."))),
    )
    .parse(input)
}

/// Recognize a run of one or more period-terminated sentences.
///
/// Deliberately NOT `all_consuming` — a printed Oracle line need not end in a
/// period. Callers that require full consumption wrap this themselves (see
/// `oracle::parse_replacement_sentences`); callers that must also handle an
/// unterminated tail read it from the returned remainder.
pub fn parse_period_sentences(input: &str) -> OracleResult<'_, Vec<&str>> {
    many1(parse_period_sentence).parse(input)
}

/// Segment a text unit into sentence units, INCLUDING a final unterminated
/// fragment.
///
/// [`parse_period_sentences`] is deliberately partial (a printed Oracle line need
/// not end in a period); this is the total wrapper every classifier and swallow
/// detector wants, so none of them has to re-derive tail handling — the exact
/// place a second, `split('.')`-shaped sentence model keeps growing back.
///
/// Units carry their terminal '.' and never carry leading whitespace (that is
/// [`parse_period_sentence`]'s contract); the unterminated tail is trimmed on
/// both ends. Text with no period at all yields exactly one unit, and
/// whitespace-only text yields none.
pub fn split_sentence_units(input: &str) -> Vec<&str> {
    let (tail, mut units) = match parse_period_sentences(input) {
        Ok((tail, units)) => (tail, units),
        // No period at all: the whole input is one unterminated unit.
        Err(_) => (input, Vec::new()),
    };
    let tail = tail.trim();
    if !tail.is_empty() {
        units.push(tail);
    }
    units
}

/// Check whether `phrase` appears at any word boundary in `text`.
///
/// More precise than `str::contains()` — matches complete phrases at word
/// starts, preventing false positives from substring matches inside other
/// words (e.g. `scan_contains("studies", "dies")` → false).
///
/// Equivalent to `scan_at_word_boundaries(text, |i| tag(phrase).parse(i)).is_some()`
/// but avoids the generic closure overhead for the common boolean-guard case.
pub fn scan_contains(text: &str, phrase: &str) -> bool {
    let mut remaining = text;
    while !remaining.is_empty() {
        if tag::<_, _, OracleError<'_>>(phrase)
            .parse(remaining)
            .is_ok()
        {
            return true;
        }
        remaining = remaining
            .find(' ')
            .map_or("", |i| remaining[i + 1..].trim_start());
    }
    false
}

/// Mask every double-quoted span (the quotes and their contents) with a single
/// ASCII space, so line classifiers see the spell's own grammar and not the text
/// of a granted/printed ability inside quotes (a created token's "with \"…\"" text
/// or a perpetually-gained spell ability). Borrowed when the text has no '"'.
/// An unterminated quote passes the remainder through unchanged (no panic).
pub fn strip_double_quoted_spans(text: &str) -> Cow<'_, str> {
    // Zero-alloc fast path: no double quote means nothing to mask. This scans for
    // a char (a single quote mark), not a string literal, so it is not parsing
    // dispatch and stays off the combinator-mandate ban list.
    if text.find('"').is_none() {
        return Cow::Borrowed(text);
    }

    let mut out = String::with_capacity(text.len());
    let mut remaining = text;
    while !remaining.is_empty() {
        match remaining.find('"') {
            None => {
                // No further quote: copy the tail verbatim and finish.
                out.push_str(remaining);
                break;
            }
            Some(open) => {
                // Copy the verbatim text before the opening quote.
                out.push_str(&remaining[..open]);
                let after_open = &remaining[open..];
                // Recognize the quoted span with combinators: opening quote,
                // contents up to the closing quote, closing quote.
                match delimited(char::<_, OracleError<'_>>('"'), take_until("\""), char('"'))
                    .parse(after_open)
                {
                    Ok((rest, _span)) => {
                        // Whole span (quotes + contents) collapses to one space.
                        out.push(' ');
                        remaining = rest;
                    }
                    Err(_) => {
                        // Unterminated quote: pass the remainder through unchanged.
                        out.push_str(after_open);
                        break;
                    }
                }
            }
        }
    }
    Cow::Owned(out)
}

/// Byte-length-preserving variant of [`strip_double_quoted_spans`]: masks the
/// contents of every complete double-quoted span with ASCII spaces while keeping
/// the total byte length identical to the input, so an offset found in the masked
/// text maps directly onto the original. The quote characters are masked too. Use
/// this when a scanner must ignore text inside a quoted granted ability but the
/// caller slices the ORIGINAL string by the matched offset (e.g. resolution-time
/// "unless … pays" extraction that returns the pre-`unless` effect text).
///
/// An unterminated quote passes the remainder through unchanged, mirroring
/// [`strip_double_quoted_spans`] — so a legitimate resolution-level clause that
/// follows a malformed span is still visible to the scanner.
pub fn mask_double_quoted_spans_preserving_len(text: &str) -> Cow<'_, str> {
    if text.find('"').is_none() {
        return Cow::Borrowed(text);
    }

    let mut out = String::with_capacity(text.len());
    let mut remaining = text;
    while !remaining.is_empty() {
        match remaining.find('"') {
            None => {
                out.push_str(remaining);
                break;
            }
            Some(open) => {
                out.push_str(&remaining[..open]);
                let after_open = &remaining[open..];
                match delimited(char::<_, OracleError<'_>>('"'), take_until("\""), char('"'))
                    .parse(after_open)
                {
                    Ok((rest, _span)) => {
                        // Replace the whole span (quotes + contents) with spaces
                        // of the SAME byte length so downstream offsets are stable.
                        let span_len = after_open.len() - rest.len();
                        out.extend(std::iter::repeat_n(' ', span_len));
                        remaining = rest;
                    }
                    Err(_) => {
                        out.push_str(after_open);
                        break;
                    }
                }
            }
        }
    }
    debug_assert_eq!(
        out.len(),
        text.len(),
        "mask must preserve byte length for offset mapping"
    );
    Cow::Owned(out)
}

/// Scan `text` at word boundaries using `combinator`. Returns `(prefix, matched_start)` where
/// `prefix` is the text before the first match and `matched_start` is the slice beginning at
/// the matched position (combinator input pointer). Returns `None` if no match is found.
///
/// Unlike `scan_at_word_boundaries` which discards positional information, this variant
/// preserves it — use when you need to split text at a phrase boundary to extract a subject
/// prefix (e.g. `text[..prefix.len()]`).
///
/// # Example
/// ```ignore
/// let (prefix, rest) = scan_split_at_phrase("the creature dies", |i| tag("dies").parse(i)).unwrap();
/// assert_eq!(prefix, "the creature ");
/// assert_eq!(rest, "dies");
/// ```
pub fn scan_split_at_phrase<'a, O, F>(
    text: &'a str,
    mut combinator: F,
) -> Option<(&'a str, &'a str)>
where
    F: FnMut(&'a str) -> nom::IResult<&'a str, O, OracleError<'a>>,
{
    let mut remaining = text;
    while !remaining.is_empty() {
        if combinator(remaining).is_ok() {
            let offset = text.len() - remaining.len();
            return Some((&text[..offset], remaining));
        }
        remaining = remaining
            .find(' ')
            .map_or("", |i| remaining[i + 1..].trim_start());
    }
    None
}

/// Scan `text` at word boundaries and, on the first successful match, return
/// `(before, value, rest)` — the prefix preceding the match, the combinator's
/// output, and the post-match remainder (a slice of `text`).
///
/// Unlike [`scan_split_at_phrase`], this variant preserves the combinator's
/// output *and* its `IResult` remainder, eliminating the common double-parse
/// pattern where callers locate a phrase with `scan_split_at_phrase` and then
/// re-invoke the same combinator on the returned slice to extract values.
///
/// The matched span's length is `text.len() - before.len() - rest.len()`, which
/// is useful for clause-stripping arithmetic.
///
/// # Example
/// ```ignore
/// use nom::bytes::complete::tag;
/// use nom::sequence::preceded;
/// use nom::Parser;
/// let (before, value, rest) = scan_preceded("then it dies soon", |i| {
///     preceded(tag::<_, _, OracleError<'_>>("it "), tag("dies")).parse(i)
/// }).unwrap();
/// assert_eq!(before, "then ");
/// assert_eq!(value, "dies");
/// assert_eq!(rest, " soon");
/// ```
pub fn scan_preceded<'a, O, F>(text: &'a str, mut combinator: F) -> Option<(&'a str, O, &'a str)>
where
    F: FnMut(&'a str) -> nom::IResult<&'a str, O, OracleError<'a>>,
{
    let mut remaining = text;
    while !remaining.is_empty() {
        if let Ok((rest, val)) = combinator(remaining) {
            let offset = text.len() - remaining.len();
            return Some((&text[..offset], val, rest));
        }
        remaining = remaining
            .find(' ')
            .map_or("", |i| remaining[i + 1..].trim_start());
    }
    None
}

/// Like `scan_preceded` but only tries the FIRST word-boundary occurrence of
/// the prefix. Used for split-destination detection where only the first "put "
/// clause after a search should be considered (CR 608.2c: instructions are
/// followed in the order written). If `combinator` fails there, no later
/// occurrence is tried. Shares its word-boundary rule with
/// [`scan_at_word_boundaries`], and walks characters, so text before the prefix
/// may contain any character.
pub fn scan_first_preceded<'a, O, F>(
    text: &'a str,
    prefix: &str,
    mut combinator: F,
) -> Option<(&'a str, O, &'a str)>
where
    F: FnMut(&'a str) -> nom::IResult<&'a str, O, OracleError<'a>>,
{
    let (offset, candidate) = word_boundary_candidates(text).find(|&(_, candidate)| {
        tag::<_, _, OracleError<'_>>(prefix)
            .parse(candidate)
            .is_ok()
    })?;
    let (rest, val) = combinator(candidate).ok()?;
    Some((&text[..offset], val, rest))
}

/// Split `input` on the first occurrence of `separator`, returning `(before, after)`.
///
/// Equivalent to `str::split_once(separator)` but as a nom combinator — uses
/// `take_until` + `tag` internally, producing structured `OracleError` traces
/// on failure instead of a bare `None`.
///
/// # Example
/// ```ignore
/// let (rest, (before, after)) = split_once_on("hello, world", ", ")?;
/// assert_eq!(before, "hello");
/// assert_eq!(after, "world");  // rest == ""
/// ```
pub fn split_once_on<'a>(
    input: &'a str,
    separator: &'a str,
) -> nom::IResult<&'a str, (&'a str, &'a str), OracleError<'a>> {
    let (rest, before) = take_until(separator).parse(input)?;
    let (after, _) = tag(separator).parse(rest)?;
    Ok(("", (before, after)))
}

/// The closing conjunction of a templated Oracle list: "or" or "and/or", with or
/// without the Oxford comma. Not a CR construct.
pub fn parse_or_list_closer(input: &str) -> OracleResult<'_, ()> {
    value(
        (),
        alt((tag(", and/or "), tag(" and/or "), tag(", or "), tag(" or "))),
    )
    .parse(input)
}

/// Templated Oracle list grammar, not a CR construct: a single leg, a two-leg
/// "X or Y", or an Oxford-comma list "X, Y, ..., or Z" (the comma before the
/// closing "or" is optional). Each leg is parsed by `leg`.
///
/// A list is closed only by an "or" or "and/or" leg, so an unclosed comma run ("a Demon,
/// Zombies you control ...") is not read as a list: the result rolls back to
/// the legs up to the last closing leg, or to the first leg, and the remainder
/// starts at that point (the following ", " is left for the caller).
pub fn parse_or_closed_list<'a, T, F>(mut leg: F) -> impl FnMut(&'a str) -> OracleResult<'a, Vec<T>>
where
    F: FnMut(&'a str) -> OracleResult<'a, T>,
{
    move |input: &'a str| {
        let (mut rest, first) = leg(input)?;
        let mut legs = vec![first];
        let mut closed = (1usize, rest);
        while let Ok((after_separator, closes)) =
            alt((value(true, parse_or_list_closer), value(false, tag(", ")))).parse(rest)
        {
            let Ok((after_leg, next)) = leg(after_separator) else {
                break;
            };
            legs.push(next);
            rest = after_leg;
            if closes {
                closed = (legs.len(), rest);
            }
        }
        let (count, end) = closed;
        legs.truncate(count);
        Ok((end, legs))
    }
}

/// Parse a superlative adjective into its corresponding `AggregateFunction`.
///
/// CR 208.1 (a creature's power and toughness) + CR 202.3 (an object's mana
/// value): greatest/highest select the maximum of the population, least/lowest/
/// smallest the minimum.
///
/// Relocated here from `oracle_nom/condition.rs` so the condition layer and the
/// target/filter layer share ONE atom rather than maintaining parallel tables.
pub(crate) fn parse_superlative_adjective(input: &str) -> OracleResult<'_, AggregateFunction> {
    alt((
        value(AggregateFunction::Max, tag("greatest")),
        value(AggregateFunction::Max, tag("highest")),
        value(AggregateFunction::Min, tag("lowest")),
        value(AggregateFunction::Min, tag("least")),
        // Parity with the target-suffix table this consolidation absorbs. ZERO
        // corpus attestation (0 hits over 35,679 MTGJSON faces), so it adds no
        // card coverage — it exists so the consolidation loses no grammar that
        // either predecessor table recognized.
        value(AggregateFunction::Min, tag("smallest")),
    ))
    .parse(input)
}

/// Property keyword → [`ObjectProperty`]. Shared by the condition layer's
/// comparison grammar and the target/filter layer's superlative head.
pub(crate) fn parse_property_keyword(input: &str) -> OracleResult<'_, ObjectProperty> {
    alt((
        value(ObjectProperty::Power, tag("power")),
        value(ObjectProperty::Toughness, tag("toughness")),
        value(ObjectProperty::ManaValue, tag("mana value")),
    ))
    .parse(input)
}

/// CR 401.7: "<ordinal> from the top" — the library slot named by a
/// positional library instruction ("second from the top", "seventh from the
/// top"). Yields the 1-based slot `n`; the caller wraps it in
/// `LibraryPosition::NthFromTop`. The text before " from the top" must be
/// exactly one ordinal word. Single authority shared by the search-result
/// restatement, the owner top-or-bottom choice and the conjure destination.
pub(crate) fn parse_nth_from_top(input: &str) -> OracleResult<'_, u32> {
    nom::combinator::map_opt(
        terminated(take_until(" from the top"), tag(" from the top")),
        |ordinal_text| match crate::parser::oracle_util::parse_ordinal(ordinal_text) {
            Some((n, tail)) if tail.trim().is_empty() => Some(n),
            _ => None,
        },
    )
    .parse(input)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::mana::ManaColor;
    use nom::bytes::complete::tag;

    /// CR 702.43a: the triggered-keyword tag combinator recognises exactly the
    /// keywords a printed card names in "a <keyword> triggered ability would …"
    /// (Modular, Zabaz, the Glimmerwasp) and leaves the trailing word boundary
    /// to the caller. Activated-keyword tags (Boast) and triggered keywords no
    /// printed card names in that grammar (Backup, Evolve) are rejected.
    #[test]
    fn parse_triggered_ability_tag_accepts_only_printed_triggered_keywords() {
        assert_eq!(
            parse_triggered_ability_tag("modular triggered"),
            Ok((" triggered", AbilityTag::Modular))
        );
        for rejected in ["boast", "backup", "evolve"] {
            assert!(
                parse_triggered_ability_tag(rejected).is_err(),
                "{rejected} must not parse as a triggered-keyword tag"
            );
        }
    }

    /// The total wrapper keeps `parse_period_sentence`'s contract (terminal '.'
    /// kept, leading whitespace excluded) and adds exactly one thing: the
    /// unterminated tail every classifier and swallow detector needs. Those three
    /// properties are what make a `split('.')` model non-substitutable.
    #[test]
    fn split_sentence_units_keeps_periods_and_recovers_the_tail() {
        assert_eq!(
            split_sentence_units("return it to the battlefield. if a hero enters this way, it enters with a counter on it."),
            vec![
                "return it to the battlefield.",
                "if a hero enters this way, it enters with a counter on it."
            ]
        );
        // Unterminated tail is recovered and trimmed, not dropped.
        assert_eq!(
            split_sentence_units("first. second"),
            vec!["first.", "second"]
        );
        // No period at all: exactly one unit.
        assert_eq!(
            split_sentence_units("no period here"),
            vec!["no period here"]
        );
        // Whitespace-only input has no units at all.
        assert!(split_sentence_units("   ").is_empty());
        // A newline separator is leading whitespace of the next unit, not part of it.
        assert_eq!(
            split_sentence_units("flying.\nreach."),
            vec!["flying.", "reach."]
        );
    }

    #[test]
    fn strip_double_quoted_spans_no_quote_borrows_unchanged() {
        let out = strip_double_quoted_spans("creatures you control can't block");
        assert!(matches!(out, Cow::Borrowed(_)));
        assert_eq!(out, "creatures you control can't block");
    }

    #[test]
    fn strip_double_quoted_spans_single_span_collapses_to_one_space() {
        // The span plus its quotes becomes a single space; surrounding text intact.
        let out = strip_double_quoted_spans(r#"a "b c" d"#);
        assert_eq!(out, "a   d");
        assert!(matches!(out, Cow::Owned(_)));
    }

    #[test]
    fn mask_preserving_len_masks_span_and_keeps_byte_length() {
        let input = r#"a "b c" d"#;
        let out = mask_double_quoted_spans_preserving_len(input);
        // Quotes + contents become spaces of equal length; surrounding text intact.
        assert_eq!(out, "a       d");
        assert_eq!(out.len(), input.len(), "byte length must be preserved");
    }

    #[test]
    fn mask_preserving_len_no_quote_borrows_unchanged() {
        let out = mask_double_quoted_spans_preserving_len("owner's creatures can't block");
        assert!(matches!(out, Cow::Borrowed(_)));
        assert_eq!(out, "owner's creatures can't block");
    }

    #[test]
    fn mask_preserving_len_offset_maps_to_original() {
        // A word after a quoted span must be findable at the SAME byte offset in
        // both the mask and the original — the property the unless-extractor relies
        // on to slice the original effect text.
        let input = r#"destroy it "gains unless you pay {2}" unless its controller pays {1}"#;
        let masked = mask_double_quoted_spans_preserving_len(input);
        let outer = masked
            // allow-noncombinator: test-only structural offset assertion on masked output.
            .find("unless its controller")
            .expect("outer unless in mask");
        assert_eq!(
            &input[outer..outer + "unless its controller".len()],
            "unless its controller",
            "offset in mask must index the same bytes in the original"
        );
        // The INNER unless is masked away.
        assert_eq!(
            masked.matches("unless").count(),
            1,
            "inner unless is masked"
        );
    }

    #[test]
    fn mask_preserving_len_unterminated_passes_through() {
        // Mirror strip_double_quoted_spans: an unterminated quote leaves the
        // remainder (including a following clause) visible.
        let input = r#"destroy it unless you pay {1}. "unterminated"#;
        let out = mask_double_quoted_spans_preserving_len(input);
        // allow-noncombinator: test-only assertion that masking preserves the tail.
        assert!(out.contains("unless you pay"), "outer clause stays visible");
        assert_eq!(out.len(), input.len());
    }

    #[test]
    fn strip_double_quoted_spans_masks_two_spans() {
        let out = strip_double_quoted_spans(r#"x "one" y "two" z"#);
        assert_eq!(out, "x   y   z");
    }

    #[test]
    fn strip_double_quoted_spans_unterminated_passes_through() {
        let out = strip_double_quoted_spans(r#"a "b c"#);
        assert_eq!(out, r#"a "b c"#);
    }

    #[test]
    fn strip_double_quoted_spans_empty_ok() {
        let out = strip_double_quoted_spans("");
        assert_eq!(out, "");
        assert!(matches!(out, Cow::Borrowed(_)));
    }

    #[test]
    fn object_recipient_pronoun_requires_a_word_boundary() {
        assert_eq!(
            parse_object_recipient_pronoun("it, then").unwrap(),
            (", then", "it")
        );
        assert!(parse_object_recipient_pronoun("item").is_err());
        assert!(parse_object_recipient_pronoun("itself").is_err());
    }

    /// Extended number words (30, 40, ..., 100) for cards like Lux Artillery
    /// ("thirty or more counters") and Hundred-Handed One.
    #[test]
    fn test_parse_number_high_words() {
        assert_eq!(parse_number("thirty").unwrap().1, 30);
        assert_eq!(parse_number("forty").unwrap().1, 40);
        assert_eq!(parse_number("fifty").unwrap().1, 50);
        assert_eq!(parse_number("sixty").unwrap().1, 60);
        assert_eq!(parse_number("seventy").unwrap().1, 70);
        assert_eq!(parse_number("eighty").unwrap().1, 80);
        assert_eq!(parse_number("ninety").unwrap().1, 90);
        assert_eq!(parse_number("one hundred").unwrap().1, 100);
    }

    #[test]
    fn test_parse_number_hyphenated_words() {
        assert_eq!(parse_number("twenty-one").unwrap().1, 21);
        assert_eq!(parse_number("ninety-nine").unwrap().1, 99);
        assert_eq!(parse_number("ninety").unwrap().1, 90);
        assert_eq!(parse_number("one hundred").unwrap().1, 100);
    }

    /// A cardinal number word must not be matched inside a longer word (e.g.
    /// the ordinal "sixth" or "tenfold"). The multi-character words previously
    /// lacked the word-boundary guard that `parse_article_number` applies to
    /// "a"/"an", and the `oracle_util::parse_number` wrapper only guarded
    /// matches of ≤2 characters — so "sixth" parsed as 6, "tenth" as 10, etc.
    #[test]
    fn test_parse_english_number_requires_word_boundary() {
        // Longer words that merely start with a cardinal must NOT parse.
        for embedded in [
            "sixth",
            "tenth",
            "tenfold",
            "threefold",
            "nineteenth",
            "fourteener",
        ] {
            assert!(
                parse_number(embedded).is_err(),
                "{embedded:?} must not parse as an embedded cardinal"
            );
        }
        // Genuine cardinals with a trailing boundary still parse, remainder intact.
        assert_eq!(parse_number("six cards").unwrap(), (" cards", 6));
        assert_eq!(parse_number("ten").unwrap(), ("", 10));
        assert_eq!(
            parse_number("nineteen creatures").unwrap(),
            (" creatures", 19)
        );
        assert_eq!(
            parse_number("three, then draw").unwrap(),
            (", then draw", 3)
        );
        // Distinct number words that merely share a prefix are unaffected.
        assert_eq!(parse_number("sixteen").unwrap(), ("", 16));
        assert_eq!(parse_number("sixty").unwrap(), ("", 60));
    }

    /// `parse_strict_counter_type` accepts recognized counter tokens (keyword
    /// counters, named counters) and rejects unknown tokens — unlike
    /// `parse_counter_type_typed`, which maps anything to `CounterType::Generic`.
    #[test]
    fn test_parse_strict_counter_type_rejects_unrecognized() {
        assert!(parse_strict_counter_type("menace").is_ok());
        assert!(parse_strict_counter_type("red").is_err());
    }

    /// CR 122.1: a named counter tag matches only a whole word. A longer word
    /// that merely starts with a named tag ("lorem" vs "lore") is not that
    /// counter: the typed parser falls to its open-ended arm and keeps the
    /// whole word, and the strict parser rejects it.
    #[test]
    fn named_counter_type_requires_word_boundary() {
        assert_eq!(
            parse_counter_type_typed("lorem ipsum").unwrap(),
            (" ipsum", crate::types::counter::parse_counter_type("lorem"))
        );
        // Reach guards: the named arm still fires at every boundary shape.
        assert_eq!(
            parse_counter_type_typed("lore counter").unwrap(),
            (" counter", CounterType::Lore)
        );
        assert_eq!(
            parse_counter_type_typed("time counters").unwrap(),
            (" counters", CounterType::Time)
        );
        assert_eq!(
            parse_counter_type_typed("stun.").unwrap(),
            (".", CounterType::Stun)
        );
        assert_eq!(
            parse_counter_type_typed("loyalty").unwrap(),
            ("", CounterType::Loyalty)
        );
        assert!(parse_strict_counter_type("lorem").is_err());
        assert_eq!(
            parse_strict_counter_type("lore").unwrap(),
            ("", CounterType::Lore)
        );
    }

    /// CR 122.1: "ore" (Orcish Mine) is a recognized named counter, so the
    /// strict parser accepts it, and the shared word-boundary guard keeps a
    /// longer word that starts with it ("oreo") from reading as an ore counter.
    #[test]
    fn named_counter_type_recognizes_ore() {
        let ore = crate::types::counter::parse_counter_type("ore");
        assert_eq!(
            parse_strict_counter_type("ore counter").unwrap(),
            (" counter", ore.clone())
        );
        assert_eq!(
            parse_counter_type_typed("ore counter").unwrap(),
            (" counter", ore)
        );
        assert!(parse_strict_counter_type("oreo counter").is_err());
        // The open-ended typed arm keeps the whole word instead of splitting
        // "ore" off the front of "oreo".
        assert_eq!(
            parse_counter_type_typed("oreo counter").unwrap(),
            (
                " counter",
                crate::types::counter::parse_counter_type("oreo")
            )
        );
    }

    /// "one hundred" must be tried BEFORE "one" so "one hundred cards"
    /// parses as 100, not 1 followed by " hundred cards".
    #[test]
    fn test_parse_number_one_hundred_before_one() {
        let (rest, n) = parse_number("one hundred cards").unwrap();
        assert_eq!(n, 100);
        assert_eq!(rest, " cards");
    }

    #[test]
    fn test_parse_number_single_word_still_works() {
        assert_eq!(parse_number("one").unwrap().1, 1);
        assert_eq!(parse_number("twenty").unwrap().1, 20);
    }

    #[test]
    fn test_scan_split_at_phrase_at_start() {
        let result = scan_split_at_phrase("dies to removal", |i| {
            tag::<_, _, OracleError<'_>>("dies").parse(i)
        });
        assert_eq!(result, Some(("", "dies to removal")));
    }

    #[test]
    fn test_scan_split_at_phrase_mid_string() {
        let result = scan_split_at_phrase("the creature dies", |i| {
            tag::<_, _, OracleError<'_>>("dies").parse(i)
        });
        assert_eq!(result, Some(("the creature ", "dies")));
    }

    #[test]
    fn test_scan_split_at_phrase_not_found() {
        let result = scan_split_at_phrase("the creature enters", |i| {
            tag::<_, _, OracleError<'_>>("dies").parse(i)
        });
        assert!(result.is_none());
    }

    #[test]
    fn test_scan_split_at_phrase_word_boundary_safe() {
        // "studies" must NOT match "dies" mid-word
        let result = scan_split_at_phrase("studies hard", |i| {
            tag::<_, _, OracleError<'_>>("dies").parse(i)
        });
        assert!(result.is_none());
    }

    #[test]
    fn test_scan_preceded_threads_value_and_remainder() {
        use nom::combinator::value;
        let (before, val, rest) = scan_preceded("the creature dies to removal", |i| {
            value("dies", tag::<_, _, OracleError<'_>>("dies")).parse(i)
        })
        .unwrap();
        assert_eq!(before, "the creature ");
        assert_eq!(val, "dies");
        assert_eq!(rest, " to removal");
        // Matched span length reconstructs via subtraction — the idiom that
        // motivated this helper.
        let text = "the creature dies to removal";
        assert_eq!(text.len() - before.len() - rest.len(), "dies".len());
    }

    #[test]
    fn test_scan_preceded_word_boundary_safe() {
        // "studies" must NOT match "dies" mid-word even with value capture.
        let result = scan_preceded("studies hard", |i| {
            tag::<_, _, OracleError<'_>>("dies").parse(i)
        });
        assert!(result.is_none());
    }

    #[test]
    fn test_scan_preceded_not_found() {
        let result = scan_preceded("the creature enters", |i| {
            tag::<_, _, OracleError<'_>>("dies").parse(i)
        });
        assert!(result.is_none());
    }

    #[test]
    fn test_scan_first_preceded_survives_multibyte_char_before_prefix() {
        // An em dash (3 bytes) directly before "put " must not be cut mid-character.
        let (before, _, rest) = scan_first_preceded("find\u{2014}put it there", "put ", |i| {
            tag::<_, _, OracleError<'_>>("put it").parse(i)
        })
        .expect("first put clause");
        assert_eq!(before, "find\u{2014}");
        assert_eq!(rest, " there");
        // An accented letter directly before the prefix is part of a longer word.
        assert!(scan_first_preceded("caf\u{e9}put it", "put ", |i| {
            tag::<_, _, OracleError<'_>>("put it").parse(i)
        })
        .is_none());
    }

    #[test]
    fn test_scan_first_preceded_does_not_try_later_occurrence() {
        let result = scan_first_preceded("put one there. put two here", "put ", |i| {
            tag::<_, _, OracleError<'_>>("put two").parse(i)
        });
        assert!(result.is_none(), "only the first \"put \" is considered");
    }

    #[test]
    fn test_scan_last_at_word_boundaries_picks_terminal_if_gate() {
        let (_, tail) = scan_last_at_word_boundaries(
            "you may cast as if they had flash if you control a zombie",
            |i| tag::<_, _, OracleError<'_>>("if ").parse(i),
        )
        .expect("terminal if gate");
        assert_eq!(tail, "you control a zombie");
    }

    #[test]
    fn test_scan_last_at_word_boundaries_with_offset_picks_terminal_if_gate() {
        let (_, _, tail) = scan_last_at_word_boundaries_with_offset(
            "you can't play lands as if there were no rule if ten or more lands are on the battlefield",
            |i| tag::<_, _, OracleError<'_>>("if ").parse(i),
        )
        .expect("terminal if gate");
        assert_eq!(tail, "ten or more lands are on the battlefield");
    }

    #[test]
    fn test_scan_last_at_word_boundaries_with_offset_skips_as_if() {
        let result = scan_last_valid_at_word_boundaries_with_offset(
            "you can't play lands as if there were no rule",
            |i| tag::<_, _, OracleError<'_>>("if ").parse(i),
            |if_offset| {
                let Some(start) = if_offset.checked_sub(3) else {
                    return true;
                };
                !"you can't play lands as if there were no rule".is_char_boundary(start)
                    || tag::<_, _, OracleError<'_>>("as ")
                        .parse(&"you can't play lands as if there were no rule"[start..if_offset])
                        .is_err()
            },
        );
        assert!(result.is_none());
    }

    /// A scanner offset is a byte index into the ORIGINAL text, because callers
    /// slice `&text[..offset]` around the match. The space run the cursor folds
    /// away must therefore be accounted for, not just the one space it stepped
    /// over — otherwise a two-space gap leaves the offset short.
    #[test]
    fn test_scan_at_word_boundaries_with_offset_indexes_the_original_text() {
        // Single-space result, preserved: the offset is the first byte of the
        // matched word.
        let text = "the creature dies";
        let (offset, _, rest) = scan_at_word_boundaries_with_offset(text, |i| {
            tag::<_, _, OracleError<'_>>("dies").parse(i)
        })
        .expect("`dies` is a word-boundary match");
        assert_eq!(offset, 13);
        assert_eq!(rest, "");

        // Multi-space gap: the offset lands on `b`, not inside the gap.
        let text = "a  b";
        let (offset, _, rest) = scan_at_word_boundaries_with_offset(text, |i| {
            nom::combinator::value((), tag::<_, _, OracleError<'_>>("b")).parse(i)
        })
        .expect("`b` is a word-boundary match");
        assert_eq!(
            offset, 3,
            "the offset must index `text`, not the trimmed view"
        );
        assert_eq!(&text[..offset], "a  ");
        assert_eq!(&text[offset..], "b");
        assert_eq!(rest, "");
    }

    /// The last-match scanners share one cursor traversal, so a multi-space gap
    /// must not leave either of their offsets short either.
    #[test]
    fn test_scan_last_at_word_boundaries_with_offset_indexes_the_original_text() {
        let text = "if a  if b";
        let found = scan_last_at_word_boundaries_with_offset(text, |i| {
            tag::<_, _, OracleError<'_>>("if ").parse(i)
        })
        .expect("two word-boundary matches");
        assert_eq!(found.0, 6, "the second `if ` starts at byte 6 in `text`");
        assert_eq!(&text[found.0..], "if b");

        let valid = scan_last_valid_at_word_boundaries_with_offset(
            text,
            |i| tag::<_, _, OracleError<'_>>("if ").parse(i),
            |_| true,
        )
        .expect("both matches are accepted");
        assert_eq!(valid.0, 6);
        assert_eq!(&text[valid.0..], "if b");
    }

    #[test]
    fn test_parse_number_digits() {
        let (rest, n) = parse_number("42 damage").unwrap();
        assert_eq!(n, 42);
        assert_eq!(rest, " damage");
    }

    #[test]
    fn test_parse_number_comma_thousands() {
        // Basic thousands separator
        let (rest, n) = parse_number("1,000 or more life").unwrap();
        assert_eq!(n, 1000);
        assert_eq!(rest, " or more life");

        // Millions
        let (rest, n) = parse_number("1,000,000 damage").unwrap();
        assert_eq!(n, 1_000_000);
        assert_eq!(rest, " damage");

        // Trailing comma at a clause boundary must not be consumed
        let (rest, n) = parse_number("10, then draw a card").unwrap();
        assert_eq!(n, 10);
        assert_eq!(rest, ", then draw a card");

        // Invalid 2-digit group leaves the comma unconsumed
        let (rest, n) = parse_number("1,50 damage").unwrap();
        assert_eq!(n, 1);
        assert_eq!(rest, ",50 damage");

        // Invalid 4-digit group leaves the comma unconsumed
        let (rest, n) = parse_number("1,0000 damage").unwrap();
        assert_eq!(n, 1);
        assert_eq!(rest, ",0000 damage");
    }

    #[test]
    fn test_parse_number_english() {
        let (rest, n) = parse_number("three creatures").unwrap();
        assert_eq!(n, 3);
        assert_eq!(rest, " creatures");
    }

    #[test]
    fn test_parse_number_a_word_boundary() {
        // "a" followed by space → matches as 1
        let (rest, n) = parse_number("a creature").unwrap();
        assert_eq!(n, 1);
        assert_eq!(rest, " creature");

        // "another" → must NOT match "a" from "another"
        assert!(parse_number("another").is_err());
        assert!(parse_number("anyone").is_err());
        assert!(parse_number("among").is_err());

        // "an" followed by space → matches as 1
        let (rest2, n2) = parse_number("an artifact").unwrap();
        assert_eq!(n2, 1);
        assert_eq!(rest2, " artifact");

        // "a" at end of input → matches as 1
        let (rest3, n3) = parse_number("a").unwrap();
        assert_eq!(n3, 1);
        assert_eq!(rest3, "");
    }

    #[test]
    fn test_parse_number_or_x() {
        // Digits and English words still work
        let (rest, n) = parse_number_or_x("3 damage").unwrap();
        assert_eq!(n, 3);
        assert_eq!(rest, " damage");

        let (rest2, n2) = parse_number_or_x("five counters").unwrap();
        assert_eq!(n2, 5);
        assert_eq!(rest2, " counters");

        // "x" → 0
        let (rest3, n3) = parse_number_or_x("x +1/+1 counters").unwrap();
        assert_eq!(n3, 0);
        assert_eq!(rest3, " +1/+1 counters");

        // plain parse_number does NOT match "x"
        assert!(parse_number("x damage").is_err());
    }

    #[test]
    fn test_parse_number_failure() {
        assert!(parse_number("xyz").is_err());
    }

    #[test]
    fn test_parse_mana_symbol_basic() {
        let (rest, shard) = parse_mana_symbol("{W}").unwrap();
        assert_eq!(shard, ManaCostShard::White);
        assert_eq!(rest, "");

        let (rest2, shard2) = parse_mana_symbol("{U}").unwrap();
        assert_eq!(shard2, ManaCostShard::Blue);
        assert_eq!(rest2, "");
    }

    #[test]
    fn test_parse_mana_symbol_hybrid() {
        let (rest, shard) = parse_mana_symbol("{W/U}").unwrap();
        assert_eq!(shard, ManaCostShard::WhiteBlue);
        assert_eq!(rest, "");
    }

    #[test]
    fn test_parse_mana_symbol_phyrexian() {
        let (rest, shard) = parse_mana_symbol("{R/P}").unwrap();
        assert_eq!(shard, ManaCostShard::PhyrexianRed);
        assert_eq!(rest, "");
    }

    /// CR 107.4e: Eldrazi colorless-hybrid `{C/X}` symbols (BFZ/OGW).
    /// Regression guard for #493 — without these arms, Ulalek Fused
    /// Atrocity's `{C/W}{C/U}{C/B}{C/R}{C/G}` cost parsed as empty.
    #[test]
    fn test_parse_mana_symbol_colorless_hybrid() {
        for (input, expected) in [
            ("{C/W}", ManaCostShard::ColorlessWhite),
            ("{C/U}", ManaCostShard::ColorlessBlue),
            ("{C/B}", ManaCostShard::ColorlessBlack),
            ("{C/R}", ManaCostShard::ColorlessRed),
            ("{C/G}", ManaCostShard::ColorlessGreen),
        ] {
            let (rest, shard) = parse_mana_symbol(input).expect(input);
            assert_eq!(shard, expected, "{input}");
            assert_eq!(rest, "", "{input}");
        }
    }

    /// CR 107.4e: Ulalek Fused Atrocity full cost regression — five
    /// colorless-hybrid shards must accumulate as five distinct shards
    /// with zero generic, not collapse to empty.
    #[test]
    fn test_parse_mana_cost_ulalek_full() {
        let (rest, cost) = parse_mana_cost("{C/W}{C/U}{C/B}{C/R}{C/G}").unwrap();
        assert_eq!(rest, "");
        match cost {
            ManaCost::Cost { shards, generic } => {
                assert_eq!(generic, 0, "Ulalek has no generic mana in cost");
                assert_eq!(
                    shards,
                    vec![
                        ManaCostShard::ColorlessWhite,
                        ManaCostShard::ColorlessBlue,
                        ManaCostShard::ColorlessBlack,
                        ManaCostShard::ColorlessRed,
                        ManaCostShard::ColorlessGreen,
                    ]
                );
            }
            _ => panic!("expected ManaCost::Cost variant, got {cost:?}"),
        }
    }

    #[test]
    fn test_parse_mana_symbol_two_or_more_color_source() {
        let (rest, shard) = parse_mana_symbol("{Z}").unwrap();
        assert_eq!(shard, ManaCostShard::TwoOrMoreColorSource);
        assert_eq!(rest, "");
    }

    #[test]
    fn test_parse_mana_cost_mixed() {
        let (rest, cost) = parse_mana_cost("{2}{W}{U}").unwrap();
        assert_eq!(rest, "");
        match cost {
            ManaCost::Cost { shards, generic } => {
                assert_eq!(generic, 2);
                assert_eq!(shards, vec![ManaCostShard::White, ManaCostShard::Blue]);
            }
            _ => panic!("expected Cost variant"),
        }
    }

    #[test]
    fn test_parse_mana_cost_two_or_more_color_source() {
        let (rest, cost) = parse_mana_cost("{1}{Z}").unwrap();
        assert_eq!(rest, "");
        match cost {
            ManaCost::Cost { shards, generic } => {
                assert_eq!(generic, 1);
                assert_eq!(shards, vec![ManaCostShard::TwoOrMoreColorSource]);
            }
            _ => panic!("expected Cost variant"),
        }
    }

    #[test]
    fn test_parse_mana_cost_two_generic_hybrid() {
        let (rest, cost) = parse_mana_cost("{2/W}{2/U}{2/B}{2/R}{2/G}").unwrap();
        assert_eq!(rest, "");
        match cost {
            ManaCost::Cost { shards, generic } => {
                assert_eq!(generic, 0);
                assert_eq!(
                    shards,
                    vec![
                        ManaCostShard::TwoWhite,
                        ManaCostShard::TwoBlue,
                        ManaCostShard::TwoBlack,
                        ManaCostShard::TwoRed,
                        ManaCostShard::TwoGreen,
                    ]
                );
            }
            _ => panic!("expected Cost variant"),
        }
    }

    #[test]
    fn test_parse_mana_cost_no_braces() {
        assert!(parse_mana_cost("WUB").is_err());
    }

    #[test]
    fn test_parse_color() {
        let (rest, c) = parse_color("white mana").unwrap();
        assert_eq!(c, ManaColor::White);
        assert_eq!(rest, " mana");

        let (rest2, c2) = parse_color("blue").unwrap();
        assert_eq!(c2, ManaColor::Blue);
        assert_eq!(rest2, "");
    }

    #[test]
    fn test_parse_color_failure() {
        assert!(parse_color("purple").is_err());
    }

    #[test]
    fn parse_your_commanders_color_identity_covers_all_three_spellings() {
        // CR 903.4 + CR 702.124c: singular and both plural possessive spellings.
        for phrase in [
            "your commander's color identity",
            "your commanders' color identity",
            "your commanders color identity",
        ] {
            let (rest, ()) = parse_your_commanders_color_identity(phrase)
                .unwrap_or_else(|_| panic!("{phrase} must parse"));
            assert_eq!(rest, "", "{phrase} must be fully consumed");
        }
        // The combinator consumes only the phrase and leaves the tail intact.
        let (rest, ()) =
            parse_your_commanders_color_identity("your commander's color identity.").unwrap();
        assert_eq!(rest, ".");
        // Negative: "colors" is not "color identity".
        assert!(parse_your_commanders_color_identity("your commander's colors").is_err());
    }

    #[test]
    fn test_parse_counter_type_plus() {
        let (rest, ct) = parse_counter_type_typed("+1/+1 counter").unwrap();
        assert_eq!(ct, CounterType::Plus1Plus1);
        assert_eq!(rest, " counter");
    }

    #[test]
    fn test_parse_counter_type_legacy_asymmetric_pt() {
        let (rest, ct) = parse_counter_type_typed("-0/-1 counter").unwrap();
        assert_eq!(
            ct,
            CounterType::PowerToughness {
                power: 0,
                toughness: -1
            }
        );
        assert_eq!(rest, " counter");

        let (rest, ct) = parse_counter_type_typed("-0/-2 counters").unwrap();
        assert_eq!(
            ct,
            CounterType::PowerToughness {
                power: 0,
                toughness: -2
            }
        );
        assert_eq!(rest, " counters");

        let (rest, ct) = parse_counter_type_typed("-1/-0 counters").unwrap();
        assert_eq!(
            ct,
            CounterType::PowerToughness {
                power: -1,
                toughness: 0
            }
        );
        assert_eq!(rest, " counters");
    }

    #[test]
    fn test_parse_counter_type_named() {
        let (rest, ct) = parse_counter_type_typed("loyalty counters").unwrap();
        assert_eq!(ct, CounterType::Loyalty);
        assert_eq!(rest, " counters");
    }

    /// CR 122.1b: an unrecognized single-word counter type ("hunger", "page",
    /// "oil", etc.) is open-ended Oracle text and falls through to
    /// `CounterType::Generic`. This matches the legacy
    /// `find(whitespace)` + `normalize_counter_type` behavior the combinator
    /// replaces. The combinator only fails on empty input or input starting
    /// with whitespace, since no arm can consume zero characters.
    #[test]
    fn test_parse_counter_type_unknown_falls_back_to_generic() {
        let (rest, ct) = parse_counter_type_typed("hunger counters").unwrap();
        assert_eq!(ct, CounterType::Generic("hunger".to_string()));
        assert_eq!(rest, " counters");

        // Empty input has no token to consume — combinator fails.
        assert!(parse_counter_type_typed("").is_err());
    }

    /// CR 122.1b: every entry in `KEYWORD_COUNTERS` must be recognized by
    /// `parse_keyword_counter_name` and round-trip through `parse_counter_type_typed`
    /// to the corresponding `CounterType::Keyword(kind)`.
    #[test]
    fn test_parse_keyword_counter_name_covers_table() {
        for (name, kind) in KEYWORD_COUNTERS {
            // 1. The bare keyword name parses through the keyword combinator.
            let (rest, raw) = parse_keyword_counter_name(name)
                .unwrap_or_else(|_| panic!("parse_keyword_counter_name failed for {name:?}"));
            assert_eq!(raw, *name, "keyword name {name:?}");
            assert_eq!(rest, "", "keyword name {name:?} should fully consume");

            // 2. End-to-end: "{name} counter on it" → CounterType::Keyword(kind),
            //    remainder beginning with " counter on it".
            let input = format!("{name} counter on it");
            let (rest, ct) = parse_counter_type_typed(&input)
                .unwrap_or_else(|_| panic!("parse_counter_type_typed failed for {name:?}"));
            assert_eq!(ct, CounterType::Keyword(*kind), "keyword name {name:?}");
            assert_eq!(rest, " counter on it", "keyword name {name:?}");
        }
    }

    #[test]
    fn test_keyword_counter_table_is_longest_match_first() {
        for pair in KEYWORD_COUNTERS.windows(2) {
            assert!(
                pair[0].0.len() >= pair[1].0.len(),
                "KEYWORD_COUNTERS must stay longest-match-first: {:?} before {:?}",
                pair[0].0,
                pair[1].0
            );
        }
    }

    /// Explicit readability checks for the two multi-word entries — these are
    /// the cases the previous `.find(whitespace)` slicing broke.
    #[test]
    fn test_parse_keyword_counter_name_multi_word() {
        let (rest, raw) = parse_keyword_counter_name("double strike").unwrap();
        assert_eq!(raw, "double strike");
        assert_eq!(rest, "");

        let (rest, raw) = parse_keyword_counter_name("first strike").unwrap();
        assert_eq!(raw, "first strike");
        assert_eq!(rest, "");

        // With trailing text the combinator must consume only the keyword name.
        let (rest, raw) = parse_keyword_counter_name("double strike counter on it").unwrap();
        assert_eq!(raw, "double strike");
        assert_eq!(rest, " counter on it");
    }

    /// CR 122.1b: end-to-end check matching the Avenging Huntbonder trigger
    /// effect's counter clause through `parse_counter_type_typed`.
    #[test]
    fn test_parse_counter_type_typed_double_strike_full_clause() {
        let (rest, ct) =
            parse_counter_type_typed("double strike counter on another target attacking creature")
                .unwrap();
        assert_eq!(ct, CounterType::Keyword(KeywordKind::DoubleStrike));
        assert_eq!(rest, " counter on another target attacking creature");
    }

    #[test]
    fn test_parse_pt_modifier_positive() {
        let (rest, (p, t)) = parse_pt_modifier("+2/+3 until").unwrap();
        assert_eq!(p, 2);
        assert_eq!(t, 3);
        assert_eq!(rest, " until");
    }

    #[test]
    fn test_parse_pt_modifier_negative() {
        let (rest, (p, t)) = parse_pt_modifier("-1/-1").unwrap();
        assert_eq!(p, -1);
        assert_eq!(t, -1);
        assert_eq!(rest, "");
    }

    #[test]
    fn test_parse_pt_modifier_mixed() {
        let (rest, (p, t)) = parse_pt_modifier("+3/-2").unwrap();
        assert_eq!(p, 3);
        assert_eq!(t, -2);
        assert_eq!(rest, "");
    }

    #[test]
    fn test_parse_pt_modifier_failure() {
        assert!(parse_pt_modifier("3/2").is_err());
    }

    #[test]
    fn test_parse_roman_numeral_range() {
        assert_eq!(parse_roman_numeral("I — ").unwrap(), (" — ", 1));
        assert_eq!(parse_roman_numeral("ii,").unwrap(), (",", 2));
        assert_eq!(parse_roman_numeral("III — ").unwrap(), (" — ", 3));
        assert_eq!(parse_roman_numeral("IV,").unwrap(), (",", 4));
        assert_eq!(parse_roman_numeral("V — ").unwrap(), (" — ", 5));
        assert_eq!(parse_roman_numeral("X — ").unwrap(), (" — ", 10));
        assert_eq!(parse_roman_numeral("XIV,").unwrap(), (",", 14));
        assert_eq!(parse_roman_numeral("XX").unwrap(), ("", 20));
    }

    #[test]
    fn test_parse_roman_numeral_failure() {
        assert!(parse_roman_numeral("ABC").is_err());
        assert!(parse_roman_numeral("").is_err());
    }

    #[test]
    fn test_parse_keyword_name_basic() {
        let (rest, kw) = parse_keyword_name("flying creature").unwrap();
        assert_eq!(kw, "flying");
        assert_eq!(rest, " creature");

        let (rest2, kw2) = parse_keyword_name("first strike, deathtouch").unwrap();
        assert_eq!(kw2, "first strike");
        assert_eq!(rest2, ", deathtouch");

        let (rest3, kw3) = parse_keyword_name("trample over planeswalkers").unwrap();
        assert_eq!(kw3, "trample over planeswalkers");
        assert_eq!(rest3, "");
    }

    #[test]
    fn test_parse_keyword_name_word_boundary() {
        // "flashback" should NOT match as "flash"
        assert!(parse_keyword_name("flashback").is_err());
        // "defender" at end of input → ok
        let (rest, kw) = parse_keyword_name("defender").unwrap();
        assert_eq!(kw, "defender");
        assert_eq!(rest, "");
    }

    #[test]
    fn test_parse_verb_basic() {
        let (rest, v) = parse_verb("destroy target").unwrap();
        assert_eq!(v, "destroy");
        assert_eq!(rest, " target");

        let (rest2, v2) = parse_verb("draws a card").unwrap();
        assert_eq!(v2, "draws");
        assert_eq!(rest2, " a card");

        let (rest3, v3) = parse_verb("exile it").unwrap();
        assert_eq!(v3, "exile");
        assert_eq!(rest3, " it");
    }

    #[test]
    fn test_parse_verb_word_boundary() {
        // "created" should NOT match "create" (word boundary)
        assert!(parse_verb("created").is_err());
        // "sacrifice" at end of input → ok
        let (rest, v) = parse_verb("sacrifice.").unwrap();
        assert_eq!(v, "sacrifice");
        assert_eq!(rest, ".");
    }

    #[test]
    fn test_parse_phrase_fragment() {
        let (rest, f) = parse_phrase_fragment("you may draw").unwrap();
        assert_eq!(f, "you may");
        assert_eq!(rest, " draw");

        let (rest2, f2) = parse_phrase_fragment("each opponent loses").unwrap();
        assert_eq!(f2, "each opponent");
        assert_eq!(rest2, " loses");
    }

    #[test]
    fn test_parse_alt_cost_keyword_name_to_kind() {
        let cases = [
            ("flashback ability", KeywordKind::Flashback),
            ("escape ability", KeywordKind::Escape),
            ("sneak abilities", KeywordKind::Sneak),
            ("blitz ability", KeywordKind::Blitz),
            ("warp ability", KeywordKind::Warp),
            ("mutate ability", KeywordKind::Mutate),
            ("bestow ability", KeywordKind::Bestow),
            ("harmonize ability", KeywordKind::Harmonize),
            ("madness", KeywordKind::Madness),
        ];
        for (input, expected) in cases {
            let (_, kind) = parse_alt_cost_keyword_name_to_kind(input).unwrap();
            assert_eq!(kind, expected, "input: {input:?}");
        }
        assert!(parse_alt_cost_keyword_name_to_kind("unknown").is_err());
    }

    /// CR 205.2a: every card-type word the enum models maps to its `CoreType`.
    #[test]
    fn test_parse_core_type_covers_cr_205_2a_words() {
        let cases = [
            ("artifact", CoreType::Artifact),
            ("battle", CoreType::Battle),
            ("conspiracy", CoreType::Conspiracy),
            ("creature", CoreType::Creature),
            ("dungeon", CoreType::Dungeon),
            ("enchantment", CoreType::Enchantment),
            ("instant", CoreType::Instant),
            ("kindred", CoreType::Kindred),
            ("tribal", CoreType::Tribal),
            ("land", CoreType::Land),
            ("phenomenon", CoreType::Phenomenon),
            ("plane", CoreType::Plane),
            ("scheme", CoreType::Scheme),
            ("sorcery", CoreType::Sorcery),
        ];
        for (input, expected) in cases {
            let (rest, parsed) = parse_core_type(input).unwrap();
            assert_eq!(parsed, expected, "input: {input:?}");
            assert!(rest.is_empty(), "input {input:?} left remainder {rest:?}");
        }
        assert!(parse_core_type("goblin").is_err());
    }

    /// "planeswalker" shares a prefix with "plane"; `alt` commits to its first
    /// success, so the longer word must win or the remainder is corrupted.
    #[test]
    fn test_parse_core_type_prefers_planeswalker_over_plane() {
        let (rest, parsed) = parse_core_type("planeswalker").unwrap();
        assert_eq!(parsed, CoreType::Planeswalker);
        assert!(rest.is_empty(), "planeswalker left remainder {rest:?}");
    }

    /// CR 205.2a + CR 205.2b: a printed disjunction carries every leg.
    #[test]
    fn test_parse_core_type_disjunction_carries_every_leg() {
        let cases: [(&str, Vec<CoreType>); 4] = [
            ("sorcery", vec![CoreType::Sorcery]),
            (
                "instant or sorcery",
                vec![CoreType::Instant, CoreType::Sorcery],
            ),
            (
                "artifact, creature, or enchantment",
                vec![
                    CoreType::Artifact,
                    CoreType::Creature,
                    CoreType::Enchantment,
                ],
            ),
            (
                "artifact, creature, enchantment, or land",
                vec![
                    CoreType::Artifact,
                    CoreType::Creature,
                    CoreType::Enchantment,
                    CoreType::Land,
                ],
            ),
        ];
        for (input, expected) in cases {
            let (rest, parsed) = parse_core_type_disjunction(input).unwrap();
            assert_eq!(parsed, expected, "input: {input:?}");
            assert!(rest.is_empty(), "input {input:?} left remainder {rest:?}");
        }
    }

    /// A bare comma is NOT an `or` boundary. Without a printed "or" the phrase is
    /// an enumerated/conjunctive type stack, and lowering it to a set that
    /// consumers evaluate with `any` would widen a both-types gate into an
    /// either-type gate. Only the leading type is yielded, and the comma tail is
    /// left unconsumed so a full-consumption caller rejects the phrase outright.
    #[test]
    fn test_parse_core_type_disjunction_rejects_bare_comma_list() {
        for input in ["land, instant", "artifact, creature", "land, instant, land"] {
            let (rest, parsed) = parse_core_type_disjunction(input).unwrap();
            assert_eq!(
                parsed.len(),
                1,
                "input {input:?} must not yield a multi-leg disjunction, got {parsed:?}"
            );
            assert!(
                !rest.is_empty(),
                "input {input:?} must leave its comma tail unconsumed"
            );
            // The guard that actually protects callers: full consumption fails,
            // so such a phrase can never reach a multi-type `RevealedHasCardType`.
            assert!(
                all_consuming(parse_core_type_disjunction)
                    .parse(input)
                    .is_err(),
                "input {input:?} must be rejected under all_consuming"
            );
        }
    }

    /// A printed "and" between card types is a conjunction naming one object
    /// with BOTH types, not the `any`-match set this combinator builds — it must
    /// not be swallowed as a disjunction separator.
    #[test]
    fn test_parse_core_type_disjunction_rejects_and_conjunction() {
        let (rest, parsed) = parse_core_type_disjunction("artifact and creature").unwrap();
        assert_eq!(parsed, vec![CoreType::Artifact]);
        assert_eq!(rest, " and creature");
    }

    /// A trailing non-type clause must not be consumed: the comma-leg probe has
    /// to rewind to the leading type rather than failing the whole parse.
    #[test]
    fn test_parse_core_type_disjunction_backtracks_over_trailing_clause() {
        let (rest, parsed) = parse_core_type_disjunction("instant, then draw a card").unwrap();
        assert_eq!(parsed, vec![CoreType::Instant]);
        assert_eq!(rest, ", then draw a card");
    }

    /// CR 107.7: a signed loyalty symbol yields the signed delta, with every printed
    /// minus glyph (U+2212, U+2013 and the ASCII hyphen) and any digit count.
    #[test]
    fn loyalty_symbol_delta_reads_the_sign_and_the_count() {
        for (input, expected) in [
            ("[+2]", 2),
            ("[+1]", 1),
            ("[+10]", 10),
            ("[\u{2212}1]", -1),
            ("[\u{2212}2]", -2),
            ("[\u{2013}1]", -1),
            ("[-1]", -1),
            ("[-12]", -12),
        ] {
            assert_eq!(
                parse_loyalty_symbol_delta(input),
                Ok(("", expected)),
                "{input:?}"
            );
        }
    }

    /// The combinator leaves its tail: the clause the symbol opens is the caller's.
    #[test]
    fn loyalty_symbol_delta_leaves_the_tail() {
        assert_eq!(
            parse_loyalty_symbol_delta("[\u{2212}2]. then"),
            Ok((". then", -2)),
        );
        assert_eq!(
            parse_loyalty_symbol_delta("[+1], and you may"),
            Ok((", and you may", 1)),
        );
    }

    /// The or-closed list grammar reads an Oxford-comma list closed by "or",
    /// and rolls an unclosed comma run back to its first leg, leaving the
    /// comma for the caller.
    #[test]
    fn or_closed_list_rolls_back_unclosed_comma_run() {
        let mut list = parse_or_closed_list(parse_number);
        assert_eq!(list("1, 2, or 3"), Ok(("", vec![1, 2, 3])));
        assert_eq!(list("1 or 2 tokens"), Ok((" tokens", vec![1, 2])));
        assert_eq!(list("1, 2, 3 tokens"), Ok((", 2, 3 tokens", vec![1])));
        assert_eq!(
            list("1, 2, or 3, 4 tokens"),
            Ok((", 4 tokens", vec![1, 2, 3]))
        );
        assert!(list("tokens").is_err());
    }

    /// An "and/or" leg closes the list the same way an "or" leg does, with or
    /// without the Oxford comma.
    #[test]
    fn or_closed_list_closes_on_and_or() {
        let mut list = parse_or_closed_list(parse_number);
        assert_eq!(list("1, 2, and/or 3"), Ok(("", vec![1, 2, 3])));
        assert_eq!(list("1 and/or 2 tokens"), Ok((" tokens", vec![1, 2])));
    }

    /// Everything that is not a signed nonzero digit count stays declined: `[0]`
    /// puts zero counters and no printed effect uses it, `[+X]` / `[−X]` are the
    /// announced-X forms of a cost, an unsigned count and a number word are not the
    /// symbol, and the brackets are required. The positive reach-guard is the first
    /// assertion: the combinator accepts a well-formed symbol.
    #[test]
    fn loyalty_symbol_delta_declines_everything_else() {
        assert!(parse_loyalty_symbol_delta("[+3]").is_ok(), "reach-guard");
        for input in [
            "[0]",
            "[+0]",
            "[\u{2212}0]",
            "[+X]",
            "[\u{2212}X]",
            "[1]",
            "[+two]",
            "[+]",
            "[]",
            "+2",
            "+2]",
            "[+2",
            " [+2]",
            "[ +2]",
            "[+2 ]",
            "[+-2]",
            "[++2]",
            "[+99999999999]",
        ] {
            assert!(
                parse_loyalty_symbol_delta(input).is_err(),
                "{input:?} must be declined"
            );
        }
    }

    /// The shared possessive-mark axis is longest-first and its strict
    /// singular/plural views never cross-match.
    #[test]
    fn possessive_mark_views_are_strict_and_longest_first() {
        fn assert_derives<T: Copy + Clone + std::fmt::Debug + PartialEq + Eq>() {}
        assert_derives::<PossessiveMark>();

        // Longest-first combined view: `'s`/`’s` is never short-matched by the
        // bare apostrophe arm.
        assert_eq!(
            parse_possessive_mark("'s"),
            Ok(("", PossessiveMark::Singular))
        );
        assert_eq!(
            parse_possessive_mark("\u{2019}s"),
            Ok(("", PossessiveMark::Singular))
        );
        assert_eq!(
            parse_possessive_mark("' control"),
            Ok((" control", PossessiveMark::Plural))
        );
        assert_eq!(
            parse_possessive_mark("\u{2019} rest"),
            Ok((" rest", PossessiveMark::Plural))
        );

        // Strict singular view accepts `'s` / `’s` only.
        assert_eq!(
            parse_singular_possessive_mark("'s tail"),
            Ok((" tail", PossessiveMark::Singular))
        );
        assert_eq!(
            parse_singular_possessive_mark("\u{2019}s tail"),
            Ok((" tail", PossessiveMark::Singular))
        );
        assert!(parse_singular_possessive_mark("' tail").is_err());
        assert!(parse_singular_possessive_mark("\u{2019} tail").is_err());

        // Strict plural view accepts a bare apostrophe at eof or before space,
        // and rejects `'s` / `’s` through its `not(tag("s"))` lookahead.
        assert_eq!(
            parse_plural_possessive_mark("'"),
            Ok(("", PossessiveMark::Plural))
        );
        assert_eq!(
            parse_plural_possessive_mark("\u{2019}"),
            Ok(("", PossessiveMark::Plural))
        );
        assert_eq!(
            parse_plural_possessive_mark("' control"),
            Ok((" control", PossessiveMark::Plural))
        );
        assert_eq!(
            parse_plural_possessive_mark("\u{2019} rest"),
            Ok((" rest", PossessiveMark::Plural))
        );
        assert!(parse_plural_possessive_mark("'s").is_err());
        assert!(parse_plural_possessive_mark("\u{2019}s").is_err());
        assert!(parse_plural_possessive_mark("'s control").is_err());
        assert!(parse_plural_possessive_mark("\u{2019}s control").is_err());

        let mark = parse_singular_possessive_mark("'s")
            .expect("reach guard: singular mark parses")
            .1;
        let copied = mark;
        assert_eq!(copied, mark);
        assert_eq!(format!("{mark:?}"), "Singular");
    }
}
