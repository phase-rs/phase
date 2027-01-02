use nom::Parser;
use std::{collections::BTreeSet, ops::Range};

use super::oracle_ir::context::{ParseContext, PlayerAntecedents};
use super::oracle_nom::bridge::nom_on_lower;
use super::oracle_nom::error::OracleResult;
use super::oracle_nom::error::{oracle_err, OracleError};
use super::oracle_nom::primitives as nom_primitives;
use super::oracle_nom::quantity as nom_quantity;
use super::oracle_quantity::{parse_cda_quantity, parse_cda_quantity_with_context};
use crate::types::ability::{
    Comparator, ControllerRef, FilterProp, ObjectScope, PlayerFilter, QuantityExpr, QuantityRef,
    RoundingMode, TargetFilter,
};
use crate::types::card_type::{
    fixed_noncreature_subtypes, noncreature_subtype_set, CoreType, SubtypeSet,
};
use crate::types::mana::{ManaColor, ManaCost};
use nom::branch::alt;
use nom::bytes::complete::{tag, tag_no_case, take_till, take_until};
use nom::character::complete::{alpha1, anychar, char, line_ending, none_of, satisfy, space1};
use nom::combinator::{all_consuming, eof, map_res, not, opt, peek, recognize, value, verify};
use nom::multi::many_till;
use nom::sequence::{preceded, terminated};

use super::oracle_effect::token::parse_complete_token_keyword_list;
use crate::types::text_grammar::oracle_subtypes;
pub use crate::types::text_grammar::parse_creature_subtype;
pub use crate::types::text_grammar::{parse_subtype, OUTLAW_SUBTYPES};

/// CR 108.3 + CR 102.3: "you don't own" — owned by anyone other than the
/// named player, teammates included, which is not the same set as "an
/// opponent owns" in a team game.
pub(super) fn not_owned_by(controller: ControllerRef) -> FilterProp {
    FilterProp::Not {
        prop: Box::new(FilterProp::Owned { controller }),
    }
}

/// CR 109.5 + CR 102.2 + CR 102.3: "you don't control" — controlled by anyone
/// other than the ability's controller, teammates included, which is not the
/// same set as "an opponent controls" in a team game.
pub(super) fn not_controlled_by() -> FilterProp {
    FilterProp::Not {
        prop: Box::new(FilterProp::ControllerMatches {
            player: Box::new(PlayerFilter::Controller),
        }),
    }
}

/// A borrowed pair of `(original, lowercase)` slices kept in lockstep.
///
/// Eliminates redundant `to_lowercase()` allocations by lowercasing once at the
/// entry point and threading both slices through the parser call chain. All
/// case-insensitive matching operates on `lower`; original-case text is preserved
/// for data construction (e.g. card names, display strings).
#[derive(Debug, Clone, Copy)]
pub struct TextPair<'a> {
    pub original: &'a str,
    pub lower: &'a str,
}

impl<'a> TextPair<'a> {
    pub fn new(original: &'a str, lower: &'a str) -> Self {
        debug_assert_eq!(
            original.len(),
            lower.len(),
            "TextPair: original and lower must have equal byte length"
        );
        debug_assert_eq!(
            original.to_lowercase(),
            lower,
            "TextPair: lower must be the lowercase of original"
        );
        Self { original, lower }
    }

    /// Strip a prefix from the lowered text, advancing both slices in lockstep.
    pub fn strip_prefix(&self, prefix: &str) -> Option<Self> {
        self.lower.strip_prefix(prefix).map(|rest| {
            let consumed = self.lower.len() - rest.len();
            Self {
                original: &self.original[consumed..],
                lower: rest,
            }
        })
    }

    /// Strip a suffix from the lowered text, trimming both slices in lockstep.
    pub fn strip_suffix(&self, suffix: &str) -> Option<Self> {
        self.lower.strip_suffix(suffix).map(|rest| {
            let len = rest.len();
            Self {
                original: &self.original[..len],
                lower: rest,
            }
        })
    }

    pub fn trim_start(&self) -> Self {
        let trimmed = self.lower.trim_start();
        let consumed = self.lower.len() - trimmed.len();
        Self {
            original: &self.original[consumed..],
            lower: trimmed,
        }
    }

    pub fn trim_end(&self) -> Self {
        let trimmed = self.lower.trim_end();
        let len = trimmed.len();
        Self {
            original: &self.original[..len],
            lower: trimmed,
        }
    }

    pub fn trim_end_matches(&self, pat: char) -> Self {
        let trimmed = self.lower.trim_end_matches(pat);
        let len = trimmed.len();
        Self {
            original: &self.original[..len],
            lower: trimmed,
        }
    }

    pub fn starts_with(&self, prefix: &str) -> bool {
        self.lower.starts_with(prefix)
    }

    pub fn ends_with(&self, suffix: &str) -> bool {
        self.lower.ends_with(suffix)
    }

    pub fn contains(&self, needle: &str) -> bool {
        self.lower.contains(needle)
    }

    pub fn is_empty(&self) -> bool {
        self.lower.is_empty()
    }

    pub fn len(&self) -> usize {
        self.lower.len()
    }

    pub fn find(&self, needle: &str) -> Option<usize> {
        self.lower.find(needle)
    }

    pub fn rfind(&self, needle: &str) -> Option<usize> {
        self.lower.rfind(needle)
    }

    /// Split at a byte position, producing two `TextPair` halves.
    ///
    /// `pos` MUST come from this TextPair's own methods (`find`, `strip_prefix`
    /// remainder len, etc.) to guarantee it falls on valid character boundaries.
    pub fn split_at(&self, pos: usize) -> (Self, Self) {
        debug_assert!(
            self.original.is_char_boundary(pos),
            "TextPair::split_at: pos must be a char boundary"
        );
        (
            Self {
                original: &self.original[..pos],
                lower: &self.lower[..pos],
            },
            Self {
                original: &self.original[pos..],
                lower: &self.lower[pos..],
            },
        )
    }

    /// Take a sub-range by byte positions `[start..end]`.
    pub fn slice(&self, start: usize, end: usize) -> Self {
        debug_assert!(self.original.is_char_boundary(start));
        debug_assert!(self.original.is_char_boundary(end));
        Self {
            original: &self.original[start..end],
            lower: &self.lower[start..end],
        }
    }

    /// Map a lowercase remainder slice back to its original-case counterpart.
    ///
    /// `lower_rest` must be a suffix of `self.lower` (typically a nom remainder
    /// from a lowercase-only parse, e.g. `parse_perpetual_self_subject`'s
    /// return). Walks original-case chars and sums each char's lowercase byte
    /// length until the consumed prefix is accounted for, so the boundary stays
    /// correct even when Unicode lowercasing changed byte length (e.g. U+0130
    /// `İ`, 2 bytes, lowercases to 3-byte `i̇`) — the case the naive
    /// `original[lower.len() - rest.len()..]` slice gets wrong.
    ///
    /// Returns `None` when `lower_rest` is not a suffix of `self.lower`, or
    /// when the boundary falls mid-expansion of a single original char (no
    /// original boundary corresponds) — callers fail the arm closed.
    pub fn original_remainder(&self, lower_rest: &str) -> Option<&'a str> {
        let lower_start = self.lower.as_ptr() as usize;
        let rest_start = lower_rest.as_ptr() as usize;
        let lower_end = lower_start + self.lower.len();
        if rest_start < lower_start || rest_start + lower_rest.len() != lower_end {
            return None;
        }
        let consumed_lower = rest_start - lower_start;
        let mut accounted = 0;
        for (idx, c) in self.original.char_indices() {
            if accounted == consumed_lower {
                return Some(&self.original[idx..]);
            }
            accounted += c.to_lowercase().map(|lc| lc.len_utf8()).sum::<usize>();
            if accounted > consumed_lower {
                // The lower-side boundary splits one original char's
                // lowercased expansion — no original boundary corresponds.
                return None;
            }
        }
        (accounted == consumed_lower).then_some(&self.original[self.original.len()..])
    }

    /// Find `needle` in the lowered text and return both slices advanced past it.
    ///
    /// Equivalent to `self.find(needle)` + `self.split_at(pos + needle.len()).1`
    /// but expressed as a single operation.
    pub fn strip_after(&self, needle: &str) -> Option<Self> {
        self.lower.find(needle).map(|pos| {
            let after = pos + needle.len();
            Self {
                original: &self.original[after..],
                lower: &self.lower[after..],
            }
        })
    }

    /// Find first `needle` in lowered text, return `(before, after)` excluding needle.
    pub fn split_around(&self, needle: &str) -> Option<(Self, Self)> {
        self.lower.find(needle).map(|pos| {
            let after = pos + needle.len();
            (
                Self {
                    original: &self.original[..pos],
                    lower: &self.lower[..pos],
                },
                Self {
                    original: &self.original[after..],
                    lower: &self.lower[after..],
                },
            )
        })
    }

    /// CR 604.1: split around `sep` only when the split point sits OUTSIDE a
    /// quoted granted ability. An ability written in quotation marks is a
    /// separate static whose own gate belongs to IT, not to the clause granting
    /// it (Ancestral Katana: `gets +2/+2 and has "This creature has first strike
    /// as long as it's attacking."` — the `as long as` gates the granted first
    /// strike, not the +2/+2). A body with an EVEN number of double quotes ends
    /// outside any "…", so the split point is safe; an odd count means the
    /// separator was found inside a quoted region and the split must be refused.
    ///
    /// INHERITS [`Self::split_around`]'s FIRST-OCCURRENCE semantics: an
    /// odd-quote body refuses the split outright rather than scanning on to a
    /// later separator that may lie outside the quotes
    /// (`has "X as long as Y" as long as Z`). No corpus line has that shape
    /// today. Measured over the distinct oracle lines in MTGJSON AtomicCards:
    /// 7 lines have an odd-quote FIRST `" as long as "` and 24 have an odd-quote
    /// first `" unless "`, and for BOTH separators ZERO of those lines carry a
    /// LATER outside-quotes occurrence — which is the claim that actually
    /// matters, since it is what makes the first-occurrence refusal lossless.
    /// Both incumbent guards already
    /// behave this way, so this is a documented property rather than a
    /// deviation.
    ///
    /// SINGLE AUTHORITY for that rule. Callers must not re-derive the quote
    /// count.
    pub(crate) fn split_around_outside_quotes(&self, sep: &str) -> Option<(Self, Self)> {
        self.split_around(sep)
            .filter(|(body, _)| body.original.chars().filter(|&c| c == '"').count() % 2 == 0)
    }

    /// Find last `needle` in lowered text, return `(before, after)` excluding needle.
    pub fn rsplit_around(&self, needle: &str) -> Option<(Self, Self)> {
        self.lower.rfind(needle).map(|pos| {
            let after = pos + needle.len();
            (
                Self {
                    original: &self.original[..pos],
                    lower: &self.lower[..pos],
                },
                Self {
                    original: &self.original[after..],
                    lower: &self.lower[after..],
                },
            )
        })
    }
}

/// Find `needle` in `text` and return everything after it, or `None`.
///
/// Combines `text.find(needle)` + `&text[pos + needle.len()..]` into one call.
pub fn strip_after<'a>(text: &'a str, needle: &str) -> Option<&'a str> {
    text.find(needle).map(|pos| &text[pos + needle.len()..])
}

/// Find `needle` in `text` and return `(before, after)` excluding needle, or `None`.
pub fn split_around<'a>(text: &'a str, needle: &str) -> Option<(&'a str, &'a str)> {
    text.find(needle)
        .map(|pos| (&text[..pos], &text[pos + needle.len()..]))
}

/// The choice clause's own sentence: everything up to the first `.`.
///
/// Shared by the as-enters classifier retry and the replacement builder's
/// fallback so both derive the SAME object phrase from a two-sentence line —
/// naming it twice is the drift that rejects Haktos's full line in one layer
/// while the other accepts it. Nom `take_till`, not `split_once`: parser
/// dispatch goes through combinators from the first line. Returns the whole
/// input when it carries no `.`; callers trim.
pub fn first_sentence(text: &str) -> &str {
    take_till::<_, _, OracleError<'_>>(|c| c == '.')
        .parse(text)
        .map_or(text, |(_, head)| head)
}

/// Split a modeled static sentence from a following "The same is true for ..."
/// continuation, returning `(modeled_sentence, continuation_sentence)`.
pub(crate) fn split_same_is_true_static_tail<'a, F>(
    text: &'a str,
    lower: &str,
    mut parse_modeled_sentence: F,
) -> Option<(&'a str, &'a str)>
where
    F: for<'i> FnMut(&'i str) -> OracleResult<'i, ()>,
{
    let ((modeled_len, tail_start), _) = nom_on_lower(text, lower, |input| {
        let total_len = input.len();
        let (input, _) = parse_modeled_sentence(input)?;
        let modeled_len = total_len - input.len();
        let (input, _) = space1.parse(input)?;
        let tail_start = total_len - input.len();
        let (input, _) = tag("the same is true for ").parse(input)?;
        let (input, _) = take_until::<_, _, OracleError<'_>>(".").parse(input)?;
        let (input, _) = opt(tag(".")).parse(input)?;
        let (input, _) = eof.parse(input)?;
        Ok((input, (modeled_len, tail_start)))
    })?;

    Some((&text[..modeled_len], text[tail_start..].trim()))
}

/// Strip reminder text (parenthesized) from a line.
pub fn strip_reminder_text(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let mut depth = 0u32;
    for ch in text.chars() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth = depth.saturating_sub(1);
            }
            _ if depth == 0 => result.push(ch),
            _ => {}
        }
    }
    result.trim().to_string()
}

/// CR 207.2a: reminder text has no rules meaning. Mask only balanced spans
/// crossing lines; preserve byte offsets and physical lines for source anchors.
/// Single-line reminders remain available to specialized semantic readers.
pub(crate) fn mask_multiline_reminder_text(text: &str) -> String {
    let mut view = text.as_bytes().to_vec();
    let mut depth = 0usize;
    let mut start = 0;
    let mut crosses_line = false;
    for (index, byte) in text.bytes().enumerate() {
        match byte {
            b'(' => {
                if depth == 0 {
                    start = index;
                    crosses_line = false;
                }
                depth += 1;
            }
            b'\n' if depth > 0 => crosses_line = true,
            b')' if depth > 0 => {
                depth -= 1;
                if depth == 0 && crosses_line {
                    for masked in &mut view[start..=index] {
                        if *masked != b'\n' && *masked != b'\r' {
                            *masked = b' ';
                        }
                    }
                }
            }
            _ => {}
        }
    }
    String::from_utf8(view).expect("only complete parenthetical spans are blanked")
}

/// CR 702.148a: How a square-bracketed span in a cleave spell's rules text is
/// rendered for a given casting mode.
///
/// Cleave's two text variants share the same Oracle text, distinguished only by
/// the square brackets that mark the cleave-removable span:
///   * The **base** (printed-cost) text keeps every bracketed clause but drops
///     the bracket characters themselves (`KeepContent`).
///   * The **cleave-cost** text removes every bracketed span in its entirety
///     (`RemoveSpan`), per CR 702.148a "removing all text found within square
///     brackets."
///
/// Modeled as a typed enum (not a `bool`) so the bracket transform is
/// self-documenting at every call site and extensible if a future frame
/// mechanic needs a third bracket disposition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BracketMode {
    /// Keep the text inside each `[...]`, dropping only the bracket characters.
    KeepContent,
    /// Drop each `[...]` span (brackets and inner text) entirely.
    RemoveSpan,
}

/// CR 702.148a: Apply a `BracketMode` to a cleave spell's rules text.
///
/// Mirrors `strip_reminder_text`'s single-pass char filter, but operates on
/// square brackets and handles multiple/comma-separated spans (e.g. Dig Up's
/// `[basic land]` ... `[reveal it,]`). After removal, collapses any double
/// spaces and orphan ", " punctuation left by a removed span so the resulting
/// sentence parses cleanly.
///
/// MUST only be applied to faces carrying `Keyword::Cleave(_)` — 362
/// planeswalkers use `[+N]`/`[−N]`/`[0]` loyalty brackets that an unconditional
/// strip would corrupt. The cleave keyword gate at the single call site
/// provides this guarantee.
pub fn apply_bracket_mode(text: &str, mode: BracketMode) -> String {
    let mut result = String::with_capacity(text.len());
    let mut depth = 0u32;
    for ch in text.chars() {
        match ch {
            '[' => depth += 1,
            ']' => {
                depth = depth.saturating_sub(1);
            }
            // RemoveSpan drops everything between the brackets; KeepContent
            // keeps inner characters but never the bracket characters themselves.
            _ if depth == 0 => result.push(ch),
            _ if mode == BracketMode::KeepContent => result.push(ch),
            _ => {}
        }
    }
    normalize_bracket_removal_whitespace(&result)
}

/// Collapse the whitespace/punctuation artifacts left after a `RemoveSpan`
/// bracket strip (e.g. "discard a card[, then ...]." → "discard a card."):
/// double spaces, a space before a comma/period, and a leading orphan comma.
fn normalize_bracket_removal_whitespace(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let mut prev_space = false;
    for ch in text.chars() {
        if ch == ' ' {
            if prev_space {
                continue;
            }
            prev_space = true;
            result.push(ch);
        } else {
            // Drop a space immediately preceding a comma or period.
            if matches!(ch, ',' | '.') && result.ends_with(' ') {
                result.pop();
            }
            prev_space = false;
            result.push(ch);
        }
    }
    result.trim().to_string()
}

/// Replace "~" and "CARDNAME" with the actual card name, then lowercase for matching.
pub fn self_ref(text: &str, card_name: &str) -> String {
    text.replace('~', card_name).replace("CARDNAME", card_name)
}

/// Parse an English number word or digit at the start of text.
/// Returns (value, remaining_text) or None.
pub fn parse_number(text: &str) -> Option<(u32, &str)> {
    let text = text.trim_start();

    // Delegate digit and English-word parsing to nom combinator.
    // The nom combinator expects lowercase input for English words, so we lowercase
    // first, attempt the parse, then compute the remainder from the original text.
    let lower = text.to_lowercase();
    if let Ok((rest_lower, n)) = nom_primitives::parse_number.parse(&lower) {
        let consumed = lower.len() - rest_lower.len();
        let rest = &text[consumed..];
        // "a" and "an" must be followed by space or end (nom tag doesn't enforce this).
        // Only apply this guard for English words, not digits — check that the matched
        // text starts with a letter to distinguish "a"/"an" from "1"/"2".
        let matched_english = text[..consumed]
            .chars()
            .next()
            .is_some_and(|c| c.is_alphabetic());
        if matched_english
            && consumed <= 2
            && !rest.starts_with(|c: char| c.is_whitespace())
            && !rest.is_empty()
        {
            // Fall through to X check below
        } else {
            return Some((n, rest.trim_start()));
        }
    }

    // "X" → 0 for callers that genuinely want numeric-only (P/T, costs, counters).
    // For effect quantities, use `parse_count_expr` which returns Variable("X") instead.
    if let Some(rest) = lower.strip_prefix('x') {
        let rest_orig = &text[1..];
        if rest.is_empty() || rest.starts_with(|c: char| c.is_whitespace()) {
            return Some((0, rest_orig.trim_start()));
        }
    }
    None
}

/// Parse a count expression that may be a fractional form ("half X, rounded …"),
/// a variable ("X"), or a fixed number.
///
/// Dispatch order:
/// 1. **Fractional** — delegates to [`super::oracle_nom::quantity::parse_fraction_rounded`]
///    which composes over existing `QuantityRef` variants (CR 107.1a). The inner
///    expression is any ref the nom quantity parser can recognize, including
///    possessive forms ("their library", "its power", "his or her life").
/// 2. **Variable X** (CR 107.3a) — when the source has an `{X}` cost, all X in
///    text takes that announced value.
/// 3. **Literal** — a number word or digit.
///
/// Use this instead of `parse_number` at call sites that represent effect
/// quantities (draw count, life amount, damage, mill count, scry count, etc.).
///
/// An unresolved player in a recognized definition is a committed error.
pub fn parse_count_expr(
    text: &str,
) -> Result<Option<(QuantityExpr, &str)>, nom_quantity::InvalidWhereXPlayerPopulation> {
    let parsed = parse_count_expr_prefix(text, AdjacentWhereX::Bind)?;
    if let Some((count, rest)) = &parsed {
        if !rest.is_empty()
            && count
                .any_ref(&mut |qty| matches!(qty, QuantityRef::Variable { name } if name == "X"))
        {
            let lower = rest.to_lowercase();
            if let Some(description) = strip_where_x_is_clause(&lower) {
                if let Some(binding) = nom_quantity::bind_where_x_player_quantity(
                    description,
                    &super::oracle_ir::context::PlayerAntecedents::default(),
                ) {
                    binding?;
                }
            }
        }
    }
    Ok(parsed)
}

/// What the count grammar does with a definition right after X ("X, where X is its power").
#[derive(Clone, Copy)]
enum AdjacentWhereX {
    /// Bind it here. There is no context, so "its" is the source.
    Bind,
    /// Leave it in the remainder for the count slot, which knows what "it" is (CR 608.2k).
    Leave,
}

fn parse_count_expr_prefix(
    text: &str,
    adjacent: AdjacentWhereX,
) -> Result<Option<(QuantityExpr, &str)>, nom_quantity::InvalidWhereXPlayerPopulation> {
    let text = text.trim_start();
    let lower = text.to_lowercase();
    // CR 107.1a: "half X, rounded up/down" — delegate to the nom combinator so
    // mill/draw/damage/life-loss/etc. all pick up fractional support uniformly.
    // The combinator works on lowercase; `nom_on_lower` maps the consumed length
    // back to the original-case text so callers receive the correctly-cased
    // remainder. No explicit starts_with check — the combinator's `tag("half ")`
    // is the dispatch, and `nom_on_lower` returns None cleanly on mismatch.
    if let Some((expr, rest)) = super::oracle_nom::bridge::nom_on_lower(
        text,
        &lower,
        super::oracle_nom::quantity::parse_fraction_rounded,
    ) {
        // Trim leading whitespace on the remainder to match the rest of
        // `parse_count_expr`'s output shape — all the other branches return
        // `rest.trim_start()`.
        return Ok(Some((expr, rest.trim_start())));
    }

    // Multiplicative count prefixes. Mirrors the `parse_cda_quantity` branch
    // but applies inside effect-count positions (put-counter count, draw count,
    // mill count, etc.) so every quantity-taking verb picks it up uniformly. The
    // inner count recurses through this function, so any supported number word or
    // digit composes through the same types.
    if let Some((factor, rest)) = nom_on_lower(text, &lower, parse_count_multiplier) {
        if let Some((inner, after)) = parse_count_expr_prefix(rest, adjacent)? {
            return Ok(Some((
                QuantityExpr::Multiply {
                    factor,
                    inner: Box::new(inner),
                },
                after,
            )));
        }
    }
    // CR 107.1b: "equal to <quantity expr>" — delegate to the shared
    // `parse_cda_quantity` grammar so composed forms (twice/half/offset/sum/
    // difference/max/aggregate) parse in count positions, not just bare refs.
    if let Some(((), rest_lower)) = super::oracle_nom::bridge::nom_on_lower(text, &lower, |i| {
        nom::combinator::value(
            (),
            nom::bytes::complete::tag::<_, _, OracleError<'_>>("equal to "),
        )
        .parse(i)
    }) {
        let trimmed = rest_lower.trim_end_matches('.').trim_end();
        if let Some(expr) = parse_cda_quantity(trimmed) {
            return Ok(Some((expr, "")));
        }
    }

    // CR 608.2c: "that many" / "that much" / "that number of" — an
    // anaphoric back-reference to the previous effect's count (read the whole
    // text and apply the rules of English). Resolves to `EventContextAmount`
    // (which falls back to `state.last_effect_count` for chained sub-ability
    // continuations); a governing gate that measured the antecedent later
    // rebinds the placeholder to its own `QuantityRef`. Composes with the
    // "twice"/"three times" multipliers
    // above so "twice that many cards" parses as Multiply{2, EventContextAmount}.
    if let Some(((), rest)) = super::oracle_nom::bridge::nom_on_lower(text, &lower, |i| {
        nom::combinator::value(
            (),
            nom::branch::alt((
                nom::bytes::complete::tag::<_, _, OracleError<'_>>("that many"),
                nom::bytes::complete::tag("that much"),
                nom::bytes::complete::tag("that number of"),
            )),
        )
        .parse(i)
    }) {
        return Ok(Some((
            QuantityExpr::Ref {
                qty: QuantityRef::EventContextAmount,
            },
            rest.trim_start(),
        )));
    }

    // CR 121.1: "another" — implicit count of 1 in chained-effect contexts
    // ("draw another card", "create another token"). Distinct from "a/an"
    // which `parse_number` explicitly excludes to avoid the "a"-prefix
    // false match on "another".
    if let Some(((), rest)) = super::oracle_nom::bridge::nom_on_lower(text, &lower, |i| {
        nom::combinator::value(
            (),
            nom::bytes::complete::tag::<_, _, OracleError<'_>>("another "),
        )
        .parse(i)
    }) {
        return Ok(Some((QuantityExpr::Fixed { value: 1 }, rest.trim_start())));
    }

    // CR 107.3a: "X" in Oracle text represents a variable determined at cast time.
    // Accept X followed by whitespace, comma, period, or end-of-string — all valid
    // Oracle text boundaries (e.g., "X cards", "X, rounded up", "X.").
    if let Some(rest_lower) = lower.strip_prefix('x') {
        let rest = &text[1..];
        if rest_lower.is_empty() || rest_lower.starts_with(|c: char| !c.is_alphanumeric()) {
            // CR 107.3a + CR 701.47a: "X, where X is <description>" binds the
            // variable to a defined quantity (e.g. amass's "where X is that
            // spell's mana value") rather than a paid cost. Without this, X
            // falls through to a bare `Variable` ref that always resolves to 0
            // outside an actually-paid-X cost — a silent no-op (issue #720).
            let definition = match adjacent {
                AdjacentWhereX::Bind => strip_where_x_is_clause(rest_lower),
                AdjacentWhereX::Leave => None,
            };
            if let Some(description) = definition {
                let binding = super::oracle_effect::lower::WhereXBinding::bare(Some(description));
                let resolved = match binding.resolve_player_quantity(description) {
                    Some(bound) => Some(bound?),
                    None => parse_cda_quantity(description),
                };
                if let Some(expr) = resolved {
                    return Ok(Some((expr, "")));
                }
            }
            // CR 107.1b + CR 107.3a: variable-first "X plus/minus <literal int N>"
            // — the dual of the integer-first "N plus/minus <inner>" arm below.
            // After the bare `X` ref, a "plus "/"minus " connective followed by a
            // LITERAL integer (via `parse_number`) yields `Offset { inner: X,
            // offset: +/-N }`, the offset stored directly (no `Multiply` wrapper).
            // Flame Discharge / Light Up the Night: "deals X plus N damage". The
            // integer restriction is deliberate — a dynamic operand ("X plus the
            // number of …") must NOT be swallowed: `parse_number` fails there, so we
            // fall through to the bare `X` ref with the connective left on the
            // remainder (see `parse_count_expr_x_plus_dynamic_stays_bare_x`).
            let after_x = rest.trim_start();
            if let Ok((after_op, sign)) = nom::branch::alt((
                nom::combinator::value(
                    1i32,
                    nom::bytes::complete::tag::<_, _, OracleError<'_>>("plus "),
                ),
                nom::combinator::value(-1i32, nom::bytes::complete::tag("minus ")),
            ))
            .parse(after_x)
            {
                // CR 107.1b + CR 107.3a: exclude a standalone `X` operand from the
                // literal-integer offset. `parse_number` maps a bare "X" -> 0 (its
                // numeric-only contract), so without this guard "X plus X" / "X minus X"
                // would be wrongly consumed as `Offset { X, +/-0 }` instead of leaving the
                // "plus X"/"minus X" connective on the remainder for the outer grammar.
                // Peek — via the `nom_on_lower` bridge, so the check is case-insensitive —
                // that `after_op` is NOT the `x` token as a standalone word (x followed by
                // whitespace or end-of-input); `not` then succeeds only for a genuine
                // literal-number operand. Regressions: parse_count_expr_x_plus_x_not_offset
                // / parse_count_expr_x_minus_x_not_offset.
                let after_op_lower = after_op.to_lowercase();
                let operand_is_literal = nom_on_lower(after_op, &after_op_lower, |i| {
                    nom::combinator::not(nom::sequence::terminated(
                        nom::bytes::complete::tag::<_, _, OracleError<'_>>("x"),
                        nom::branch::alt((nom::combinator::eof, nom::character::complete::space1)),
                    ))
                    .parse(i)
                })
                .is_some();
                if operand_is_literal {
                    if let Some((n, after_n)) = parse_number(after_op) {
                        return Ok(Some((
                            QuantityExpr::Offset {
                                inner: Box::new(QuantityExpr::Ref {
                                    qty: QuantityRef::Variable {
                                        name: "X".to_string(),
                                    },
                                }),
                                offset: sign * i32::try_from(n).unwrap_or(i32::MAX),
                            },
                            after_n,
                        )));
                    }
                }
            }
            return Ok(Some((
                QuantityExpr::Ref {
                    qty: QuantityRef::Variable {
                        name: "X".to_string(),
                    },
                },
                after_x,
            )));
        }
    }
    let Some((n, rest)) = parse_number(text) else {
        return Ok(None);
    };
    // CR 107.3: `Nˣ` (digit(s) followed by U+02E3 MODIFIER LETTER SMALL X)
    // — exponential notation for "base raised to the variable X paid on the
    // spell's cost." Mathemagics ("draws 2ˣ cards") is the canonical case.
    // The exponent binds to `QuantityRef::Variable { name: "X" }` so the
    // resolver reads `chosen_x` / `cost_x_paid` like any other X-scaled
    // effect.
    let base = i32::try_from(n).unwrap_or(i32::MAX);
    if let Ok((after_sup, _)) =
        nom::combinator::value((), nom::bytes::complete::tag::<_, _, OracleError<'_>>("ˣ"))
            .parse(rest)
    {
        return Ok(Some((
            QuantityExpr::Power {
                base,
                exponent: Box::new(QuantityExpr::Ref {
                    qty: QuantityRef::Variable {
                        name: "X".to_string(),
                    },
                }),
            },
            after_sup.trim_start(),
        )));
    }
    // CR 107.1b + CR 107.3a: "N plus/minus <inner>" — a leading integer offset
    // over a nested count expression ("three minus X" → Slumbering Trudge,
    // "two plus X", etc.). CR 107.1b governs the arithmetic (a negative result
    // is clamped to zero by the counter resolver); CR 107.3a covers the `X`
    // operand. The operand recurses through the full count grammar
    // (bare X, "twice X", fractions, "equal to <ref>"), so this composes over
    // the existing `Offset`/`Multiply` variants rather than enumerating forms.
    // The negative branch is modeled as `Multiply { factor: -1, inner }` inside
    // the `Offset`, mirroring `parse_cda_quantity`'s offset arm. The "plus"/
    // "minus" connectives are always lowercase in Oracle text and `parse_number`
    // returns a leading-whitespace-trimmed remainder, so the tags carry no
    // leading space (the trailing space enforces a word boundary). If the
    // operand does not parse, fall through to the bare `Fixed` below — no
    // regression for "N plus the number of …" (which `parse_count_expr` rejects).
    if let Ok((after_op, sign)) = nom::branch::alt((
        nom::combinator::value(
            1i32,
            nom::bytes::complete::tag::<_, _, OracleError<'_>>("plus "),
        ),
        nom::combinator::value(-1i32, nom::bytes::complete::tag("minus ")),
    ))
    .parse(rest)
    {
        if let Some((inner, after_inner)) = parse_count_expr_prefix(after_op, adjacent)? {
            let inner_expr = if sign < 0 {
                QuantityExpr::Multiply {
                    factor: -1,
                    inner: Box::new(inner),
                }
            } else {
                inner
            };
            return Ok(Some((
                QuantityExpr::Offset {
                    inner: Box::new(inner_expr),
                    offset: base,
                },
                after_inner,
            )));
        }
    }
    Ok(Some((QuantityExpr::Fixed { value: base }, rest)))
}

/// Nom adapter over [`parse_count_expr`] — the single combinator-form entry to
/// the shared count grammar, so nom pipelines (`terminated`, `alt`, scanners)
/// compose with every count form `parse_count_expr` recognizes instead of each
/// caller wrapping it locally.
pub(crate) fn parse_count_expr_combinator(input: &str) -> OracleResult<'_, QuantityExpr> {
    parse_count_expr(input)
        .map_err(|_| nom::Err::Failure(OracleError::new(input, nom::error::ErrorKind::Verify)))?
        .map(|(quantity, rest)| (rest, quantity))
        .ok_or_else(|| oracle_err(input))
}

/// Parse a multiplicative count prefix, such as `twice ` or `five times `.
///
/// A multiplier must be greater than one: `one time` is not a multiplicative
/// Oracle count phrase, and zero/negative factors cannot arise from the shared
/// unsigned number grammar.
// CR 107.3a + CR 107.3i: a spell's controller announces a cost X while
// casting, and its X instances normally share that announced value. The
// multiplier wraps the recursively parsed X so each quantity consumer reads
// that same value.
pub(crate) fn parse_count_multiplier(input: &str) -> OracleResult<'_, i32> {
    alt((
        value(2i32, terminated(tag("twice"), space1)),
        map_res(
            terminated(nom_primitives::parse_number, tag(" times ")),
            |factor| {
                i32::try_from(factor)
                    .ok()
                    .filter(|factor| *factor > 1)
                    .ok_or(())
            },
        ),
    ))
    .parse(input)
}

/// CR 107.1a: Parse a standalone trailing rounding marker left after another
/// parser consumed the fractional quantity's noun phrase.
///
/// Examples include token text (`"half X Food tokens, rounded up"`) and
/// sacrifice-choice text (`"half the creatures they control of their choice,
/// rounded up"`), where `parse_count_expr` correctly builds `DivideRounded`
/// from the leading fraction but cannot see the suffix until the token/choice
/// parser peels its own grammar.
pub(crate) fn parse_rounding_suffix_only(text: &str) -> Option<RoundingMode> {
    let trimmed = text.trim_start();
    let lower = trimmed.to_lowercase();
    nom_on_lower(trimmed, &lower, |input| {
        let (rest, rounding) = super::oracle_nom::quantity::parse_explicit_rounding_suffix(input)?;
        let (rest, _) = opt(tag::<_, _, OracleError<'_>>(".")).parse(rest)?;
        let (rest, _) = eof::<_, OracleError<'_>>(rest)?;
        Ok((rest, rounding))
    })
    .map(|(rounding, _)| rounding)
}

/// CR 107.1a: Apply an explicit rounding mode to every fractional quantity
/// nested inside `expr`.
pub(crate) fn rewrite_quantity_expr_rounding(expr: &mut QuantityExpr, mode: RoundingMode) {
    match expr {
        QuantityExpr::DivideRounded {
            inner,
            divisor: _,
            rounding,
        } => {
            *rounding = mode;
            rewrite_quantity_expr_rounding(inner, mode);
        }
        QuantityExpr::Multiply { inner, .. }
        | QuantityExpr::ClampMin { inner, .. }
        | QuantityExpr::Offset { inner, .. } => rewrite_quantity_expr_rounding(inner, mode),
        QuantityExpr::Sum { exprs } | QuantityExpr::Max { exprs } => {
            for inner in exprs {
                rewrite_quantity_expr_rounding(inner, mode);
            }
        }
        QuantityExpr::UpTo { max } => rewrite_quantity_expr_rounding(max, mode),
        QuantityExpr::Power { exponent, .. } => rewrite_quantity_expr_rounding(exponent, mode),
        QuantityExpr::Difference { left, right } => {
            rewrite_quantity_expr_rounding(left, mode);
            rewrite_quantity_expr_rounding(right, mode);
        }
        QuantityExpr::Ref { .. } | QuantityExpr::Fixed { .. } => {}
    }
}

/// Typed signal distinguishing which count-word a quantifier grammar consumed.
///
/// The numeric value of a count is the same whether the text said "a", "an",
/// "1", "any", or "another" — all yield `QuantityExpr::Fixed { value: 1 }`. But
/// "another" is not merely a quantity: it is the source-exclusion qualifier.
/// Callers that build a target from the remainder need to re-apply that
/// exclusion (`FilterProp::Another`) to the parsed filter, and they must
/// distinguish the exclusion word from an ordinary article without re-matching
/// the raw string at the call site (CLAUDE.md forbids stringly-typed dispatch).
/// This enum is that typed signal.
///
/// Every grammar that consumes the qualifier reports it, not just
/// [`parse_count_expr_with_exclusion`]: `parse_oracle_cost`'s tap-cost branch
/// reports it from its own leading-quantifier `alt` ("tap another untapped
/// Merfolk you control", #7522).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CountWord {
    /// The count word was the source-exclusion "another" — the consuming caller
    /// must re-apply `FilterProp::Another` to the target it builds.
    SourceExclusion,
    /// Any other count form (article "a"/"an", a digit/word number, "X", "any",
    /// a fraction, an arithmetic offset, etc.) — no source exclusion implied.
    Plain,
}

/// Sibling of [`parse_count_expr`] that additionally reports, via a typed
/// [`CountWord`], whether the consumed count word was the source-exclusion
/// "another" (as opposed to "a"/"an"/a number/"X"/"any"/a fraction).
///
/// Used by the sacrifice imperative path, where "sacrifice another creature or
/// land" must re-apply `FilterProp::Another` to the parsed target so the source
/// can't sacrifice itself (Morkrut Necropod, #4513). It dispatches the
/// source-exclusion "another " via a nom `tag()` BEFORE delegating to
/// `parse_count_expr` for every other count form, so the numeric result is
/// identical to `parse_count_expr` and the only addition is the typed word
/// signal. The remainder shape (leading whitespace trimmed) matches
/// `parse_count_expr` exactly.
pub(crate) fn parse_count_expr_with_exclusion(
    text: &str,
) -> Option<(QuantityExpr, &str, CountWord)> {
    let text = text.trim_start();
    let lower = text.to_lowercase();
    // Source-exclusion "another " — implicit count of 1 that ALSO excludes
    // the ability source from the matched set.
    // Detected here as a typed `CountWord::SourceExclusion` so the caller can
    // re-apply `FilterProp::Another` without re-matching the string.
    if let Some(((), rest)) = super::oracle_nom::bridge::nom_on_lower(text, &lower, |i| {
        nom::combinator::value(
            (),
            nom::bytes::complete::tag::<_, _, OracleError<'_>>("another "),
        )
        .parse(i)
    }) {
        return Some((
            QuantityExpr::Fixed { value: 1 },
            rest.trim_start(),
            CountWord::SourceExclusion,
        ));
    }
    let (expr, rest) = parse_count_expr(text).ok()??;
    Some((expr, rest, CountWord::Plain))
}

/// A verb's count position as read by [`parse_count_slot`].
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CountSlot<'a> {
    /// The typed count.
    pub count: QuantityExpr,
    /// The span between the count head and its binder (or the clause end), case
    /// preserved. The verb consumes it whole with its own noun grammar
    /// ("cards", "life", "cards from their hand").
    pub noun: &'a str,
    /// CR 107.3c: what the "where X is" binder defines X as, when that binder
    /// bound this count. An X the noun prints (a token's "X/X") is the same X.
    pub where_x: Option<QuantityExpr>,
}

/// How a count position opens.
pub(crate) enum CountHead {
    /// "a number of" — the count is bound later in the clause, or by the caller.
    Deferred,
    /// No count word ("cards equal to …").
    Absent,
    /// A count word that carries X ("X cards", "X plus 1 life").
    VariableX(QuantityExpr),
    /// Any other count word ("two", "a", "that many", "half your library").
    Counted(QuantityExpr),
}

/// The clause that binds a count position's quantity.
#[derive(Debug, Clone, Copy)]
enum CountBinder {
    EqualTo,
    WhereX,
    ForEach,
}

impl CountHead {
    /// Whether `binder` defines this head's count. An ineligible binder stays in
    /// the noun ("an X/X green Ooze creature token, where X is …" binds the
    /// token's P/T, not the count).
    fn is_bound_by(&self, binder: CountBinder) -> bool {
        match (self, binder) {
            (CountHead::Deferred | CountHead::Absent, CountBinder::EqualTo)
            | (CountHead::VariableX(_), CountBinder::WhereX)
            | (CountHead::Counted(_) | CountHead::VariableX(_), CountBinder::ForEach) => true,
            (CountHead::Counted(_) | CountHead::VariableX(_), CountBinder::EqualTo)
            | (
                CountHead::Deferred | CountHead::Absent | CountHead::Counted(_),
                CountBinder::WhereX,
            )
            | (CountHead::Deferred | CountHead::Absent, CountBinder::ForEach) => false,
        }
    }
}

fn parse_count_binder(input: &str) -> OracleResult<'_, CountBinder> {
    alt((
        value(CountBinder::EqualTo, tag("equal to ")),
        value(CountBinder::WhereX, tag("where x is ")),
        // CR 107.1a + CR 608.2c: "for every" is a marker spelling of "for each"
        // ("draw a card for every five creature types among …" — Sarek). The
        // quantity after either marker goes to the same for-each authority,
        // which owns the grouped "N <things>" floor division.
        value(CountBinder::ForEach, nom_quantity::parse_for_each_marker),
    ))
    .parse(input)
}

/// The head of a count position ("a number of", a count word, or none) and the
/// text after it. A "where X is" right after X stays in that text, for the slot to bind.
pub(crate) fn parse_count_head(
    text: &str,
) -> Result<(CountHead, &str), nom_quantity::InvalidWhereXPlayerPopulation> {
    let lower = text.to_lowercase();
    if let Some(((), rest)) =
        nom_on_lower(text, &lower, |i| value((), tag("a number of ")).parse(i))
    {
        return Ok((CountHead::Deferred, rest));
    }
    Ok(
        match parse_count_expr_prefix(text, AdjacentWhereX::Leave)? {
            Some((count, rest))
                if count.any_ref(
                    &mut |r| matches!(r, QuantityRef::Variable { name } if name == "X"),
                ) =>
            {
                (CountHead::VariableX(count), rest)
            }
            Some((count, rest)) => (CountHead::Counted(count), rest),
            None => (CountHead::Absent, text),
        },
    )
}

#[derive(Clone, Copy)]
enum CountTargeting {
    Reference,
    Declaration,
}

pub(crate) fn parse_count_slot<'a>(text: &'a str, ctx: &mut ParseContext) -> Option<CountSlot<'a>> {
    parse_count_slot_with_targeting(text, ctx, CountTargeting::Reference)
}

pub(super) fn parse_target_declaring_count_slot<'a>(
    text: &'a str,
    ctx: &mut ParseContext,
) -> Option<CountSlot<'a>> {
    parse_count_slot_with_targeting(text, ctx, CountTargeting::Declaration)
}

/// The one count position every verb shares (draw, mill, scry, surveil,
/// discard, gain/lose life, reveal from hand, token creation).
///
/// CR 107.1 + CR 107.3a / CR 107.3c + CR 608.2h: reads `<head> <noun>
/// [<binder> <quantity>]`, where the head is "a number of", a count word, or
/// absent, and the binder is "equal to", "where X is" or "for each". Returns the
/// typed count and the noun the verb must consume. Returns `None` — the clause
/// then fails closed as `Effect::Unimplemented` — when a binder's quantity does
/// not parse in full, or when a "a number of" / absent head has no binder and
/// no caller-bound count (`ParseContext::caller_bound_count`). It never falls
/// back to a literal. The where-X binder reads a possessive pronoun ("where X is
/// its power") against the trigger's "it" antecedent, as the lowering path does.
fn parse_count_slot_with_targeting<'a>(
    text: &'a str,
    ctx: &mut ParseContext,
    targeting: CountTargeting,
) -> Option<CountSlot<'a>> {
    let text = normalize_count_slot_text(text);
    let (head, after_head) = parse_count_head(text).ok()?;

    let Some((binder_start, binder, quantity_start)) = find_count_binder(&head, after_head) else {
        let count = match head {
            CountHead::Deferred | CountHead::Absent => ctx.caller_bound_count.clone()?,
            CountHead::VariableX(count) | CountHead::Counted(count) => count,
        };
        // CR 614.1a + CR 107.1: "that much/many <noun> plus|minus N" is decided by
        // `parse_event_context_quantity`'s existing offset arm; the entry only
        // locates the noun span that arm validated (its noun dimension holds no
        // "plus"/"minus" word).
        if matches!(
            count,
            QuantityExpr::Ref {
                qty: QuantityRef::EventContextAmount
            }
        ) {
            if let Some(offset @ QuantityExpr::Offset { .. }) =
                super::oracle_quantity::parse_event_context_quantity(text)
            {
                let after_lower = after_head.to_lowercase();
                let (noun, _, _) = nom_primitives::scan_preceded(&after_lower, |i| {
                    alt((tag("plus "), tag("minus "))).parse(i)
                })?;
                return Some(CountSlot {
                    count: offset,
                    noun: after_head[..noun.len()].trim_end(),
                    where_x: None,
                });
            }
        }
        let (count, noun) = apply_rounding_postmodifier(count, after_head.trim());
        return Some(CountSlot {
            count,
            noun,
            where_x: None,
        });
    };

    let noun = after_head[..binder_start]
        .trim_end()
        .trim_end_matches(',')
        .trim_end();
    let quantity = after_head[quantity_start..].trim();
    let (count, where_x) = match binder {
        CountBinder::EqualTo => {
            let declaration = match targeting {
                CountTargeting::Reference => None,
                CountTargeting::Declaration => parse_named_power_count(quantity),
            };
            if let Some(count) = declaration {
                (count, None)
            } else {
                (parse_equal_to_count(quantity, ctx)?, None)
            }
        }
        // CR 107.3c: the where-X clause defines X. The where-X authority binds X
        // inside any composite ("X plus 1"); a bare X falls back to the cda
        // grammar, as the token where-X binder does ("the number of times …").
        // CR 608.2c: player populations read the player antecedents. Other count
        // slots keep the characteristic rung, so "its power" in a trigger whose
        // "it" names the event object still reads that object (CR 608.2k).
        CountBinder::WhereX => {
            let CountHead::VariableX(count) = head else {
                return None;
            };
            let (count, x) = bind_where_x_count_slot(count, quantity, ctx)?;
            (count, Some(x))
        }
        // "<N> <noun> for each <filter>" multiplies the head count by the for-each quantity.
        CountBinder::ForEach => {
            let (CountHead::Counted(count) | CountHead::VariableX(count)) = head else {
                return None;
            };
            let for_each = super::oracle_quantity::parse_for_each_clause_expr_with_context(
                &quantity.to_lowercase(),
                ctx,
            )?;
            (
                super::oracle_ir::ast::replace_fixed_quantity(count, for_each),
                None,
            )
        }
    };
    let (count, noun) = apply_rounding_postmodifier(count, noun);
    Some(CountSlot {
        count,
        noun,
        where_x,
    })
}

#[inline(never)]
fn bind_where_x_count_slot(
    count: QuantityExpr,
    quantity: &str,
    ctx: &ParseContext,
) -> Option<(QuantityExpr, QuantityExpr)> {
    use super::oracle_effect::lower::{
        apply_where_x_quantity_expression, parse_where_x_quantity_expression_with_antecedents,
        WhereXBinding,
    };

    let player_antecedents = ctx.player_antecedents();
    let player_binding = WhereXBinding::new(Some(quantity), &player_antecedents);
    let owner_rung;
    let (x, binding) = match player_binding.resolve_player_quantity(quantity) {
        Some(bound) => (bound.ok()?, player_binding),
        None => {
            owner_rung = PlayerAntecedents::characteristic_owner_only(ctx);
            let x = parse_where_x_quantity_expression_with_antecedents(quantity, &owner_rung)
                .or_else(|| {
                    parse_cda_quantity_with_context(quantity, &mut ctx.clone_player_antecedents())
                })?;
            (x, WhereXBinding::new(Some(quantity), &owner_rung))
        }
    };
    let count = if matches!(
        &count,
        QuantityExpr::Ref { qty: QuantityRef::Variable { name } } if name == "X"
    ) {
        x.clone()
    } else {
        apply_where_x_quantity_expression(count, binding)?
    };
    Some((count, x))
}

#[inline(never)]
fn parse_named_power_count(text: &str) -> Option<QuantityExpr> {
    let lower = text.trim_end_matches(['.', ',']).trim_end().to_lowercase();
    let qty = super::oracle_nom::bridge::nom_parse_lower(&lower, |input| {
        all_consuming(super::oracle_nom::quantity::parse_target_power_quantity).parse(input)
    })?;
    Some(QuantityExpr::Ref { qty })
}

/// CR 614.1a: the count position's text without its trailing period and one
/// trailing " instead" — the replacement marker belongs to neither the count
/// nor the noun.
pub(crate) fn normalize_count_slot_text(text: &str) -> &str {
    let text = text.trim();
    // allow-noncombinator: trailing sentence punctuation cleanup, not dispatch.
    let text = text.strip_suffix('.').unwrap_or(text).trim_end();
    let lower = text.to_lowercase();
    let body_len = all_consuming(terminated(
        take_until::<_, _, OracleError<'_>>(" instead"),
        tag(" instead"),
    ))
    .parse(lower.as_str())
    .map_or(text.len(), |(_, body)| body.len());
    &text[..body_len]
}

/// The first binder after a count head that defines that head's count, as
/// `(binder start, binder, quantity start)` byte offsets into `after_head`.
/// Double-quoted spans and an anchored single-quoted granted ability are masked
/// first, so a "for each" inside a token's granted ability never binds the
/// token count (Urza's Saga).
fn find_count_binder(head: &CountHead, after_head: &str) -> Option<(usize, CountBinder, usize)> {
    let lower = after_head.to_lowercase();
    let mut masked = nom_primitives::mask_double_quoted_spans_preserving_len(&lower).into_owned();
    if let Some(span) = super::oracle_effect::token::find_anchored_single_quoted_span(&lower) {
        let start = span.as_ptr() as usize - lower.as_ptr() as usize;
        masked.replace_range(start..start + span.len(), &" ".repeat(span.len()));
    }
    let mut from = 0;
    while let Some((before, binder, rest)) =
        nom_primitives::scan_preceded(&masked[from..], parse_count_binder)
    {
        let quantity_start = masked.len() - rest.len();
        if head.is_bound_by(binder) {
            return Some((from + before.len(), binder, quantity_start));
        }
        from = quantity_start;
    }
    None
}

/// CR 107.1a: a fractional head's rounding postmodifier separated from the head
/// by the noun ("half X life, rounded down"). Applies only to a
/// `DivideRounded` count; the postmodifier leaves the noun.
fn apply_rounding_postmodifier(count: QuantityExpr, noun: &str) -> (QuantityExpr, &str) {
    let QuantityExpr::DivideRounded {
        inner,
        divisor,
        rounding,
    } = count
    else {
        return (count, noun);
    };
    let lower = noun.to_lowercase();
    let (noun, rounding) = all_consuming((
        take_until::<_, _, OracleError<'_>>(", round"),
        super::oracle_nom::quantity::parse_explicit_rounding_suffix,
    ))
    .parse(lower.as_str())
    .map_or((noun, rounding), |(_, (body, postmodifier))| {
        (&noun[..body.len()], postmodifier)
    });
    (
        QuantityExpr::DivideRounded {
            inner,
            divisor,
            rounding,
        },
        noun,
    )
}

/// The one "equal to <quantity>" chain every count position shares.
///
/// CR 608.2c / CR 608.2k: the rungs run in one written order — the event
/// context ("that much", "the damage prevented this way"), the cda grammar, the
/// chunk's bare-card aggregate ("those cards"), the where-X core (without the
/// printed-name possessive arm), then the "the difference" placeholder that
/// the enclosing comparison rebinds. A `Sum` whose operands read different object
/// pronouns is a miss (the operand-anaphor guard).
pub(crate) fn parse_equal_to_count(quantity: &str, ctx: &mut ParseContext) -> Option<QuantityExpr> {
    let lower = quantity
        .trim()
        .trim_end_matches(['.', ','])
        .trim()
        .to_lowercase();
    let count = super::oracle_quantity::parse_event_context_quantity_with_context(&lower, ctx)
        .or_else(|| super::oracle_quantity::parse_cda_quantity_with_context(&lower, ctx))
        .or_else(|| {
            let source = ctx.bare_card_aggregate_source?;
            let (_, qty) = all_consuming(|i| {
                super::oracle_nom::quantity::parse_contextual_bare_card_aggregate_ref(i, source)
            })
            .parse(lower.as_str())
            .ok()?;
            Some(QuantityExpr::Ref { qty })
        })
        .or_else(|| super::oracle_effect::lower::parse_where_x_quantity_core(&lower))
        .or_else(|| {
            all_consuming(tag::<_, _, OracleError<'_>>("the difference"))
                .parse(lower.as_str())
                .is_ok()
                .then(super::oracle_effect::difference_anaphor_placeholder)
        })?;
    (!mixed_operand_scopes(&count)).then_some(count)
}

/// Operand-anaphor guard: `true` when a `Sum`'s object-stat operands
/// (power / toughness / mana value, through `Multiply` and `Offset`) read
/// different object scopes ("that creature's power plus its toughness").
fn mixed_operand_scopes(count: &QuantityExpr) -> bool {
    fn collect_scopes(expr: &QuantityExpr, scopes: &mut Vec<ObjectScope>) {
        match expr {
            QuantityExpr::Ref {
                qty:
                    QuantityRef::Power { scope, .. }
                    | QuantityRef::Toughness { scope }
                    | QuantityRef::ObjectManaValue { scope },
            } => scopes.push(*scope),
            QuantityExpr::Multiply { inner, .. } | QuantityExpr::Offset { inner, .. } => {
                collect_scopes(inner, scopes)
            }
            _ => {}
        }
    }
    let QuantityExpr::Sum { exprs } = count else {
        return false;
    };
    let mut scopes = Vec::new();
    for expr in exprs {
        collect_scopes(expr, &mut scopes);
    }
    scopes.windows(2).any(|pair| pair[0] != pair[1])
}

/// CR 107.3a: Strip a trailing "[, ]where x is " binder clause from the
/// (already-lowercased) text following a bare `X`, returning the lowercase
/// description that defines the variable. Shared by every count-position
/// keyword that uses this binding shape (amass, mobilize, firebending).
pub(crate) fn strip_where_x_is_clause(rest_lower: &str) -> Option<&str> {
    let trimmed = rest_lower.trim_start();
    let (description, _) = alt((
        tag::<_, _, OracleError<'_>>(", where x is "),
        tag("where x is "),
    ))
    .parse(trimmed)
    .ok()?;
    Some(description.trim_end_matches('.').trim())
}

/// Parse an English ordinal number word at the start of text.
/// Returns (value, remaining_text) or None.
/// Handles "second" = 2, "third" = 3, "fourth" = 4, etc.
pub fn parse_ordinal(text: &str) -> Option<(u32, &str)> {
    let text = text.trim_start();
    let ordinals: &[(&str, u32)] = &[
        ("twentieth", 20),
        ("nineteenth", 19),
        ("eighteenth", 18),
        ("seventeenth", 17),
        ("sixteenth", 16),
        ("fifteenth", 15),
        ("fourteenth", 14),
        ("thirteenth", 13),
        ("twelfth", 12),
        ("eleventh", 11),
        ("tenth", 10),
        ("ninth", 9),
        ("eighth", 8),
        ("seventh", 7),
        ("sixth", 6),
        ("fifth", 5),
        ("fourth", 4),
        ("third", 3),
        ("second", 2),
        ("first", 1),
    ];
    let lower = text.to_lowercase();
    for &(word, val) in ordinals {
        if let Some(rest_lower) = lower.strip_prefix(word) {
            let consumed = lower.len() - rest_lower.len();
            return Some((val, text[consumed..].trim_start()));
        }
    }
    None
}

/// Parse an ordinal list at the start of text: `<ordinal>` followed by any
/// number of `or <ordinal>` items ("first or second", "first or second or third").
/// Returns the ordinals in written order and the remaining text, or `None` when
/// the text does not start with an ordinal or an `or` is not followed by one.
/// A single ordinal yields a one-element list.
pub fn parse_ordinal_list(text: &str) -> Option<(Vec<u32>, &str)> {
    let (first, mut rest) = parse_ordinal(text)?;
    let mut ordinals = vec![first];
    while let Ok((after_or, _)) = tag::<_, _, OracleError<'_>>("or ").parse(rest) {
        let (next, remainder) = parse_ordinal(after_or)?;
        ordinals.push(next);
        rest = remainder;
    }
    Some((ordinals, rest))
}

/// Parse mana symbols like `{2}{W}{U}` at the start of text.
/// Returns (ManaCost, remaining_text) or None.
///
/// Delegates to `oracle_nom::primitives::parse_mana_cost` internally.
/// Handles case-insensitive symbols by uppercasing before parsing.
pub fn parse_mana_symbols(text: &str) -> Option<(ManaCost, &str)> {
    let text = text.trim_start();
    text.strip_prefix('{')?;

    // The nom combinator expects uppercase symbols. Uppercase the braced portions
    // for matching, then compute the remainder from the original text.
    let upper = text.to_ascii_uppercase();
    match nom_primitives::parse_mana_cost.parse(&upper) {
        Ok((rest_upper, cost)) => {
            let consumed = upper.len() - rest_upper.len();
            Some((cost, &text[consumed..]))
        }
        Err(_) => None,
    }
}

/// Possessive variants used in MTG Oracle text ("your library", "their hand", etc.).
const POSSESSIVES: &[&str] = &[
    "your",
    "their",
    "its owner's",
    "that player's",
    "defending player's",
    "each player's",
    "each opponent's",
];

/// Object pronouns in MTG Oracle text that refer to previously-mentioned objects.
/// Used in anaphoric references like "shuffle it into", "put them onto", "exile that card".
pub const OBJECT_PRONOUNS: &[&str] = &["it", "them", "that card", "those cards"];

/// Object-style references that include both anaphoric pronouns (`OBJECT_PRONOUNS`)
/// and the self-reference token `~` produced by `normalize_card_name_refs`.
///
/// Use this when a guard must accept both "shuffle it into …" (anaphoric, refers to a
/// previously-bound target) and "shuffle ~ into …" (self-referential, refers to the
/// source object — Green Sun's Zenith, the Beacon cycle, Nexus of Fate, etc.). The
/// downstream classifier still distinguishes them: `~` → `TargetFilter::SelfRef`,
/// `it`/`them`/`that card`/`those cards` → `ParentTarget` or `SelfRef` per the
/// inner combinator.
///
/// Kept separate from `OBJECT_PRONOUNS` because the anaphoric / self-reference
/// distinction matters at other call sites (compound action splitting in
/// `try_split_targeted_compound`, etc.), where treating `~` as an anaphoric pronoun
/// would mis-classify self-referential clauses.
pub const SELF_AND_OBJECT_PRONOUNS: &[&str] = &["it", "them", "that card", "those cards", "~"];

/// "this \<card_type\>" self-reference phrases in Oracle text.
///
/// Used by: `parse_target` (object recognition), `subject.rs` (subject stripping),
/// `normalize_card_name_refs` (tilde normalization).
///
/// Does NOT include: `"~"` (already handled separately), `"this"` (bare, too ambiguous
/// for prefix matching), `"it"` (context-dependent, needs `ParseContext` resolution).
/// See also `SELF_REF_PARSE_ONLY_PHRASES` for phrases recognized in parsing but excluded
/// from normalization.
pub const SELF_REF_TYPE_PHRASES: &[&str] = &[
    "this creature",
    "this permanent",
    "this artifact",
    "this land",
    "this enchantment",
    "this attraction",
    "this equipment",
    "this aura",
    "this vehicle",
    "this planeswalker",
    // CR 114.1 + CR 114.3: An emblem is an object, usually nameless; this phrase refers to that source.
    "this emblem",
    "this battle",
    "this token",
    "this spacecraft",
    // Enchantment subtypes used as self-references (193+ Saga cards, 28 Class, 16 Case, 4 Room)
    "this saga",
    "this class",
    "this case",
    "this room",
    // CR 615.2: prevention effects apply to damage from a source; a source-scoped
    // shield can name its own source with "this source" (Barbed Wire).
    "this source",
];

/// CR 201.5: Self-reference phrases recognized by parsers but NOT safe for `~` normalization.
///
/// "this spell" — `oracle_casting.rs` matches literal "this spell" for alternative costs/restrictions.
/// "this card" — context-dependent in costs, conditions, and static abilities.
/// "this scheme" — the `SetInMotion` trigger matcher (`oracle_trigger.rs`) matches
/// literal "when[ever] you set this scheme in motion"; normalizing to `~` would
/// break all 102 scheme triggers. Parse-only recognition lets "this scheme
/// deals …" subjects bind `SelfRef` while the trigger phrases keep their
/// literal form. Pool-verified: "this scheme" appears only on scheme cards.
/// "this sorcery" / "this instant" — spell-subject self-reference ("This
/// sorcery deals 4 damage …", Mephit's Enthusiasm / Molten Impact). Parse-only
/// like "this spell": a spell subject must stay literal so possessive tails
/// ("this spell's mana cost") keep matching.
/// "this boon" — Digital-only Alchemy (no CR entry): the granted one-time
/// boon as a damage subject ("this boon deals damage …", Molten Impact).
/// Binds `SelfRef` (the ability source — the granting card); the damage
/// resolver attributes the damage to the resolving holder through it.
///
/// Used by: `parse_target` (target recognition), `subject.rs` (subject stripping).
/// NOT used by: `normalize_card_name_refs` (must not replace these with `~`).
pub const SELF_REF_PARSE_ONLY_PHRASES: &[&str] = &[
    "this spell",
    "this card",
    "this scheme",
    "this sorcery",
    "this instant",
    "this boon",
];

/// Test whether `text` matches `"{prefix} {word} {suffix}"` for any word in `variants`,
/// using the given match strategy.
fn match_phrase_variants(
    text: &str,
    prefix: &str,
    suffix: &str,
    variants: &[&str],
    strategy: fn(&str, &str) -> bool,
) -> bool {
    variants.iter().any(|word| {
        let mut needle = String::with_capacity(prefix.len() + word.len() + suffix.len() + 2);
        needle.push_str(prefix);
        if !prefix.is_empty() {
            needle.push(' ');
        }
        needle.push_str(word);
        if !suffix.is_empty() {
            needle.push(' ');
        }
        needle.push_str(suffix);
        strategy(text, &needle)
    })
}

/// Check if `text` contains `"{prefix} {possessive} {suffix}"` for any possessive variant.
///
/// Useful for matching zone references like "into your hand" / "into their hand" without
/// enumerating every possessive form at each call site.
pub fn contains_possessive(text: &str, prefix: &str, suffix: &str) -> bool {
    match_phrase_variants(text, prefix, suffix, POSSESSIVES, |hay, needle| {
        hay.contains(needle)
    })
}

/// Strip a possessive prefix ("your ", "their ", etc.) and return the matched word + remainder.
///
/// Returns `Some((possessive_word, remainder))` on match, `None` if no possessive found.
/// The `possessive_word` can be mapped to `ControllerRef` by the caller:
/// `"your"/"their"/"that player's"` → `You` (in subject-stripped context),
/// `"its owner's"` needs special handling (no `Owner` variant exists).
pub fn strip_possessive(text: &str) -> Option<(&'static str, &str)> {
    for &poss in POSSESSIVES {
        if let Some(rest) = text.strip_prefix(poss) {
            if let Some(rest) = rest.strip_prefix(' ') {
                return Some((poss, rest));
            }
        }
    }
    None
}

/// Like `contains_possessive`, but checks if `text` starts with the phrase.
pub fn starts_with_possessive(text: &str, prefix: &str, suffix: &str) -> bool {
    match_phrase_variants(text, prefix, suffix, POSSESSIVES, |hay, needle| {
        hay.starts_with(needle)
    })
}

/// Check if `text` contains `"{prefix} {pronoun} {suffix}"` for any object pronoun variant.
///
/// Matches anaphoric references like "shuffle it into", "put them onto", "exile that card from".
pub fn contains_object_pronoun(text: &str, prefix: &str, suffix: &str) -> bool {
    match_phrase_variants(text, prefix, suffix, OBJECT_PRONOUNS, |hay, needle| {
        hay.contains(needle)
    })
}

/// Like `contains_object_pronoun` but also matches the self-reference token `~`.
///
/// Use this in guards that need to accept both anaphoric references ("shuffle it
/// into …") and self-references ("shuffle ~ into …" — Green Sun's Zenith, Beacon
/// cycle, Nexus of Fate). The downstream classifier still distinguishes the two,
/// so this only widens the gate, not the semantics.
pub fn contains_self_or_object_pronoun(text: &str, prefix: &str, suffix: &str) -> bool {
    nom_primitives::scan_at_word_boundaries(text, |input| {
        let input = if prefix.is_empty() {
            input
        } else {
            let (input, _) = tag::<_, _, OracleError<'_>>(prefix).parse(input)?;
            let (input, _) = space1(input)?;
            input
        };
        let (input, _) = parse_self_or_object_pronoun(input)?;
        let input = if suffix.is_empty() {
            input
        } else {
            let (input, _) = space1(input)?;
            let (input, _) = tag(suffix).parse(input)?;
            input
        };
        Ok((input, ()))
    })
    .is_some()
}

fn parse_self_or_object_pronoun(input: &str) -> OracleResult<'_, &str> {
    alt((
        tag("that card"),
        tag("those cards"),
        tag("them"),
        tag("it"),
        tag("~"),
    ))
    .parse(input)
}

/// Parse mana production symbols like `{G}` into Vec<ManaColor>.
pub fn parse_mana_production(text: &str) -> Option<(Vec<ManaColor>, &str)> {
    let text = text.trim_start();
    text.strip_prefix('{')?;

    let mut colors = Vec::new();
    let mut pos = 0;

    while pos < text.len() && text[pos..].strip_prefix('{').is_some() {
        let end = match text[pos..].find('}') {
            Some(e) => e + pos,
            None => break,
        };
        let symbol = &text[pos + 1..end];
        pos = end + 1;

        match symbol {
            "W" | "w" => colors.push(ManaColor::White),
            "U" | "u" => colors.push(ManaColor::Blue),
            "B" | "b" => colors.push(ManaColor::Black),
            "R" | "r" => colors.push(ManaColor::Red),
            "G" | "g" => colors.push(ManaColor::Green),
            _ => {
                pos = pos - symbol.len() - 2;
                break;
            }
        }
    }

    if colors.is_empty() {
        return None;
    }
    Some((colors, &text[pos..]))
}

/// Capitalize the first letter of each word in a subtype name.
/// "human soldier" → "Human Soldier"
pub fn canonicalize_subtype_name(text: &str) -> String {
    text.split_whitespace()
        .map(|word| {
            let mut chars = word.chars();
            match chars.next() {
                Some(first) => {
                    let mut capitalized = first.to_uppercase().collect::<String>();
                    capitalized.push_str(chars.as_str());
                    capitalized
                }
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Test whether a lowercased candidate word names an MTG core type.
/// CR 205.2: Core types are artifact, battle, creature, enchantment, instant,
/// land, planeswalker, sorcery, tribal. `card`, `permanent`, and `spell` are
/// Oracle-text collective nouns covered here because they appear as subject
/// phrases in the same grammatical slots.
pub(crate) fn is_core_type_name(text: &str) -> bool {
    matches!(
        text,
        "creature"
            | "artifact"
            | "enchantment"
            | "land"
            | "planeswalker"
            | "spell"
            | "card"
            | "permanent"
    )
}

/// Test whether a lowercased candidate word is a subject token that is NOT an
/// MTG subtype (e.g. `ability`, `commander`, `opponent`, `player`, `source`,
/// `token`). These words appear in Oracle text as object references but never
/// as creature/spell/artifact subtypes.
pub(crate) fn is_non_subtype_subject_name(text: &str) -> bool {
    matches!(
        text,
        "ability"
            | "card"
            | "commander"
            | "opponent"
            | "permanent"
            | "player"
            | "source"
            | "spell"
            | "token"
    )
}

/// Test whether a lowercased candidate word matches a registered MTG subtype.
/// Used by `normalize_card_name_refs` strategy-5 guard to reject card-name
/// first-word replacements that would corrupt subtype recognition (e.g.
/// `Cleric Class`, `Druid Arcanist`, `Coward` must not replace the bare
/// subtype word in their own Oracle text).
pub(crate) fn is_subtype_word(candidate_lower: &str) -> bool {
    fixed_noncreature_subtypes().any(|s| s.eq_ignore_ascii_case(candidate_lower))
        || oracle_subtypes()
            .iter()
            .any(|s| s.eq_ignore_ascii_case(candidate_lower))
}

/// Test whether a lowercased candidate word matches an MTG supertype.
/// CR 205.4: Supertypes are basic, legendary, ongoing, snow, world. `tribal`
/// was historically a type but is included here for Oracle-text coverage.
pub(crate) fn is_supertype_word(candidate_lower: &str) -> bool {
    matches!(
        candidate_lower,
        "basic" | "legendary" | "snow" | "world" | "tribal" | "ongoing"
    )
}

/// Infer the core type for a known subtype name.
///
/// Artifact subtypes (Treasure, Food, Clue, Blood, Gold, Map, Equipment,
/// Spacecraft, Vehicle) map to `CoreType::Artifact`. Land subtypes (Forest,
/// Plains, etc.) map to `CoreType::Land`. Enchantment subtypes (Aura, Saga,
/// etc.) map to `CoreType::Enchantment`. Returns `None` for creature subtypes
/// (the caller's existing default) or unknown subtypes.
///
/// Used by lord-pattern parsers to avoid defaulting all subtypes to Creature.
pub fn infer_core_type_for_subtype(subtype: &str) -> Option<CoreType> {
    match noncreature_subtype_set(subtype)? {
        SubtypeSet::Land => Some(CoreType::Land),
        SubtypeSet::Artifact => Some(CoreType::Artifact),
        SubtypeSet::Enchantment => Some(CoreType::Enchantment),
        SubtypeSet::Spell | SubtypeSet::Planeswalker | SubtypeSet::Battle => None,
        SubtypeSet::Creature => None,
    }
}

/// Merge two filters into an Or, flattening nested Or branches.
pub fn merge_or_filters(a: TargetFilter, b: TargetFilter) -> TargetFilter {
    let mut filters = Vec::new();
    match a {
        TargetFilter::Or { filters: af } => filters.extend(af),
        other => filters.push(other),
    }
    match b {
        TargetFilter::Or { filters: bf } => filters.extend(bf),
        other => filters.push(other),
    }
    TargetFilter::Or { filters }
}

/// Count the number of energy symbols ({E} or {e}) in Oracle text.
/// Used to parse "you get {E}{E}" → GainEnergy { amount: 2 }.
pub fn count_energy_symbols(text: &str) -> u32 {
    let lower = text.to_lowercase();
    lower.matches("{e}").count() as u32
}

/// Check if text contains unconsumed conditional connectors that indicate
/// a catch-all pattern may be silently dropping important Oracle text.
/// Used as a safety guard in broad `.contains()` matchers.
///
/// Intentionally excludes " when " and " whenever " — these are trigger connectors
/// in Oracle text, not conditional guards on the main effect being parsed.
pub fn has_unconsumed_conditional(text: &str) -> bool {
    let lower = text.to_lowercase();
    [" unless ", " except ", " as long as "]
        .iter()
        .any(|kw| lower.contains(kw))
}

/// CR 201.5c: Some cards refer to themselves by a shortened printed name.
///
/// For comma-form names, the short self-reference is the span before the comma
/// after removing MTGJSON's structural Alchemy `A-` prefix. A single-letter
/// short name is a real self-reference too ("When Q enters" on Q, Stacking the
/// Deck; "When X enters" on X, Mystery Racer); callers match a single-word short
/// name case-sensitively at word boundaries, so it never rewrites prose.
pub(crate) fn comma_short_self_name(card_name: &str) -> Option<&str> {
    let effective_name = alchemy_effective_name(card_name);
    let (_, (short_name, _)) = nom_primitives::split_once_on(effective_name, ", ").ok()?;
    (!short_name.is_empty()).then_some(short_name)
}

/// Remove MTGJSON's structural Alchemy prefix while accepting either casing.
fn alchemy_effective_name(card_name: &str) -> &str {
    card_name
        .get(..2)
        .filter(|prefix| prefix.eq_ignore_ascii_case("A-"))
        .and_then(|_| card_name.get(2..))
        .unwrap_or(card_name)
}

/// CR 201.5c: derive the printed first-and-last-word short name used by some
/// multi-word legendary names (for example, "Captain James T. Kirk" →
/// "Captain Kirk").
///
/// The leading word must be a capitalized proper-name/title word, not an
/// article, core type, keyword, verb, or subtype. A role noun is allowed only
/// alongside further proper-name components. This rejects ambiguous prose and flavor
/// labels such as "The Minstrel's Ballad" for "The Wandering Minstrel"
/// (CR 207.2c–d) while keeping the rule independent of any individual card.
fn compound_short_self_name(card_name: &str) -> Option<String> {
    let effective_name =
        comma_short_self_name(card_name).unwrap_or_else(|| alchemy_effective_name(card_name));
    let words: Vec<&str> = effective_name.split_whitespace().collect();
    // Structural printed-name words, including quoted nicknames, must be proper
    // name components. A capitalized role noun can lead this multiword form;
    // the separate single-word fallback keeps its rules-vocabulary exclusions.
    if words.len() < 3
        || !words.iter().all(|word| {
            word.trim_start_matches(['\"', '“'])
                .chars()
                .next()
                .is_some_and(char::is_uppercase)
        })
    {
        return None;
    }
    let first = words[0];
    let last = *words.last()?;
    let lower_first = first.to_lowercase();
    if first.eq_ignore_ascii_case(last)
        || matches!(
            lower_first.as_str(),
            "the" | "a" | "an" | "of" | "in" | "on" | "to" | "for" | "at" | "by"
        )
        || is_core_type_name(&lower_first)
        || is_supertype_word(&lower_first)
        || is_rules_vocabulary_word(&lower_first)
        || is_subtype_word(&lower_first)
    {
        return None;
    }
    Some(format!("{first} {last}"))
}

/// CR 201.5c: only a shortened name *used to refer to the card* is treated as
/// its name. A word that is Oracle rules vocabulary — an imperative instruction
/// verb ("Return all …", "Search your library …") or a keyword ("Storm" on its
/// own line, CR 702.40a; "gain fear") — keeps that rules meaning wherever it
/// appears, so it is never derived as a printed shortened name, even when it is
/// the leading word of the card's name ("Return of the Nightstalkers", "Storm of
/// Memories", "Search for Tomorrow").
///
/// The single vocabulary guard shared by every derived single-word short-name
/// strategy in [`normalize_card_name_refs_reporting`] (the "of" short name, the
/// first-and-last-word compound, and the first-word fallback). `candidate_lower`
/// must already be lowercase.
fn is_rules_vocabulary_word(candidate_lower: &str) -> bool {
    nom_primitives::is_keyword_word(candidate_lower)
        || nom_primitives::is_verb_word(candidate_lower)
        // CR 702: the full keyword registry, beyond the evergreen subset that
        // `is_keyword_word` covers (e.g. "storm", "gift", "training").
        || !matches!(
            candidate_lower.parse::<crate::types::keywords::Keyword>(),
            Ok(crate::types::keywords::Keyword::Unknown(_))
        )
}

/// Replace all occurrences of `needle` in `haystack` with `replacement`,
/// case-sensitively, only at word boundaries.
fn replace_all_words_case_sensitive(haystack: &str, needle: &str, replacement: &str) -> String {
    let needle_len = needle.len();
    let mut result = String::with_capacity(haystack.len());
    let mut last_end = 0;

    for (pos, _) in haystack.match_indices(needle) {
        let end = pos + needle_len;
        let at_word_start = pos == 0 || !haystack.as_bytes()[pos - 1].is_ascii_alphanumeric();
        let at_word_end =
            end == haystack.len() || !haystack.as_bytes()[end].is_ascii_alphanumeric();
        if at_word_start && at_word_end && pos >= last_end {
            result.push_str(&haystack[last_end..pos]);
            result.push_str(replacement);
            last_end = end;
        }
    }
    if last_end == 0 {
        return haystack.to_string();
    }
    result.push_str(&haystack[last_end..]);
    result
}

fn follows_subtype_status_qualifier(haystack: &str, pos: usize) -> bool {
    let before = haystack[..pos].trim_end();
    let last_word = before
        .rsplit(|c: char| !c.is_ascii_alphabetic())
        .next()
        .unwrap_or("");
    ["attacking", "blocking", "tapped", "untapped", "unblocked"]
        .iter()
        .any(|qualifier| last_word.eq_ignore_ascii_case(qualifier))
}

/// nom combinator: an article or quantifier that introduces a type noun phrase
/// ("a", "an", "another", "other", "target", "each", "all", "any"). Longest
/// match first within shared prefixes ("another"/"any"/"an" before "a").
fn parse_type_noun_determiner(i: &str) -> OracleResult<'_, ()> {
    value(
        (),
        alt((
            tag("another"),
            tag("any"),
            tag("all"),
            tag("an"),
            tag("a"),
            tag("other"),
            tag("target"),
            tag("each"),
        )),
    )
    .parse(i)
}

/// CR 201.5c + CR 205.3a: an occurrence directly preceded by an article or
/// quantifier ("Sacrifice a Wall", "destroy target Knight", "another Cleric you
/// control") is a subtype noun naming a class of objects, not the card's
/// shortened name — a name used to refer to the card takes no determiner. "this
/// <word>" is deliberately absent: "this Case" names the card itself, so it
/// still normalizes. Per-occurrence sibling of `follows_subtype_status_qualifier`.
/// `pos` is the byte index where the matched word starts.
fn follows_type_noun_determiner(haystack: &str, pos: usize) -> bool {
    let before = haystack[..pos].trim_end();
    let last_word = before
        .rsplit(|c: char| !c.is_ascii_alphabetic())
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    let matched = all_consuming(parse_type_noun_determiner)
        .parse(last_word.as_str())
        .is_ok();
    matched
}

/// nom combinator: match the type-addition marker
/// "in addition to {pronoun} other [colors and ][creature ]types".
///
/// Pronoun axis (its/their/his/her) and type-scope axis (colors and?, creature?)
/// are independent dimensions composed with `alt` + `opt` — not enumerated as
/// the N×M cross product. Mirrors `parse_in_addition_other_types_marker` in
/// oracle_effect/animation.rs.
fn parse_in_addition_type_probe(i: &str) -> OracleResult<'_, ()> {
    (
        tag("in addition to "),
        alt((tag("its"), tag("their"), tag("his"), tag("her"))),
        tag(" other "),
        opt(tag("colors and ")),
        opt(tag("creature ")),
        tag("types"),
    )
        .parse(i)
        .map(|(rest, _)| (rest, ()))
}

/// CR 205.1b + CR 201.5: A subtype-word card name immediately followed by
/// "in addition to its other types" is the creature TYPE being added to a
/// permanent ("becomes a Coward in addition to its other types" — Coward),
/// NOT a self-reference. Keep that occurrence literal so the type-change
/// parser reads it as `AddSubtype(<name>)`; other occurrences of the same word
/// (e.g. a genuine "When Coward dies" self-reference) still normalize to `~`.
/// This is the per-occurrence analogue of the card-level
/// `subtype_in_type_change_context` suppression on the "of"-based short-name
/// path. `end` is the byte index just past the matched word.
fn precedes_type_addition_clause(haystack: &str, end: usize) -> bool {
    let lower = haystack[end..].trim_start().to_ascii_lowercase();
    parse_in_addition_type_probe(&lower).is_ok()
}

/// CR 205.3j + CR 205.2: A subtype-word occurrence immediately followed by a
/// core-type word is a TYPE reference ("a Gideon planeswalker", "Sliver
/// creatures"), never a self-reference — the type-adjective position is
/// grammatically incompatible with a name subject, which is always followed
/// by a verb ("Gideon becomes …"). Keep such occurrences literal so
/// type-phrase parsers (e.g. the "you control a Gideon planeswalker"
/// condition on Gideon of the Trials' emblem) can read the subtype.
/// Per-occurrence sibling of `precedes_type_addition_clause`.
///
/// CR 205.2a + CR 205.3h + CR 109.2a / CR 109.2b: the informational "card"/"spell" nouns are
/// core-type names in this vocabulary (`is_core_type_name`) and ARE type
/// references here — "a Curse card" names the searched card's subtype exactly
/// like "a Gideon planeswalker" names the planeswalker type. They are therefore
/// no longer carved out: keeping the subtype literal is what lets the search
/// filter parse its base noun phrase at all (Curse of Misfortunes). The
/// object-level "is this card a subtype name?" suppression stays separate
/// (`subtype_in_type_change_context`), so future cards of this shape are handled
/// by the same grammar rather than by a card-name special case.
/// `end` is the byte index just past the matched word.
fn precedes_core_type_word(haystack: &str, end: usize) -> bool {
    let next_word = haystack[end..]
        .split_whitespace()
        .next()
        .unwrap_or("")
        .trim_matches(|c: char| !c.is_ascii_alphanumeric())
        .to_ascii_lowercase();
    // Accept the regular plural too ("Sliver creatures").
    [
        next_word.as_str(),
        // allow-noncombinator: plural fold on a word already extracted by split_whitespace (structural, not parsing dispatch)
        next_word.strip_suffix('s').unwrap_or(""),
    ]
    .iter()
    .any(|word| is_core_type_name(word))
}

/// CR 303.4b + CR 303.4m + CR 205.3h: A subtype-word occurrence immediately
/// followed by the attachment qualifier " attached to " is a TYPE reference
/// ("a Curse attached to enchanted player" — Curse of Misfortunes' reference
/// population; CR 303.4b defines the object or player an Aura is attached to as
/// "enchanted"), not a self-reference. Per-occurrence sibling of
/// `precedes_core_type_word` and `precedes_type_addition_clause`; the qualifier
/// itself is parsed by the shared `oracle_nom::quantity` tail combinator, so
/// this guard only decides WHETHER the occurrence is a type reference.
/// `end` is the byte index just past the matched word.
fn precedes_attachment_qualifier(haystack: &str, end: usize) -> bool {
    // `tag_no_case` (the established case-insensitive phrase matcher) keeps this
    // allocation-free; the phrase is ASCII, so its folding is identical to the
    // lowercased-`tag` form.
    preceded(space1::<_, OracleError<'_>>, tag_no_case("attached to "))
        .parse(&haystack[end..])
        .is_ok()
}

fn replace_all_words_case_sensitive_preserving_subtype_status_refs(
    haystack: &str,
    needle: &str,
    replacement: &str,
) -> String {
    let needle_len = needle.len();
    let mut result = String::with_capacity(haystack.len());
    let mut last_end = 0;

    for (pos, _) in haystack.match_indices(needle) {
        let end = pos + needle_len;
        let at_word_start = pos == 0 || !haystack.as_bytes()[pos - 1].is_ascii_alphanumeric();
        let at_word_end =
            end == haystack.len() || !haystack.as_bytes()[end].is_ascii_alphanumeric();
        if at_word_start
            && at_word_end
            && pos >= last_end
            && !follows_subtype_status_qualifier(haystack, pos)
            && !follows_type_noun_determiner(haystack, pos)
            && !precedes_type_addition_clause(haystack, end)
            && !precedes_core_type_word(haystack, end)
            && !precedes_attachment_qualifier(haystack, end)
        {
            result.push_str(&haystack[last_end..pos]);
            result.push_str(replacement);
            last_end = end;
        }
    }
    if last_end == 0 {
        return haystack.to_string();
    }
    result.push_str(&haystack[last_end..]);
    result
}

/// CR 201.5c + CR 205.3j / CR 205.3m: a single-word printed (short) name
/// refers to the card only where it is used as a name. When that word is also
/// a subtype, type-reference occurrences ("each Garruk you control",
/// "non-Gideon creatures", "a Lukka planeswalker") stay literal via the
/// preserving replacer's guards; a non-subtype word ("target Charix") is the
/// card's name wherever it appears in its printed case.
fn replace_single_word_self_name(haystack: &str, name: &str) -> String {
    if is_subtype_word(&name.to_lowercase()) {
        replace_all_words_case_sensitive_preserving_subtype_status_refs(haystack, name, "~")
    } else {
        replace_all_words_case_sensitive(haystack, name, "~")
    }
}

/// Replace all occurrences of `needle` in `haystack` with `replacement`,
/// case-insensitively, only at word boundaries (start/end of string, non-alphanumeric chars).
fn replace_all_words(haystack: &str, needle: &str, replacement: &str) -> String {
    let lower_haystack = haystack.to_lowercase();
    let lower_needle = needle.to_lowercase();
    let needle_len = needle.len();
    let mut result = String::with_capacity(haystack.len());
    let mut last_end = 0;

    for (pos, _) in lower_haystack.match_indices(&lower_needle) {
        let end = pos + needle_len;
        let at_word_start = pos == 0 || !haystack.as_bytes()[pos - 1].is_ascii_alphanumeric();
        let at_word_end =
            end == haystack.len() || !haystack.as_bytes()[end].is_ascii_alphanumeric();
        if at_word_start && at_word_end && pos >= last_end {
            result.push_str(&haystack[last_end..pos]);
            result.push_str(replacement);
            last_end = end;
        }
    }
    if last_end == 0 {
        return haystack.to_string();
    }
    result.push_str(&haystack[last_end..]);
    result
}

/// Zone nouns that appear after a possessive in Oracle text ("your library", etc.).
const POSSESSIVE_ZONE_NOUNS: &[&str] = &[
    "library",
    "hand",
    "graveyard",
    "battlefield",
    "exile",
    "stack",
];

/// Returns true when case-insensitively replacing `short_name` would rewrite a
/// possessive zone phrase ("your library") rather than a card self-reference.
fn of_short_name_collides_with_possessive_zone_phrase(text: &str, short_name: &str) -> bool {
    let lower_short = short_name.to_ascii_lowercase();
    if !POSSESSIVE_ZONE_NOUNS.contains(&lower_short.as_str()) {
        return false;
    }
    let lower_text = text.to_ascii_lowercase();
    POSSESSIVES.iter().any(|possessive| {
        let phrase = format!("{possessive} {lower_short}");
        nom_primitives::scan_contains(&lower_text, &phrase)
    })
}

// CR 201.5: A card's Oracle text uses its name to refer to itself.
/// Normalize all self-references in Oracle text to `~`.
///
/// Handles full card name, Alchemy A- prefix, comma-based legendary short names
/// ("Haliya, Guided by Light" → "Haliya"), "of"-based short names
/// ("Rosie Cotton of South Lane" → "Rosie Cotton"), and first-word short names
/// ("Sharuum the Hegemon" → "Sharuum"), plus generic phrases like "this creature".
const RING_TEMPTS_YOU_PLACEHOLDER: &str = "\u{E0000}";

// CR 701.54d: "Whenever the Ring tempts you" abilities trigger from the
// temptation event, so this rules phrase must survive self-reference
// normalization even on cards whose names contain "Ring".
fn mask_ring_tempts_you_phrase(text: &str) -> String {
    const PHRASE: &str = "the ring tempts you";
    let lower = text.to_ascii_lowercase();
    if !lower.contains(PHRASE) {
        return text.to_string();
    }

    let mut masked = String::with_capacity(text.len());
    let mut rest = text;
    let mut lower_rest = lower.as_str();
    while let Some(idx) = lower_rest.find(PHRASE) {
        masked.push_str(&rest[..idx]);
        masked.push_str(RING_TEMPTS_YOU_PLACEHOLDER);
        rest = &rest[idx + PHRASE.len()..];
        lower_rest = &lower_rest[idx + PHRASE.len()..];
    }
    masked.push_str(rest);
    masked
}

fn unmask_ring_tempts_you_phrase(text: String) -> String {
    text.replace(RING_TEMPTS_YOU_PLACEHOLDER, "the ring tempts you")
}

const KEYWORD_ACTION_PLACEHOLDER: &str = "\u{E0001}";
const SAY_PHRASE_PLACEHOLDER: &str = "\u{E0005}";

/// Un-card (no CR entry): the grammatical form that introduces VERBATIM player
/// speech — a speech verb (`say` / `says`), a space, and a double-quoted phrase
/// (Toy Boat's "Say \"Toy Boat\" quickly", Rod of Spanking's "unless that
/// player says \"…\""). Returns the byte offset of the quoted body (just past
/// the opening quote) and the body's byte length.
///
/// Recognition is grammatical, so it is a nom combinator like the adjacent
/// named-literal recognizers rather than a string-tail check. The caller scans
/// word boundaries, which is what keeps `essay "…"` out without a manual
/// boundary test here.
fn parse_say_phrase_literal(input: &str) -> OracleResult<'_, (usize, usize)> {
    let (after_verb, _) = alt((tag::<_, _, OracleError<'_>>("says "), tag("say "))).parse(input)?;
    let (after_open, _) = tag("\"").parse(after_verb)?;
    let body_start = input.len() - after_open.len();
    let (after_body, body) = take_until("\"").parse(after_open)?;
    let (rest, _) = tag("\"").parse(after_body)?;
    Ok((rest, (body_start, body.len())))
}

/// Offset of the next spoken phrase's body and its length, tried at each word
/// boundary of `lower` (the shared scan idiom).
fn next_say_phrase_literal(lower: &str) -> Option<(usize, usize)> {
    nom_primitives::scan_at_word_boundaries_with_offset(lower, parse_say_phrase_literal)
        .map(|(offset, (body_start, body_len), _)| (offset + body_start, body_len))
}

/// Un-card: a phrase a player must SAY is verbatim speech, not a card-name
/// reference — CR 201.5 governs a name written in rules text, not words spoken
/// aloud. Toy Boat prints `Cumulative upkeep—Say "Toy Boat" quickly.`, and
/// without this mask the card's own name inside the quote collapses to `~`, so
/// the payer would be asked to say "~". Mask the quoted body of every `say …`
/// here and restore it after normalization; [`parse_say_phrase_payment`]
/// (in the effect parser) then sees the printed phrase.
fn mask_say_phrase_literal_spans(text: &str) -> (String, Vec<String>) {
    let lower = text.to_ascii_lowercase();
    let mut masked = String::with_capacity(text.len());
    let mut originals: Vec<String> = Vec::new();
    let mut rest = text;
    let mut lower_rest = lower.as_str();
    while let Some((body_start, body_len)) = next_say_phrase_literal(lower_rest) {
        let body_end = body_start + body_len;
        masked.push_str(&rest[..body_start]);
        masked.push_str(SAY_PHRASE_PLACEHOLDER);
        originals.push(rest[body_start..body_end].to_string());
        rest = &rest[body_end..];
        lower_rest = &lower_rest[body_end..];
    }
    masked.push_str(rest);
    (masked, originals)
}

/// Restore the verbatim spoken phrases masked by
/// [`mask_say_phrase_literal_spans`], in the order they were captured.
fn unmask_say_phrase_literal_spans(text: String, originals: &[String]) -> String {
    let mut result = text;
    for original in originals {
        result = result.replacen(SAY_PHRASE_PLACEHOLDER, original, 1);
    }
    result
}
const CARD_NAMED_LITERAL_PLACEHOLDER: &str = "\u{E0002}";
const KEYWORD_ACTION_WALKER_PLACEHOLDER: &str = "\u{E0003}";

/// CR 701.40a / CR 701.58a / CR 701.62a: A handful of cards are *named* after a
/// keyword action ("Manifest Dread" → "Manifest dread.", "Cloak" → "Cloak …").
/// Multi-word self-reference normalization is case-insensitive, so it would
/// rewrite the card's own primary keyword-action verb to `~`, producing the
/// nonsensical body "~." and a parse gap. Mask the keyword-action phrase the
/// same way the Ring temptation phrase is protected, but ONLY when the card
/// name *is* that keyword action — a keyword phrase that merely appears in the
/// body of an unrelated card never collides with `~` normalization, so the
/// narrow guard avoids touching every other card. The phrase is restored after
/// normalization so the dispatcher sees the real keyword-action text.
fn mask_card_name_keyword_action(text: &str, card_name: &str) -> Option<(String, Vec<String>)> {
    // CR 701.13a / CR 701.19a / CR 701.40a / CR 701.58a / CR 701.62a: keyword
    // actions whose phrasing can be an entire card name. These are full
    // keyword-action verb phrases, not bare nouns, so an exact (case-insensitive)
    // card-name match is unambiguous. "exile" (CR 701.13a) is the card Exile and
    // "regenerate" (CR 701.19a) is the card Regenerate — without masking, the
    // leading verb collapses to the self-reference `~` and the effect ("Exile
    // target nonwhite attacking creature.") parses to a bare, verbless
    // `~ target nonwhite attacking creature`.
    const KEYWORD_ACTIONS: &[&str] =
        &["manifest dread", "cloak", "manifest", "regenerate", "exile"];
    let name_lower = card_name.trim().to_ascii_lowercase();
    // allow-noncombinator: Iterator::find over the keyword-action table (slice
    // selection), not string-dispatch parsing.
    let &phrase = KEYWORD_ACTIONS.iter().find(|kw| name_lower == **kw)?;

    let lower = text.to_ascii_lowercase();
    let mut masked = String::with_capacity(text.len());
    // Original-cased slices captured per masked occurrence, restored in order so
    // the dispatcher sees the printed casing ("Manifest dread.").
    let mut originals: Vec<String> = Vec::new();
    let mut rest = text;
    let mut lower_rest = lower.as_str();
    // allow-noncombinator: structural occurrence-masking before `~` normalization
    // (mirrors `mask_ring_tempts_you_phrase`), not parsing dispatch.
    while let Some(idx) = lower_rest.find(phrase) {
        // CR 201.5 boundary: only mask a free-standing occurrence of the
        // keyword phrase (the body verb), never a substring inside a longer
        // word (so "manifested"/"cloaked" are left intact).
        let before_ok = idx == 0
            || !rest[..idx]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_alphanumeric());
        let after = idx + phrase.len();
        let after_ok = after >= rest.len()
            || !rest[after..]
                .chars()
                .next()
                .is_some_and(|c| c.is_alphanumeric());
        if before_ok && after_ok {
            masked.push_str(&rest[..idx]);
            masked.push_str(KEYWORD_ACTION_PLACEHOLDER);
            originals.push(rest[idx..after].to_string());
        } else {
            masked.push_str(&rest[..after]);
        }
        rest = &rest[after..];
        lower_rest = &lower_rest[after..];
    }
    masked.push_str(rest);
    Some((masked, originals))
}

/// Restore the original-cased keyword-action occurrences masked by
/// [`mask_card_name_keyword_action`], in the order they were captured.
fn unmask_card_name_keyword_action(text: String, originals: &[String]) -> String {
    let mut result = text;
    for original in originals {
        result = result.replacen(KEYWORD_ACTION_PLACEHOLDER, original, 1);
    }
    result
}

/// Which flavour of literal-name span a prefix opens.
///
/// A **token**'s name is followed by the inline clauses
/// that define the token in place ("… with \"…\"", "… that's attacking",
/// "… attached to …"), so its span ends at those clauses. A **card filter**'s
/// name is not defined in place, and real card names contain exactly those
/// words ("Once More with Feeling", "All That Glitters") — ending its span
/// there would truncate the name. The two therefore need different boundaries,
/// which is why the prefix parser reports which one it matched instead of
/// letting the caller guess from the text.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum NamedLiteralKind {
    CardFilter,
    Token,
    /// CR 111.3 + CR 111.4: the head of a `create` / `creates` clause, between
    /// the verb and the noun `token`. In a token-creating instruction it holds
    /// the token's count, its status and the characteristics the effect sets,
    /// its name included, so a card name there is the token's name, not a
    /// self-reference (CR 201.5 / CR 201.5c). The same span also opens on
    /// trigger and replacement conditions ("Whenever you create one or more
    /// tokens", "it creates twice that many of those tokens"), whose heads
    /// hold no self-reference either. Its span ends at that noun.
    CreatedTokenHead,
}

/// Parse a token's late `with <keywords> named <name>` prefix.
///
/// The `with` clause must actually grant at least one token keyword. That keeps
/// `named` operands in a token's count/filter/follow-up text out of the literal
/// name mask, and deliberately reuses the classifier that token parsing uses.
fn parse_late_token_named_literal_prefix(
    input: &str,
) -> OracleResult<'_, (usize, NamedLiteralKind)> {
    let start = input;
    let (input, _) = alt((tag("token with "), tag("tokens with "))).parse(input)?;
    let (input, _keywords) = verify(
        recognize(many_till(anychar, peek(tag(" named ")))),
        |keywords: &&str| parse_complete_token_keyword_list(keywords).is_some(),
    )
    .parse(input)?;
    let (input, _) = tag(" named ").parse(input)?;
    Ok((input, (start.len() - input.len(), NamedLiteralKind::Token)))
}

/// The noun `token` / `tokens` as a whole word, on the lowercase shadow.
fn created_token_noun_word(input: &str) -> OracleResult<'_, ()> {
    value(
        (),
        (
            tag("token"),
            opt(tag("s")),
            not(satisfy(|c: char| c.is_alphanumeric())),
        ),
    )
    .parse(input)
}

/// Parse the `create ` / `creates ` verb that opens a token-creating
/// instruction's head, on the lowercase shadow.
///
/// CR 111.4 + CR 201.5 / CR 201.5c: what a token-creating instruction prints between the
/// verb and the noun `token` is the token's count, its status and the
/// characteristics the effect sets, its name included, so a shortened or full
/// card name there is the token's name, not a reference to the creating card: Stangg's "create Stangg Twin, a legendary 3/4 …
/// token", Li'l Giri Saves the Day's "create Li'l Giri, a legendary 1/1 …
/// token" and Black Lotus Lounge's "create a Black Lotus artifact token".
///
/// Matches only when the head is non-empty and the noun is reached before a
/// sentence end, a quote, a cost/loyalty colon or a line break, so the span
/// never crosses into another clause. The returned length covers the verb
/// only; the span after it ends at
/// [`NamedLiteralKind::CreatedTokenHead`]'s boundary, the same noun.
fn parse_created_token_head_prefix(input: &str) -> OracleResult<'_, (usize, NamedLiteralKind)> {
    let (rest, verb) = recognize(alt((tag("creates "), tag("create ")))).parse(input)?;
    let (rest, _) = not(created_token_noun_word).parse(rest)?;
    let (rest, _) = peek(many_till(
        none_of(".\":;\n"),
        preceded(char(' '), created_token_noun_word),
    ))
    .parse(rest)?;
    Ok((rest, (verb.len(), NamedLiteralKind::CreatedTokenHead)))
}

fn parse_card_named_literal_prefix(input: &str) -> OracleResult<'_, (usize, NamedLiteralKind)> {
    alt((
        // CR 201.2a + CR 201.5c: a meld RESULT name ("meld them into Titania,
        // Gaea Incarnate") is a distinct object's literal name, not a self-ref to
        // the instigator. Mask it during `~` normalization so a legend whose
        // result shares its pre-comma short name (Titania, Voice of Gaea →
        // "Titania, Gaea Incarnate"; Urza, Lord Protector → "Urza, Planeswalker")
        // is not folded to "~, …" — a corrupted result string that later misses
        // the runtime meld-result registry lookup (green-but-dead). The name span
        // terminates at "." (`parse_card_named_clause_boundary`), so the whole
        // comma-bearing result masks as one unit. Results that share no token with
        // the instigator (Gisela → Brisela) are already clean; the mask is a no-op
        // for them. Improvement-only for the activated melds' result string
        // (Urza, Lord Protector) — their activated-meld runtime path is unchanged.
        value(
            ("meld them into ".len(), NamedLiteralKind::CardFilter),
            tag("meld them into "),
        ),
        // The token-creation template writes the noun "token" immediately before
        // "named", whatever type words precede it ("create a
        // legendary black Aura Curse enchantment token named Selenia's Curse").
        // Anchoring on that noun covers the whole class in one rule instead of
        // enumerating every type-word combination that can lead up to it.
        value(
            ("tokens named ".len(), NamedLiteralKind::Token),
            tag("tokens named "),
        ),
        value(
            ("token named ".len(), NamedLiteralKind::Token),
            tag("token named "),
        ),
        parse_late_token_named_literal_prefix,
        value(
            ("permanents named ".len(), NamedLiteralKind::CardFilter),
            tag("permanents named "),
        ),
        value(
            ("permanent named ".len(), NamedLiteralKind::CardFilter),
            tag("permanent named "),
        ),
        value(
            ("creatures named ".len(), NamedLiteralKind::CardFilter),
            tag("creatures named "),
        ),
        value(
            ("creature named ".len(), NamedLiteralKind::CardFilter),
            tag("creature named "),
        ),
        value(
            ("artifacts named ".len(), NamedLiteralKind::CardFilter),
            tag("artifacts named "),
        ),
        value(
            ("artifact named ".len(), NamedLiteralKind::CardFilter),
            tag("artifact named "),
        ),
        value(
            ("enchantments named ".len(), NamedLiteralKind::CardFilter),
            tag("enchantments named "),
        ),
        value(
            ("enchantment named ".len(), NamedLiteralKind::CardFilter),
            tag("enchantment named "),
        ),
        value(
            ("lands named ".len(), NamedLiteralKind::CardFilter),
            tag("lands named "),
        ),
        value(
            ("land named ".len(), NamedLiteralKind::CardFilter),
            tag("land named "),
        ),
        value(
            ("spells named ".len(), NamedLiteralKind::CardFilter),
            tag("spells named "),
        ),
        value(
            ("spell named ".len(), NamedLiteralKind::CardFilter),
            tag("spell named "),
        ),
        value(
            ("cards named ".len(), NamedLiteralKind::CardFilter),
            tag("cards named "),
        ),
        value(
            ("card named ".len(), NamedLiteralKind::CardFilter),
            tag("card named "),
        ),
    ))
    .parse(input)
}

fn parse_card_named_article(input: &str) -> OracleResult<'_, ()> {
    value((), alt((tag("a "), tag("another ")))).parse(input)
}

fn parse_card_named_list_boundary(input: &str) -> OracleResult<'_, ()> {
    let (input, _) = space1::<_, OracleError<'_>>(input)?;
    let (input, _) = alt((tag("and"), tag("or"))).parse(input)?;
    let (input, _) = space1::<_, OracleError<'_>>(input)?;
    let (input, _) = opt(parse_card_named_article).parse(input)?;
    let (input, _) = parse_card_named_literal_prefix(input)?;
    Ok((input, ()))
}

fn parse_card_named_zone_qualifier(input: &str) -> OracleResult<'_, ()> {
    value(
        (),
        alt((
            tag("your "),
            tag("their "),
            tag("his "),
            tag("her "),
            tag("that player's "),
            tag("target player's "),
            tag("a player's "),
            tag("each player's "),
            tag("its owner's "),
            tag("an opponent's "),
            tag("each opponent's "),
            tag("opponent's "),
            tag("the "),
            tag("a "),
        )),
    )
    .parse(input)
}

fn parse_card_named_possessed_zone(input: &str) -> OracleResult<'_, ()> {
    let (input, _) = opt(parse_card_named_zone_qualifier).parse(input)?;
    let (input, _) = alt((
        tag("hands"),
        tag("hand"),
        tag("graveyards"),
        tag("graveyard"),
        tag("libraries"),
        tag("library"),
    ))
    .parse(input)?;
    Ok((input, ()))
}

fn parse_card_named_any_zone(input: &str) -> OracleResult<'_, ()> {
    alt((
        value((), tag("the battlefield")),
        value((), tag("battlefield")),
        value((), tag("exile")),
        parse_card_named_possessed_zone,
    ))
    .parse(input)
}

fn parse_card_named_zone_tail_boundary(input: &str) -> OracleResult<'_, ()> {
    if input.is_empty() {
        return Ok((input, ()));
    }
    value(
        (),
        peek(alt((
            tag("."),
            tag(","),
            tag(";"),
            tag(":"),
            tag(" tapped"),
            tag(" face down"),
            tag(" under "),
            tag(" this way"),
            tag(" and "),
            tag(" then "),
        ))),
    )
    .parse(input)
}

fn parse_card_named_zone_boundary(input: &str) -> OracleResult<'_, ()> {
    let (input, _) = space1::<_, OracleError<'_>>(input)?;
    let (input, _) = alt((
        value((), (tag("into "), parse_card_named_any_zone)),
        value((), (tag("onto "), parse_card_named_any_zone)),
        value((), (tag("from "), parse_card_named_any_zone)),
        value((), (tag("in "), parse_card_named_any_zone)),
    ))
    .parse(input)?;
    let (input, _) = parse_card_named_zone_tail_boundary(input)?;
    Ok((input, ()))
}

fn parse_card_named_revealed_boundary(input: &str) -> OracleResult<'_, ()> {
    let (input, _) = space1::<_, OracleError<'_>>(input)?;
    let (input, _) = alt((tag("was"), tag("were"))).parse(input)?;
    let (input, _) = space1::<_, OracleError<'_>>(input)?;
    let (input, _) = tag("revealed").parse(input)?;
    Ok((input, ()))
}

fn parse_card_named_turn_boundary(input: &str) -> OracleResult<'_, ()> {
    let (input, _) = space1::<_, OracleError<'_>>(input)?;
    let (input, _) = alt((tag("this turn"), tag("this game"))).parse(input)?;
    Ok((input, ()))
}

fn parse_card_named_comma_instruction_boundary(input: &str) -> OracleResult<'_, ()> {
    let (input, _) = tag(", ").parse(input)?;
    let (input, _) = alt((
        tag("reveal "),
        tag("put "),
        tag("sacrifice "),
        tag("then "),
        tag("you "),
        tag("it "),
        tag("that "),
        tag("this "),
    ))
    .parse(input)?;
    Ok((input, ()))
}

fn parse_card_named_clause_boundary(input: &str) -> OracleResult<'_, ()> {
    value((), alt((tag("."), tag(":")))).parse(input)
}

/// The clauses that define a freshly created token stand right behind its name
/// and are not part of it. Terminating the token's literal span here
/// keeps the mask off the surrounding text, so a quoted granted body still gets
/// its own self-reference normalization.
///
/// Deliberately NOT applied to card-filter spans (see [`NamedLiteralKind`]): a
/// bare comma is likewise excluded, because token names carry one
/// ("Icingdeath, Frost Tongue").
fn parse_token_named_literal_boundary(input: &str) -> OracleResult<'_, ()> {
    let (input, _) = space1::<_, OracleError<'_>>(input)?;
    let (input, _) = alt((
        value((), (tag("with"), space1)),
        value((), (tag("attached"), space1)),
        value(
            (),
            (tag("that"), alt((value((), space1), value((), tag("'s "))))),
        ),
    ))
    .parse(input)?;
    Ok((input, ()))
}

fn parse_card_named_literal_boundary(input: &str, kind: NamedLiteralKind) -> OracleResult<'_, ()> {
    match kind {
        // CR 111.4: a created token's head ends at the noun `token` and only
        // there; none of the card-filter boundaries applies inside it.
        NamedLiteralKind::CreatedTokenHead => {
            preceded(char(' '), created_token_noun_word).parse(input)
        }
        NamedLiteralKind::Token => alt((
            parse_token_named_literal_boundary,
            parse_card_named_shared_literal_boundary,
        ))
        .parse(input),
        NamedLiteralKind::CardFilter => parse_card_named_shared_literal_boundary(input),
    }
}

/// The boundaries that end both a card-filter name and a `token named` name.
fn parse_card_named_shared_literal_boundary(input: &str) -> OracleResult<'_, ()> {
    alt((
        parse_card_named_list_boundary,
        parse_card_named_zone_boundary,
        parse_card_named_revealed_boundary,
        parse_card_named_turn_boundary,
        parse_card_named_comma_instruction_boundary,
        parse_card_named_clause_boundary,
    ))
    .parse(input)
}

fn next_card_named_literal_prefix(lower: &str) -> Option<(usize, usize, NamedLiteralKind)> {
    lower.char_indices().find_map(|(idx, _)| {
        let is_word_boundary = idx == 0
            || lower[..idx]
                .chars()
                .next_back()
                .is_none_or(|c| !c.is_alphanumeric());
        // The created-token head is tried here, not inside
        // `parse_card_named_literal_prefix`: `parse_card_named_list_boundary`
        // reuses that function, and "… and create …" must not end a card-filter
        // name.
        is_word_boundary
            .then(|| {
                alt((
                    parse_card_named_literal_prefix,
                    parse_created_token_head_prefix,
                ))
                .parse(&lower[idx..])
                .ok()
            })
            .flatten()
            .map(|(_, (prefix_len, kind))| (idx, prefix_len, kind))
    })
}

fn card_named_literal_span_len(lower: &str, kind: NamedLiteralKind) -> usize {
    lower
        .char_indices()
        .find_map(|(idx, _)| {
            parse_card_named_literal_boundary(&lower[idx..], kind)
                .is_ok()
                .then_some(idx)
        })
        .unwrap_or(lower.len())
}

/// CR 201.2 / CR 201.5: the text after "[object] named ..." is a literal name,
/// not a self-reference to the source card. Mask only that literal name span
/// while `normalize_card_name_refs` runs so first-word fallback cannot rewrite
/// cards like Emerald Collector's "Mox Emerald" into "Mox ~" or Kookus's
/// "Keeper of Kookus" into "Keeper of ~".
///
/// CR 111.4: a spell or ability that creates a token sets its name. Token names
/// are therefore masked the same way — the name a card gives the token is a
/// literal name, never a reference back to the creating card, even when it
/// embeds the creator's own name (Selenia, the Cursed Heart → "Selenia's
/// Curse"). Their spans end at [`parse_token_named_literal_boundary`].
///
/// CR 111.3 + CR 111.4: the head of every token-creating instruction — the text
/// between the create verb and the noun `token` — is masked too
/// ([`NamedLiteralKind::CreatedTokenHead`]). Its preamble form names the token
/// before its description (Volo, Itinerant Scholar → "Volo's Journal"; Stangg →
/// "Stangg Twin"), and its descriptor form names it by the word before its
/// types (Windmill Slam → "Windmill"). The head span ends at the noun, so a
/// self-reference after it ("a copy of Living Laser") still normalizes; a
/// `token named` name behind the noun is then masked as its own span.
fn mask_card_named_literal_spans(text: &str) -> (String, Vec<String>) {
    let lower = text.to_ascii_lowercase();
    let mut masked = String::with_capacity(text.len());
    let mut originals = Vec::new();
    let mut rest = text;
    let mut lower_rest = lower.as_str();

    while let Some((idx, prefix_len, kind)) = next_card_named_literal_prefix(lower_rest) {
        let name_start = idx + prefix_len;
        let name_len = card_named_literal_span_len(&lower_rest[name_start..], kind);
        if name_len == 0 {
            masked.push_str(&rest[..name_start]);
            rest = &rest[name_start..];
            lower_rest = &lower_rest[name_start..];
            continue;
        }

        let name_end = name_start + name_len;
        masked.push_str(&rest[..name_start]);
        masked.push_str(CARD_NAMED_LITERAL_PLACEHOLDER);
        originals.push(rest[name_start..name_end].to_string());
        rest = &rest[name_end..];
        lower_rest = &lower_rest[name_end..];
    }

    masked.push_str(rest);
    (masked, originals)
}

fn unmask_card_named_literal_spans(text: String, originals: &[String]) -> String {
    let mut result = text;
    for original in originals {
        result = result.replacen(CARD_NAMED_LITERAL_PLACEHOLDER, original, 1);
    }
    result
}

/// CR 701.71a: the walker word of an `empower <walker>` keyword action, on the
/// lowercase shadow. Returns the walker word; the span before it is the fixed
/// `"empower "` prefix.
fn parse_keyword_action_walker(input: &str) -> OracleResult<'_, &str> {
    preceded(tag("empower "), alpha1).parse(input)
}

/// Byte offset and length of the next keyword-action walker word, tried at each
/// word boundary of `lower` (word-boundary scanning idiom).
fn next_keyword_action_walker(lower: &str) -> Option<(usize, usize)> {
    lower.char_indices().find_map(|(idx, _)| {
        let is_word_boundary = idx == 0
            || lower[..idx]
                .chars()
                .next_back()
                .is_none_or(|c| !c.is_alphanumeric());
        is_word_boundary
            .then(|| parse_keyword_action_walker(&lower[idx..]).ok())
            .flatten()
            .map(|(_, walker)| (idx + "empower ".len(), walker.len()))
    })
}

/// CR 701.71a: "Empower Jace" names a keyword action; its walker word is not a
/// self-reference even on a card whose short name is "Jace" (Jace, Reality
/// Sculptor's "[+1]: Empower Jace X, …"). Mask the walker word while
/// `normalize_card_name_refs` runs, so every self-reference rewrite strategy
/// skips it, and restore the printed casing afterwards.
fn mask_keyword_action_walker_names(text: &str) -> (String, Vec<String>) {
    let lower = text.to_ascii_lowercase();
    let mut masked = String::with_capacity(text.len());
    let mut originals = Vec::new();
    let mut rest = text;
    let mut lower_rest = lower.as_str();

    while let Some((start, len)) = next_keyword_action_walker(lower_rest) {
        let end = start + len;
        masked.push_str(&rest[..start]);
        masked.push_str(KEYWORD_ACTION_WALKER_PLACEHOLDER);
        originals.push(rest[start..end].to_string());
        rest = &rest[end..];
        lower_rest = &lower_rest[end..];
    }

    masked.push_str(rest);
    (masked, originals)
}

fn unmask_keyword_action_walker_names(text: String, originals: &[String]) -> String {
    let mut result = text;
    for original in originals {
        result = result.replacen(KEYWORD_ACTION_WALKER_PLACEHOLDER, original, 1);
    }
    result
}

/// CR 201.5a: The granting-object self-reference marker. Emitted by
/// [`mask_granting_self_reference_in_quotes`] when a card's own printed name
/// appears in a self-reference (verb-object) position inside a *quoted granted
/// body*. Unlike the other placeholders in this module it is deliberately NOT
/// unmasked at the end of normalization — it survives into the parser and feeds
/// TWO channels:
///
/// * the TYPED channel — `parse_self_reference` (`oracle_nom/target.rs`) and the
///   cost self-ref combinators map it to `TargetFilter::GrantingObject`,
///   bound to the granting object by each Layer-6 grant's stamp; and
/// * the DISPLAY channel — [`render_granting_self_reference`], invoked from the
///   three production parse entry points `parser::oracle::parse_oracle_text`,
///   `game::effects::token::catalog_rules_text_abilities` and
///   `parser::oracle_effect::token::push_parsed_statics`, which render the
///   marker as the granting object's PRINTED name (the token's, at the token
///   entry point).
///
/// Naming all three entry points here makes the leak surface auditable from the
/// constant itself. The standing completeness authority for the display channel
/// is not this comment: it is `parser_oracle::render_net_effect_carrier_census` (integration)
/// (a new `Effect` variant, or a new variant on an intermediate payload enum,
/// reds it), `parser::oracle::tests::render_net_reaches_every_nested_description_carrier`
/// (a new description-bearing FIELD on an existing carrier reds it), and the
/// corpus-wide `serde_json` leak guards.
pub const GRANTING_SELF_PLACEHOLDER: &str = "\u{E0004}";

/// CR 201.5a + CR 201.5c: Render a granting-object self-reference for DISPLAY.
///
/// [`mask_granting_self_reference_in_quotes`] marks a granted quoted body's
/// by-name reference to its GRANTING object with [`GRANTING_SELF_PLACEHOLDER`],
/// keeping it distinct from the host self-reference `~`. The typed channel
/// consumes the marker as `TargetFilter::GrantingObject`; this is that channel's
/// display mirror — the marker renders as the granting object's PRINTED name, so
/// the client's host-name substitution (`~` -> the object the ability is on;
/// CR 201.5b, `client/src/utils/description.ts::renderDescription`) can never
/// capture a granter reference.
///
/// WHY PARSE TIME, NOT THE LAYER-6 GRANT (CR 201.5a, last sentence — "This is
/// also true if the second ability is copied onto a new object"):
/// `GrantAllActivatedAbilitiesOf` is retained until layer 6, then expanded
/// into one synthesized `GrantAbility` per donated ability, each emitted
/// with `source_id: recipient_id` (`game::layers::expand_granted_activated_abilities`).
/// Layer 6 stamps against that `source_id`, so a live name lookup there
/// would stamp the RE-GRANTING object's name rather than the original granter's.
/// The printed name resolved once, here, travels through the copy correctly.
///
/// CR 201.5c: a printed shortened name is treated as the card's full name, so
/// emitting the full printed name is correct even where the body printed a short
/// form ("Sacrifice Captain Kirk" on "Captain James T. Kirk").
///
/// PRECONDITION: `card_name` must be a real printed name. With an empty
/// (or empty-after-`A-`-strip) name there is nothing to render, so the marker is
/// left in place — a visible failure rather than a silently DELETED CR 201.5a
/// reference. `game::coverage`'s `normalize_for_matching` passes `""` in three
/// unit tests whose inputs carry no marker; production always passes a real name.
///
/// Single authority: every site that finalizes a display description calls this.
pub fn render_granting_self_reference(text: &str, card_name: &str) -> String {
    let printed = alchemy_effective_name(card_name);
    if printed.is_empty() {
        return text.to_string();
    }
    // allow-noncombinator: display-string sentinel rendering; not parsing dispatch.
    text.replace(GRANTING_SELF_PLACEHOLDER, printed)
}

/// CR 201.5a: the number of granter self-reference markers in `text` — the
/// counting twin of [`render_granting_self_reference`].
pub(crate) fn granting_self_reference_count(text: &str) -> usize {
    // allow-noncombinator: sentinel counting over a private-use marker, not parsing dispatch
    text.matches(GRANTING_SELF_PLACEHOLDER).count()
}

/// CR 201.5a: The positions in which a granted quoted body's own card name names
/// the GRANTING object. The masker is an ALLOWLIST: an in-quote name occurrence
/// is marked only when the text before it ends, on a word boundary, in one of
/// these; every other occurrence normalizes to `~` (the host). Each entry's
/// downstream consumer turns the placeholder into a granter symbol
/// (`TargetFilter::GrantingObject`, `ObjectScope::GrantingObject` or
/// `FilterProp::DistinctFrom`), except where the parser drops the consuming
/// clause (as in some `other than ` and `attach ` bodies) and the placeholder is
/// dropped with it.
const GRANTER_SELF_REF_VERB_PREFIXES: &[&str] = &[
    "sacrifice ",     // Sacrifice cost
    "exile ",         // Exile cost
    "return ",        // ReturnToHand cost / Bounce effect
    "counter on ",    // PutCounter target ("put a <kind> counter on <name>")
    "counters on ",   // CountersOn quantity / plural PutCounter target
    "counter from ",  // RemoveCounter target ("remove a <kind> counter from <name>")
    "counters from ", // RemoveCounter cost ("remove all <kind> counters from <name>")
    "destroy ",       // Destroy target
    "fight ",         // Fight target
    "attach ",        // Attach object ("attach <name> to …")
    "tap ",           // Tap cost ("tap <name>")
    "other than ",    // DistinctFrom exclusion ("an artifact other than <name>")
    "who cast ",      // Caster reference ("the player who cast <name>")
    // CR 201.5a: the object the granter put there ("put onto the battlefield with <name>").
    "onto the battlefield with ",
];
// Refused positions, which stay `~`:
// - `by `: a damage source ("dealt … by <name>").
// - `named `: a name filter ("permanents named <name>").
// - `unattach `: a nullary host cost; the word boundary keeps `attach ` off it.
// - `control of `: a control change carrying an unless-rider.
// - `exiled with `: a linked-exile reference.
// - `'s controller`: a possessive player reference, not an object position.
// - `and `: a conjunction, which names no position of its own.

/// CR 114.2 + CR 607.1d: an emblem body's "exiled with <name>" is linked to the emblem's
/// creator, which the emblem latches, so the name is no granter reference.
const EMBLEM_LINKED_PREFIXES: &[&str] = &["exiled with "];

/// Whether `text` ends, on a word boundary, in one of `phrases`.
fn ends_in_position(text: &str, phrases: &[&str]) -> bool {
    phrases.iter().any(|p| {
        // allow-noncombinator: word-bounded lookbehind over a runtime array prefix
        text.strip_suffix(p)
            .is_some_and(|head| !head.chars().next_back().is_some_and(char::is_alphanumeric))
    })
}

/// CR 201.5a: Within each double-quoted region of `text`, replace occurrences of
/// the card's own name with [`GRANTING_SELF_PLACEHOLDER`] ONLY in a
/// granter position (see [`GRANTER_SELF_REF_VERB_PREFIXES`]), so a granted
/// ability's by-name reference to its GRANTING object survives distinct from the
/// host self-reference (`~`, "this creature").
///
/// Bounded to quoted regions and to allowlisted positions: everywhere else the
/// card name still normalizes to `~` (host self-ref). Only the
/// deterministic proper-noun variants (full multi-word name, comma-separated
/// short name, and guarded compound first/last short name) are masked, mirroring
/// `normalize_card_name_refs`; the risky single-word / of-short fallbacks are
/// skipped to avoid matching English words.
fn mask_granting_self_reference_in_quotes(
    text: &str,
    card_name: &str,
) -> (String, BTreeSet<usize>) {
    // allow-noncombinator: structural masking of a card-name self-reference
    // before `~` normalization (mirrors `mask_card_name_keyword_action`), not
    // parsing dispatch.
    // allow-noncombinator: strip MTGJSON A- prefix (structural, mirrors normalize_card_name_refs)
    let effective_name = alchemy_effective_name(card_name);
    // (name, case_sensitive). Multi-word / comma-short are case-insensitive
    // (proper nouns); a single-word name is matched case-sensitively so it only
    // hits the capitalized card-name occurrence — mirroring
    // `normalize_card_name_refs`' single-word discipline. Position-gating (the
    // verb-object allowlist) makes even single-word masking safe here.
    let mut variants: Vec<(String, bool)> = Vec::new();
    if effective_name.contains(' ') {
        variants.push((effective_name.to_string(), false));
    } else if effective_name.len() >= 3 {
        // `>= 3`: skip 1-2 char names, matching normalize_card_name_refs guards.
        variants.push((effective_name.to_string(), true));
    }
    // allow-noncombinator: comma-short name extraction (structural, not parsing dispatch)
    if let Some(comma_pos) = effective_name.find(", ") {
        let short = &effective_name[..comma_pos];
        // `>= 2`: matches the comma-short guard in `normalize_card_name_refs`.
        if short.len() >= 2 && short.contains(' ') {
            variants.push((short.to_string(), false));
        }
    }
    if let Some(compound) = compound_short_self_name(card_name) {
        if !variants.iter().any(|(name, _)| name == &compound) {
            variants.push((compound, false));
        }
    }
    // CR 201.5a: the lines where a quoted name was refused and so normalizes to the host.
    let mut refused_lines = BTreeSet::new();
    if variants.is_empty() {
        return (text.to_string(), refused_lines);
    }
    // Segments split on `"`: odd indices are inside a quoted region.
    let mut result = String::with_capacity(text.len());
    let mut line = 0;
    let mut linked: &[&str] = &[];
    for (seg_idx, segment) in text.split('"').enumerate() {
        if seg_idx > 0 {
            result.push('"');
        }
        if seg_idx % 2 == 1 {
            let mut masked = segment.to_string();
            for (name, case_sensitive) in &variants {
                let (next, refused) =
                    mask_name_occurrences_in_segment(&masked, name, *case_sensitive, linked);
                if refused {
                    refused_lines.insert(line);
                }
                masked = next;
            }
            result.push_str(&masked);
        } else {
            result.push_str(segment);
            linked = if ends_in_position(&segment.to_ascii_lowercase(), &["emblem with "]) {
                EMBLEM_LINKED_PREFIXES
            } else {
                &[]
            };
        }
        line += segment.matches('\n').count();
    }
    (result, refused_lines)
}

/// Word-boundary-aware, case-insensitive replacement of `name` occurrences with
/// [`GRANTING_SELF_PLACEHOLDER`] within a single (already inside-quotes)
/// `segment`, masking ONLY occurrences in an allowlisted granter position
/// ([`GRANTER_SELF_REF_VERB_PREFIXES`]).
fn mask_name_occurrences_in_segment(
    segment: &str,
    name: &str,
    case_sensitive: bool,
    linked: &[&str],
) -> (String, bool) {
    // allow-noncombinator: structural occurrence masking mirroring
    // `mask_card_name_keyword_action`, not parsing dispatch.
    let lower_seg = segment.to_ascii_lowercase();
    let lower_name = name.to_ascii_lowercase();
    // Case-sensitive matching searches the original segment; case-insensitive
    // searches the lowercased copy. The verb-object lookbehind always uses the
    // lowercased prefix.
    let (haystack, needle): (&str, &str) = if case_sensitive {
        (segment, name)
    } else {
        (lower_seg.as_str(), lower_name.as_str())
    };
    let mut out = String::with_capacity(segment.len());
    let mut refused = false;
    let mut rest = segment;
    let mut hay_rest = haystack;
    while let Some(idx) = hay_rest.find(needle) {
        let after = idx + needle.len();
        let before_ok = idx == 0
            || !rest[..idx]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_alphanumeric());
        let after_ok = after >= rest.len()
            || !rest[after..]
                .chars()
                .next()
                .is_some_and(|c| c.is_alphanumeric());
        // `rest` is always a tail slice of `segment`, so the absolute start of
        // this occurrence is recoverable for the verb-object lookbehind.
        let abs_start = segment.len() - rest.len() + idx;
        let prefix_lower = segment[..abs_start].to_ascii_lowercase();
        // CR 201.5a: mask only in an allowlisted position; the text before the
        // matched entry must end on a non-alphanumeric so `unattach ` never reads
        // as `attach `.
        let is_self_ref_object = before_ok
            && after_ok
            && ends_in_position(&prefix_lower, GRANTER_SELF_REF_VERB_PREFIXES);
        if is_self_ref_object {
            out.push_str(&rest[..idx]);
            out.push_str(GRANTING_SELF_PLACEHOLDER);
        } else {
            refused |= before_ok && after_ok && !ends_in_position(&prefix_lower, linked);
            out.push_str(&rest[..after]);
        }
        rest = &rest[after..];
        hay_rest = &hay_rest[after..];
    }
    out.push_str(rest);
    (out, refused)
}

fn counter_recipient_end(input: &str) -> OracleResult<'_, ()> {
    alt((
        value((), char('.')),
        value((), line_ending),
        value((), eof),
        value((), (char(','), space1, tag_no_case("then"), space1)),
    ))
    .parse(input)
}

// CR 201.5 + CR 201.5c: In a bare counter-recipient phrase, the shortened
// printed name refers to this object.
fn bare_counter_recipient_ranges(text: &str, short_name: &str) -> Vec<Range<usize>> {
    let masked = nom_primitives::mask_double_quoted_spans_preserving_len(text);
    let mut ranges = Vec::new();
    let mut line_start = 0;
    // The mask also blanks line endings inside quotes. Use the original text
    // to locate each line before scanning the corresponding masked bytes.
    for line in text.split_inclusive('\n') {
        let line_end = line_start + line.len();
        let mut from = line_start;
        while let Some((before, name, tail)) =
            nom_primitives::scan_preceded(&masked[from..line_end], |input| {
                terminated(
                    preceded(
                        (
                            alt((tag_no_case("counters"), tag_no_case("counter"))),
                            space1,
                            tag_no_case("on"),
                            space1,
                        ),
                        tag(short_name),
                    ),
                    peek(counter_recipient_end),
                )
                .parse(input)
            })
        {
            let phrase_start = from + before.len();
            let name_end = line_end - tail.len();
            // A masked quote must not create whitespace in the phrase or in
            // the continuation that delimits the recipient.
            if text.get(phrase_start..name_end) == masked.get(phrase_start..name_end)
                && counter_recipient_end(&text[name_end..line_end]).is_ok()
            {
                ranges.push(name_end - name.len()..name_end);
            }
            from = name_end;
        }
        line_start = line_end;
    }
    ranges
}

pub fn normalize_card_name_refs(text: &str, card_name: &str) -> String {
    normalize_card_name_refs_reporting(text, card_name).0
}

/// [`normalize_card_name_refs`], also returning the lines where the granter masker refused
/// a quoted name.
pub fn normalize_card_name_refs_reporting(
    text: &str,
    card_name: &str,
) -> (String, BTreeSet<usize>) {
    let pre = mask_ring_tempts_you_phrase(text);
    // CR 701.40a/701.58a/701.62a: protect the keyword-action body verb on cards
    // named after a keyword action ("Manifest Dread", "Cloak") so it survives
    // self-reference `~` normalization. The original casing is restored at the end.
    let (text, kw_action_originals) = match mask_card_name_keyword_action(&pre, card_name) {
        Some((masked, originals)) => (masked, originals),
        None => (pre, Vec::new()),
    };
    // Speech ("say X") must be masked BEFORE named literals ("named X") because
    // a say phrase can contain a named pattern (e.g., "say 'named Foo'"). If
    // named literals are masked first, they would consume part of the say phrase.
    let (text, say_phrase_originals) = mask_say_phrase_literal_spans(&text);
    let (text, card_named_originals) = mask_card_named_literal_spans(&text);
    let (text, walker_originals) = mask_keyword_action_walker_names(&text);
    // Strip A- prefix (Alchemy rebalanced cards in MTGJSON)
    let effective_name = alchemy_effective_name(card_name);

    // Alchemy rebalanced cards (CR n/a — MTGJSON convention): the Oracle
    // text often references the prefixed name literally ("Return A-~ from
    // your graveyard"). Replace the prefixed forms first so the residual
    // "A-" doesn't cling to a `~` placeholder when the suffix is replaced.
    // Both case-variants ("A-…" and "a-…") show up in normalized text.
    let mut result = text.to_string();
    // CR 201.5a: mark the card's own name inside quoted granted bodies as a
    // granting-object self-reference (GRANTING_SELF_PLACEHOLDER) BEFORE it
    // collapses to `~` below. Bounded to quoted regions and skips `named <name>`
    // filter positions, so only a granter self-ref is marked.
    let (masked, refused_lines) = mask_granting_self_reference_in_quotes(&result, card_name);
    result = masked;
    // allow-noncombinator: structural detection of MTGJSON A-/a- card-name prefix (not parsing)
    if card_name.starts_with("A-") || card_name.starts_with("a-") {
        let prefixed_upper = format!("A-{effective_name}");
        let prefixed_lower = format!("a-{}", effective_name.to_lowercase());
        if effective_name.contains(' ') {
            result = replace_all_words(&result, &prefixed_upper, "~");
            result = replace_all_words(&result, &prefixed_lower, "~");
        } else {
            result = replace_all_words_case_sensitive(&result, &prefixed_upper, "~");
            result = replace_all_words_case_sensitive(&result, &prefixed_lower, "~");
        }
    }

    // Replace full card name (word-boundary-aware, all occurrences).
    // Use case-insensitive matching only for multi-word names (proper nouns).
    // Single-word names like "Scheme", "Contraption" are case-sensitive to avoid
    // matching generic English words in Oracle text (e.g., "this scheme in motion").
    result = if effective_name.contains(' ') {
        replace_all_words(&result, effective_name, "~")
    } else {
        replace_single_word_self_name(&result, effective_name)
    };

    // CR 201.5c: some multi-word names use a first-and-last-word printed short
    // name. Run this independently of full-name replacement because one Oracle
    // paragraph may contain both forms. Word boundaries prevent partial-name
    // collisions; candidate construction rejects ambiguous game/prose words.
    if let Some(short_name) = compound_short_self_name(card_name) {
        result = replace_all_words(&result, &short_name, "~");
    }

    // Comma-based legendary short name: "Haliya, Guided by Light" → "Haliya"
    // CR 201.3a: A legendary creature's name is the full name printed on the card;
    // the comma-separated first element (typically a proper noun like "Haliya", "Ao",
    // or "MJ") is used in Oracle text as a self-reference. The comma-form is
    // strict enough that 2-char proper nouns ("Ao, the Dawn Sky",
    // "Me, the Immortal", "MJ, Rising Star") are legitimate self-references —
    // common two-letter English words are never legendary card names with this
    // structure, so `>= 2` is safe.
    //
    // Run the comma-form replacement *unconditionally* (even when the full
    // name already produced a `~`). Modern Oracle text routinely mixes both
    // forms in a single card — e.g. Irma, Part-Time Mutant uses both
    // "Irma becomes a copy of …" (short form) and "her name is Irma,
    // Part-Time Mutant" (full form, inside an except clause). The earlier
    // `replace_all_words` is word-boundary-aware, so re-running on the
    // residue cannot re-touch a `~` produced by the prior pass.
    //
    // CR 201.5c: only instances of the shortened name used to refer to the
    // card are treated as its name. A single-word short name is matched
    // case-sensitively, like a single-word full name above, so the same word in
    // another case stays ordinary rules text, such as a step name ("an
    // additional untap step" on Untap, Upkeep, Draw) or a keyword ("has storm"
    // on Storm, Force of Nature; CR 702.40a). A multi-word short name stays
    // case-insensitive, like a multi-word full name.
    //
    // CR 201.5c + CR 205.3j / CR 205.3m: a subtype-word short name keeps its
    // type-reference occurrences literal ("each Garruk you control"), exactly
    // like a single-word subtype full name.
    let comma_short_name = comma_short_self_name(card_name);
    if let Some(short_name) = comma_short_name {
        result = if short_name.contains(' ') {
            replace_all_words(&result, short_name, "~")
        } else {
            replace_single_word_self_name(&result, short_name)
        };
    }

    // "Of"-based short name: "Rosie Cotton of South Lane" → "Rosie Cotton"
    //
    // Guard: a multi-word short name is matched case-insensitively, which can
    // collide with common English words in Oracle text (e.g., "Out of Time" →
    // short name "Out" would replace "out" in "phase out"). Skip the short-name
    // strategy when every word of the prefix is a common English word.
    if !result.contains('~') {
        if let Some(of_pos) = effective_name.find(" of ") {
            let short_name = &effective_name[..of_pos];
            let lower_short = short_name.to_lowercase();
            let is_single_word_short = short_name.split_whitespace().count() == 1;
            // structural: not dispatch — guarding short names composed of common words
            // CR 201.5 / CR 201.5c: "Next of Kin" short name "Next" must not
            // rewrite temporal "the next end step" → "the ~ end step" (Gift of
            // Immortality peer class; issue #4956). The same guard applies
            // word-by-word to multi-word shorts: "For Each of You, a Gift"
            // yields "For Each", which must not rewrite the "for each"
            // iteration phrase. A short is skipped when EVERY word is a
            // common/game word — "Rosie Cotton" still normalizes (proper
            // nouns), "For Each" does not.
            let is_all_common_words = short_name.split_whitespace().all(|word| {
                matches!(
                    word.to_ascii_lowercase().as_str(),
                    "out"
                        | "in"
                        | "on"
                        | "at"
                        | "by"
                        | "for"
                        | "to"
                        | "of"
                        | "the"
                        | "a"
                        | "an"
                        | "up"
                        | "down"
                        | "back"
                        | "away"
                        | "off"
                        | "next"
                        | "each"
                )
            });
            // CR 201.3a: a card's "of"-derived short name normalizes to `~`
            // (interchangeable name reference). Suppress this ONLY when the
            // short name is a creature subtype AND the text adds that subtype to
            // the card itself (copy / type-change context, e.g. Wall of Stolen
            // Identity: "enter as a copy … except it's a Wall in addition to its
            // other types"). Type-reference positions are handled per occurrence
            // by the preserving replacer's guards ("a Curse card", "a Curse
            // attached to enchanted player"), so a subtype-named card's genuine
            // subject occurrences still normalize. Use the word-boundary scanner
            // for anchor dispatch, never raw contains().
            let subtype_in_type_change_context = is_subtype_word(&lower_short)
                && [
                    "in addition to its other types",
                    "enter as a copy",
                    "enters as a copy",
                    "become a copy",
                    "becomes a copy",
                ]
                .iter()
                .any(|anchor| nom_primitives::scan_contains(&result.to_ascii_lowercase(), anchor));
            if short_name.len() >= 3
                && !is_all_common_words
                && !subtype_in_type_change_context
                && !of_short_name_collides_with_possessive_zone_phrase(&result, short_name)
                // CR 201.5c: a rules-vocabulary word ("Return all …", a "Storm"
                // keyword line) keeps its rules meaning; it is not a printed
                // shortened name.
                && !(is_single_word_short && is_rules_vocabulary_word(&lower_short))
            {
                // CR 201.5c: only instances of the shortened name used to refer
                // to the card are treated as its name. A single-word short name
                // is a proper noun ("Kiora", "Gideon"), so it is matched
                // case-sensitively — like the single-word full name and comma
                // short name above — and the same word in another case stays
                // ordinary rules text ("You gain 2 life." on Life of Toshiro
                // Umezawa, "glyph counters" on Glyph of Delusion).
                //
                // CR 201.5c + CR 205.3j / CR 205.3m: an occurrence of that word
                // used as a type ("a Gideon planeswalker", "destroy target
                // Knight", "Sacrifice a Wall") must stay literal while subject
                // occurrences ("Gideon becomes …") still normalize to `~`. The
                // per-occurrence preserving replacer — the same replacer the
                // single-word subtype name branch above uses — rejects those
                // type positions. A multi-word short name stays
                // case-insensitive, like a multi-word full name.
                result = if is_single_word_short {
                    replace_all_words_case_sensitive_preserving_subtype_status_refs(
                        &result, short_name, "~",
                    )
                } else {
                    replace_all_words(&result, short_name, "~")
                };
            }
        }
    }

    // Generic self-references (case-insensitive) — run BEFORE first-word fallback
    // so that cards like "Copy Enchantment" whose Oracle text uses "this enchantment"
    // get the `~` guard set, preventing false-positive first-word matches on "Copy".
    for phrase in SELF_REF_TYPE_PHRASES {
        result = replace_all_words(&result, phrase, "~");
    }

    // The general first-word fallback rejects subtype vocabulary. A bare
    // counter recipient distinguishes an abbreviated printed name in that set.
    if comma_short_name.is_none() {
        let mut name_words = effective_name.split_whitespace();
        if let Some(short_name) = name_words.next().filter(|first| {
            name_words.next().is_some()
                && noncreature_subtype_set(first) == Some(SubtypeSet::Planeswalker)
        }) {
            for range in bare_counter_recipient_ranges(&result, short_name)
                .into_iter()
                .rev()
            {
                result.replace_range(range, "~");
            }
        }
    }

    // Short-name fallback via starts_with: if no prior strategy produced a ~,
    // try progressively shorter prefixes of the card name against the text.
    // E.g. card "Sharuum the Hegemon" → try "Sharuum the" then "Sharuum".
    // "Sharuum" found in "When Sharuum enters" → replace with ~.
    // Longest-first so "Rosie Cotton" matches before "Rosie" alone.
    // Case-sensitive: Oracle text uses proper-noun capitalization for card name
    // references, so "Sharuum" (capitalized) is a self-ref but "mana" (lowercase
    // in "for mana, add") in "Mana Flare" is not.
    if !result.contains('~') {
        let name_words: Vec<&str> = effective_name.split_whitespace().collect();
        for len in (1..name_words.len()).rev() {
            let candidate = name_words[..len].join(" ");
            if candidate.len() >= 2 {
                // Guard: Single-word candidates that are common English articles
                // or determiners must not be treated as self-references.
                // E.g., "The Twelfth Doctor" must not replace "The" in
                // "The first spell you cast..." — that "The" is an article,
                // not a reference to the card.
                if len == 1 {
                    let lower_candidate = candidate.to_lowercase();
                    // Ordered cheapest-first: small matches! sets short-circuit
                    // before the ~430-entry SUBTYPES linear scan.
                    if matches!(
                        lower_candidate.as_str(),
                        "the" | "a" | "an" | "of" | "in" | "on" | "to" | "for" | "at" | "by"
                    )
                    // CR 603.1: "when"/"whenever" open triggered abilities —
                    // never a self-reference, even as the card name's first
                    // word ("When Will You Learn?"). Without this guard the
                    // fallback rewrites the leading trigger keyword to `~`
                    // and the whole line misses trigger routing.
                    || matches!(lower_candidate.as_str(), "when" | "whenever")
                    || is_core_type_name(&lower_candidate)
                        || is_non_subtype_subject_name(&lower_candidate)
                        || is_supertype_word(&lower_candidate)
                        // CR 201.5: a sentence-initial imperative verb ("Search
                        // your library...") or a keyword is never a self-reference,
                        // even when it is the first word of the card's name
                        // ("Search for Tomorrow"). Reject it so the word survives
                        // unmangled.
                        || is_rules_vocabulary_word(&lower_candidate)
                        || is_subtype_word(&lower_candidate)
                        || parse_subtype(&lower_candidate)
                            .is_some_and(|(_, consumed)| consumed == lower_candidate.len())
                    {
                        continue;
                    }
                }
                let replaced = replace_all_words_case_sensitive(&result, &candidate, "~");
                if replaced != result {
                    // Guard: Don't replace subtype references like "Sliver creatures"
                    // when "Sliver" is a prefix of the card name "Sliver Hivelord".
                    // The word before "creatures/creature/cards/card/spells/spell" is a
                    // subtype qualifier, not a self-ref. Same for "~ permanent(s)".
                    // Also guard against "non-~" — a card name prefix after "non-" is always
                    // a type/subtype qualifier (e.g., "non-Phyrexian" on Phyrexian Censor).
                    if replaced.contains("~ creatures")
                        || replaced.contains("~ creature")
                        || replaced.contains("~ cards")
                        || replaced.contains("~ card")
                        || replaced.contains("~ spells")
                        || replaced.contains("~ spell")
                        || replaced.contains("~ permanents")
                        || replaced.contains("~ permanent")
                        || replaced.contains("non-~")
                        // Lord-effect guard: "~ you control" means the first word of the
                        // card name is a subtype used in a lord ability, not a self-reference.
                        // E.g. "Merfolk Mistbinder" → "Other Merfolk you control get +1/+1."
                        // would become "Other ~ you control..." without this guard.
                        || replaced.contains("~ you control")
                        // CR 111.10 + CR 303.7: Named token guard. A card-name first word
                        // immediately followed by a token-subtype noun ("Role"/"Aura") is the
                        // *token's* name, not a self-reference — the named-Role/Aura-token class
                        // is "<Name> Role token attached to ..." (Royal Treatment's "Royal Role",
                        // Cursed/Monster/Wicked/Sorcerer/Virtuous Roles). Replacing the first
                        // word there ("Royal" → "~") destroys the token name and the token
                        // parser can no longer recognize it.
                        // allow-noncombinator: structural guard on already-normalized output (mirrors the "~ creatures"/"~ you control" guards above), not parsing dispatch
                        || replaced.contains("~ Role")
                        // allow-noncombinator: structural guard on already-normalized output, not parsing dispatch
                        || replaced.contains("~ Aura")
                    {
                        continue;
                    }
                    result = replaced;
                    break;
                }
            }
        }
    }

    // Restore card name in "named ~" and "chosen name ~" clauses —
    // tilde normalization should not apply inside "named [CardName]" patterns.
    let effective_name_str = effective_name;
    result = result.replace("named ~", &format!("named {effective_name_str}"));

    result = unmask_keyword_action_walker_names(result, &walker_originals);
    // Restore in reverse masking order: speech is masked before named literals,
    // so named literals must be unmasked first, then speech.
    result = unmask_card_named_literal_spans(result, &card_named_originals);
    result = unmask_say_phrase_literal_spans(result, &say_phrase_originals);
    result = unmask_card_name_keyword_action(result, &kw_action_originals);
    (unmask_ring_tempts_you_phrase(result), refused_lines)
}

/// Strip a comparator prefix from a comparison clause, returning (Comparator, remainder).
/// Handles: "greater than or equal to X", "less than or equal to X", "greater than X",
/// "less than X", "equal to X". Longer prefixes are tried first to avoid partial matches.
pub(crate) fn parse_comparator_prefix(text: &str) -> Option<(Comparator, &str)> {
    if let Some(rest) = text.strip_prefix("greater than or equal to ") {
        return Some((Comparator::GE, rest));
    }
    if let Some(rest) = text.strip_prefix("less than or equal to ") {
        return Some((Comparator::LE, rest));
    }
    if let Some(rest) = text.strip_prefix("greater than ") {
        return Some((Comparator::GT, rest));
    }
    if let Some(rest) = text.strip_prefix("less than ") {
        return Some((Comparator::LT, rest));
    }
    if let Some(rest) = text.strip_prefix("equal to ") {
        return Some((Comparator::EQ, rest));
    }
    None
}

/// Parse "N or greater", "N or less", "greater than N", "less than N" into (Comparator, i32).
/// Handles suffix patterns ("3 or greater") and prefix patterns ("greater than 3").
pub(crate) fn parse_comparison_suffix(text: &str) -> Option<(Comparator, i32)> {
    // Bare equality: "is 2" callers pass only the right-hand side.
    if let Some((n, remainder)) = parse_number(text) {
        if remainder.trim().is_empty() {
            return Some((Comparator::EQ, n as i32));
        }
    }
    // "N or greater" / "N or more"
    if let Some(rest) = text
        .strip_suffix(" or greater")
        .or(text.strip_suffix(" or more"))
    {
        let (n, remainder) = parse_number(rest)?;
        if remainder.trim().is_empty() {
            return Some((Comparator::GE, n as i32));
        }
    }
    // "N or less" / "N or fewer"
    if let Some(rest) = text
        .strip_suffix(" or less")
        .or(text.strip_suffix(" or fewer"))
    {
        let (n, remainder) = parse_number(rest)?;
        if remainder.trim().is_empty() {
            return Some((Comparator::LE, n as i32));
        }
    }
    // "greater than N"
    if let Some(rest) = text.strip_prefix("greater than ") {
        let (n, remainder) = parse_number(rest)?;
        if remainder.trim().is_empty() {
            return Some((Comparator::GT, n as i32));
        }
    }
    // "less than N"
    if let Some(rest) = text.strip_prefix("less than ") {
        let (n, remainder) = parse_number(rest)?;
        if remainder.trim().is_empty() {
            return Some((Comparator::LT, n as i32));
        }
    }
    // "exactly N" — CR 608.2c post-effect equality condition ("if its power is
    // exactly 20"). Uses a nom `tag` combinator (parser-combinator gate scopes
    // src/parser/ and rejects new string-literal strip_prefix dispatch).
    if let Ok((rest, _)) = tag::<_, _, OracleError<'_>>("exactly ").parse(text) {
        let (n, remainder) = parse_number(rest)?;
        if remainder.trim().is_empty() {
            return Some((Comparator::EQ, n as i32));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::mana::ManaCostShard;
    use nom::Parser;

    #[test]
    fn parse_ordinal_list_handles_single_and_or_lists() {
        assert_eq!(
            parse_ordinal_list("second card each turn"),
            Some((vec![2], "card each turn"))
        );
        assert_eq!(
            parse_ordinal_list("first or second card"),
            Some((vec![1, 2], "card"))
        );
        assert_eq!(
            parse_ordinal_list("first or second or third card"),
            Some((vec![1, 2, 3], "card"))
        );
        assert_eq!(parse_ordinal_list("card each turn"), None);
        // A dangling "or" that is not followed by an ordinal is not a list.
        assert_eq!(parse_ordinal_list("first or card"), None);
    }

    fn tp(text: &str) -> (String, String) {
        (text.to_string(), text.to_lowercase())
    }

    #[test]
    fn original_remainder_maps_lower_suffix_to_original_case() {
        // ASCII: the boundary is a plain byte offset.
        let (o, l) = tp("Ab \"Quoted\"");
        let pair = TextPair::new(&o, &l);
        assert_eq!(pair.original_remainder(&l[3..]), Some("\"Quoted\""));
        assert_eq!(pair.original_remainder(&l[..]), Some(&o[..]));
        assert_eq!(pair.original_remainder(&l[l.len()..]), Some(""));
        // A non-suffix (even an empty one from another allocation) fails closed.
        assert_eq!(pair.original_remainder(""), None);
        assert_eq!(pair.original_remainder("quoted"), None);
    }

    #[test]
    fn original_remainder_survives_unicode_lowercase_expansion() {
        // U+0130 `İ` (2 bytes) lowercases to 3-byte `i̇`, so the lower/upper
        // byte lengths differ and a naive lower-derived offset lands mid-word
        // (`original[5..]` is "est", not "rest"). `TextPair::new`'s
        // equal-length debug assert cannot construct this pair, so build it
        // literally — the mapper (unlike the struct's other slicers) makes no
        // equal-length assumption.
        let original = "Aİ rest";
        let lower = original.to_lowercase();
        assert_eq!(lower, "ai̇ rest");
        let pair = TextPair {
            original,
            lower: &lower,
        };
        assert_eq!(pair.original_remainder(&lower[5..]), Some("rest"));
        // A lower-side boundary mid-expansion of one original char (between
        // the `i` and its combining dot) has no original counterpart.
        assert_eq!(pair.original_remainder(&lower[2..]), None);
    }

    /// CR 604.1: the building block, exercised across its documented contract
    /// rather than through any one card. An EVEN quote count before the
    /// separator means the split point is outside a quoted granted ability and
    /// the split is safe; an ODD count means the separator was found inside
    /// `"…"` and the split must be refused, so the quoted ability keeps its own
    /// gate instead of the gate being hoisted onto the granting clause.
    #[test]
    fn split_around_outside_quotes_refuses_separator_inside_a_quoted_ability() {
        // Zero quotes before the separator — plain conditional static, splits.
        let (o, l) = tp("this creature gets +1/+1 as long as you control a Swamp");
        let (body, cond) = TextPair::new(&o, &l)
            .split_around_outside_quotes(" as long as ")
            .expect("an unquoted gate must split");
        assert_eq!(body.original, "this creature gets +1/+1");
        assert_eq!(cond.original, "you control a Swamp");

        // ONE quote before the separator — the separator is inside the quoted
        // granted ability (the Ancestral Katana / Giant's Amulet shape). Refuse:
        // splitting here would drop the granted ability and hoist its gate onto
        // the unconditional buff.
        let (o, l) =
            tp("gets +2/+2 and has \"this creature has first strike as long as it's attacking.\"");
        assert!(
            TextPair::new(&o, &l)
                .split_around_outside_quotes(" as long as ")
                .is_none(),
            "a separator inside a quoted granted ability must not split"
        );

        // TWO quotes before the separator — the quoted region CLOSED before the
        // separator, so the gate belongs to the granting clause. Splits.
        let (o, l) =
            tp("creatures you control have \"first strike\" as long as you control a Swamp");
        let (body, cond) = TextPair::new(&o, &l)
            .split_around_outside_quotes(" as long as ")
            .expect("a closed quoted region must not block a later outside split");
        assert_eq!(body.original, "creatures you control have \"first strike\"");
        assert_eq!(cond.original, "you control a Swamp");

        // Documented FIRST-OCCURRENCE property: an odd-quote body refuses
        // outright rather than scanning on to a later outside-quotes separator.
        // No corpus line has this shape; pinning it makes the deviation
        // deliberate rather than accidental if one ever appears.
        let (o, l) = tp("has \"x as long as y\" as long as you control a Swamp");
        assert!(
            TextPair::new(&o, &l)
                .split_around_outside_quotes(" as long as ")
                .is_none(),
            "first-occurrence semantics: refuse, do not scan on to the later separator"
        );
    }

    fn parse_every_creature_type_prefix(input: &str) -> OracleResult<'_, ()> {
        let (input, _) = tag("creatures you control are").parse(input)?;
        let (input, _) = tag(" every creature type.").parse(input)?;
        Ok((input, ()))
    }

    #[test]
    fn split_same_is_true_static_tail_trims_inter_sentence_whitespace() {
        let text = "Creatures you control are every creature type.   The same is true for creature spells you control.";
        let lower = text.to_lowercase();

        let (modeled, tail) =
            split_same_is_true_static_tail(text, &lower, parse_every_creature_type_prefix).unwrap();

        assert_eq!(modeled, "Creatures you control are every creature type.");
        assert_eq!(tail, "The same is true for creature spells you control.");
    }

    #[test]
    fn parse_comparison_suffix_accepts_bare_equality() {
        assert_eq!(parse_comparison_suffix("2"), Some((Comparator::EQ, 2)));
        assert_eq!(parse_comparison_suffix("two"), Some((Comparator::EQ, 2)));
    }

    // --- normalize_card_name_refs tests ---

    #[test]
    fn normalize_first_word_short_name() {
        assert_eq!(
            normalize_card_name_refs("When Sharuum enters", "Sharuum the Hegemon"),
            "When ~ enters"
        );
    }

    #[test]
    fn normalize_first_word_short_name_preserves_plural_subtype() {
        assert_eq!(
            normalize_card_name_refs(
                "Affinity for Allies (This spell costs {1} less to cast for each Ally you control.)",
                "Allies at Last",
            ),
            "Affinity for Allies (This spell costs {1} less to cast for each Ally you control.)",
            "a plural subtype is not a shortened self-reference"
        );

        assert_eq!(
            parse_subtype("AlliesExtra"),
            None,
            "partial subtype matches must not suppress ordinary short-name normalization"
        );
    }

    #[test]
    fn normalize_masks_shared_token_meld_result_name() {
        // CR 201.2a + CR 201.5c: a meld RESULT whose name shares its instigator's
        // pre-comma short token must not be folded to `~`. Titania, Voice of Gaea →
        // "Titania, Gaea Incarnate" and Urza, Lord Protector → "Urza, Planeswalker"
        // both share the leading legendary token; the "meld them into " mask arm
        // protects the whole comma-bearing result span so the result string stays
        // verbatim (a corrupted "~, …" would later miss the runtime meld registry).
        assert_eq!(
            normalize_card_name_refs(
                "you both own and control Titania, Voice of Gaea and a land named Argoth, \
                 Sanctum of Nature, exile them, then meld them into Titania, Gaea Incarnate.",
                "Titania, Voice of Gaea"
            ),
            "you both own and control ~ and a land named Argoth, Sanctum of Nature, exile \
             them, then meld them into Titania, Gaea Incarnate."
        );
        assert_eq!(
            normalize_card_name_refs(
                "exile them, then meld them into Urza, Planeswalker.",
                "Urza, Lord Protector"
            ),
            "exile them, then meld them into Urza, Planeswalker."
        );
        // Control: a result sharing no token with its instigator was already clean
        // and stays clean (the mask is a no-op).
        assert_eq!(
            normalize_card_name_refs(
                "exile them, then meld them into Brisela, Voice of Nightmares.",
                "Gisela, the Broken Blade"
            ),
            "exile them, then meld them into Brisela, Voice of Nightmares."
        );
    }

    #[test]
    fn normalize_preserves_keyword_action_card_name_regenerate() {
        // CR 701.19a: the card Regenerate's own name IS the keyword-action verb.
        // `mask_card_name_keyword_action` must protect the leading verb from `~`
        // normalization; otherwise "Regenerate target creature." collapses to the
        // verbless self-reference "~ target creature" and fails to parse.
        assert_eq!(
            normalize_card_name_refs("Regenerate target creature.", "Regenerate"),
            "Regenerate target creature."
        );
        // Longer words containing the keyword phrase are not masked (guard
        // against over-masking): only free-standing "regenerate" occurrences are
        // spared.
        assert_eq!(
            normalize_card_name_refs(
                "Regenerate target creature. When it's regenerated, tap it.",
                "Regenerate"
            ),
            "Regenerate target creature. When it's regenerated, tap it."
        );
    }

    #[test]
    fn normalize_ring_watcher_preserves_ring_tempts_you_trigger() {
        assert_eq!(
            normalize_card_name_refs("Whenever the Ring tempts you, draw a card.", "Ring Watcher"),
            "Whenever the ring tempts you, draw a card."
        );
    }

    #[test]
    fn normalize_card_named_after_keyword_action_preserves_keyword_phrase() {
        // CR 701.62a: The card "Manifest Dread" has the keyword-action body
        // "Manifest dread." Self-reference normalization is case-insensitive for
        // multi-word names, so without the keyword-action mask the body would be
        // rewritten to "~." (a parse gap). The keyword phrase must survive.
        assert_eq!(
            normalize_card_name_refs("Manifest dread.", "Manifest Dread"),
            "Manifest dread."
        );
        // CR 701.40a / CR 701.58a: same class for single-word keyword-action
        // names — "Cloak"/"Manifest" body verbs must not normalize to `~`.
        assert_eq!(
            normalize_card_name_refs("Cloak the top card of your library.", "Cloak"),
            "Cloak the top card of your library."
        );
        // CR 701.13a: the card "Exile" is named after the exile keyword action,
        // so its leading verb must survive normalization instead of collapsing
        // to the self-reference `~`.
        assert_eq!(
            normalize_card_name_refs("Exile target nonwhite attacking creature.", "Exile"),
            "Exile target nonwhite attacking creature."
        );
        // The mask is word-boundary-aware: it must not touch a longer word that
        // merely starts with the keyword phrase ("manifested").
        assert_eq!(
            normalize_card_name_refs(
                "Manifest dread. A manifested permanent you control gets +1/+1.",
                "Manifest Dread"
            ),
            "Manifest dread. A manifested permanent you control gets +1/+1."
        );
    }

    #[test]
    fn shortened_counter_names_bind_only_bare_recipients() {
        let ajani = "Whenever you gain life, put a loyalty counter on Ajani.\n[0]: You gain 1 life.\n[−4]: Create a 2/2 white Cat Soldier creature token named Ajani's Pridemate with \"Whenever you gain life, put a +1/+1 counter on this token.\"\n[−10]: You get an emblem with \"Creatures you control get +2/+2.\"";
        assert_eq!(
            normalize_card_name_refs(ajani, "Ajani Resolute"),
            ajani
                .replace("on Ajani.", "on ~.")
                .replace("this token", "~")
        );
        let liliana = "Whenever another creature or planeswalker you control enters, mill two cards.\nExhaust — {5}{B}: Return target creature or planeswalker card from your graveyard to the battlefield. Put a +1/+1 counter on Liliana. Activate only as a sorcery. (Activate each exhaust ability only once.)";
        assert_eq!(
            normalize_card_name_refs(liliana, "Liliana the Repentant"),
            liliana.replace("on Liliana.", "on ~.")
        );

        let decoy = "[+1]: You gain life equal to the number of creatures you control plus the number of planeswalkers you control.\n[−2]: Create a 2/2 white Cat Soldier creature token named Ajani's Pridemate with \"Whenever you gain life, put a +1/+1 counter on this token.\"\n[0]: If you have at least 15 life more than your starting life total, exile Ajani and each artifact and creature your opponents control.";
        assert_eq!(
            normalize_card_name_refs(decoy, "Ajani, Strength of the Pride"),
            decoy
                .replace("exile Ajani and", "exile ~ and")
                .replace("this token", "~")
        );

        // The plural placement on Jhoira ends before the printed continuation.
        let jhoira = "{T}: Put two ingenuity counters on Jhoira, then you may put an artifact card with mana value X or less from your hand onto the battlefield, where X is the number of ingenuity counters on Jhoira.";
        assert_eq!(
            bare_counter_recipient_ranges(jhoira, "Jhoira")
                .first()
                .map(|range| &jhoira[range.start..]),
            Some("Jhoira, then you may put an artifact card with mana value X or less from your hand onto the battlefield, where X is the number of ingenuity counters on Jhoira.")
        );

        // Grammar controls for CR 201.5c + CR 205.3j: exact bare names bind,
        // while full names, subtype phrases and quoted text retain their meaning.
        for literal in [
            "counter on Gideon, Ally of Zendikar.",
            "counter on a Gideon planeswalker.",
            "counter on Gideon planeswalker.",
            "counter on Gideon's.",
            "counter on gideon.",
            "\"put a loyalty counter on Gideon.\"",
            "\"granted ability\ncounters on Gideon.\"",
            "counter on \"quoted text\" Gideon.",
            "counter on Gideon, \"quoted text\" then put a counter on it.",
        ] {
            let text =
                format!("{literal}\ncounter on Gideon.\ncounter on Gideon\r\ncounter on Gideon");
            let mut normalized = text.clone();
            for range in bare_counter_recipient_ranges(&text, "Gideon")
                .into_iter()
                .rev()
            {
                normalized.replace_range(range, "~");
            }
            assert_eq!(
                normalized,
                format!("{literal}\ncounter on ~.\ncounter on ~\r\ncounter on ~")
            );
        }
    }

    #[test]
    fn normalize_of_short_name_keeps_subtype_type_reference_literal() {
        // CR 205.3j + CR 201.3a: "Gideon of the Trials" — the of-derived short
        // name "Gideon" is also a planeswalker type. A subject occurrence
        // ("Gideon becomes …") normalizes to `~`, while a type-adjective
        // occurrence ("a Gideon planeswalker") must stay literal so the
        // emblem's "you control a Gideon planeswalker" condition can parse.
        // Full three-line Oracle text, production-shaped (normalization runs
        // once over the whole text).
        let text = "[+1]: Until your next turn, prevent all damage target permanent would deal.\n[0]: Until end of turn, Gideon becomes a 4/4 Human Soldier creature with indestructible that's still a planeswalker. Prevent all damage that would be dealt to him this turn.\n[0]: You get an emblem with \"As long as you control a Gideon planeswalker, you can't lose the game and your opponents can't win the game.\"";
        let normalized = normalize_card_name_refs(text, "Gideon of the Trials");
        // Subject occurrence ("Gideon becomes") folds to `~`; the type-adjective
        // occurrence ("a Gideon planeswalker") stays literal — asserted against
        // the full normalized text so no other span silently changes.
        assert_eq!(
            normalized,
            "[+1]: Until your next turn, prevent all damage target permanent would deal.\n[0]: Until end of turn, ~ becomes a 4/4 Human Soldier creature with indestructible that's still a planeswalker. Prevent all damage that would be dealt to him this turn.\n[0]: You get an emblem with \"As long as you control a Gideon planeswalker, you can't lose the game and your opponents can't win the game.\""
        );
    }

    #[test]
    fn normalize_of_short_name_curse_of_misfortunes_keeps_type_references_literal() {
        // CR 205.3h + CR 201.5 + CR 201.5c: Curse of Misfortunes — the sensitive sibling
        // the of-branch guard comment names. Both occurrences are TYPE
        // references: "a Curse card" is the searched noun phrase's subtype (the
        // informational "card" noun is a type reference by grammar, not a name
        // subject) and "a Curse attached to enchanted player" is the reference
        // population of the name comparison. Neither is a self-reference, so
        // both must survive normalization literally; before the guards were
        // completed they became `~`, which made the base search filter
        // unrecognizable and silently dropped the whole relative clause.
        let text = "At the beginning of your upkeep, you may search your library for a Curse card that doesn't have the same name as a Curse attached to enchanted player, put it onto the battlefield attached to that player, then shuffle.";
        let normalized = normalize_card_name_refs(text, "Curse of Misfortunes");
        assert_eq!(
            normalized, text,
            "both occurrences are type references and must stay literal"
        );
    }

    #[test]
    fn normalize_curse_attachment_qualifier_keeps_subtype_literal() {
        // SYNTHETIC fixture (not printed Oracle text). No printed card isolates
        // `precedes_attachment_qualifier`: every printed "Curse attached to"
        // reference is determiner-led ("a Curse attached to enchanted player" on
        // Curse of Misfortunes, the nearest printed card, covered by
        // `normalize_of_short_name_curse_of_misfortunes_keeps_type_references_literal`),
        // and `follows_type_noun_determiner` also holds that occurrence literal.
        // So this text pairs a determiner-free subject occurrence ("Curse is put
        // …", the CR 201.5c shortened-name self-reference, which normalizes to
        // `~`) with "the Curse attached to enchanted player" ("the" is not a type
        // determiner), which only the attachment-qualifier guard keeps literal:
        // without it the second occurrence folds to `~` like the first.
        let text = "Whenever Curse is put into a graveyard from the battlefield, you may attach it to the Curse attached to enchanted player.";
        let normalized = normalize_card_name_refs(text, "Curse of Misfortunes");
        assert_eq!(
            normalized,
            "Whenever ~ is put into a graveyard from the battlefield, you may attach it to the Curse attached to enchanted player."
        );
    }

    #[test]
    fn normalize_say_phrase_preserves_verbatim_speech() {
        // Un-card (no CR entry): Toy Boat's own name inside the words the payer
        // must say is literal speech, not a CR 201.5 self-reference.
        assert_eq!(
            normalize_card_name_refs("Cumulative upkeep—Say \"Toy Boat\" quickly.", "Toy Boat"),
            "Cumulative upkeep—Say \"Toy Boat\" quickly."
        );
    }

    #[test]
    fn normalize_say_phrase_restores_a_named_literal_inside_the_speech() {
        // The named literal (ending at the sentence's period, inside the
        // quote) is masked first and the spoken phrase around it second; both
        // must come back, in that nesting, verbatim.
        let text = "Say \"Find a card named Grizzly Bears. Now!\": Draw a card.";
        assert_eq!(normalize_card_name_refs(text, "Talking Sign"), text);
    }

    #[test]
    fn normalize_say_phrase_preserves_exact_punctuation() {
        assert_eq!(
            normalize_card_name_refs(
                "At the beginning of your upkeep, you may say \"Ach! Hans, run! It's the . . .\" and the name of a creature card.",
                "Ach! Hans, Run!",
            ),
            "At the beginning of your upkeep, you may say \"Ach! Hans, run! It's the . . .\" and the name of a creature card."
        );
    }

    #[test]
    fn normalize_say_phrase_handles_case_and_says() {
        assert_eq!(
            normalize_card_name_refs("SAY \"Ow\" and SAYS \"Ow\".", "Ow"),
            "SAY \"Ow\" and SAYS \"Ow\"."
        );
    }

    #[test]
    fn normalize_say_phrase_preserves_each_of_multiple_quotes() {
        assert_eq!(
            normalize_card_name_refs(
                "Say \"I'm rubber, you're glue. Everything bounces off me and sticks to you.\": Change the target of target spell.",
                "I'm Rubber, You're Glue",
            ),
            "Say \"I'm rubber, you're glue. Everything bounces off me and sticks to you.\": Change the target of target spell."
        );
    }

    #[test]
    fn normalize_say_phrase_keeps_granted_ability_adjacency() {
        assert_eq!(
            normalize_card_name_refs(
                "Say \"Goblin S.W.A.T. Team\": Put a +1/+1 counter on this creature. Activate only once each turn.",
                "Goblin S.W.A.T. Team",
            ),
            // The `this creature` self-reference is the ordinary `~`
            // normalization; only the spoken name is protected.
            "Say \"Goblin S.W.A.T. Team\": Put a +1/+1 counter on ~. Activate only once each turn."
        );
    }

    #[test]
    fn normalize_say_phrase_requires_the_whole_speech_verb() {
        // `essay` merely ends in "say": the recognizer matches the verb at a
        // word boundary, so this quote is not speech and the name still
        // normalizes as a reference.
        assert_eq!(
            normalize_card_name_refs("Write an essay \"Ow\".", "Ow"),
            "Write an essay \"~\"."
        );
    }

    #[test]
    fn normalize_card_named_literal_preserves_named_card_first_word() {
        // CR 201.2 / CR 201.5: "Mox Emerald" is the literal card name being
        // conjured, not a reference to Emerald Collector. The first-word
        // fallback must not rewrite it to "Mox ~".
        assert_eq!(
            normalize_card_name_refs(
                "Conjure a card named Mox Emerald into your hand.",
                "Emerald Collector",
            ),
            "Conjure a card named Mox Emerald into your hand."
        );
    }

    #[test]
    fn normalize_card_named_literal_stops_before_trailing_instruction() {
        assert_eq!(
            normalize_card_name_refs(
                "Search your library for a card named Dragonstorm Globe, reveal it, then this creature deals 1 damage.",
                "Dragonstorm Forecaster",
            ),
            "Search your library for a card named Dragonstorm Globe, reveal it, then ~ deals 1 damage."
        );
    }

    #[test]
    fn normalize_card_named_literal_keeps_comma_inside_card_name() {
        assert_eq!(
            normalize_card_name_refs(
                "Search your library for a card named Squee, Goblin Nabob, reveal it.",
                "Nabob Collector",
            ),
            "Search your library for a card named Squee, Goblin Nabob, reveal it."
        );
    }

    #[test]
    fn normalize_card_named_literal_keeps_in_inside_card_name() {
        assert_eq!(
            normalize_card_name_refs(
                "Search your library for a card named Lost in the Woods, reveal it.",
                "Woods Collector",
            ),
            "Search your library for a card named Lost in the Woods, reveal it."
        );
    }

    #[test]
    fn normalize_card_named_literal_keeps_from_inside_card_name() {
        assert_eq!(
            normalize_card_name_refs(
                "Conjure a card named Extract from Darkness into your hand.",
                "Darkness Collector",
            ),
            "Conjure a card named Extract from Darkness into your hand."
        );
    }

    #[test]
    fn normalize_card_named_literal_prefix_requires_unicode_boundary() {
        assert!(next_card_named_literal_prefix("nazgûlcard named mox emerald").is_none());
        assert_eq!(
            next_card_named_literal_prefix("nazgûl card named mox emerald"),
            Some((
                "nazgûl ".len(),
                "card named ".len(),
                NamedLiteralKind::CardFilter
            ))
        );
    }

    #[test]
    fn token_named_literal_prefix_classifies_plural_as_token() {
        let input = "create two tokens named kobolds of kher keep";
        // The created-token head opens first, at the verb, and ends at the noun.
        assert_eq!(
            next_card_named_literal_prefix(input),
            Some((0, "create ".len(), NamedLiteralKind::CreatedTokenHead))
        );
        assert_eq!(
            card_named_literal_span_len(
                &input["create ".len()..],
                NamedLiteralKind::CreatedTokenHead
            ),
            "two".len()
        );
        // Behind the head, the plural noun opens a token-name span.
        assert_eq!(
            next_card_named_literal_prefix(&input["create two".len()..]),
            Some((" ".len(), "tokens named ".len(), NamedLiteralKind::Token))
        );
    }

    #[test]
    fn late_token_named_literal_prefix_requires_a_keyword_clause() {
        let input = "token with flying and haste named hornet.";
        let (rest, (prefix_len, kind)) = parse_late_token_named_literal_prefix(input).unwrap();
        assert_eq!(rest, "hornet.");
        assert_eq!(&input[..prefix_len], "token with flying and haste named ");
        assert_eq!(kind, NamedLiteralKind::Token);

        // `named` in a card-count operand is not a token name clause.
        assert!(parse_late_token_named_literal_prefix(
            "token with cards named goblin gathering in your graveyard"
        )
        .is_err());
        assert!(parse_late_token_named_literal_prefix(
            "token with flying and cards named goblin gathering"
        )
        .is_err());
    }

    #[test]
    fn normalize_token_named_literal_keeps_creator_name_inside_token_name() {
        // CR 111.4: Selenia, the Cursed Heart names the token it creates
        // "Selenia's Curse". That is the token's own literal name, not a
        // self-reference — without the mask the comma-short-name strategy folds
        // it to "~'s Curse", the trailing `~` → card-name expansion turns that
        // into "Selenia, the Cursed Heart's Curse", and the token-name clause
        // parser then truncates at the injected comma to a bare "Selenia".
        assert_eq!(
            normalize_card_name_refs(
                "When Selenia dies, create a legendary black Aura Curse enchantment token named Selenia's Curse attached to target opponent.",
                "Selenia, the Cursed Heart",
            ),
            "When ~ dies, create a legendary black Aura Curse enchantment token named Selenia's Curse attached to target opponent."
        );
    }

    #[test]
    fn normalize_late_token_named_literal_keeps_creator_name_inside_token_name() {
        // CR 111.4: Crow Storm's late `with flying named Storm Crow` form
        // names the created token. `Crow` is not in the engine's subtype list,
        // so the generic first-word self-reference fallback would otherwise
        // corrupt the literal token name to "Storm ~".
        assert_eq!(
            normalize_card_name_refs(
                "Create a 1/2 blue Bird creature token with flying named Storm Crow.",
                "Crow Storm",
            ),
            "Create a 1/2 blue Bird creature token with flying named Storm Crow."
        );
    }

    #[test]
    fn mixed_token_keyword_clause_does_not_mask_the_name_as_a_token() {
        let input = "token with flying and cards named Goblin Gathering";
        assert_eq!(
            next_card_named_literal_prefix(input),
            Some((
                "token with flying and ".len(),
                "cards named ".len(),
                NamedLiteralKind::CardFilter,
            )),
        );
    }

    #[test]
    fn normalize_token_named_literal_keeps_full_card_name_inside_token_name() {
        // CR 111.4: Kher Keep's token is literally named "Kobolds of Kher
        // Keep" — the creator's *full* name inside the token's name. The
        // full-name strategy (a different branch than the comma-short one
        // above) must leave it alone.
        assert_eq!(
            normalize_card_name_refs(
                "{1}{R}, {T}: Create a 0/1 red Kobold creature token named Kobolds of Kher Keep.",
                "Kher Keep",
            ),
            "{1}{R}, {T}: Create a 0/1 red Kobold creature token named Kobolds of Kher Keep."
        );
    }

    #[test]
    fn normalize_token_named_literal_span_ends_at_the_defining_with_clause() {
        // The span covers the name only. Ajani's "with \"…\"" clause
        // stays outside it — proven by "this token" inside that clause still
        // folding to `~` (it would stay literal if the span had swallowed the
        // clause), while "Ajani's Pridemate" itself stays literal and line 3's
        // short name still normalizes.
        assert_eq!(
            normalize_card_name_refs(
                "[+1]: You gain life equal to the number of creatures you control plus the number of planeswalkers you control.\n[−2]: Create a 2/2 white Cat Soldier creature token named Ajani's Pridemate with \"Whenever you gain life, put a +1/+1 counter on this token.\"\n[0]: If you have at least 15 life more than your starting life total, exile Ajani and each artifact and creature your opponents control.",
                "Ajani, Strength of the Pride",
            ),
            "[+1]: You gain life equal to the number of creatures you control plus the number of planeswalkers you control.\n[−2]: Create a 2/2 white Cat Soldier creature token named Ajani's Pridemate with \"Whenever you gain life, put a +1/+1 counter on ~.\"\n[0]: If you have at least 15 life more than your starting life total, exile ~ and each artifact and creature your opponents control."
        );
    }

    #[test]
    fn created_token_head_is_a_literal_span() {
        // CR 111.3 + CR 111.4: the head of a token-creating instruction is the
        // token's own name and characteristics, restored in its printed case,
        // while the card's self-references outside the head still fold to `~`
        // (CR 201.5 / CR 201.5c). Each normalizer strategy is covered: the
        // full name (Stangg), the comma short name (Icingdeath, Tamiyo) and the
        // first-word fallback (Li'l Giri, Black Lotus, Windmill).

        // Full name: the head keeps "Stangg Twin"; the two later "Stangg"s are
        // the card.
        assert_eq!(
            normalize_card_name_refs(
                "When Stangg enters, create Stangg Twin, a legendary 3/4 red and green Human Warrior creature token. Exile that token when Stangg leaves the battlefield. Sacrifice Stangg when that token leaves the battlefield.",
                "Stangg",
            ),
            "When ~ enters, create Stangg Twin, a legendary 3/4 red and green Human Warrior creature token. Exile that token when ~ leaves the battlefield. Sacrifice ~ when that token leaves the battlefield."
        );

        // A comma inside the token's name, and the full card name in the
        // trigger condition: two authorities in one line.
        assert_eq!(
            normalize_card_name_refs(
                "Flying, vigilance\nWhen Icingdeath, Frost Tyrant dies, create Icingdeath, Frost Tongue, a legendary white Equipment artifact token with \"Equipped creature gets +2/+0,\" \"Whenever equipped creature attacks, tap target creature defending player controls,\" and equip {2}.",
                "Icingdeath, Frost Tyrant",
            ),
            "Flying, vigilance\nWhen ~ dies, create Icingdeath, Frost Tongue, a legendary white Equipment artifact token with \"Equipped creature gets +2/+0,\" \"Whenever equipped creature attacks, tap target creature defending player controls,\" and equip {2}."
        );

        // Tamiyo's only printed name occurrence is the head. The one `~` left
        // is the reminder text's "this planeswalker", a genuine self-reference;
        // "Tamiyo's Notebook" and every other line stay printed.
        assert_eq!(
            normalize_card_name_refs(
                "Compleated ({G/U/P} can be paid with {G}, {U}, or 2 life. If life was paid, this planeswalker enters with two fewer loyalty counters.)\n[+1]: Tap up to one target artifact or creature. It doesn't untap during its controller's next untap step.\n[−X]: Exile target nonland permanent card with mana value X from your graveyard. Create a token that's a copy of that card.\n[−7]: Create Tamiyo's Notebook, a legendary colorless Book artifact token with \"Spells you cast cost {2} less to cast\" and \"{T}: Draw a card.\"",
                "Tamiyo, Compleated Sage",
            ),
            "Compleated ({G/U/P} can be paid with {G}, {U}, or 2 life. If life was paid, ~ enters with two fewer loyalty counters.)\n[+1]: Tap up to one target artifact or creature. It doesn't untap during its controller's next untap step.\n[−X]: Exile target nonland permanent card with mana value X from your graveyard. Create a token that's a copy of that card.\n[−7]: Create Tamiyo's Notebook, a legendary colorless Book artifact token with \"Spells you cast cost {2} less to cast\" and \"{T}: Draw a card.\""
        );

        // First-word fallback, preamble form: "Li'l Giri" is the token's name.
        assert_eq!(
            normalize_card_name_refs(
                "When you planeswalk to this plane, create Li'l Giri, a legendary 1/1 colorless Food Warrior artifact creature token.",
                "Li'l Giri Saves the Day",
            ),
            "When you planeswalk to this plane, create Li'l Giri, a legendary 1/1 colorless Food Warrior artifact creature token."
        );

        // First-word fallback, descriptor form: the word before the types is
        // the token's name (CR 111.4).
        assert_eq!(
            normalize_card_name_refs(
                "When you planeswalk here and at the beginning of your upkeep, create a Black Lotus artifact token.\nWhenever Chaos ensues, each player draws a card for each artifact token they control.",
                "Black Lotus Lounge",
            ),
            "When you planeswalk here and at the beginning of your upkeep, create a Black Lotus artifact token.\nWhenever Chaos ensues, each player draws a card for each artifact token they control."
        );
        assert_eq!(
            normalize_card_name_refs(
                "Create a 4/4 Windmill artifact creature token with defender. When you do, it deals damage equal to its power to any target.\nMiracle {0} (You may cast this card for its miracle cost when you draw it if it's the first card you drew this turn.)",
                "Windmill Slam",
            ),
            "Create a 4/4 Windmill artifact creature token with defender. When you do, it deals damage equal to its power to any target.\nMiracle {0} (You may cast this card for its miracle cost when you draw it if it's the first card you drew this turn.)"
        );
    }

    #[test]
    fn created_token_head_stops_at_the_token_noun() {
        // The head span ends at the first noun `token`, so a self-reference
        // after it keeps normalizing (CR 201.5). Masking to the clause end
        // would leave each card's name below literal.
        assert_eq!(
            normalize_card_name_refs(
                "Haste\nWhenever Living Laser attacks, for each card you've discarded this turn, create a token that's a copy of Living Laser, except the token isn't legendary. The tokens enter tapped and attacking. Exile the tokens at the beginning of the next end step.",
                "Living Laser",
            ),
            "Haste\nWhenever ~ attacks, for each card you've discarded this turn, create a token that's a copy of ~, except the token isn't legendary. The tokens enter tapped and attacking. Exile the tokens at the beginning of the next end step."
        );
        assert_eq!(
            normalize_card_name_refs(
                "Increment (Whenever you cast a spell, if the amount of mana you spent is greater than this creature's power or toughness, put a +1/+1 counter on this creature.)\nWhen this creature dies, if it had one or more counters on it, create a 0/0 green and blue Fractal creature token, then put this creature's counters on that token.",
                "Ambitious Augmenter",
            ),
            "Increment (Whenever you cast a spell, if the amount of mana you spent is greater than ~'s power or toughness, put a +1/+1 counter on ~.)\nWhen ~ dies, if it had one or more counters on it, create a 0/0 green and blue Fractal creature token, then put ~'s counters on that token."
        );
        // Nested quoted creations: each head ends at its own noun, so every
        // "this token" behind one still folds.
        assert_eq!(
            normalize_card_name_refs(
                "When this creature dies, create a 3/3 blue Fish creature token with \"When this token dies, create a 6/6 blue Whale creature token with 'When this token dies, create a 9/9 blue Kraken creature token.'\"",
                "Reef Worm",
            ),
            "When ~ dies, create a 3/3 blue Fish creature token with \"When ~ dies, create a 6/6 blue Whale creature token with 'When ~ dies, create a 9/9 blue Kraken creature token.'\""
        );
    }

    #[test]
    fn created_token_head_composes_with_subtype_heads() {
        // A subtype word that is also the card name's first word stays the
        // token's subtype in the head, and the card's own "this creature"
        // still folds on its other lines. Kher Keep, Selenia and Crow Storm
        // (above) cover the head followed by a `token named` span.
        assert_eq!(
            normalize_card_name_refs(
                "Other Goblin creatures you control attack each combat if able.\nAt the beginning of combat on your turn, create a 1/1 red Goblin creature token with haste.\nWhenever this creature attacks, it gets +1/+0 until end of turn for each other attacking Goblin.",
                "Goblin Rabblemaster",
            ),
            "Other Goblin creatures you control attack each combat if able.\nAt the beginning of combat on your turn, create a 1/1 red Goblin creature token with haste.\nWhenever ~ attacks, it gets +1/+0 until end of turn for each other attacking Goblin."
        );
    }

    #[test]
    fn normalize_token_boundaries_do_not_reach_card_filter_spans() {
        // Counter-direction: "Once More with Feeling" is a CARD name that
        // contains "with". Applying the token boundaries here would truncate the
        // masked span to "Once More" and expose the rest — the reason
        // [`NamedLiteralKind`] exists rather than one shared boundary set.
        //
        // This row does NOT discriminate: it is green with and without the
        // token-prefix entries, because it pins the direction that must stay
        // unchanged. It guards a later widening of the boundary set, not the
        // bug this change fixes.
        assert_eq!(
            normalize_card_name_refs(
                "A deck can have only one card named Once More with Feeling.",
                "Once More with Feeling",
            ),
            "A deck can have only one card named Once More with Feeling."
        );
    }

    #[test]
    fn normalize_card_named_literal_stops_before_colon_self_reference() {
        assert_eq!(
            normalize_card_name_refs(
                "Grandeur — Discard another card named Tarox Bladewing: Tarox Bladewing gets +X/+X until end of turn.",
                "Tarox Bladewing",
            ),
            "Grandeur — Discard another card named Tarox Bladewing: ~ gets +X/+X until end of turn."
        );
    }

    #[test]
    fn normalize_card_named_literal_stops_before_revealed_rider() {
        assert_eq!(
            normalize_card_name_refs(
                "If a card named Stomping Slabs was revealed this way, Stomping Slabs deals 7 damage to any target.",
                "Stomping Slabs",
            ),
            "If a card named Stomping Slabs was revealed this way, ~ deals 7 damage to any target."
        );
    }

    #[test]
    fn normalize_named_object_literal_preserves_embedded_source_name() {
        assert_eq!(
            normalize_card_name_refs(
                "At the beginning of your upkeep, if you don't control a creature named Keeper of Kookus, this creature deals 3 damage to you.",
                "Kookus",
            ),
            "At the beginning of your upkeep, if you don't control a creature named Keeper of Kookus, ~ deals 3 damage to you."
        );
    }

    #[test]
    fn normalize_card_named_literal_keeps_comma_name_before_cost_list() {
        assert_eq!(
            normalize_card_name_refs(
                "Grandeur — Discard another card named Skoa, Embermage, Sacrifice two Mountains: Skoa deals 4 damage to any target.",
                "Skoa, Embermage",
            ),
            "Grandeur — Discard another card named Skoa, Embermage, Sacrifice two Mountains: ~ deals 4 damage to any target."
        );
    }

    #[test]
    fn normalize_verb_first_word_name_preserves_instruction_verb() {
        // CR 201.5: "Search for Tomorrow" begins its Oracle text with the
        // imperative verb "Search", not a self-reference. The strategy-5
        // first-word fallback must not rewrite the verb to `~`.
        assert_eq!(
            normalize_card_name_refs(
                "Search your library for a basic land card, put it onto the battlefield, then shuffle.",
                "Search for Tomorrow"
            ),
            "Search your library for a basic land card, put it onto the battlefield, then shuffle."
        );
        // Same class: "Destroy the Evidence" / "Return to Battle".
        assert_eq!(
            normalize_card_name_refs("Destroy target land.", "Destroy the Evidence"),
            "Destroy target land."
        );
        assert_eq!(
            normalize_card_name_refs(
                "Return target creature card from your graveyard to your hand.",
                "Return to Battle"
            ),
            "Return target creature card from your graveyard to your hand."
        );
        // Sibling instruction verbs also in the lexicon: "Seek New Knowledge",
        // "Choose Your Weapon", "Double Trouble" must not mangle their leading
        // verb either.
        assert_eq!(
            normalize_card_name_refs(
                "Seek two nonland cards, then put a card from your hand on the bottom of your library.",
                "Seek New Knowledge"
            ),
            "Seek two nonland cards, then put a card from your hand on the bottom of your library."
        );
        assert_eq!(
            normalize_card_name_refs("Choose one —", "Choose Your Weapon"),
            "Choose one —"
        );
        assert_eq!(
            normalize_card_name_refs(
                "Double the power of each creature you control until end of turn.",
                "Double Trouble"
            ),
            "Double the power of each creature you control until end of turn."
        );
    }

    #[test]
    fn normalize_trigger_opener_first_word_name_preserves_keyword() {
        // CR 603.1 + CR 201.5: "When Will You Learn?" opens its Oracle text
        // with the trigger keyword "When", not a self-reference. The
        // strategy-5 first-word fallback must not rewrite the opener to `~`
        // (which would strand the line out of trigger routing entirely).
        assert_eq!(
            normalize_card_name_refs(
                "When you set this scheme in motion, each opponent exiles the top card of their library.",
                "When Will You Learn?"
            ),
            "When you set this scheme in motion, each opponent exiles the top card of their library."
        );
    }

    #[test]
    fn normalize_verb_guard_preserves_split_half_self_ref() {
        // The verb guard must not over-reach: a split-card half-name that is a
        // noun ("Fire", "Cut", "Assault") is still a genuine self-reference and
        // must normalize to `~`.
        assert_eq!(
            normalize_card_name_refs("Fire deals 2 damage divided as you choose.", "Fire // Ice"),
            "~ deals 2 damage divided as you choose."
        );
    }

    #[test]
    fn normalize_a_prefix_full_name() {
        assert_eq!(
            normalize_card_name_refs("When Sprouting Goblin enters", "A-Sprouting Goblin"),
            "When ~ enters"
        );
    }

    #[test]
    fn normalize_card_name_refs_keeps_empower_jace_walker_on_a_jace_card() {
        // CR 701.71a: "Jace" in "Empower Jace X" names the keyword action's
        // walker, not the card, even though the card's comma short name is
        // "Jace". Red without the walker mask ("Empower ~ X").
        assert_eq!(
            normalize_card_name_refs(
                "[+1]: Empower Jace X, where X is the number of Islands you control.",
                "Jace, Reality Sculptor",
            ),
            "[+1]: Empower Jace X, where X is the number of Islands you control."
        );
        // Paired positive: a real comma short-name self-reference on the same
        // card still normalizes, so the mask is scoped to the walker word.
        assert_eq!(
            normalize_card_name_refs("Jace deals 2 damage", "Jace, Reality Sculptor"),
            "~ deals 2 damage"
        );
    }

    #[test]
    fn comma_short_self_name_extracts_comma_prefix() {
        assert_eq!(comma_short_self_name("Mishra, Eminent One"), Some("Mishra"));
        assert_eq!(comma_short_self_name("Gilded Lotus"), None);
        // CR 201.5c: a one-letter comma short name is still the card's name.
        assert_eq!(comma_short_self_name("Q, Stacking the Deck"), Some("Q"));
        assert_eq!(
            normalize_card_name_refs(
                "When Q enters, shuffle your library.",
                "Q, Stacking the Deck"
            ),
            "When ~ enters, shuffle your library."
        );
    }

    #[test]
    fn comma_short_self_name_strips_alchemy_prefix() {
        assert_eq!(
            comma_short_self_name("A-Mishra, Eminent One"),
            Some("Mishra")
        );
    }

    #[test]
    fn normalize_first_word_of_pattern() {
        assert_eq!(
            normalize_card_name_refs("When Tivadar enters", "Tivadar of Thorn"),
            "When ~ enters"
        );
    }

    #[test]
    fn normalize_of_short_name_skips_all_common_word_phrases() {
        // CR 201.5c: "For Each of You, a Gift" yields the "of"-short "For
        // Each", which must not rewrite the "for each" iteration phrase to
        // "~" (that misfire produced an "unrecognized_clause_head" gap on
        // the real card). Red without the guard ("~ opponent, create ...").
        assert_eq!(
            normalize_card_name_refs(
                "When you set this scheme in motion, for each opponent, create a token.",
                "For Each of You, a Gift",
            ),
            "When you set this scheme in motion, for each opponent, create a token."
        );
        // Paired positive: a real multi-word "of"-short self-reference still
        // normalizes, so the all-words guard cannot over-skip proper nouns.
        assert_eq!(
            normalize_card_name_refs("Rosie Cotton enters", "Rosie Cotton of South Lane"),
            "~ enters"
        );
    }

    #[test]
    fn normalize_comma_legendary_short_name() {
        assert_eq!(
            normalize_card_name_refs(
                "Whenever Haliya or another creature enters",
                "Haliya, Guided by Light"
            ),
            "Whenever ~ or another creature enters"
        );
    }

    /// CR 201.5c + CR 205.3j / CR 205.3m: a comma short name that is also a
    /// planeswalker subtype refers to the card only where it is used as a name.
    /// Type-reference occurrences ("each Garruk you control", "non-Gideon
    /// creatures", "a Lukka planeswalker", "non-Quintorius planeswalker card")
    /// stay literal, while subject occurrences in the same text still fold to
    /// `~`. Full Oracle text, asserted against the full normalized string.
    #[test]
    fn normalize_comma_short_subtype_name_keeps_type_references_literal() {
        let garruk = "[0]: Create two 2/2 black and green Wolf creature tokens with \"When this token dies, put a loyalty counter on each Garruk you control.\"\n[\u{2212}3]: Destroy target creature. Draw a card.\n[\u{2212}6]: You get an emblem with \"Creatures you control get +3/+3 and have trample.\"";
        assert_eq!(
            normalize_card_name_refs(garruk, "Garruk, Cursed Huntsman"),
            "[0]: Create two 2/2 black and green Wolf creature tokens with \"When ~ dies, put a loyalty counter on each Garruk you control.\"\n[\u{2212}3]: Destroy target creature. Draw a card.\n[\u{2212}6]: You get an emblem with \"Creatures you control get +3/+3 and have trample.\""
        );

        let gideon = "Whenever you attack with two or more non-Gideon creatures, put a +1/+1 counter on each of those creatures.\n[+2]: Until end of turn, Gideon becomes a 5/5 white Soldier creature that's still a planeswalker. Prevent all damage that would be dealt to him this turn. (He can't attack if he was cast this turn.)\n[\u{2212}9]: Exile Gideon and each creature your opponents control.";
        assert_eq!(
            normalize_card_name_refs(gideon, "Gideon, the Oathsworn"),
            "Whenever you attack with two or more non-Gideon creatures, put a +1/+1 counter on each of those creatures.\n[+2]: Until end of turn, ~ becomes a 5/5 white Soldier creature that's still a planeswalker. Prevent all damage that would be dealt to him this turn. (He can't attack if he was cast this turn.)\n[\u{2212}9]: Exile ~ and each creature your opponents control."
        );

        let lukka = "[+1]: Exile the top three cards of your library. Creature cards exiled this way gain \"You may cast this card from exile as long as you control a Lukka planeswalker.\"";
        assert_eq!(
            normalize_card_name_refs(lukka, "Lukka, Coppercoat Outcast"),
            lukka
        );

        let quintorius = "As long as Quintorius entered this turn, you may activate the loyalty abilities of planeswalkers you control twice this turn rather than only once.\n[0]: Proliferate. You gain 3 life.\n[\u{2212}1]: Seek a non-Quintorius planeswalker card.\n[\u{2212}3]: Create a 2/2 colorless Wizard Soldier creature token named Cadet. Then put a +1/+1 counter on each creature you control.";
        assert_eq!(
            normalize_card_name_refs(quintorius, "Quintorius, Fate Splitter"),
            "As long as ~ entered this turn, you may activate the loyalty abilities of planeswalkers you control twice this turn rather than only once.\n[0]: Proliferate. You gain 3 life.\n[\u{2212}1]: Seek a non-Quintorius planeswalker card.\n[\u{2212}3]: Create a 2/2 colorless Wizard Soldier creature token named Cadet. Then put a +1/+1 counter on each creature you control."
        );
    }

    /// CR 201.5c: a comma short name that is not a subtype word is the card's
    /// name in every case-matching position, including after a determiner
    /// ("that target Charix") — the subtype gate's else arm.
    #[test]
    fn normalize_comma_short_non_subtype_name_still_folds_after_determiner() {
        assert_eq!(
            normalize_card_name_refs(
                "Spells your opponents cast that target Charix cost {2} more to cast.\n{3}: Charix gets +X/-X until end of turn, where X is the number of Islands you control.",
                "Charix, the Raging Isle"
            ),
            "Spells your opponents cast that target ~ cost {2} more to cast.\n{3}: ~ gets +X/-X until end of turn, where X is the number of Islands you control."
        );
        assert_eq!(
            normalize_card_name_refs(
                "Equip abilities you activate that target Cloud cost {2} less to activate.",
                "Cloud, Planet's Champion"
            ),
            "Equip abilities you activate that target ~ cost {2} less to activate."
        );
    }

    /// CR 201.5c + CR 702.40a: a single-word comma short name is matched only
    /// in its printed case; the same word in lowercase is the storm keyword and
    /// stays.
    #[test]
    fn single_word_comma_short_name_keeps_a_lowercase_keyword() {
        // Reach guard in the same input: the printed "Storm" becomes `~`.
        assert_eq!(
            normalize_card_name_refs(
                "Whenever Storm deals combat damage to a player, the next instant or sorcery spell you cast this turn has storm.",
                "Storm, Force of Nature",
            ),
            "Whenever ~ deals combat damage to a player, the next instant or sorcery spell you cast this turn has storm."
        );
    }

    /// CR 201.5c: a single-word comma short name in lowercase that names a
    /// step is rules text and stays.
    #[test]
    fn single_word_comma_short_name_keeps_a_lowercase_step_name() {
        // Reach guard: this name has the single-word short name "Untap", so
        // the unchanged text below is not the absence of a short name.
        assert_eq!(comma_short_self_name("Untap, Upkeep, Draw"), Some("Untap"));
        const UNTAP_UPKEEP_DRAW: &str = "Choose one —\n\
            • After this phase, there is an additional untap step.\n\
            • After this phase, there is an additional upkeep step.\n\
            • After this phase, there is an additional draw step.\n\
            Entwine {3} (Choose all of them if you pay the entwine cost.)";
        assert_eq!(
            normalize_card_name_refs(UNTAP_UPKEEP_DRAW, "Untap, Upkeep, Draw"),
            UNTAP_UPKEEP_DRAW
        );
    }

    /// CR 201.5c: the sibling name forms keep their case rules. A multi-word
    /// comma short name matches in any case; a single-word full name matches
    /// only as printed.
    #[test]
    fn multi_word_comma_short_name_and_single_word_full_name_keep_their_case_rules() {
        assert_eq!(
            normalize_card_name_refs(
                "Whenever Agrus Kos attacks, attacking red creatures get +2/+0 and attacking white creatures get +0/+2 until end of turn.",
                "Agrus Kos, Wojek Veteran",
            ),
            "Whenever ~ attacks, attacking red creatures get +2/+0 and attacking white creatures get +0/+2 until end of turn."
        );
        assert_eq!(
            normalize_card_name_refs(
                "Whenever agrus kos attacks, draw a card.",
                "Agrus Kos, Wojek Veteran",
            ),
            "Whenever ~ attacks, draw a card."
        );
        assert_eq!(
            normalize_card_name_refs(
                "Whenever a player says \"sorry\" at any other time, Sorry deals 2 damage to that player.",
                "Sorry",
            ),
            "Whenever a player says \"sorry\" at any other time, ~ deals 2 damage to that player."
        );
    }

    #[test]
    fn normalize_compound_printed_short_names() {
        for (name, short) in [
            ("Commander Raffi Musiker", "Commander Musiker"),
            ("Ensign Harry Kim, Operations", "Ensign Kim"),
            ("Dr. Leonard \"Bones\" McCoy", "Dr. McCoy"),
            ("A-Ensign Harry Kim, Operations", "Ensign Kim"),
        ] {
            let text = format!("When {short} enters, draw a card.");
            let normalized = normalize_card_name_refs(&text, name);
            assert_eq!(normalized, "When ~ enters, draw a card.");
            assert_eq!(normalize_card_name_refs(&normalized, name), normalized);
            let named = format!("Create a token named {short}.");
            assert_eq!(normalize_card_name_refs(&named, name), named);
            let granted = format!("Creatures you control have \"Sacrifice {short}: Draw a card.\"");
            assert_eq!(normalize_card_name_refs(&granted, name), format!("Creatures you control have \"Sacrifice {GRANTING_SELF_PLACEHOLDER}: Draw a card.\""));
        }
        // CR 201.5c: printed shortened names are the same object reference.
        assert_eq!(
            normalize_card_name_refs(
                "Whenever Captain Kirk enters or attacks, choose one.",
                "Captain James T. Kirk",
            ),
            "Whenever ~ enters or attacks, choose one."
        );
        assert_eq!(
            normalize_card_name_refs(
                "Whenever Captain Janeway or another creature you control enters, that creature explores.",
                "Captain Kathryn Janeway",
            ),
            "Whenever ~ or another creature you control enters, that creature explores."
        );
        assert_eq!(
            normalize_card_name_refs(
                "Whenever you gain life, put a +1/+1 counter on Dr. Crusher.",
                "Dr. Beverly Crusher",
            ),
            "Whenever you gain life, put a +1/+1 counter on ~."
        );
    }

    #[test]
    fn normalize_compound_short_name_rejects_ambiguous_prose_and_labels() {
        // CR 207.2c–d: an ability/flavor label has no rules meaning and is not
        // a shortened self-reference merely because it shares the outer words.
        assert_eq!(
            normalize_card_name_refs(
                "The Minstrel's Ballad — At the beginning of combat on your turn, create a token.",
                "The Wandering Minstrel",
            ),
            "The Minstrel's Ballad — At the beginning of combat on your turn, create a token."
        );
        // The same candidate guard rejects an ordinary imperative/game-word
        // collision rather than rewriting prose as a self-reference.
        assert_eq!(
            normalize_card_name_refs("Search Tomorrow for a card.", "Search for Tomorrow"),
            "Search Tomorrow for a card."
        );
    }

    #[test]
    fn bones_full_oracle_preserves_deferred_rider_and_self_etb() {
        let name = "Dr. Leonard \"Bones\" McCoy";
        let oracle = "Flash\nWhen Dr. McCoy enters, choose one —\n• Return target non-Doctor permanent card from your graveyard to your hand.\n• Choose up to one other target creature. When it dies this turn, return that card to the battlefield under its owner's control with a +1/+1 counter on it at the beginning of the next end step.";
        let normalized = normalize_card_name_refs(oracle, name);
        assert_eq!(normalized, oracle.replace("Dr. McCoy", "~"));
        assert_eq!(normalize_card_name_refs(&normalized, name), normalized);
        let parsed = crate::parser::oracle::parse_oracle_text(
            oracle,
            name,
            &["Flash".into()],
            &["Creature".into()],
            &["Human".into(), "Doctor".into()],
        );
        let etb = parsed
            .triggers
            .iter()
            .find(|trigger| trigger.mode == crate::types::triggers::TriggerMode::ChangesZone)
            .expect("self ETB remains parsed");
        assert_eq!(etb.valid_card, Some(TargetFilter::SelfRef));
        let execute = etb.execute.as_deref().expect("modal body");
        assert_eq!(execute.mode_abilities.len(), 2);
        // SHAPE only: the delayed death/return consumer belongs to phase 21.
        // Its full-card coverage must stay unsupported at final projection.
    }

    #[test]
    fn normalize_compound_short_name_preserves_named_literals() {
        assert_eq!(
            normalize_card_name_refs(
                "A deck can have only one card named Captain Kirk.",
                "Captain James T. Kirk",
            ),
            "A deck can have only one card named Captain Kirk."
        );
        assert_eq!(
            normalize_card_name_refs(
                "Create a legendary 1/1 Human creature token named Captain Kirk.",
                "Captain James T. Kirk",
            ),
            "Create a legendary 1/1 Human creature token named Captain Kirk."
        );
    }

    #[test]
    fn normalize_compound_short_name_masks_quoted_granter_reference() {
        let normalized = normalize_card_name_refs(
            "Creatures you control have \"Sacrifice Captain Kirk: Draw a card.\" Whenever Captain Kirk attacks, draw a card.",
            "Captain James T. Kirk",
        );
        assert_eq!(
            normalized,
            format!(
                "Creatures you control have \"Sacrifice {GRANTING_SELF_PLACEHOLDER}: Draw a card.\" Whenever ~ attacks, draw a card."
            )
        );
    }

    /// CR 201.5a: an allowlist entry matches only on a word boundary.
    #[test]
    fn granter_lookbehind_is_word_bounded() {
        let normalized = normalize_card_name_refs(
            "Equipped creature has \"{T}, Unattach Foo Bar: Attach Foo Bar to target creature.\"",
            "Foo Bar",
        );
        assert_eq!(
            normalized,
            format!(
                "Equipped creature has \"{{T}}, Unattach ~: Attach {GRANTING_SELF_PLACEHOLDER} to target creature.\""
            )
        );
    }

    /// CR 201.5a: a granter reference ahead of a named-token literal keeps its own marker,
    /// and the literal is restored in place.
    #[test]
    fn granter_reference_before_a_named_literal_restores_both() {
        for verb in ["Tap", "Sacrifice"] {
            assert_eq!(
                normalize_card_name_refs(
                    &format!(
                        "Equipped creature has \"{verb} Foo Bar: Create a Treasure token named Gold.\""
                    ),
                    "Foo Bar",
                ),
                format!(
                    "Equipped creature has \"{verb} {GRANTING_SELF_PLACEHOLDER}: Create a Treasure token named Gold.\""
                )
            );
        }
    }

    /// H1 — CR 201.5b: a host self-reference (`~`) is NOT a granter reference and
    /// must survive the render byte-for-byte. The helper's only production branch
    /// on a marker-free string is `String::replace` with zero matches.
    #[test]
    fn render_granting_self_reference_leaves_a_host_reference_alone() {
        assert_eq!(
            render_granting_self_reference("Sacrifice ~: Draw a card.", "Spare Dagger"),
            "Sacrifice ~: Draw a card."
        );
    }

    /// H2 — the render reuses [`alchemy_effective_name`], the same helper the
    /// masker uses, so a rebalanced Alchemy card renders its base printed name.
    #[test]
    fn render_granting_self_reference_strips_the_alchemy_prefix() {
        assert_eq!(
            render_granting_self_reference(
                &format!("Sacrifice {GRANTING_SELF_PLACEHOLDER}: Draw a card."),
                "A-Spare Dagger",
            ),
            "Sacrifice Spare Dagger: Draw a card."
        );
    }

    /// H3 — CR 201.5c: printed text may use a shortened name, but the reference
    /// is to the card, so the FULL printed name is what renders. Composed with
    /// the real masker rather than a hand-planted marker, with a positive
    /// reach-guard that the masker actually fired.
    #[test]
    fn render_granting_self_reference_emits_the_full_printed_name() {
        let masked = normalize_card_name_refs(
            "Creatures you control have \"Sacrifice Captain Kirk: Draw a card.\"",
            "Captain James T. Kirk",
        );
        assert!(
            masked.contains(GRANTING_SELF_PLACEHOLDER),
            "reach-guard: the masker must place the granter marker, or the \
             render assertion below proves nothing; got {masked}"
        );
        let rendered = render_granting_self_reference(&masked, "Captain James T. Kirk");
        // allow-noncombinator: assertion over a rendered display string, not parsing dispatch.
        let emits_full_name = rendered.contains("Sacrifice Captain James T. Kirk");
        assert!(
            emits_full_name,
            "CR 201.5c: the full printed name must be emitted, got {rendered}"
        );
    }

    /// H4 — the precondition branch. With no printed name there is nothing to
    /// render, and DELETING a CR 201.5a reference would be worse than leaving a
    /// visible marker. `game::coverage::normalize_for_matching` passes `""` in
    /// three unit tests whose inputs carry no marker.
    #[test]
    fn render_granting_self_reference_keeps_the_marker_without_a_printed_name() {
        let text = format!("x{GRANTING_SELF_PLACEHOLDER}y");
        assert_eq!(render_granting_self_reference(&text, ""), text);
        assert_eq!(render_granting_self_reference(&text, "A-"), text);
    }

    #[test]
    fn normalize_of_based_short_name() {
        assert_eq!(
            normalize_card_name_refs("When Rosie Cotton enters", "Rosie Cotton of South Lane"),
            "When ~ enters"
        );
    }

    #[test]
    fn normalize_of_short_name_preserves_possessive_zone_library() {
        // CR 201.5: "Library of Leng" derives short name "Library", which must
        // not rewrite the zone phrase "your library" on this card's replacement line.
        assert_eq!(
            normalize_card_name_refs(
                "If an effect causes you to discard a card, discard it, but you may put it on top of your library instead of into your graveyard.",
                "Library of Leng"
            ),
            "If an effect causes you to discard a card, discard it, but you may put it on top of your library instead of into your graveyard."
        );
    }

    #[test]
    fn normalize_multiple_self_refs() {
        assert_eq!(
            normalize_card_name_refs(
                "Test Card deals damage and Test Card gains life",
                "Test Card"
            ),
            "~ deals damage and ~ gains life"
        );
    }

    #[test]
    fn normalize_this_creature() {
        assert_eq!(
            normalize_card_name_refs("this creature enters", "Goblin Chainwhirler"),
            "~ enters"
        );
    }

    #[test]
    fn normalize_this_creature_capital() {
        assert_eq!(
            normalize_card_name_refs("This creature enters tapped", "Some Card"),
            "~ enters tapped"
        );
    }

    #[test]
    fn normalize_this_emblem_without_matching_longer_words() {
        assert_eq!(
            normalize_card_name_refs("this emblem deals 1 damage to you", "Chandra"),
            "~ deals 1 damage to you"
        );
        assert_eq!(
            normalize_card_name_refs("this emblematic creature attacks", "Chandra"),
            "this emblematic creature attacks",
            "self-reference normalization must respect word boundaries"
        );
    }

    #[test]
    fn normalize_no_false_positive_the_prefix() {
        // "The" is 3 chars, below the >= 4 first-word threshold
        assert_eq!(
            normalize_card_name_refs("the battlefield", "The Beamtown Bullies"),
            "the battlefield"
        );
    }

    #[test]
    fn normalize_word_boundary_prevents_partial_match() {
        // "Sliver" should not match inside "Slivers"
        assert_eq!(
            normalize_card_name_refs("Slivers you control", "Sliver Gravemother"),
            "Slivers you control"
        );
    }

    #[test]
    fn normalize_single_word_subtype_name_preserves_attacking_subtype_reference() {
        assert_eq!(
            normalize_card_name_refs(
                "Whenever Aurochs attacks, it gets +1/+0 until end of turn for each other attacking Aurochs.",
                "Aurochs",
            ),
            "Whenever ~ attacks, it gets +1/+0 until end of turn for each other attacking Aurochs."
        );
    }

    #[test]
    fn normalize_single_word_subtype_name_preserves_blocking_subtype_reference() {
        assert_eq!(
            normalize_card_name_refs(
                "Whenever Aurochs attacks, it gets +1/+0 until end of turn for each blocking Aurochs.",
                "Aurochs",
            ),
            "Whenever ~ attacks, it gets +1/+0 until end of turn for each blocking Aurochs."
        );
    }

    #[test]
    fn normalize_single_word_subtype_name_preserves_tapped_subtype_reference() {
        assert_eq!(
            normalize_card_name_refs(
                "Whenever Aurochs attacks, it gets +1/+0 until end of turn for each untapped Aurochs.",
                "Aurochs",
            ),
            "Whenever ~ attacks, it gets +1/+0 until end of turn for each untapped Aurochs."
        );
    }

    #[test]
    fn normalize_sliver_hivelord_preserves_subtype() {
        // B18: "Sliver" before "creatures" is a subtype reference, not a self-ref
        assert_eq!(
            normalize_card_name_refs(
                "Sliver creatures you control have indestructible.",
                "Sliver Hivelord",
            ),
            "Sliver creatures you control have indestructible."
        );
    }

    #[test]
    fn normalize_phyrexian_censor_preserves_non_subtype() {
        // "non-Phyrexian" is a type qualifier, not a self-ref for "Phyrexian Censor"
        assert_eq!(
            normalize_card_name_refs(
                "Each player can't cast more than one non-Phyrexian spell each turn.",
                "Phyrexian Censor",
            ),
            "Each player can't cast more than one non-Phyrexian spell each turn."
        );
    }

    #[test]
    fn normalize_no_false_positive_first_word_when_generic_matches() {
        // "Copy Enchantment" — "this enchantment" should match first,
        // preventing "copy" from being falsely replaced in "a copy of"
        let result = normalize_card_name_refs(
            "You may have this enchantment enter as a copy of an enchantment on the battlefield.",
            "Copy Enchantment",
        );
        assert!(
            result.contains("a copy of"),
            "should not replace 'copy' as first-word short name, got: {result}"
        );
        assert!(result.contains('~'), "should replace 'this enchantment'");
    }

    #[test]
    fn normalize_of_short_name_skips_creature_subtype_wall() {
        // Wall of Stolen Identity: the "of"-derived short name "Wall" is also a
        // creature subtype in except-clause text ("except it's a Wall in addition
        // to its other types") and must not be rewritten to ~.
        let result = normalize_card_name_refs(
            "You may have this creature enter as a copy of any creature on the battlefield, \
             except it's a Wall in addition to its other types and has defender.",
            "Wall of Stolen Identity",
        );
        assert!(
            result.contains("it's a Wall in addition"), // allow-noncombinator: test assertion, not parsing dispatch
            "creature subtype Wall must survive normalization, got: {result}"
        );
    }

    #[test]
    fn normalize_of_short_name_normalizes_subtype_outside_type_reference() {
        // CR 201.5 + CR 201.5c: the same subtype-word short name DOES normalize
        // when the occurrence is a genuine subject reference ("Curse is put into
        // a graveyard …" — no article, the shortened-name self-reference).
        // Paired with
        // `normalize_of_short_name_curse_of_misfortunes_keeps_type_references_literal`,
        // this proves the type-reference guards narrow the replacement rather
        // than disabling the of-short-name strategy for subtype names.
        let normalized = normalize_card_name_refs(
            "Whenever Curse is put into a graveyard from the battlefield, return it to the battlefield attached to you at the beginning of the next end step.",
            "Curse of Misfortunes",
        );
        assert_eq!(
            normalized,
            "Whenever ~ is put into a graveyard from the battlefield, return it to the battlefield attached to you at the beginning of the next end step."
        );
    }

    #[test]
    fn normalize_of_short_name_single_word_is_case_sensitive() {
        // CR 201.5c: only a shortened name used to refer to the card is its
        // name. The single-word "of" short name is a proper noun, so the same
        // word in lower case is ordinary rules text and stays literal.
        for (text, name) in [
            ("You gain 2 life.", "Life of Toshiro Umezawa"),
            (
                "Put X glyph counters on target creature that target Wall blocked this turn.",
                "Glyph of Delusion",
            ),
            (
                "For as long as this enchantment remains on the battlefield, exchange the text boxes of those creatures.",
                "Exchange of Words",
            ),
            (
                "If you don't, that player sacrifices all but that many permanents of their choice.",
                "Choice of Damnations",
            ),
            (
                "{2}: Target creature gains fear until end of turn. (It can't be blocked except by artifact creatures and/or black creatures.)",
                "Fear of Fear Itself",
            ),
        ] {
            assert_eq!(
                normalize_card_name_refs(text, name),
                text.replace("this enchantment", "~"),
                "{name}: the lower-case rules word must stay literal"
            );
        }
        // Paired positive (Kiora of Fire and Ashes' printed text): the capitalized
        // subject occurrence still normalizes.
        assert_eq!(
            normalize_card_name_refs(
                "When Kiora enters, create a 5/5 red Dragon creature token with flying.",
                "Kiora of Fire and Ashes"
            ),
            "When ~ enters, create a 5/5 red Dragon creature token with flying."
        );
    }

    #[test]
    fn normalize_of_short_name_rejects_rules_vocabulary_words() {
        // CR 201.5c: an imperative verb or a keyword keeps its rules meaning
        // even when capitalized at the start of a sentence or line, so it is
        // never derived as an "of" short name.
        for (text, name) in [
            (
                "Return all Nightstalker permanent cards from your graveyard to the battlefield. Then destroy all Swamps you control.",
                "Return of the Nightstalkers",
            ),
            (
                "Storm (When you cast this spell, copy it for each spell cast before it this turn.)\nExile an instant or sorcery card with mana value 3 or less from your graveyard at random.",
                "Storm of Memories",
            ),
        ] {
            assert_eq!(
                normalize_card_name_refs(text, name),
                text,
                "{name}: the rules word must stay literal"
            );
        }
    }

    #[test]
    fn rules_vocabulary_word_covers_verbs_and_full_keyword_registry() {
        // Verb (`is_verb_word`), evergreen keyword (`is_keyword_word`) and a
        // non-evergreen keyword from the full `Keyword` registry.
        for word in ["return", "search", "flash", "fear", "storm", "gift"] {
            assert!(is_rules_vocabulary_word(word), "{word}");
        }
        for word in ["kiora", "life", "glyph", "gideon", "wall", "rosie"] {
            assert!(!is_rules_vocabulary_word(word), "{word}");
        }
    }

    #[test]
    fn normalize_of_short_name_keeps_determiner_type_noun_literal() {
        // CR 201.5c + CR 205.3a: a subtype word after an article or quantifier
        // names a class of objects, not the card ("Sacrifice a Wall", "destroy
        // target Knight", "another Cleric you control").
        for (text, name) in [
            ("{G}, Sacrifice a Wall: Draw a card.", "Wall of Mulch"),
            (
                "When this creature enters, you may pay {U}. If you don't, destroy target Knight and it can't be regenerated.",
                "Knight of the Mists",
            ),
            (
                "Whenever another Cleric you control enters, you gain 1 life.",
                "Cleric of Life's Bond",
            ),
        ] {
            assert_eq!(
                normalize_card_name_refs(text, name),
                text.replace("this creature", "~"),
                "{name}: the determiner-led type noun must stay literal"
            );
        }
        // Paired positive: "this <subtype>" still names the card itself.
        assert_eq!(
            normalize_card_name_refs(
                "When this Case enters, it deals 3 damage to target creature an opponent controls.",
                "Case of the Burning Masks",
            ),
            "When this ~ enters, it deals 3 damage to target creature an opponent controls."
        );
    }

    #[test]
    fn normalize_full_name_takes_priority() {
        // Full name match should fire before first-word
        assert_eq!(
            normalize_card_name_refs("Goblin Chainwhirler enters", "Goblin Chainwhirler"),
            "~ enters"
        );
    }

    #[test]
    fn normalize_the_twelfth_doctor_no_article_replacement() {
        // "The Twelfth Doctor" must not replace the article "The" in
        // "The first spell you cast..." — "The" is a determiner, not a self-ref.
        assert_eq!(
            normalize_card_name_refs(
                "The first spell you cast from anywhere other than your hand each turn has demonstrate.",
                "The Twelfth Doctor",
            ),
            "The first spell you cast from anywhere other than your hand each turn has demonstrate."
        );
    }

    // --- strategy-5 vocabulary-guard tests ---
    //
    // `normalize_card_name_refs` strategy 5 (single-word prefix fallback) must
    // defer to the existing parser vocabularies so that single-word prefixes
    // matching a keyword / subtype / supertype / core type / non-subtype
    // subject are NOT replaced with `~`. The five predicate functions below
    // back the strategy-5 guard chain; these tests lock that contract in.

    #[test]
    fn is_core_type_name_matches_cr_205_2() {
        // CR 205.2: core types the parser recognizes as subject phrases.
        for t in [
            "creature",
            "artifact",
            "enchantment",
            "land",
            "planeswalker",
            "spell",
            "card",
            "permanent",
        ] {
            assert!(is_core_type_name(t), "{t} should be a core type name");
        }
        // Not a core type.
        assert!(!is_core_type_name("player"));
        assert!(!is_core_type_name("sliver"));
    }

    #[test]
    fn is_non_subtype_subject_name_covers_object_references() {
        for t in [
            "ability",
            "card",
            "commander",
            "opponent",
            "permanent",
            "player",
            "source",
            "spell",
            "token",
        ] {
            assert!(is_non_subtype_subject_name(t), "{t} is a subject noun");
        }
        assert!(!is_non_subtype_subject_name("sliver")); // subtype, not an object-ref noun
    }

    #[test]
    fn is_subtype_word_recognizes_registered_subtypes() {
        // Valid creature + noncreature subtypes from the validated vocabulary.
        assert!(is_subtype_word("cleric"));
        assert!(is_subtype_word("druid"));
        assert!(is_subtype_word("coward"));
        assert!(is_subtype_word("sliver"));
        assert!(is_subtype_word("merfolk"));
        assert!(is_subtype_word("jace"));
        assert!(is_subtype_word("nahiri"));
        assert!(is_subtype_word("plains"));
        assert!(is_subtype_word("equipment"));
        // Not a subtype.
        assert!(!is_subtype_word("sharuum"));
        assert!(!is_subtype_word("flying")); // that's a keyword, not a subtype
    }

    #[test]
    fn is_subtype_word_recognizes_token_only_creature_subtypes() {
        for (lower, canonical) in [
            ("army", "Army"),
            ("germ", "Germ"),
            ("servo", "Servo"),
            ("tentacle", "Tentacle"),
            ("camarid", "Camarid"),
            ("tetravite", "Tetravite"),
        ] {
            assert!(
                is_subtype_word(lower),
                "{lower} must be parser-authoritative"
            );
            assert_eq!(
                parse_subtype(lower),
                Some((canonical.to_string(), lower.len())),
                "{lower} must parse as a subtype head"
            );
        }
    }

    #[test]
    fn is_subtype_word_rejects_plane_and_spell_subtypes_from_noncreature_faces() {
        // Plane — Time and Elemental Instant — Fire must not register as parser
        // subtypes; otherwise "time travel" lowers incorrectly and split-card
        // half-names like "Fire // Ice" fail to normalize to ~.
        for non_creature in ["time", "fire"] {
            assert!(
                !is_subtype_word(non_creature),
                "{non_creature} must not be a parser subtype"
            );
        }
    }

    #[test]
    fn is_subtype_word_rejects_oracle_function_words_and_mtgjson_garbage() {
        for garbage in ["the", "you", "and/or", "of", "elemental?", "baddest,"] {
            assert!(
                !is_subtype_word(garbage),
                "{garbage} must not register as a subtype"
            );
        }
    }

    #[test]
    fn parse_subtype_recognizes_two_word_time_lord() {
        // CR 205.3m: "Time Lord" is the only two-word creature type. The
        // two-word match is handled by `parse_subtype_entry`/`starts_with_word_ci`
        // (full-entry match + word boundary), so the registry entry alone is
        // sufficient — no SUBTYPE_PLURALS or canonicalization change is needed.
        assert_eq!(
            parse_subtype("Time Lord"),
            Some(("Time Lord".to_string(), 9))
        );
        assert_eq!(
            parse_subtype("time lord creature card"),
            Some(("Time Lord".to_string(), 9))
        );
        // Regular plural via the +"s" branch — no SUBTYPE_PLURALS entry.
        assert_eq!(
            parse_subtype("Time Lords"),
            Some(("Time Lord".to_string(), 10))
        );
        // Negative: trailing fragment of a two-word subtype must not match.
        assert_eq!(parse_subtype("lord creature"), None);
    }

    #[test]
    fn is_supertype_word_matches_cr_205_4() {
        // CR 205.4: supertypes recognized for Oracle text. `tribal` and
        // `ongoing` are included for historical / scheme coverage.
        for t in ["basic", "legendary", "snow", "world", "tribal", "ongoing"] {
            assert!(is_supertype_word(t), "{t} should be a supertype");
        }
        assert!(!is_supertype_word("creature"));
    }

    #[test]
    fn is_keyword_word_recognizes_single_word_keywords() {
        // Single-word keywords from the KEYWORDS registry.
        assert!(super::super::oracle_nom::primitives::is_keyword_word(
            "flying"
        ));
        assert!(super::super::oracle_nom::primitives::is_keyword_word(
            "changeling"
        ));
        assert!(super::super::oracle_nom::primitives::is_keyword_word(
            "deathtouch"
        ));
        assert!(super::super::oracle_nom::primitives::is_keyword_word(
            "prowess"
        ));
        // Not a keyword.
        assert!(!super::super::oracle_nom::primitives::is_keyword_word(
            "first"
        ));
        // Multi-word keyword entries never match a single-word candidate —
        // `all_consuming(parse_keyword_name)` requires the full input to be
        // consumed by a KEYWORDS row, which "first" alone cannot be.
        assert!(!super::super::oracle_nom::primitives::is_keyword_word(
            "strike"
        ));
    }

    #[test]
    fn normalize_changeling_card_preserves_keyword() {
        // Regression: the strategy-5 naive lift collided with Changeling —
        // card "Changeling Berserker" would replace the `changeling` keyword
        // in its own Oracle text with `~`, corrupting keyword recognition.
        // (The `This creature` phrase inside the reminder text still folds to
        // `~` via SELF_REF_TYPE_PHRASES — that's correct behavior; the
        // assertion is specifically that the leading keyword stays intact.)
        let out = normalize_card_name_refs(
            "Changeling (This creature is every creature type.)",
            "Changeling Berserker",
        );
        assert!(
            out.starts_with("Changeling "), // allow-noncombinator: test assertion, not parsing dispatch
            "keyword must not be replaced: got {out:?}"
        );
    }

    #[test]
    fn normalize_cleric_class_preserves_subtype() {
        // Regression: card "Cleric Class" must not replace the bare subtype
        // word `Cleric` in its own Oracle text.
        assert_eq!(
            normalize_card_name_refs(
                "Cleric spells you cast cost {1} less to cast.",
                "Cleric Class",
            ),
            "Cleric spells you cast cost {1} less to cast."
        );
    }

    #[test]
    fn normalize_coward_card_preserves_subtype() {
        // Regression: card "Coward Conjurer" (hypothetical — real cards with
        // this pattern exist among subtype-named Classes/tokens). The bare
        // subtype word `Coward` in Oracle text must not be replaced.
        assert_eq!(
            normalize_card_name_refs("Coward creatures you control get +1/+1.", "Coward Conjurer",),
            "Coward creatures you control get +1/+1."
        );
    }

    // --- replace_all_words tests ---

    #[test]
    fn replace_all_words_basic() {
        assert_eq!(
            replace_all_words("hello world hello", "hello", "~"),
            "~ world ~"
        );
    }

    #[test]
    fn replace_all_words_no_partial() {
        assert_eq!(replace_all_words("helloworld", "hello", "~"), "helloworld");
    }

    #[test]
    fn replace_all_words_case_insensitive() {
        assert_eq!(
            replace_all_words("Hello world HELLO", "hello", "~"),
            "~ world ~"
        );
    }

    #[test]
    fn parse_number_digits() {
        assert_eq!(parse_number("3 damage"), Some((3, "damage")));
        assert_eq!(parse_number("10 life"), Some((10, "life")));
    }

    #[test]
    fn parse_number_words() {
        assert_eq!(parse_number("two cards"), Some((2, "cards")));
        assert_eq!(parse_number("a card"), Some((1, "card")));
        assert_eq!(parse_number("an opponent"), Some((1, "opponent")));
        assert_eq!(parse_number("three"), Some((3, "")));
    }

    #[test]
    fn parse_number_a_not_greedy() {
        // "a" should not match inside "attacking"
        assert_eq!(parse_number("attacking"), None);
        assert_eq!(parse_number("another"), None);
    }

    #[test]
    fn parse_number_none() {
        assert_eq!(parse_number("target creature"), None);
        assert_eq!(parse_number(""), None);
    }

    #[test]
    fn parse_count_expr_variable_x() {
        let (qty, rest) = parse_count_expr("X cards").unwrap().unwrap();
        assert!(matches!(
            qty,
            QuantityExpr::Ref {
                qty: QuantityRef::Variable { .. }
            }
        ));
        assert_eq!(rest, "cards");
    }

    #[test]
    fn parse_count_expr_fixed_number() {
        let (qty, rest) = parse_count_expr("3 cards").unwrap().unwrap();
        assert!(matches!(qty, QuantityExpr::Fixed { value: 3 }));
        assert_eq!(rest, "cards");
    }

    #[test]
    fn parse_count_expr_word_number() {
        let (qty, rest) = parse_count_expr("two creatures").unwrap().unwrap();
        assert!(matches!(qty, QuantityExpr::Fixed { value: 2 }));
        assert_eq!(rest, "creatures");
    }

    #[test]
    fn parse_count_expr_article() {
        let (qty, rest) = parse_count_expr("a card").unwrap().unwrap();
        assert!(matches!(qty, QuantityExpr::Fixed { value: 1 }));
        assert_eq!(rest, "card");
    }

    #[test]
    fn parse_count_expr_bare_x() {
        let (qty, rest) = parse_count_expr("X").unwrap().unwrap();
        assert!(matches!(
            qty,
            QuantityExpr::Ref {
                qty: QuantityRef::Variable { .. }
            }
        ));
        assert_eq!(rest, "");
    }

    #[test]
    fn parse_count_expr_none_for_text() {
        assert!(parse_count_expr("target creature").unwrap().is_none());
    }

    #[test]
    fn parse_count_expr_three_minus_x() {
        // CR 107.1b: "three minus X" → Offset { Multiply { -1, X }, offset: 3 }
        // (Slumbering Trudge's stun-counter count). At X=0 this resolves to 3.
        let (qty, rest) = parse_count_expr("three minus X").unwrap().unwrap();
        match qty {
            QuantityExpr::Offset { inner, offset } => {
                assert_eq!(offset, 3);
                match *inner {
                    QuantityExpr::Multiply { factor, inner } => {
                        assert_eq!(factor, -1);
                        assert!(matches!(
                            *inner,
                            QuantityExpr::Ref {
                                qty: QuantityRef::Variable { .. }
                            }
                        ));
                    }
                    other => panic!("Expected Multiply{{-1, X}}, got {other:?}"),
                }
            }
            other => panic!("Expected Offset, got {other:?}"),
        }
        assert_eq!(rest, "");
    }

    #[test]
    fn parse_count_expr_two_plus_x() {
        // CR 107.1b: "two plus X" → Offset { X, offset: 2 } (no negation wrapper).
        let (qty, _rest) = parse_count_expr("two plus X").unwrap().unwrap();
        match qty {
            QuantityExpr::Offset { inner, offset } => {
                assert_eq!(offset, 2);
                assert!(matches!(
                    *inner,
                    QuantityExpr::Ref {
                        qty: QuantityRef::Variable { .. }
                    }
                ));
            }
            other => panic!("Expected Offset, got {other:?}"),
        }
    }

    #[test]
    fn parse_count_expr_x_plus_two() {
        // CR 107.1b + CR 107.3a: variable-first "X plus 2" -> Offset { X, offset: 2 }
        // (Flame Discharge / Light Up the Night's "deals X plus N damage"). Mirror
        // of the integer-first "two plus X" arm; the literal operand's remainder is
        // preserved for the caller (here the trailing "damage").
        let (qty, rest) = parse_count_expr("X plus 2 damage").unwrap().unwrap();
        match qty {
            QuantityExpr::Offset { inner, offset } => {
                assert_eq!(offset, 2);
                assert!(matches!(
                    *inner,
                    QuantityExpr::Ref {
                        qty: QuantityRef::Variable { .. }
                    }
                ));
            }
            other => panic!("Expected Offset {{X, +2}}, got {other:?}"),
        }
        assert_eq!(rest, "damage");
    }

    #[test]
    fn parse_count_expr_x_minus_one() {
        // CR 107.1b + CR 107.3a: variable-first "X minus 1" -> Offset { X, offset: -1 }.
        // The negative offset (stored directly, not an inner Multiply) is clamped to
        // zero by the resolver when X < 1, matching the integer-first arm's math.
        let (qty, rest) = parse_count_expr("X minus 1 cards").unwrap().unwrap();
        match qty {
            QuantityExpr::Offset { inner, offset } => {
                assert_eq!(offset, -1);
                assert!(matches!(
                    *inner,
                    QuantityExpr::Ref {
                        qty: QuantityRef::Variable { .. }
                    }
                ));
            }
            other => panic!("Expected Offset {{X, -1}}, got {other:?}"),
        }
        assert_eq!(rest, "cards");
    }

    #[test]
    fn parse_count_expr_x_plus_dynamic_stays_bare_x() {
        // Regression / no-over-reach guard: the variable-first offset is literal
        // integer only. A dynamic operand ("X plus the number of ...") must NOT be
        // swallowed into an Offset; it falls through to the bare-X ref with the
        // connective left on the remainder, exactly as before this arm existed.
        let (qty, rest) = parse_count_expr("X plus the number of creatures you control")
            .unwrap()
            .unwrap();
        assert!(matches!(
            qty,
            QuantityExpr::Ref {
                qty: QuantityRef::Variable { .. }
            }
        ));
        assert_eq!(rest, "plus the number of creatures you control");
    }

    #[test]
    fn parse_count_expr_x_plus_x_not_offset() {
        // CR 107.3a: the variable-first offset is LITERAL-integer only. `parse_number`
        // maps a bare "X" -> 0 (its numeric-only contract), so "X plus X" must NOT be
        // swallowed into `Offset { X, +0 }`; the standalone-`X` operand guard rejects
        // it and the count falls through to a bare-X ref, leaving the "plus X ..."
        // connective on the remainder for the outer grammar.
        let (qty, rest) = parse_count_expr("X plus X damage").unwrap().unwrap();
        assert!(
            matches!(
                qty,
                QuantityExpr::Ref {
                    qty: QuantityRef::Variable { .. }
                }
            ),
            "expected bare Variable X ref, got {qty:?}"
        );
        assert_eq!(rest, "plus X damage");
    }

    #[test]
    fn parse_count_expr_x_minus_x_not_offset() {
        // CR 107.3a: mirror of the "plus" case for subtraction. "X minus X" must not
        // become `Offset { X, -0 }`; the standalone-`X` operand is excluded from the
        // literal-int offset, leaving the bare-X ref with "minus X ..." on the remainder.
        let (qty, rest) = parse_count_expr("X minus X counters").unwrap().unwrap();
        assert!(
            matches!(
                qty,
                QuantityExpr::Ref {
                    qty: QuantityRef::Variable { .. }
                }
            ),
            "expected bare Variable X ref, got {qty:?}"
        );
        assert_eq!(rest, "minus X counters");
    }

    #[test]
    fn parse_count_expr_half_x() {
        let (qty, rest) = parse_count_expr("half X cards").unwrap().unwrap();
        match qty {
            QuantityExpr::DivideRounded {
                inner,
                divisor,
                rounding,
            } => {
                assert_eq!(divisor, 2);
                assert!(matches!(
                    *inner,
                    QuantityExpr::Ref {
                        qty: QuantityRef::Variable { .. }
                    }
                ));
                assert_eq!(
                    rounding,
                    crate::types::ability::RoundingMode::Down,
                    "Default rounding should be Down per CR 107.1a"
                );
            }
            other => panic!("Expected DivideRounded, got {other:?}"),
        }
        assert_eq!(rest, "cards");
    }

    #[test]
    fn parse_count_expr_half_x_bare() {
        let (qty, _rest) = parse_count_expr("half X").unwrap().unwrap();
        assert!(matches!(
            qty,
            QuantityExpr::DivideRounded {
                rounding: crate::types::ability::RoundingMode::Down,
                ..
            }
        ));
    }

    #[test]
    fn parse_count_expr_half_x_rounded_up() {
        let (qty, _rest) = parse_count_expr("half X, rounded up").unwrap().unwrap();
        match qty {
            QuantityExpr::DivideRounded { rounding, .. } => {
                assert_eq!(rounding, crate::types::ability::RoundingMode::Up);
            }
            other => panic!("Expected DivideRounded, got {other:?}"),
        }
    }

    #[test]
    fn parse_rounding_suffix_only_accepts_standalone_suffixes() {
        assert_eq!(
            parse_rounding_suffix_only(", rounded up."),
            Some(crate::types::ability::RoundingMode::Up)
        );
        assert_eq!(
            parse_rounding_suffix_only(", round down"),
            Some(crate::types::ability::RoundingMode::Down)
        );
        assert_eq!(parse_rounding_suffix_only("Food tokens, rounded up"), None);
    }

    // CR 107.3: Procrastinate — "Put twice X stun counters on it" requires
    // `parse_count_expr` to recognize multiplicative prefixes so counter /
    // draw / mill / damage count positions see `Multiply { factor, inner }`
    // and not a silent Fixed(0) default.
    #[test]
    fn parse_count_expr_twice_x() {
        let (qty, rest) = parse_count_expr("twice X stun counters").unwrap().unwrap();
        match qty {
            QuantityExpr::Multiply { factor, inner } => {
                assert_eq!(factor, 2);
                assert!(matches!(
                    *inner,
                    QuantityExpr::Ref {
                        qty: QuantityRef::Variable { .. }
                    }
                ));
            }
            other => panic!("expected Multiply, got {other:?}"),
        }
        assert_eq!(rest, "stun counters");
    }

    /// CR 608.2c: the demonstrative count phrases — "that many", "that much",
    /// and "that number of" — all parse to the unbound `EventContextAmount`
    /// placeholder and leave the counted noun as the remainder.
    #[test]
    fn parse_count_expr_demonstrative_count_phrases() {
        for (text, expected_rest) in [
            (
                "that number of +1/+1 counters on target creature",
                "+1/+1 counters on target creature",
            ),
            ("that many +1/+1 counters", "+1/+1 counters"),
            ("that much life", "life"),
        ] {
            let (qty, rest) = parse_count_expr(text)
                .unwrap()
                .unwrap_or_else(|| panic!("{text:?} must parse as a count expression"));
            assert_eq!(
                qty,
                QuantityExpr::Ref {
                    qty: QuantityRef::EventContextAmount
                },
                "{text:?} must be the EventContextAmount placeholder"
            );
            assert_eq!(rest, expected_rest, "{text:?} must leave the noun phrase");
        }
    }

    /// CR 107.1b: "equal to" in count positions must compose full quantity
    /// expressions, not just bare `QuantityRef` leaves (Tormented Thoughts /
    /// Ulamog enter-with-counters class).
    #[test]
    fn parse_count_expr_equal_to_composed_quantity() {
        use crate::types::ability::{AggregateFunction, ObjectProperty};

        let (qty, rest) = parse_count_expr("equal to twice the number of creatures you control")
            .unwrap()
            .unwrap();
        assert!(matches!(qty, QuantityExpr::Multiply { factor: 2, .. }));
        assert!(rest.is_empty());

        let (qty, rest) = parse_count_expr("equal to the greatest mana value among cards in exile")
            .unwrap()
            .unwrap();
        assert!(matches!(
            qty,
            QuantityExpr::Ref {
                qty: QuantityRef::PropertyAggregate(aggregate),
            } if aggregate.function() == AggregateFunction::Max
                && aggregate.property() == ObjectProperty::ManaValue
        ));
        assert!(rest.is_empty());
    }

    #[test]
    fn parse_count_expr_two_times_x() {
        let (qty, rest) = parse_count_expr("two times X life").unwrap().unwrap();
        match qty {
            QuantityExpr::Multiply { factor, inner } => {
                assert_eq!(factor, 2);
                assert!(matches!(
                    *inner,
                    QuantityExpr::Ref {
                        qty: QuantityRef::Variable { .. }
                    }
                ));
            }
            other => panic!("expected Multiply, got {other:?}"),
        }
        assert_eq!(rest, "life");
    }

    #[test]
    fn parse_count_expr_three_times_fixed() {
        let (qty, rest) = parse_count_expr("three times two cards").unwrap().unwrap();
        match qty {
            QuantityExpr::Multiply { factor, inner } => {
                assert_eq!(factor, 3);
                assert!(matches!(*inner, QuantityExpr::Fixed { value: 2 }));
            }
            other => panic!("expected Multiply, got {other:?}"),
        }
        assert_eq!(rest, "cards");
    }

    #[test]
    fn parse_count_expr_english_and_numeric_times_x() {
        for (text, expected_factor) in [
            ("three times X cards", 3),
            ("five times X damage", 5),
            ("17 times X counters", 17),
        ] {
            let (qty, rest) = parse_count_expr(text).unwrap().unwrap();
            assert!(
                matches!(
                    &qty,
                    QuantityExpr::Multiply { factor, inner }
                        if *factor == expected_factor
                            && matches!(
                                inner.as_ref(),
                                QuantityExpr::Ref {
                                    qty: QuantityRef::Variable { name }
                                } if name == "X"
                            )
                ),
                "{text:?} must retain its multiplier and Variable X, got {qty:?}"
            );
            assert!(
                matches!(rest, "cards" | "damage" | "counters"),
                "{text:?} must leave the noun phrase untouched, got {rest:?}"
            );
        }
    }

    #[test]
    fn parse_count_expr_rejects_invalid_multiplier_prefixes() {
        for (text, expected_remainder) in [
            ("one time X damage", "time X damage"),
            ("five timesX damage", "timesX damage"),
        ] {
            let (qty, rest) = parse_count_expr(text).unwrap().unwrap();
            assert!(
                !matches!(&qty, QuantityExpr::Multiply { .. }),
                "{text:?} must not parse as a multiplier, got {qty:?}"
            );
            assert_eq!(rest, expected_remainder);
        }
    }

    // CR 107.3: Mathemagics' "draws 2ˣ cards" — digit + U+02E3 MODIFIER LETTER
    // SMALL X notation must parse as `Power { base: 2, exponent: Variable("X") }`,
    // not silently drop the superscript and return `Fixed { value: 2 }`.
    #[test]
    fn parse_count_expr_superscript_x_exponent() {
        let (qty, rest) = parse_count_expr("2ˣ cards").unwrap().unwrap();
        match qty {
            QuantityExpr::Power { base, exponent } => {
                assert_eq!(base, 2);
                assert!(matches!(
                    *exponent,
                    QuantityExpr::Ref {
                        qty: QuantityRef::Variable { ref name }
                    } if name == "X"
                ));
            }
            other => panic!("expected Power, got {other:?}"),
        }
        assert_eq!(rest, "cards");
    }

    #[test]
    fn parse_count_expr_superscript_x_multi_digit_base() {
        let (qty, _) = parse_count_expr("10ˣ cards").unwrap().unwrap();
        assert!(matches!(qty, QuantityExpr::Power { base: 10, .. }));
    }

    #[test]
    fn strip_reminder_text_basic() {
        assert_eq!(
            strip_reminder_text(
                "Flying (This creature can't be blocked except by creatures with flying.)"
            ),
            "Flying"
        );
    }

    #[test]
    fn multiline_reminder_view_preserves_source_positions_and_unbalanced_text() {
        let raw = "(Reminder é (nested)\ncontinued.)\nI — Draw two cards.\n(Unmatched\nFlying";
        let view = mask_multiline_reminder_text(raw);
        assert_eq!(view.len(), raw.len());
        assert_eq!(view.lines().nth(2), Some("I — Draw two cards."));
        assert_eq!(view.lines().nth(3), Some("(Unmatched"));
        assert_eq!(view.lines().nth(4), Some("Flying"));
        assert!(view.lines().take(2).all(|line| line.trim().is_empty()));
        assert_eq!(
            mask_multiline_reminder_text("Ward {1} (Pay {1}.)"),
            "Ward {1} (Pay {1}.)"
        );
        assert_eq!(mask_multiline_reminder_text(&view), view);
    }

    #[test]
    fn strip_reminder_text_nested() {
        assert_eq!(
            strip_reminder_text("Ward {1} (Whenever this becomes the target)"),
            "Ward {1}"
        );
    }

    #[test]
    fn strip_reminder_text_no_parens() {
        assert_eq!(
            strip_reminder_text("Destroy target creature."),
            "Destroy target creature."
        );
    }

    #[test]
    fn apply_bracket_mode_keep_content_drops_only_brackets() {
        // CR 702.148a base text: keep the bracketed clause, drop the brackets.
        assert_eq!(
            apply_bracket_mode(
                "You choose a nonland card from it [with mana value 2 or less].",
                BracketMode::KeepContent
            ),
            "You choose a nonland card from it with mana value 2 or less."
        );
    }

    #[test]
    fn apply_bracket_mode_remove_span_drops_clause() {
        // CR 702.148a cleave text: drop the entire bracketed span and tidy
        // the trailing punctuation.
        assert_eq!(
            apply_bracket_mode(
                "You choose a nonland card from it [with mana value 2 or less].",
                BracketMode::RemoveSpan
            ),
            "You choose a nonland card from it."
        );
    }

    #[test]
    fn apply_bracket_mode_remove_span_handles_multiple_spans() {
        // Dig Up shape: multiple bracketed spans, one ending in a comma
        // (`[reveal it,]`). RemoveSpan drops both and collapses the artifacts.
        assert_eq!(
            apply_bracket_mode(
                "Search your library for a [basic land] card, [reveal it,] put it into your hand, then shuffle.",
                BracketMode::RemoveSpan
            ),
            "Search your library for a card, put it into your hand, then shuffle."
        );
        assert_eq!(
            apply_bracket_mode(
                "Search your library for a [basic land] card, [reveal it,] put it into your hand, then shuffle.",
                BracketMode::KeepContent
            ),
            "Search your library for a basic land card, reveal it, put it into your hand, then shuffle."
        );
    }

    #[test]
    fn self_ref_replaces_tilde() {
        assert_eq!(
            self_ref("~ deals 3 damage", "Lightning Bolt"),
            "Lightning Bolt deals 3 damage"
        );
    }

    #[test]
    fn parse_mana_symbols_basic() {
        let (cost, rest) = parse_mana_symbols("{2}{W}").unwrap();
        assert_eq!(
            cost,
            ManaCost::Cost {
                generic: 2,
                shards: vec![ManaCostShard::White]
            }
        );
        assert_eq!(rest, "");
    }

    #[test]
    fn parse_mana_symbols_hybrid() {
        let (cost, _) = parse_mana_symbols("{G/W}").unwrap();
        assert_eq!(
            cost,
            ManaCost::Cost {
                generic: 0,
                shards: vec![ManaCostShard::GreenWhite]
            }
        );
    }

    #[test]
    fn parse_mana_symbols_lowercase() {
        let (cost, rest) = parse_mana_symbols("{g}").unwrap();
        assert_eq!(
            cost,
            ManaCost::Cost {
                generic: 0,
                shards: vec![ManaCostShard::Green],
            }
        );
        assert_eq!(rest, "");

        let (cost, _) = parse_mana_symbols("{2}{w/u}").unwrap();
        assert_eq!(
            cost,
            ManaCost::Cost {
                generic: 2,
                shards: vec![ManaCostShard::WhiteBlue],
            }
        );
    }

    #[test]
    fn parse_mana_symbols_zero() {
        let (cost, rest) = parse_mana_symbols("{0}").unwrap();
        assert_eq!(
            cost,
            ManaCost::Cost {
                generic: 0,
                shards: vec![],
            }
        );
        assert_eq!(rest, "");
    }

    #[test]
    fn parse_mana_production_basic() {
        let (colors, _) = parse_mana_production("{G}").unwrap();
        assert_eq!(colors, vec![ManaColor::Green]);
    }

    #[test]
    fn parse_mana_production_multi() {
        let (colors, _) = parse_mana_production("{W}{W}").unwrap();
        assert_eq!(colors, vec![ManaColor::White, ManaColor::White]);
    }

    #[test]
    fn contains_possessive_matches_all_variants() {
        assert!(contains_possessive("into your hand", "into", "hand"));
        assert!(contains_possessive("into their hand", "into", "hand"));
        assert!(contains_possessive("into its owner's hand", "into", "hand"));
        assert!(contains_possessive(
            "into that player's hand",
            "into",
            "hand"
        ));
        assert!(!contains_possessive("into a hand", "into", "hand"));
    }

    #[test]
    fn starts_with_possessive_checks_prefix() {
        assert!(starts_with_possessive(
            "search your library for a card",
            "search",
            "library"
        ));
        assert!(starts_with_possessive(
            "search their library for a card",
            "search",
            "library"
        ));
        assert!(!starts_with_possessive(
            "then search your library",
            "search",
            "library"
        ));
    }

    #[test]
    fn starts_with_possessive_empty_prefix() {
        assert!(starts_with_possessive("their graveyard", "", "graveyard"));
        assert!(starts_with_possessive(
            "your library for a card",
            "",
            "library"
        ));
        assert!(starts_with_possessive(
            "its owner's hand and then",
            "",
            "hand"
        ));
        assert!(!starts_with_possessive("a graveyard", "", "graveyard"));
    }

    #[test]
    fn strip_possessive_returns_word_and_rest() {
        assert_eq!(
            strip_possessive("their graveyard"),
            Some(("their", "graveyard"))
        );
        assert_eq!(
            strip_possessive("your library for a card"),
            Some(("your", "library for a card"))
        );
        assert_eq!(
            strip_possessive("its owner's hand"),
            Some(("its owner's", "hand"))
        );
        assert_eq!(strip_possessive("a graveyard"), None);
    }

    #[test]
    fn contains_object_pronoun_matches_variants() {
        assert!(contains_object_pronoun(
            "shuffle it into",
            "shuffle",
            "into"
        ));
        assert!(contains_object_pronoun(
            "shuffle them into",
            "shuffle",
            "into"
        ));
        assert!(contains_object_pronoun(
            "shuffle that card into",
            "shuffle",
            "into"
        ));
        assert!(contains_object_pronoun(
            "put those cards onto the battlefield",
            "put",
            "onto"
        ));
        assert!(!contains_object_pronoun(
            "shuffle your into",
            "shuffle",
            "into"
        ));
        assert!(!contains_object_pronoun(
            "shuffle ~ into its owner's library",
            "shuffle",
            "into"
        ));
    }

    #[test]
    fn contains_self_or_object_pronoun_includes_tilde() {
        // The tilde self-reference token must be accepted in addition to all
        // four object pronouns. This is the building-block guarantee that
        // unlocks "shuffle ~ into …" for Green Sun's Zenith and the Beacon
        // cycle without weakening the anaphoric-only `contains_object_pronoun`
        // semantics used elsewhere.
        assert!(contains_self_or_object_pronoun(
            "shuffle ~ into",
            "shuffle",
            "into"
        ));
        assert!(contains_self_or_object_pronoun(
            "shuffle it into",
            "shuffle",
            "into"
        ));
        assert!(contains_self_or_object_pronoun(
            "shuffle them into",
            "shuffle",
            "into"
        ));
        // Negative: tilde must NOT make `contains_object_pronoun` accept self-references.
        assert!(!contains_object_pronoun(
            "shuffle ~ into",
            "shuffle",
            "into"
        ));
    }

    // ── parse_subtype building block tests ──

    #[test]
    fn parse_subtype_singular() {
        assert_eq!(parse_subtype("zombie"), Some(("Zombie".to_string(), 6)));
        assert_eq!(parse_subtype("Zombie"), Some(("Zombie".to_string(), 6)));
    }

    #[test]
    fn parse_subtype_regular_plural() {
        assert_eq!(parse_subtype("zombies"), Some(("Zombie".to_string(), 7)));
        assert_eq!(parse_subtype("vampires"), Some(("Vampire".to_string(), 8)));
    }

    #[test]
    fn parse_subtype_es_plural() {
        // Regression: "-es" plurals for sibilant-ending and consonant+o subtypes
        // must resolve to the canonical singular rather than falling through to a
        // naive trailing-'s' strip (which produced "Heroe" from "Heroes").
        assert_eq!(parse_subtype("Heroes"), Some(("Hero".to_string(), 6)));
        assert_eq!(parse_subtype("heroes"), Some(("Hero".to_string(), 6)));
        assert_eq!(parse_subtype("sphinxes"), Some(("Sphinx".to_string(), 8)));
        assert_eq!(
            parse_subtype("Heroes you control"),
            Some(("Hero".to_string(), 6))
        );
        // The singular still parses, and an unrelated word does not.
        assert_eq!(parse_subtype("Hero"), Some(("Hero".to_string(), 4)));
        // "Synth" is now registered (real artifact-creature subtype, Fallout set).
        assert_eq!(parse_subtype("Synth"), Some(("Synth".to_string(), 5)));
        assert_eq!(parse_subtype("Synths"), Some(("Synth".to_string(), 6)));
        assert_eq!(parse_subtype("Villains"), Some(("Villain".to_string(), 8)));
    }

    #[test]
    fn parse_subtype_irregular_plural() {
        assert_eq!(parse_subtype("elves"), Some(("Elf".to_string(), 5)));
        assert_eq!(parse_subtype("dwarves"), Some(("Dwarf".to_string(), 7)));
        assert_eq!(parse_subtype("wolves"), Some(("Wolf".to_string(), 6)));
        assert_eq!(
            parse_subtype("werewolves"),
            Some(("Werewolf".to_string(), 10))
        );
        assert_eq!(parse_subtype("pegasi"), Some(("Pegasus".to_string(), 6)));
        assert_eq!(parse_subtype("pegasuses"), Some(("Pegasus".to_string(), 9)));
    }

    #[test]
    fn parse_subtype_non_creature() {
        assert_eq!(
            parse_subtype("equipment"),
            Some(("Equipment".to_string(), 9))
        );
        assert_eq!(
            parse_subtype("Spacecraft"),
            Some(("Spacecraft".to_string(), 10))
        );
        assert_eq!(
            parse_subtype("spacecrafts"),
            Some(("Spacecraft".to_string(), 11))
        );
        assert_eq!(parse_subtype("forest"), Some(("Forest".to_string(), 6)));
        assert_eq!(parse_subtype("towns"), Some(("Town".to_string(), 5)));
        assert_eq!(parse_subtype("aura"), Some(("Aura".to_string(), 4)));
    }

    #[test]
    fn fixed_noncreature_subtype_helpers_share_authority() {
        assert!(is_subtype_word("town"));
        assert_eq!(infer_core_type_for_subtype("Town"), Some(CoreType::Land));
    }

    #[test]
    fn parse_subtype_rejects_non_subtypes() {
        assert_eq!(parse_subtype("creature"), None);
        assert_eq!(parse_subtype("draw"), None);
        assert_eq!(parse_subtype("destroy"), None);
    }

    #[test]
    fn parse_subtype_word_boundary() {
        // "goblin" should match but "goblinking" should not
        assert_eq!(
            parse_subtype("goblin you control"),
            Some(("Goblin".to_string(), 6))
        );
        assert_eq!(parse_subtype("goblinking"), None);
    }

    #[test]
    fn infer_core_type_for_spacecraft_subtype() {
        assert_eq!(
            infer_core_type_for_subtype("Spacecraft"),
            Some(CoreType::Artifact)
        );
    }

    #[test]
    fn count_energy_symbols_test() {
        assert_eq!(super::count_energy_symbols("you get {e}{e}"), 2);
        assert_eq!(super::count_energy_symbols("you get {E}{E}{E}"), 3);
        assert_eq!(super::count_energy_symbols("{e}"), 1);
        assert_eq!(super::count_energy_symbols("no energy here"), 0);
    }

    #[test]
    fn text_pair_strip_prefix() {
        let original = "Draw two cards";
        let lower = original.to_lowercase();
        let tp = super::TextPair::new(original, &lower);
        let rest = tp.strip_prefix("draw ").unwrap();
        assert_eq!(rest.original, "two cards");
        assert_eq!(rest.lower, "two cards");
        assert!(tp.strip_prefix("discard ").is_none());
    }

    #[test]
    fn text_pair_strip_suffix() {
        let original = "Destroy target creature.";
        let lower = original.to_lowercase();
        let tp = super::TextPair::new(original, &lower);
        let rest = tp.strip_suffix(".").unwrap();
        assert_eq!(rest.original, "Destroy target creature");
        assert_eq!(rest.lower, "destroy target creature");
    }

    #[test]
    fn text_pair_split_at() {
        let original = "Exile target creature";
        let lower = original.to_lowercase();
        let tp = super::TextPair::new(original, &lower);
        let pos = tp.find("target").unwrap();
        let (before, after) = tp.split_at(pos);
        assert_eq!(before.original, "Exile ");
        assert_eq!(after.original, "target creature");
    }

    #[test]
    fn text_pair_trim_start() {
        let original = "  Flying";
        let lower = original.to_lowercase();
        let tp = super::TextPair::new(original, &lower);
        let trimmed = tp.trim_start();
        assert_eq!(trimmed.original, "Flying");
        assert_eq!(trimmed.lower, "flying");
    }

    #[test]
    fn text_pair_em_dash() {
        // Em-dash is 3 bytes in UTF-8, same lowercased
        let original = "Choose one \u{2014}";
        let lower = original.to_lowercase();
        let tp = super::TextPair::new(original, &lower);
        assert!(tp.contains("\u{2014}"));
        let rest = tp.strip_prefix("choose one ").unwrap();
        assert_eq!(rest.original, "\u{2014}");
    }

    // --- strip_after (free function) tests ---

    #[test]
    fn strip_after_finds_needle() {
        assert_eq!(strip_after("hello world foo", "world "), Some("foo"));
    }

    #[test]
    fn strip_after_returns_none_on_miss() {
        assert_eq!(strip_after("hello world", "xyz"), None);
    }

    #[test]
    fn strip_after_at_start() {
        assert_eq!(strip_after("prefix rest", "prefix "), Some("rest"));
    }

    #[test]
    fn strip_after_at_end() {
        assert_eq!(strip_after("hello world", "world"), Some(""));
    }

    #[test]
    fn strip_after_is_case_sensitive() {
        // The free function is intentionally case-sensitive.
        // Cross-string (lower/original) patterns must use find() on lowered + manual slicing.
        assert_eq!(strip_after("Hello World", "hello"), None);
        assert_eq!(strip_after("Hello World", "Hello"), Some(" World"));
    }

    // --- first_sentence tests ---

    #[test]
    fn first_sentence_cuts_at_the_first_period() {
        assert_eq!(
            super::first_sentence("choose 2, 3, or 4 at random. Haktos has protection."),
            "choose 2, 3, or 4 at random"
        );
    }

    #[test]
    fn first_sentence_returns_the_whole_input_without_a_period() {
        assert_eq!(super::first_sentence("choose a color"), "choose a color");
    }

    #[test]
    fn first_sentence_of_empty_is_empty() {
        assert_eq!(super::first_sentence(""), "");
    }

    // --- TextPair::strip_after tests ---

    #[test]
    fn text_pair_strip_after_finds_needle() {
        let original = "Destroy target creature unless you pay {2}";
        let lower = original.to_lowercase();
        let tp = TextPair::new(original, &lower);
        let rest = tp.strip_after("unless you ").unwrap();
        assert_eq!(rest.lower, "pay {2}");
        assert_eq!(rest.original, "pay {2}");
    }

    #[test]
    fn text_pair_strip_after_preserves_original_case() {
        let original = "When This Class becomes level 3, Draw Two Cards";
        let lower = original.to_lowercase();
        let tp = TextPair::new(original, &lower);
        let rest = tp.strip_after("becomes level ").unwrap();
        // Original case is preserved for the remainder
        assert_eq!(rest.original, "3, Draw Two Cards");
        assert_eq!(rest.lower, "3, draw two cards");
    }

    #[test]
    fn text_pair_strip_after_is_case_insensitive() {
        // TextPair::strip_after matches on the lowered text, so mixed-case originals work.
        let original = "Power And Toughness Are Each Equal To the number of cards";
        let lower = original.to_lowercase();
        let tp = TextPair::new(original, &lower);
        let rest = tp
            .strip_after("power and toughness are each equal to ")
            .unwrap();
        assert_eq!(rest.original, "the number of cards");
    }

    #[test]
    fn text_pair_strip_after_returns_none_on_miss() {
        let original = "Gain 3 life";
        let lower = original.to_lowercase();
        let tp = TextPair::new(original, &lower);
        assert!(tp.strip_after("lose ").is_none());
    }

    // --- split_around (free function) tests ---

    #[test]
    fn split_around_middle() {
        assert_eq!(
            split_around("hello world foo", " world "),
            Some(("hello", "foo"))
        );
    }

    #[test]
    fn split_around_at_start() {
        assert_eq!(split_around("prefix rest", "prefix "), Some(("", "rest")));
    }

    #[test]
    fn split_around_at_end() {
        assert_eq!(split_around("hello world", "world"), Some(("hello ", "")));
    }

    #[test]
    fn split_around_not_found() {
        assert_eq!(split_around("hello world", "xyz"), None);
    }

    #[test]
    fn split_around_first_occurrence() {
        let (before, after) = split_around("a and b and c", " and ").unwrap();
        assert_eq!(before, "a");
        assert_eq!(after, "b and c");
    }

    // --- TextPair::split_around tests ---

    #[test]
    fn text_pair_split_around_preserves_case() {
        let original = "Target Creature Gets +2/+2 And Has Flying";
        let lower = original.to_lowercase();
        let tp = TextPair::new(original, &lower);
        let (before, after) = tp.split_around(" and ").unwrap();
        assert_eq!(before.original, "Target Creature Gets +2/+2");
        assert_eq!(after.original, "Has Flying");
        assert_eq!(before.lower, "target creature gets +2/+2");
        assert_eq!(after.lower, "has flying");
    }

    #[test]
    fn text_pair_split_around_not_found() {
        let original = "Gain 3 life";
        let lower = original.to_lowercase();
        let tp = TextPair::new(original, &lower);
        assert!(tp.split_around(" and ").is_none());
    }

    #[test]
    fn text_pair_split_around_first_occurrence() {
        let original = "A And B And C";
        let lower = original.to_lowercase();
        let tp = TextPair::new(original, &lower);
        let (before, after) = tp.split_around(" and ").unwrap();
        assert_eq!(before.original, "A");
        assert_eq!(after.original, "B And C");
    }

    #[test]
    fn text_pair_rsplit_around_last_occurrence() {
        let original = "A And B And C";
        let lower = original.to_lowercase();
        let tp = TextPair::new(original, &lower);
        let (before, after) = tp.rsplit_around(" and ").unwrap();
        assert_eq!(before.original, "A And B");
        assert_eq!(after.original, "C");
    }

    #[test]
    fn text_pair_split_around_multibyte() {
        let original = "Choose one \u{2014} Effect text";
        let lower = original.to_lowercase();
        let tp = TextPair::new(original, &lower);
        let (before, after) = tp.split_around(" \u{2014} ").unwrap();
        assert_eq!(before.original, "Choose one");
        assert_eq!(after.original, "Effect text");
    }

    /// CR 205.1b + CR 201.5: A card whose single-word name IS a creature subtype
    /// (Coward) must NOT normalize that word to `~` when it is the type being
    /// added — "becomes a Coward in addition to its other types" denotes the
    /// creature TYPE, not a self-reference. Other occurrences (a genuine "When
    /// Coward dies" self-reference) still normalize.
    #[test]
    fn normalize_subtype_name_in_type_addition_stays_literal() {
        let out = normalize_card_name_refs(
            "Target creature can't block this turn and becomes a Coward in addition to its other types until end of turn.",
            "Coward",
        );
        assert!(
            // allow-noncombinator: test assertion on normalized output, not parsing dispatch
            out.contains("becomes a Coward in addition to its other types"),
            "subtype-in-type-addition must stay literal, got: {out}"
        );
        // A real self-reference of the same subtype-word name still normalizes.
        let out2 = normalize_card_name_refs(
            "When Coward dies, target creature becomes a Coward in addition to its other types.",
            "Coward",
        );
        assert!(
            // allow-noncombinator: test assertion on normalized output, not parsing dispatch
            out2.contains("When ~ dies"),
            "self-reference occurrence must normalize to ~, got: {out2}"
        );
        assert!(
            // allow-noncombinator: test assertion on normalized output, not parsing dispatch
            out2.contains("becomes a Coward in addition to its other types"),
            "subtype occurrence must stay literal, got: {out2}"
        );
    }

    fn slot(text: &str) -> Option<(QuantityExpr, String)> {
        parse_count_slot(text, &mut ParseContext::default())
            .map(|slot| (slot.count, slot.noun.to_string()))
    }

    fn event_context_offset(offset: i32) -> QuantityExpr {
        QuantityExpr::Offset {
            inner: Box::new(QuantityExpr::Ref {
                qty: QuantityRef::EventContextAmount,
            }),
            offset,
        }
    }

    /// CR 107.1 + CR 107.3c + CR 608.2h: the count position pairs each head
    /// ("a number of", absent, X, a count word) only with the binder that
    /// defines it, and fails closed when no quantity grammar reads the binder.
    #[test]
    fn count_slot_head_binder_cells() {
        assert_eq!(
            slot("a number of cards equal to the result"),
            Some((
                QuantityExpr::Ref {
                    qty: QuantityRef::EventContextAmount
                },
                "cards".to_string()
            ))
        );
        assert_eq!(
            slot("cards equal to the sacrificed creature's power"),
            Some((
                QuantityExpr::Ref {
                    qty: QuantityRef::Power {
                        scope: ObjectScope::CostPaidObject,
                        target_slot: crate::types::ability::PowerTargetSlot::Derived,
                    }
                },
                "cards".to_string()
            ))
        );
        let (count, noun) =
            slot("X cards from their hand, where X is the number of Goblins you control").unwrap();
        assert!(
            matches!(
                count,
                QuantityExpr::Ref {
                    qty: QuantityRef::ObjectCount { .. }
                }
            ),
            "{count:?}"
        );
        assert_eq!(noun, "cards from their hand");
        let (count, noun) = slot("2 life for each creature you control").unwrap();
        assert!(
            matches!(
                &count,
                QuantityExpr::Multiply { factor: 2, inner }
                    if matches!(**inner, QuantityExpr::Ref { qty: QuantityRef::ObjectCount { .. } })
            ),
            "{count:?}"
        );
        assert_eq!(noun, "life");

        // Fail closed: an unread for-each, and a binder-less "cards" with no
        // caller-bound count.
        assert_eq!(slot("2 life for each gorbleflux you control"), None);
        assert_eq!(slot("cards"), None);
        // An ineligible binder stays in the noun: a counted head's where-X
        // binds the token's P/T, not its count.
        let text =
            "an X/X green Ooze creature token, where X is the number of creatures you control";
        assert_eq!(
            slot(text),
            Some((
                QuantityExpr::Fixed { value: 1 },
                "X/X green Ooze creature token, where X is the number of creatures you control"
                    .to_string()
            ))
        );
    }

    /// CR 701.38a + CR 608.2c: a caller-bound count answers only a binder-less
    /// "a number of" / absent head; an in-text binder wins over it.
    #[test]
    fn count_slot_caller_bound_cells() {
        let bound = QuantityExpr::Ref {
            qty: QuantityRef::VoteCount { choice_index: 0 },
        };
        let mut ctx = ParseContext {
            caller_bound_count: Some(bound.clone()),
            ..Default::default()
        };
        let cards = parse_count_slot("cards", &mut ctx).unwrap();
        assert_eq!((cards.count, cards.noun), (bound.clone(), "cards"));
        let tokens = parse_count_slot("a number of Treasure tokens", &mut ctx).unwrap();
        assert_eq!(
            (tokens.count, tokens.noun),
            (bound.clone(), "Treasure tokens")
        );
        let in_text = parse_count_slot(
            "a number of Treasure tokens equal to the number of creatures you control",
            &mut ctx,
        )
        .unwrap();
        assert!(
            matches!(
                in_text.count,
                QuantityExpr::Ref {
                    qty: QuantityRef::ObjectCount { .. }
                }
            ),
            "the in-text binder must win, got {:?}",
            in_text.count
        );
        // Read, not taken: the bound count is still staged for the caller.
        assert_eq!(ctx.caller_bound_count, Some(bound));

        assert_eq!(slot("a number of Treasure tokens"), None);
    }

    /// CR 107.3c: the where-X binder binds X inside a composed head through the
    /// where-X authority, and falls back to the cda grammar for a bare X.
    #[test]
    fn count_slot_where_x_cells() {
        let (count, noun) =
            slot("X plus 1 life, where X is the number of green creatures on the battlefield")
                .unwrap();
        assert!(
            matches!(
                &count,
                QuantityExpr::Offset { inner, offset: 1 }
                    if matches!(**inner, QuantityExpr::Ref { qty: QuantityRef::ObjectCount { .. } })
            ),
            "An-Havva Inn: {count:?}"
        );
        assert_eq!(noun, "life");
        let (count, noun) = slot(
            "X 1/1 black Fungus creature tokens with \"This token can't block,\" where X is the number of times you descended this turn",
        )
        .unwrap();
        assert!(
            matches!(
                count,
                QuantityExpr::Ref {
                    qty: QuantityRef::ZoneChangeCountThisTurn { .. }
                }
            ),
            "The Mycotyrant: {count:?}"
        );
        assert_eq!(
            noun,
            "1/1 black Fungus creature tokens with \"This token can't block,\""
        );
        assert_eq!(slot("X cards, where X is the gorbleflux"), None);

        // The binder's X travels with the slot: the count for a bare X head,
        // the X inside a composite head ("X plus 1").
        let ooze = parse_count_slot(
            "X X/X green Ooze creature tokens, where X is the number of lands you control",
            &mut ParseContext::default(),
        )
        .unwrap();
        assert_eq!(ooze.noun, "X/X green Ooze creature tokens");
        assert!(
            matches!(
                ooze.count,
                QuantityExpr::Ref {
                    qty: QuantityRef::ObjectCount { .. }
                }
            ),
            "{ooze:?}"
        );
        assert_eq!(ooze.where_x, Some(ooze.count.clone()));
        let inn = parse_count_slot(
            "X plus 1 life, where X is the number of green creatures on the battlefield",
            &mut ParseContext::default(),
        )
        .unwrap();
        assert!(
            matches!(
                (&inn.count, &inn.where_x),
                (QuantityExpr::Offset { inner, offset: 1 }, Some(x)) if **inner == *x
            ),
            "{inn:?}"
        );
        assert_eq!(
            parse_count_slot("two cards", &mut ParseContext::default())
                .unwrap()
                .where_x,
            None
        );
    }

    /// CR 608.2k + CR 107.3: in a trigger body whose "it" names the trigger
    /// event's object, the count slot's where-X binder reads "its power" off that
    /// object — both a bare X head (Dying Wish's "you gain X life, where X is its
    /// power") and the X inside a composite head. "X plus 1 life, where X is its
    /// power" is a building-block fragment no printed card exercises; the nearest
    /// printed card is Dying Wish, whose full-text proof is
    /// `oracle_trigger_tests::where_x_its_characteristic_binds_trigger_event_object`.
    #[test]
    fn count_slot_where_x_its_power_reads_trigger_event_object() {
        let power = |scope| QuantityExpr::Ref {
            qty: QuantityRef::Power {
                scope,
                target_slot: crate::types::ability::PowerTargetSlot::Derived,
            },
        };
        let event_subject = || ParseContext {
            subject: Some(TargetFilter::Typed(
                crate::types::ability::TypedFilter::creature(),
            )),
            ..Default::default()
        };

        let bare = parse_count_slot("X life, where X is its power", &mut event_subject()).unwrap();
        assert_eq!(bare.noun, "life");
        assert_eq!(bare.count, power(ObjectScope::EventSource));
        assert_eq!(bare.where_x, Some(power(ObjectScope::EventSource)));

        let composite =
            parse_count_slot("X plus 1 life, where X is its power", &mut event_subject()).unwrap();
        assert_eq!(
            composite.count,
            QuantityExpr::Offset {
                inner: Box::new(power(ObjectScope::EventSource)),
                offset: 1,
            }
        );
        assert_eq!(composite.where_x, Some(power(ObjectScope::EventSource)));

        // No noun ("scry X, where X is its power"): the slot binds X, not the count grammar.
        // SYNTHETIC: no printed trigger about another object has these words. The nearest is
        // Spider-Man Noir ("surveil X, where X is the number of counters on it").
        let twice = |inner| QuantityExpr::Multiply {
            factor: 2,
            inner: Box::new(inner),
        };
        let event_power = power(ObjectScope::EventSource);
        for (text, count) in [
            ("X, where X is its power", event_power.clone()),
            ("twice X, where X is its power", twice(event_power.clone())),
        ] {
            let slot = parse_count_slot(text, &mut event_subject()).unwrap();
            assert_eq!((slot.count, slot.noun), (count, ""), "{text}");
            assert_eq!(slot.where_x, Some(event_power.clone()), "{text}");
        }
        // The count grammar has no context, so there "its" is still the source.
        assert_eq!(
            parse_count_expr("twice X, where X is its power"),
            Ok(Some((twice(power(ObjectScope::Source)), "")))
        );

        // Paired controls: with the ability's own object as "it", or with no
        // context at all, the pronoun keeps reading the source.
        for (label, mut ctx) in [
            (
                "self subject",
                ParseContext {
                    subject: Some(TargetFilter::SelfRef),
                    ..Default::default()
                },
            ),
            ("no context", ParseContext::default()),
        ] {
            let bare = parse_count_slot("X life, where X is its power", &mut ctx).unwrap();
            assert_eq!(bare.count, power(ObjectScope::Source), "{label}");
            let no_noun = parse_count_slot("X, where X is its power", &mut ctx).unwrap();
            assert_eq!(no_noun.count, power(ObjectScope::Source), "{label}");
            let composite =
                parse_count_slot("X plus 1 life, where X is its power", &mut ctx).unwrap();
            assert_eq!(
                composite.count,
                QuantityExpr::Offset {
                    inner: Box::new(power(ObjectScope::Source)),
                    offset: 1,
                },
                "{label}"
            );
        }

        // The rung touches only pronoun characteristics: a count of objects
        // under the same event subject is unchanged.
        let creatures = parse_count_slot(
            "X cards, where X is the number of creatures you control",
            &mut event_subject(),
        )
        .unwrap();
        assert!(
            matches!(
                creatures.count,
                QuantityExpr::Ref {
                    qty: QuantityRef::ObjectCount { .. }
                }
            ),
            "{creatures:?}"
        );
    }

    /// CR 107.1a: a rounding postmodifier after the noun sets the fractional
    /// head's rounding and leaves the noun.
    #[test]
    fn count_slot_rounding_cells() {
        let (count, noun) = slot("half X cards, rounded up").unwrap();
        assert!(
            matches!(
                count,
                QuantityExpr::DivideRounded {
                    divisor: 2,
                    rounding: RoundingMode::Up,
                    ..
                }
            ),
            "{count:?}"
        );
        assert_eq!(noun, "cards");
        let (count, noun) = slot("half X life, rounded down").unwrap();
        assert!(
            matches!(
                count,
                QuantityExpr::DivideRounded {
                    rounding: RoundingMode::Down,
                    ..
                }
            ),
            "Brass Infiniscope: {count:?}"
        );
        assert_eq!(noun, "life");
        // Rounding inside the head is the head grammar's own.
        let (count, _) = slot("half your library, rounded up").unwrap();
        assert!(
            matches!(
                count,
                QuantityExpr::DivideRounded {
                    rounding: RoundingMode::Up,
                    ..
                }
            ),
            "{count:?}"
        );
    }

    /// A "for each" inside a token's granted ability (single- or double-quoted)
    /// is the token's ability, not the token count (Urza's Saga).
    #[test]
    fn count_slot_masks_granted_abilities() {
        for text in [
            "a 0/0 colorless Construct artifact creature token with 'This token gets +1/+1 for each artifact you control.'",
            "a 0/0 colorless Construct artifact creature token with \"This token gets +1/+1 for each artifact you control.\"",
        ] {
            let (count, noun) = slot(text).unwrap();
            assert_eq!(count, QuantityExpr::Fixed { value: 1 }, "{text}");
            assert_eq!(noun, &text["a ".len()..], "{text}");
        }
        // The same for-each outside the quotes binds the count.
        let (count, noun) =
            slot("a 1/1 colorless Construct artifact creature token for each artifact you control")
                .unwrap();
        assert!(
            matches!(
                count,
                QuantityExpr::Ref {
                    qty: QuantityRef::ObjectCount { .. }
                }
            ),
            "{count:?}"
        );
        assert_eq!(noun, "1/1 colorless Construct artifact creature token");
    }

    /// The operand-anaphor guard declines a `Sum` that mixes object pronouns
    /// (Predator's Rapport); the bare "the difference" is the deferred
    /// placeholder only a carrier verb accepts.
    #[test]
    fn count_slot_guard_and_difference_cells() {
        assert_eq!(
            slot("life equal to that creature's power plus its toughness"),
            None
        );
        let (count, noun) = slot("life equal to its power plus its toughness").unwrap();
        assert!(matches!(count, QuantityExpr::Sum { .. }), "{count:?}");
        assert_eq!(noun, "life");
        let (count, _) = slot("a number of Treasure tokens equal to the difference").unwrap();
        assert!(
            crate::parser::oracle_effect::is_difference_anaphor_placeholder(&count),
            "{count:?}"
        );
    }

    /// CR 614.1a + CR 107.1: "that much/many <noun> plus|minus N" is read by the
    /// existing event-context offset arm for every verb; " instead" is removed
    /// once, before the arm runs.
    #[test]
    fn count_slot_event_context_offset_cells() {
        for (text, count, noun) in [
            ("that many cards plus one", event_context_offset(1), "cards"),
            (
                "that many cards plus one instead.",
                event_context_offset(1),
                "cards",
            ),
            (
                "that much life plus 1 instead",
                event_context_offset(1),
                "life",
            ),
            ("that many plus one", event_context_offset(1), ""),
            (
                "that many cards minus one",
                event_context_offset(-1),
                "cards",
            ),
            (
                "that much life",
                QuantityExpr::Ref {
                    qty: QuantityRef::EventContextAmount,
                },
                "life",
            ),
            (
                "twice that many cards",
                QuantityExpr::Multiply {
                    factor: 2,
                    inner: Box::new(QuantityExpr::Ref {
                        qty: QuantityRef::EventContextAmount,
                    }),
                },
                "cards",
            ),
            // The arm declines a tail it does not own; the noun keeps it, so the
            // verb's noun grammar rejects the clause.
            (
                "that many cards plus one, or this creature deals damage",
                QuantityExpr::Ref {
                    qty: QuantityRef::EventContextAmount,
                },
                "cards plus one, or this creature deals damage",
            ),
        ] {
            assert_eq!(slot(text), Some((count, noun.to_string())), "{text}");
        }
    }
}
