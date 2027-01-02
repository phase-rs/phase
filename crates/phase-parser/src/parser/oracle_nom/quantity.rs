//! Quantity expression combinators for Oracle text parsing.
//!
//! Parses quantity expressions from Oracle text: fixed numbers, dynamic references
//! like "the number of creatures you control", "its power", "your life total",
//! "equal to" phrases, and "for each" phrases.

use crate::parser::oracle_nom::error::OracleError;
use nom::branch::alt;
use nom::bytes::complete::{tag, tag_no_case, take_until, take_while1};
use nom::character::complete::{alphanumeric1, multispace1, satisfy};
use nom::combinator::{
    all_consuming, consumed, eof, map, map_opt, map_res, not, opt, peek, recognize, value, verify,
};
use nom::multi::{many0, many1, separated_list1};
use nom::sequence::{delimited, pair, preceded, terminated};
use nom::Parser;

use super::condition::{parse_apostrophe, parse_apostrophe_s};
use super::context::ParseContext;
use super::duration::parse_cast_snapshot_suffix;
use super::error::{oracle_err, OracleResult};
use super::filter as nom_filter;
use super::primitives::{
    parse_article, parse_color, parse_core_type, parse_counter_type_typed, parse_keyword_name,
    parse_number, parse_or_closed_list, scan_at_word_boundaries, scan_preceded,
};
use super::target::{
    parse_controller_phrase, parse_type_filter_word, ControllerForm, ControllerSubject,
    ControllerTense, PlayerAnaphor,
};
use crate::parser::oracle_effect::parse_search_name_reference_suffix;
use crate::parser::oracle_ir::ast::AnaphorNumber;
use crate::parser::oracle_ir::context::{
    bind_controller_phrase, bind_player_anaphor, BareCardAggregateBinding, BlockItSubject,
    PlayerAntecedents, PopulationControllerBinding,
};
use crate::parser::oracle_target::{
    owned_zone_props, parse_counter_suffix, parse_demonstrative_player_possessive,
    parse_opponents_possessive, parse_shared_quality, parse_shared_quality_clause,
    parse_target_with_syntax, parse_type_phrase_folding, parse_type_phrase_folding_with_ctx,
    parse_zone_in_or_from, TargetSyntax,
};
use crate::parser::oracle_util::parse_subtype;
use crate::types::ability::AttackRelationReading;
use crate::types::ability::LifeGainBasis;
use crate::types::ability::TurnWindow;
use crate::types::ability::{
    AggregateFunction, AttachmentReferent, BlockPairDirection, CardTypeSetSource,
    CastManaObjectScope, CastManaSpentMetric, CombatRelation, CombatRelationSubject, Comparator,
    ControllerRef, CountBinding, CountScope, DamageChannel, DamageKindFilter, DevotionColors,
    DieResultFilter, DieResultTally, FilterProp, LetterQuery, NameStickerSet, ObjectProperty,
    ObjectScope, Parity, PlayerFilter, PlayerRelation, PlayerScope, PropertyAggregate, PtStat,
    QuantityExpr, QuantityRef, RoundingMode, SharedQuality, SubtypeExclusion, TargetFilter,
    ThisWayCause, TrackedAnaphorSource, TurnJournalKind, TypeFilter, TypedFilter, ZoneRef,
};
use crate::types::card_type::SubtypeSet;
use crate::types::counter::{CounterMatch, CounterType};
use crate::types::keywords::Keyword;
use crate::types::mana::ManaColor;
use crate::types::player::PlayerCounterKind;
use crate::types::text_grammar::parse_article_number;
use crate::types::zones::Zone;

/// CR 201.2 + CR 201.2a: use a single literal name to filter recorded cycles.
pub(super) fn named_game_cycling_quantity(name: &str) -> Option<QuantityExpr> {
    let name = name
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    if name.is_empty()
        || all_consuming(tag::<_, _, OracleError<'_>>("~"))
            .parse(name.as_str())
            .is_ok()
    {
        return None;
    }
    if crate::parser::oracle_target::named_filter_name_end(&name) != name.len() {
        return None;
    }
    Some(QuantityExpr::Ref {
        qty: QuantityRef::CardsCycled {
            scope: CountScope::Controller,
            window: crate::types::ability::HistoryWindow::ThisGame,
            name: Some(name),
        },
    })
}

/// Parse a quantity expression: either a fractional expression, a dynamic reference,
/// or a fixed number. Fractional forms ("half X, rounded up/down") compose over the
/// same `parse_quantity_ref` / `parse_number` primitives used for plain quantities.
pub fn parse_quantity(input: &str) -> OracleResult<'_, QuantityExpr> {
    alt((
        parse_max_quantity,
        parse_fraction_rounded,
        map(parse_quantity_ref, |qty| QuantityExpr::Ref { qty }),
        map(parse_number, |n| QuantityExpr::Fixed { value: n as i32 }),
    ))
    .parse(input)
}

pub fn parse_quantity_ref_complete(input: &str) -> OracleResult<'_, QuantityRef> {
    let input = input.trim().trim_end_matches('.');
    all_consuming(parse_quantity_ref).parse(input)
}

/// The context-free complete entry. A caller reaching it has no clause context,
/// so it cannot tell which object a pronoun names.
pub fn parse_for_each_clause_ref_complete(input: &str) -> OracleResult<'_, QuantityRef> {
    let input = input.trim().trim_end_matches('.');
    let (rest, mut qty) = all_consuming(parse_for_each_clause_ref).parse(input)?;
    // CR 608.2k: a deferred counter-COUNT anaphor keeps its established settled
    // reading here — the ability's own object, what `Source` meant before the
    // scope started carrying provenance. The counter-KIND census of a pronoun
    // ("kind of counter on it") has no such reading: `parse_for_each_clause_ref`
    // declines it, so this entry does too (a parser-scope decision — without a
    // context there is no antecedent to bind it to).
    settle_deferred_counter_anaphor_ref(&mut qty);
    Ok((rest, qty))
}

/// CR 611.3a: The provenance-preserving entry. Only `oracle_static` may use it:
/// its lowering knows the affected set, so it can bind "it" to each recipient
/// (per-recipient anthem) or to the source (self-referential subject).
///
/// The counter-kind census of a pronoun ("kind of counter on it/them") is
/// declined here like everywhere else on this grammar: its only consumer, the
/// combat-tax cost quantity, reads that census itself and only for a tax on the
/// source permanent (`oracle_static::evasion::parse_combat_tax_body`). The
/// static anthem / continuous route takes its own placeholder through
/// `oracle_quantity::parse_for_each_clause_deferred`.
pub fn parse_for_each_clause_ref_complete_deferred(input: &str) -> OracleResult<'_, QuantityRef> {
    let input = input.trim().trim_end_matches('.');
    all_consuming(parse_for_each_clause_ref).parse(input)
}

/// CR 608.2k: Collapse an unbound deferred counter anaphor back to `Source`.
/// The context-free twin of `oracle_quantity::settle_deferred_counter_anaphor_ref`; both exist so
/// each module settles at its own boundary rather than trusting its callers.
pub(crate) fn settle_deferred_counter_anaphor_ref(qty: &mut QuantityRef) {
    if let QuantityRef::CountersOn { scope, .. } = qty {
        if *scope == ObjectScope::Anaphoric {
            *scope = ObjectScope::Source;
        }
    }
}

fn parse_pt_stat(input: &str) -> OracleResult<'_, PtStat> {
    alt((
        value(PtStat::Power, tag("power")),
        value(PtStat::Toughness, tag("toughness")),
    ))
    .parse(input)
}

/// CR 702.179f (speed) / CR 119.3 (life total as a changing quantity) / CR
/// 402.3 (a player may count the cards in their hand at any time): which
/// per-player scalar a superlative or comparative player predicate reads.
/// Parser-internal — selects which `QuantityRef` to build, never stored in
/// the AST. The engine's own cross-section reader for exactly this set is
/// `effects::candidate_player_scalar` (annotated CR 402.1 / 119.1 / 119.3 /
/// 122.1f / 404.1); this selector is its parse-side counterpart. A further
/// property (graveyard size CR 404.1, poison CR 122.1f, cards drawn CR
/// 121.1) is one `alt` arm plus two `match` arms, not a new grammar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::parser) enum PlayerProperty {
    /// CR 702.179f: a player's speed.
    Speed,
    /// CR 119.3: a player's life total.
    Life,
    /// CR 402.3: the number of cards in a player's hand.
    HandSize,
}

/// CR 702.179f / CR 119.3 / CR 402.3: parse a player-property keyword.
pub(in crate::parser) fn parse_player_property_keyword(
    input: &str,
) -> OracleResult<'_, PlayerProperty> {
    alt((
        value(PlayerProperty::Speed, tag("speed")),
        value(PlayerProperty::Life, tag("life")),
        value(PlayerProperty::HandSize, tag("cards in hand")),
    ))
    .parse(input)
}

/// CR 102.1: the superlative-or-tie tail "most `<property>` or [are] tied for
/// most `<property>`" — read by both the defender qualifier ("attacks the
/// player with the most life or tied for most life") and the controller gate
/// ("while you have the most life or are tied for most life"). Both property
/// words must agree; `Speed` declines, like `player_property_leader_filter`,
/// because `candidate_player_scalar` has no speed arm.
pub(in crate::parser) fn parse_most_or_tied_for_most(
    input: &str,
) -> OracleResult<'_, PlayerProperty> {
    let (rest, property) = preceded(tag("most "), parse_player_property_keyword).parse(input)?;
    let (rest, _) = (tag(" or "), opt(tag("are ")), tag("tied for most ")).parse(rest)?;
    let (rest, repeated) = parse_player_property_keyword(rest)?;
    if repeated != property || property == PlayerProperty::Speed {
        return Err(oracle_err(input));
    }
    Ok((rest, property))
}

/// Build the `QuantityRef` for a player-property of the given player scope.
/// Infallible — every arm has a runtime resolver, but NOT a single shared one:
/// `Speed` and `HandSize` resolve through
/// `game/quantity.rs::resolve_per_player_scalar` (`Speed` is Spikeshell
/// Harrier's live path), while `LifeTotal`'s arm never reaches that function —
/// it resolves single-player scopes through `players::team_life_total` and
/// aggregate scopes through `resolve_per_team_life` (CR 810.9a team folding).
/// A guard added to one path is not on the other.
pub(in crate::parser) fn player_property_quantity(
    property: PlayerProperty,
    player: PlayerScope,
) -> QuantityRef {
    match property {
        PlayerProperty::Speed => QuantityRef::Speed { player },
        PlayerProperty::Life => QuantityRef::LifeTotal { player },
        PlayerProperty::HandSize => QuantityRef::HandSize { player },
    }
}

/// CR 102.1 (the player population) + CR 102.2 (two-player opponent) / CR
/// 102.3 (multiplayer opponent): "the player[s] with the most `<property>`"
/// as a LIVE PER-CANDIDATE predicate — candidate property `>=` the
/// population maximum. `relation` selects the population and, with it, the
/// aggregate scope: `All` -> `AllPlayers { Max, exclude: None }`,
/// `Opponent` -> `Opponent { Max }`.
///
/// Returns `None` for `Speed`: `PlayerFilter::PlayerAttribute` reads `attr`
/// through `effects::candidate_player_scalar{,_with_state}`, which has no
/// `QuantityRef::Speed` arm and fails a candidate CLOSED. A silently
/// never-matching filter is worse than a declined parse, so this fails at
/// the constructor. Adding a `Speed` arm to `candidate_player_scalar` is the
/// one edit that flips this on.
pub(in crate::parser) fn player_property_leader_filter(
    property: PlayerProperty,
    relation: PlayerRelation,
) -> Option<PlayerFilter> {
    match property {
        PlayerProperty::Speed => None,
        PlayerProperty::Life | PlayerProperty::HandSize => {
            // Exhaustive on `relation`, no wildcard: `Controller` is a
            // single-player "population" that a leader-comparison grammar
            // never printed (the corpus's superlative forms are always
            // `All` — "each other player" — or `Opponent` — "among your
            // opponents"), so it is refused rather than emitting a
            // vacuously-true filter for an unmodelled reading.
            let population_scope = match relation {
                PlayerRelation::All => PlayerScope::AllPlayers {
                    aggregate: AggregateFunction::Max,
                    exclude: None,
                },
                PlayerRelation::Opponent => PlayerScope::Opponent {
                    aggregate: AggregateFunction::Max,
                },
                PlayerRelation::Controller => return None,
            };
            Some(PlayerFilter::PlayerAttribute {
                relation,
                attr: Box::new(player_property_quantity(
                    property,
                    PlayerScope::ScopedPlayer,
                )),
                comparator: Comparator::GE,
                value: Box::new(QuantityExpr::Ref {
                    qty: player_property_quantity(property, population_scope),
                }),
            })
        }
    }
}

#[derive(Clone, Copy)]
enum SameObjectReferent {
    Recipient,
    Demonstrative,
}

impl SameObjectReferent {
    fn parse_possessive(self, input: &str) -> OracleResult<'_, ()> {
        match self {
            Self::Recipient => {
                value((), alt((tag("its "), tag("~'s "), tag("this creature's ")))).parse(input)
            }
            Self::Demonstrative => value((), tag("that creature's ")).parse(input),
        }
    }

    fn scope(self) -> ObjectScope {
        match self {
            Self::Recipient => ObjectScope::Recipient,
            Self::Demonstrative => ObjectScope::Demonstrative,
        }
    }
}

fn parse_same_object_pt_difference_stats(
    input: &str,
    referent: SameObjectReferent,
) -> OracleResult<'_, (PtStat, PtStat)> {
    let (rest, _) = tag("the difference between ").parse(input)?;
    let (rest, ()) = referent.parse_possessive(rest)?;
    let (rest, left) = parse_pt_stat(rest)?;
    let (rest, _) = tag(" and ").parse(rest)?;
    let (rest, _) = opt(tag("its ")).parse(rest)?;
    let (rest, right) = parse_pt_stat(rest)?;
    if left == right {
        return Err(oracle_err(rest));
    }
    Ok((rest, (left, right)))
}

fn pt_stat_quantity(stat: PtStat, scope: ObjectScope) -> QuantityExpr {
    // CR 208.1: A creature's two P/T characteristics are power and toughness.
    let qty = match stat {
        PtStat::Power => QuantityRef::Power {
            scope,
            target_slot: crate::types::ability::PowerTargetSlot::Derived,
        },
        PtStat::Toughness => QuantityRef::Toughness { scope },
        PtStat::TotalPowerToughness => unreachable!("P/T difference grammar excludes totals"),
    };
    QuantityExpr::Ref { qty }
}

fn parse_same_object_pt_difference(
    input: &str,
    referent: SameObjectReferent,
) -> OracleResult<'_, QuantityExpr> {
    let scope = referent.scope();
    map(
        move |input| parse_same_object_pt_difference_stats(input, referent),
        move |(left, right)| QuantityExpr::Difference {
            left: Box::new(pt_stat_quantity(left, scope)),
            right: Box::new(pt_stat_quantity(right, scope)),
        },
    )
    .parse(input)
}

pub(crate) fn parse_recipient_pt_difference(input: &str) -> OracleResult<'_, QuantityExpr> {
    parse_same_object_pt_difference(input, SameObjectReferent::Recipient)
}

// CR 608.2c: The demonstrative noun phrase follows the established instruction-
// order referent chain: an earlier effect-context object, then the trigger event.
pub(crate) fn parse_demonstrative_pt_difference(input: &str) -> OracleResult<'_, QuantityExpr> {
    parse_same_object_pt_difference(input, SameObjectReferent::Demonstrative)
}

fn parse_quantity_operand(input: &str) -> OracleResult<'_, QuantityExpr> {
    alt((
        parse_fraction_rounded,
        map(parse_quantity_ref, |qty| QuantityExpr::Ref { qty }),
        map(parse_number, |n| QuantityExpr::Fixed { value: n as i32 }),
    ))
    .parse(input)
}

/// CR 107.1 + CR 120.4a/120.10: Parse "A or B, whichever is greater" into
/// the maximum of independently parsed integer quantity operands. The suffix is
/// mandatory so ordinary "or" type phrases and modal choices keep falling
/// through to their specialized parsers.
pub fn parse_max_quantity(input: &str) -> OracleResult<'_, QuantityExpr> {
    let (rest, (left, _, right, _)) = (
        parse_quantity_operand,
        tag(" or "),
        parse_quantity_operand,
        alt((tag(", whichever is greater"), tag(" whichever is greater"))),
    )
        .parse(input)?;
    Ok((
        rest,
        QuantityExpr::Max {
            exprs: vec![left, right],
        },
    ))
}

/// CR 107.1a: Parse "half <inner>, rounded up/down" fractional expressions.
///
/// The inner expression is any quantity this module can recognize — either a
/// standard [`parse_quantity_ref`] (e.g. `"its power"`, `"your life total"`) or
/// a possessive reference resolved against the current target (e.g.
/// `"their library"` → `TargetZoneCardCount { zone: Library, scope: TargetPlayer, binding: Anaphoric }`). The parser
/// accepts an optional `, rounded up` / `, rounded down` / `, round up` /
/// `, round down` suffix. If absent, the expression defaults to
/// [`RoundingMode::Down`] as a safe fallback — CR 107.1a requires Oracle text
/// to specify rounding explicitly, so an unspecified suffix indicates either
/// non-standard text or an upstream strip (duration, trailing punctuation).
///
/// Composes over existing refs only — does NOT introduce new QuantityRef
/// variants. New fractional patterns are unlocked by extending
/// [`parse_half_rounded_inner`], not by adding bespoke refs.
pub fn parse_fraction_rounded(input: &str) -> OracleResult<'_, QuantityExpr> {
    let (rest, divisor) = parse_fraction_divisor(input)?;
    let (rest, _) = opt(tag("of ")).parse(rest)?;
    let (rest, inner) = parse_half_rounded_inner(rest)?;
    let (rest, rounding) = parse_rounding_suffix(rest)?;
    Ok((
        rest,
        QuantityExpr::DivideRounded {
            inner: Box::new(inner),
            divisor,
            rounding,
        },
    ))
}

pub fn parse_half_rounded(input: &str) -> OracleResult<'_, QuantityExpr> {
    parse_fraction_rounded(input)
}

pub(crate) fn parse_fraction_divisor(input: &str) -> OracleResult<'_, u32> {
    alt((
        value(2, tag("half ")),
        value(3, alt((tag("a third "), tag("one third "), tag("third ")))),
        value(10, alt((tag("a tenth "), tag("one tenth "), tag("tenth ")))),
    ))
    .parse(input)
}

/// Inner expression of "half ...": a full quantity ref, a possessive ref
/// resolving against the current target ("their library"/"their life"), the
/// spell-cost variable X ("half X damage"), or a literal number ("half 10
/// damage" is vanishingly rare but parses cleanly).
///
/// Delegates to existing combinators — does NOT introduce new refs.
fn parse_half_rounded_inner(input: &str) -> OracleResult<'_, QuantityExpr> {
    alt((
        map(parse_possessive_quantity_ref, |qty| QuantityExpr::Ref {
            qty,
        }),
        // CR 107.1a: "half the cards in their hand" — explicit phrasing of
        // the possessive zone count that `parse_possessive_quantity_ref`
        // covers as "their hand". Tried before the generic `parse_quantity_ref`
        // so the "the cards in" prefix doesn't get consumed by a more
        // aggressive matcher.
        map(parse_cards_in_possessive_zone, |qty| QuantityExpr::Ref {
            qty,
        }),
        // CR 107.1a: "half the permanents they control" — possessive object
        // count phrasing reachable from fractional expressions (Pox Plague:
        // "sacrifices half the permanents they control"). Tried before the
        // generic `parse_quantity_ref` so `parse_the_number_of` doesn't
        // swallow the "the" without the expected "number of" connector.
        map(parse_possessive_objects_they_control, |qty| {
            QuantityExpr::Ref { qty }
        }),
        map(parse_quantity_ref, |qty| QuantityExpr::Ref { qty }),
        parse_quantity_expr_number,
    ))
    .parse(input)
}

/// Parse possessive-pronoun quantity phrases: "their library", "their hand",
/// "their life total", "their life", "his or her life", "its power",
/// "its toughness", "your hand", "your graveyard", "your library".
///
/// These are context-dependent — "their" refers to a player target in scope,
/// "its" refers to the effect's source/subject, "your" refers to the effect's
/// controller. The mapped `QuantityRef` variant carries that distinction:
///
/// | Possessive | Quantity | Maps to |
/// |------------|----------|---------|
/// | "their"    | library/hand/graveyard | `TargetZoneCardCount { zone, scope: TargetPlayer, binding: Anaphoric }` |
/// | "their"    | life total / life      | `TargetLifeTotal` |
/// | "his or her" | life total / life    | `TargetLifeTotal` |
/// | "your"     | library/hand/graveyard | `ZoneCardCount` (Controller scope) |
/// | "your"     | life total / life      | `LifeTotal` |
/// | "its"      | power                  | `SelfPower` |
/// | "its"      | toughness              | `SelfToughness` |
///
/// CR 107.1a: These are the base references that half-rounded expressions
/// compose over. A new possessive quantity extends this combinator — do NOT
/// inline string matching for possessive patterns in effect parsers.
pub fn parse_possessive_quantity_ref(input: &str) -> OracleResult<'_, QuantityRef> {
    alt((
        parse_their_quantity_ref,
        parse_his_or_her_quantity_ref,
        parse_your_possessive_quantity_ref,
    ))
    .parse(input)
}

/// "their <zone>" / "their life [total]" — resolves against the effect's
/// player target (CR 115.7: targeting phrases reference the matched target).
fn parse_their_quantity_ref(input: &str) -> OracleResult<'_, QuantityRef> {
    preceded(tag("their "), parse_their_tail).parse(input)
}

fn parse_their_tail(input: &str) -> OracleResult<'_, QuantityRef> {
    alt((
        value(
            QuantityRef::TargetZoneCardCount {
                zone: ZoneRef::Library,
                scope: ControllerRef::TargetPlayer,
                binding: CountBinding::Anaphoric,
            },
            tag("library"),
        ),
        value(
            QuantityRef::TargetZoneCardCount {
                zone: ZoneRef::Hand,
                scope: ControllerRef::TargetPlayer,
                binding: CountBinding::Anaphoric,
            },
            tag("hand"),
        ),
        value(
            QuantityRef::TargetZoneCardCount {
                zone: ZoneRef::Graveyard,
                scope: ControllerRef::TargetPlayer,
                binding: CountBinding::Anaphoric,
            },
            tag("graveyard"),
        ),
        // Life total before bare "life" (longer tag first).
        value(
            QuantityRef::LifeTotal {
                player: PlayerScope::Target,
            },
            tag("life total"),
        ),
        value(
            QuantityRef::LifeTotal {
                player: PlayerScope::Target,
            },
            tag("life"),
        ),
    ))
    .parse(input)
}

/// Legacy "his or her <life>" possessive — present in older Oracle text that
/// has not been re-worded to "their". Resolves identically to `parse_their_*`.
fn parse_his_or_her_quantity_ref(input: &str) -> OracleResult<'_, QuantityRef> {
    preceded(
        tag("his or her "),
        alt((
            value(
                QuantityRef::LifeTotal {
                    player: PlayerScope::Target,
                },
                tag("life total"),
            ),
            value(
                QuantityRef::LifeTotal {
                    player: PlayerScope::Target,
                },
                tag("life"),
            ),
        )),
    )
    .parse(input)
}

/// "your <zone>" / "your life [total]" — resolves against the controller of
/// the effect (CR 109.5). Note: `parse_quantity_ref` already handles
/// "your life total" and "cards in your <zone>", but not the shorthand
/// "your library" / "your hand" / "your life" forms that appear inside
/// fractional expressions ("half your hand, rounded up").
fn parse_your_possessive_quantity_ref(input: &str) -> OracleResult<'_, QuantityRef> {
    preceded(tag("your "), parse_your_tail).parse(input)
}

fn parse_your_tail(input: &str) -> OracleResult<'_, QuantityRef> {
    alt((
        value(
            QuantityRef::ZoneCardCount {
                zone: ZoneRef::Library,
                card_types: Vec::new(),
                scope: CountScope::Controller,
                filter: None,
            },
            tag("library"),
        ),
        value(
            QuantityRef::ZoneCardCount {
                zone: ZoneRef::Hand,
                card_types: Vec::new(),
                scope: CountScope::Controller,
                filter: None,
            },
            tag("hand"),
        ),
        value(
            QuantityRef::ZoneCardCount {
                zone: ZoneRef::Graveyard,
                card_types: Vec::new(),
                scope: CountScope::Controller,
                filter: None,
            },
            tag("graveyard"),
        ),
        value(
            QuantityRef::LifeTotal {
                player: PlayerScope::Controller,
            },
            tag("life total"),
        ),
        value(
            QuantityRef::LifeTotal {
                player: PlayerScope::Controller,
            },
            tag("life"),
        ),
    ))
    .parse(input)
}

/// CR 107.1a + CR 109.5: "the cards in their <zone>" / "the cards in your <zone>"
/// — fractional-expression phrasing of the possessive zone count (Pox Plague:
/// "discards half the cards in their hand"). Mirrors the shorthand
/// `parse_possessive_quantity_ref` but recognizes the more explicit
/// `"the cards in X <zone>"` form that appears inside `"half ..."` subjects
/// where brevity wasn't chosen. Composes the shared possessive prefixes
/// (`"their "` for target scope, `"your "` for controller scope) with the
/// existing `parse_zone_ref_singular` so every supported zone is reachable
/// under this form without duplicating the zone-word list.
fn parse_cards_in_possessive_zone(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, _) = tag("the cards in ").parse(input)?;
    alt((
        map(preceded(tag("their "), parse_zone_ref_singular), |zone| {
            QuantityRef::TargetZoneCardCount {
                zone,
                scope: ControllerRef::TargetPlayer,
                binding: CountBinding::Anaphoric,
            }
        }),
        map(preceded(tag("your "), parse_zone_ref_singular), |zone| {
            QuantityRef::ZoneCardCount {
                zone,
                card_types: Vec::new(),
                scope: CountScope::Controller,
                filter: None,
            }
        }),
    ))
    .parse(rest)
}

/// CR 107.1a + CR 109.5: "the <type> they control" / "the <type> you control"
/// — possessive object-count phrasing (Pox Plague: "sacrifices half the
/// permanents they control"). Mirrors `parse_number_of_controlled_type` but
/// drops the "the number of" prefix required there, so the combinator is
/// reachable from fractional expressions ("half the X they control"). The
/// `"they"` arm uses `ControllerRef::ScopedPlayer` because `player_scope`
/// iteration binds the affected player separately from the printed ability
/// controller. `"you"` remains `ControllerRef::You`.
fn parse_possessive_objects_they_control(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, _) = tag("the ").parse(input)?;
    let antecedents = PlayerAntecedents::for_each_iteration_unscoped();
    let (type_phrase, controller, rest) =
        scan_preceded(rest, |i| controller_you_or_they(i, &antecedents))
            .ok_or_else(|| oracle_err(input))?;
    let (mut filter, type_rest) = parse_type_phrase_folding(type_phrase.trim_end());
    if !type_rest.trim().is_empty() || !quantity_filter_has_meaningful_content(&filter) {
        return Err(nom::Err::Error(nom::error::Error::new(
            input,
            nom::error::ErrorKind::Fail,
        )));
    }
    attach_controller_to_quantity_filter(&mut filter, controller);
    Ok((rest, QuantityRef::ObjectCount { filter }))
}

fn attach_controller_to_quantity_filter(filter: &mut TargetFilter, controller: ControllerRef) {
    match filter {
        TargetFilter::Typed(TypedFilter {
            controller: slot, ..
        }) if slot.is_none() => {
            *slot = Some(controller);
        }
        TargetFilter::Or { filters } | TargetFilter::And { filters } => {
            for filter in filters {
                attach_controller_to_quantity_filter(filter, controller.clone());
            }
        }
        TargetFilter::Not { filter } => attach_controller_to_quantity_filter(filter, controller),
        _ => {}
    }
}

fn attach_property_to_quantity_filter(filter: &mut TargetFilter, property: FilterProp) {
    match filter {
        TargetFilter::Typed(TypedFilter { properties, .. })
            if !properties
                .iter()
                .any(|existing| property.same_kind(existing)) =>
        {
            properties.push(property);
        }
        TargetFilter::Or { filters } | TargetFilter::And { filters } => {
            for filter in filters {
                attach_property_to_quantity_filter(filter, property.clone());
            }
        }
        TargetFilter::Not { filter } => attach_property_to_quantity_filter(filter, property),
        _ => {}
    }
}

fn quantity_filter_has_meaningful_content(filter: &TargetFilter) -> bool {
    match filter {
        TargetFilter::Typed(tf) => !tf.type_filters.is_empty() || !tf.properties.is_empty(),
        TargetFilter::Or { filters } | TargetFilter::And { filters } => {
            filters.iter().any(quantity_filter_has_meaningful_content)
        }
        TargetFilter::Not { filter } => quantity_filter_has_meaningful_content(filter),
        _ => false,
    }
}

/// A quantity count's controller suffix: the present-tense direct projection
/// of `parse_controller_phrase` that a count can resolve.
fn parse_quantity_controller_suffix(input: &str) -> OracleResult<'_, ControllerRef> {
    preceded(
        tag(" "),
        map_opt(parse_controller_phrase, |phrase| {
            match (phrase.subject, phrase.tense) {
                (ControllerSubject::Direct(controller), ControllerTense::Present) => {
                    admits_quantity_controller(&controller, phrase.form).then_some(controller)
                }
                (ControllerSubject::Direct(_), ControllerTense::Past)
                | (ControllerSubject::Anaphoric(_), _) => None,
            }
        }),
    )
    .parse(input)
}

/// The direct controllers, by clause form, a quantity count's controller
/// suffix admits.
fn admits_quantity_controller(controller: &ControllerRef, form: ControllerForm) -> bool {
    match controller {
        ControllerRef::You | ControllerRef::SourceChosenPlayer => true,
        // CR 109.4: "your opponents control" — aggregate across each opponent's
        // permanents (Angry Mob, Chameleon Spirit, Entropic Specter class).
        // "an opponent controls" and "you don't control" are not admitted.
        ControllerRef::Opponent => match form {
            ControllerForm::Plural => true,
            ControllerForm::Singular | ControllerForm::Negated | ControllerForm::Passive => false,
        },
        ControllerRef::ScopedPlayer
        | ControllerRef::TargetPlayer
        | ControllerRef::TargetOpponent
        | ControllerRef::ParentTargetController
        | ControllerRef::EventTargetController
        | ControllerRef::ParentTargetOwner
        | ControllerRef::DefendingPlayer { .. }
        | ControllerRef::ChosenPlayer { .. }
        | ControllerRef::TriggeringPlayer
        | ControllerRef::EnchantedPlayer
        | ControllerRef::ActivePlayer
        | ControllerRef::SpecificPlayer { .. }
        | ControllerRef::DeclaredPlayer { .. } => false,
    }
}

/// "you control" or an anaphoric "they control", the controller arm of the
/// `for each` / possessive count carriers. "they" binds through the caller's
/// antecedents.
fn controller_you_or_they<'a>(
    input: &'a str,
    antecedents: &PlayerAntecedents,
) -> OracleResult<'a, ControllerRef> {
    map_opt(parse_controller_phrase, |phrase| {
        match (&phrase.subject, phrase.tense) {
            (ControllerSubject::Direct(ControllerRef::You), ControllerTense::Present) => {
                Some(ControllerRef::You)
            }
            (ControllerSubject::Anaphoric(PlayerAnaphor::They), ControllerTense::Present) => {
                bind_controller_phrase(&phrase, antecedents)
            }
            (ControllerSubject::Direct(_), _) | (ControllerSubject::Anaphoric(_), _) => None,
        }
    })
    .parse(input)
}

fn parse_pre_controller_chosen_filter_suffix(input: &str) -> OracleResult<'_, FilterProp> {
    alt((
        // CR 105.4: "of the chosen color" filters by the source's chosen color.
        value(FilterProp::CHOSEN_COLOR, tag(" of the chosen color")),
        value(FilterProp::CHOSEN_COLOR, tag(" of that color")),
    ))
    .parse(input)
}

/// CR 121.1 + CR 109.5: "card(s) [you('ve) / your opponents have /
/// that player has] drawn this turn". Reuses the runtime `CardsDrawnThisTurn`
/// quantity ref already wired for condition checks (Duelist of the Mind CDA)
/// and now for the opponents'-draw cost reduction (Heliod, the Warped Eclipse).
///
/// The leading "card" word is optionally plural so this combinator serves both
/// surface forms uniformly: the "the number of *cards* …" count phrase (plural)
/// and the "for each *card* …" cost-mod clause (singular). The scope tails come
/// from a shared sub-combinator; opponents arms come FIRST so their longer,
/// more-specific phrase wins over the controller arms (longest-match-first,
/// avoiding a controller arm shadowing the opponents phrase on the shared
/// "card[s] " prefix).
fn parse_number_of_cards_drawn_this_turn(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, _) = tag("card").parse(input)?;
    let (rest, _) = opt(tag("s")).parse(rest)?;
    let (rest, _) = tag(" ").parse(rest)?;
    let (rest, player) = alt((
        // CR 121.1 + CR 102.2/102.3: opponents' draws this turn, summed across
        // all opponents.
        value(
            PlayerScope::Opponent {
                aggregate: AggregateFunction::Sum,
            },
            tag("your opponents have drawn this turn"),
        ),
        // CR 121.1: A bare past-participle clause inherits the ability
        // controller: "cards drawn this turn" (Fists of Flame) omits an
        // explicit possessive but still counts that controller's draws.
        value(PlayerScope::Controller, tag("drawn this turn")),
        // CR 121.1: the caster's own draws this turn.
        value(PlayerScope::Controller, tag("you've drawn this turn")),
        value(PlayerScope::Controller, tag("you have drawn this turn")),
        // CR 109.5 + CR 121.1: "that player" is the live per-recipient scope
        // of effects such as `DamageEachPlayer`, rather than the caster.
        value(
            PlayerScope::ScopedPlayer,
            tag("that player has drawn this turn"),
        ),
    ))
    .parse(rest)?;
    Ok((rest, QuantityRef::CardsDrawnThisTurn { player }))
}

/// CR 121.1 + CR 102.2/102.3: the maximum number drawn this turn by one
/// opponent or player, not the sum of that population's draw tallies.
fn parse_extremum_cards_drawn_this_turn(input: &str) -> OracleResult<'_, QuantityRef> {
    let (input, _) = tag("the ").parse(input)?;
    let (input, _) = parse_max_extremum_adjective(input)?;
    let (input, _) = tag(" number of cards ").parse(input)?;
    let (input, player) = alt((
        value(
            PlayerScope::Opponent {
                aggregate: AggregateFunction::Max,
            },
            tag("an opponent "),
        ),
        value(
            PlayerScope::AllPlayers {
                aggregate: AggregateFunction::Max,
                exclude: None,
            },
            tag("a player "),
        ),
    ))
    .parse(input)?;
    let (rest, _) = alt((tag("has drawn this turn"), tag("drew this turn"))).parse(input)?;
    Ok((rest, QuantityRef::CardsDrawnThisTurn { player }))
}

/// CR 701.9 + CR 603.4: "card(s) [you('ve)] discarded this turn". Reuses the
/// runtime `CardsDiscardedThisTurn` quantity ref already wired for condition
/// checks; this routes it into the dynamic "for each" count path (Misty Knight,
/// Green Goblin, Astonishing Spider-Man: "draw a card for each card you've
/// discarded this turn"). Mirrors `parse_number_of_cards_drawn_this_turn`: the
/// leading "card" word is optionally plural so both the "the number of *cards* …"
/// count phrase and the "for each *card* …" clause are served uniformly.
fn parse_number_of_cards_discarded_this_turn(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, _) = tag("card").parse(input)?;
    let (rest, _) = opt(tag("s")).parse(rest)?;
    let (rest, _) = tag(" ").parse(rest)?;
    let (rest, player) = alt((
        // CR 701.9 + CR 102.2/102.3: opponents' discards this turn, summed
        // across all opponents.
        value(
            PlayerScope::Opponent {
                aggregate: AggregateFunction::Sum,
            },
            tag("your opponents have discarded this turn"),
        ),
        // CR 701.9: the caster's own discards this turn.
        value(PlayerScope::Controller, tag("you've discarded this turn")),
        value(PlayerScope::Controller, tag("you have discarded this turn")),
        // CR 701.9 + CR 115.1: a single targeted opponent's discards this turn.
        value(
            PlayerScope::Target,
            tag("target opponent discarded this turn"),
        ),
        // CR 701.9 + CR 702.29a + CR 702.29d: Cycling's cost is "[Cost], Discard
        // this card" (702.29a), so a cycled card is discarded as part of paying
        // that cost and already counts toward "discarded this turn" via the
        // shared restrictions::record_discard counter (702.29d is the
        // cycle-or-discard once-only trigger rule confirming the two aren't
        // double-counted). "you've cycled or discarded this turn" / "you've
        // discarded or cycled this turn" (Hollow One).
        value(
            PlayerScope::Controller,
            preceded(
                alt((tag("you've "), tag("you have "))),
                alt((
                    tag("cycled or discarded this turn"),
                    tag("discarded or cycled this turn"),
                )),
            ),
        ),
    ))
    .parse(rest)?;
    Ok((rest, QuantityRef::CardsDiscardedThisTurn { player }))
}

/// CR 608.2c + CR 701.9a + CR 109.5: "card[s] that player discarded" / "card[s]
/// they discarded this way" — the live seat's own discards from the ability's
/// earlier instruction. The first is Your Plans Mean Nothing's drawing seat
/// ("cards equal to the number of cards that player discarded minus one"), the
/// second Mind Bomb's damaged player ("damage to each player equal to 3 minus
/// the number of cards they discarded this way"). Unlike the "discarded this
/// turn" sibling, the bare past tense is ability-scoped per Your Plans Mean
/// Nothing's ruling ("Players who didn't discard cards this way won't draw any
/// cards"): the count reads the resolution's tracked set filtered to members the
/// SEAT owns (`Owned{ScopedPlayer}` — each player discards their own hand) and
/// stamped with the discard cause, so other seats' discards never count. Cards
/// discarded through madness still count even though they are exiled
/// (CR 702.35a). "that player" / "they" bind the live per-recipient seat,
/// mirroring "that player has drawn this turn".
fn parse_number_of_cards_that_player_discarded(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, _) = tag("card").parse(input)?;
    let (rest, _) = opt(tag("s")).parse(rest)?;
    let (rest, _) = alt((
        tag(" that player discarded"),
        tag(" they discarded this way"),
    ))
    .parse(rest)?;
    Ok((
        rest,
        QuantityRef::FilteredTrackedSetSize {
            filter: Box::new(TargetFilter::Typed(TypedFilter {
                type_filters: vec![TypeFilter::Card],
                controller: None,
                properties: vec![FilterProp::Owned {
                    controller: ControllerRef::ScopedPlayer,
                }],
            })),
            caused_by: Some(ThisWayCause::Discarded),
            destination: None,
        },
    ))
}

/// Parse an optional ", rounded up/down" / ", round up/down" suffix.
///
/// CR 107.1a: Oracle text must specify rounding direction for fractional
/// expressions. When absent (malformed text or upstream trimming), defaults
/// to `Down` — the more common direction in actual Magic cards and a safe
/// fallback for misparses.
pub(crate) fn parse_rounding_suffix(input: &str) -> OracleResult<'_, RoundingMode> {
    let (rest, rounding) = opt(parse_explicit_rounding_suffix).parse(input)?;
    Ok((rest, rounding.unwrap_or(RoundingMode::Down)))
}

pub(crate) fn parse_explicit_rounding_suffix(input: &str) -> OracleResult<'_, RoundingMode> {
    alt((
        value(RoundingMode::Up, tag(", rounded up")),
        value(RoundingMode::Down, tag(", rounded down")),
        value(RoundingMode::Up, tag(", round up")),
        value(RoundingMode::Down, tag(", round down")),
    ))
    .parse(input)
}

/// Parse a literal number OR the variable `X` in filter-threshold contexts.
///
/// CR 107.3a + CR 601.2b: When a spell/ability has `{X}` in its cost, the caster
/// announces the value of X as part of casting. While the spell is on the stack,
/// any X in its text takes that announced value. This combinator emits the
/// `QuantityRef::Variable { name: "X" }` shape that is later resolved at effect
/// time against `ResolvedAbility::chosen_x` via `resolve_quantity_with_targets`.
///
/// Use this for filter-property thresholds ("with mana value X or less",
/// "with power X or greater", "with X counters on it", "search for up to X
/// cards"). Narrower than [`parse_quantity`] — does not recognize dynamic
/// references like "the number of creatures you control".
pub fn parse_quantity_expr_number(input: &str) -> OracleResult<'_, QuantityExpr> {
    alt((
        map(tag("x"), |_| QuantityExpr::Ref {
            qty: QuantityRef::Variable {
                name: "X".to_string(),
            },
        }),
        map(parse_number, |n| QuantityExpr::Fixed { value: n as i32 }),
    ))
    .parse(input)
}

/// Parse a choice quantifier that opens a chosen-object count ("one or more ",
/// "any number of ") and return the fewest objects the chooser may select.
/// Shared by "sacrifice one or more ..." and "discard one or more / any number
/// of ..." so both consumers read the same floor.
///
/// Input must be lowercase; the trailing space is part of each tag.
pub(crate) fn parse_selection_floor_quantifier(input: &str) -> OracleResult<'_, usize> {
    alt((
        value(1usize, tag("one or more ")),
        // CR 107.1c: "any number" lets the player choose any positive number or zero.
        value(0usize, tag("any number of ")),
    ))
    .parse(input)
}

/// Parse an exact-value disjunction of literal numbers (or X): "N or M" and
/// "N, M, ..., or K" (the Oxford comma is optional). Each leg is a
/// [`parse_quantity_expr_number`] that is not an article and ends at a word
/// boundary. The article exclusion is `parse_number`'s own article atom
/// ([`parse_article_number`]), so "a"/"an" before a space, punctuation or the
/// end ("or a, draw a card") is never read as the leg 1. The list stops before any trailing
/// ", <clause>", so it never consumes a clause comma.
///
/// English disjunction, not a CR construct: it carries no game rule of its
/// own. Its consumers attach the stat semantics ("power 4, 5, or 6",
/// "mana value 4 or 5"). Fails with fewer than two legs, so a caller never
/// receives a degenerate one-element "list".
pub fn parse_number_disjunction(input: &str) -> OracleResult<'_, Vec<QuantityExpr>> {
    let (rest, legs) = parse_or_closed_list(|i| {
        terminated(
            preceded(not(parse_article_number), parse_quantity_expr_number),
            not(alphanumeric1),
        )
        .parse(i)
    })(input)?;
    if legs.len() < 2 {
        return Err(oracle_err(input));
    }
    Ok((rest, legs))
}

/// Parse a dynamic quantity reference from Oracle text.
///
/// Matches phrases like "the number of creatures you control", "its power",
/// "your life total", "cards in your hand", etc.
/// CR 608.2d: "the number they guessed" — the value the guesser named in a
/// preceding `Effect::OpponentGuess`. Carried in `state.last_named_choice` by the
/// guess answer handler and read at resolution via `QuantityRef::Variable` (a
/// non-`"X"` variable). Used by The Toymaker's Trap's "they lose life equal to
/// the number they guessed".
fn parse_guessed_number_ref(input: &str) -> OracleResult<'_, QuantityRef> {
    value(
        QuantityRef::Variable {
            name: "guessed".to_string(),
        },
        alt((
            tag("the number they guessed"),
            tag("the number that player guessed"),
        )),
    )
    .parse(input)
}

/// Alchemy (digital-only) intensity: "<self-possessive> intensity".
///
/// The self-reference is normalized to `~` upstream, so Arek, False
/// Goldwarden's "where X is Arek's intensity" arrives as "~'s intensity"; a
/// spell reading its own counter says "this spell's intensity" (Mycelic
/// Ballad). Both denote the SOURCE object, which is what
/// `QuantityRef::Intensity { scope: Source }` resolves against (game/quantity.rs).
///
/// Without this arm the phrase fell through to the raw-text
/// `QuantityRef::Variable`, which resolves to 0 — every intensity card silently
/// did nothing while reading as supported.
fn parse_intensity_ref(input: &str) -> OracleResult<'_, QuantityRef> {
    value(
        QuantityRef::Intensity {
            scope: ObjectScope::Source,
        },
        terminated(
            // "this spell's" is a leaf variant of the same self-possessive axis;
            // it is kept local rather than pushed into `parse_self_possessive`,
            // whose many other callers do not expect a stack-only possessive.
            alt((parse_self_possessive, value((), tag("this spell's")))),
            tag(" intensity"),
        ),
    )
    .parse(input)
}

/// CR 120.10: The EXCESS damage the preceding effect in this resolution dealt —
/// the damage beyond lethal ("If those sources together dealt an amount of
/// damage to a creature greater than lethal damage, excess damage equal to the
/// difference was dealt to that creature").
///
/// `QuantityRef::PreviousEffectAmount { channel: Excess }` reads
/// `GameState::last_effect_excess_amount`, which the damage effects stamp
/// alongside the total and which is cleared at depth-0 — the same
/// resolution-local scope the "this way" wording denotes. The CONDITION peer
/// (`AbilityCondition::PreviousEffectAmount { channel: Excess }`, "if excess
/// damage was dealt this way") already read that channel; only the QUANTITY side
/// was missing, so every one of these clauses was dropped whole.
///
/// Only the shape that carries an explicit "this way" is bound here:
///
///   `[the amount of ]excess damage dealt to <subject> this way`
///   (Goblin Negotiation, Hell to Pay, Lacerate Flesh)
///
/// The bare demonstrative `"that excess damage"` is deliberately NOT bound, and
/// that is a correctness constraint, not an oversight. Its antecedent is fixed by
/// the sibling clause, and the two readings resolve from DIFFERENT state:
///
///   - Contest of Claws — "If excess damage was dealt THIS WAY, … where X is that
///     excess damage." The antecedent is an effect in the SAME resolution, so
///     `last_effect_excess_amount` is live. `PreviousEffectAmount { Excess }` is right.
///   - Fall of Cair Andros — "Whenever a creature an opponent controls is dealt
///     excess noncombat damage, amass Orcs X, where X is that excess damage." The
///     antecedent is the TRIGGERING EVENT. The triggered ability resolves as its own
///     top-level chain, and `last_effect_excess_amount` is cleared in the depth-0
///     prelude (`effects/mod.rs`), so `PreviousEffectAmount { Excess }` reads
///     `None` -> 0. Binding it there would render as supported and silently amass 0 —
///     a BETTER-DISGUISED version of the raw-text `Variable` fabrication it replaced.
///
/// A context-free leaf combinator cannot tell those apart: the disambiguator is the
/// sibling condition ("dealt this way") versus the trigger condition, which lives one
/// layer up. Until that rebind exists at the clause layer, the bare demonstrative
/// stays an honest red rather than a well-typed lie.
fn parse_excess_damage_ref(input: &str) -> OracleResult<'_, QuantityRef> {
    value(
        QuantityRef::PreviousEffectAmount {
            channel: DamageChannel::Excess,
            aggregate: AggregateFunction::Sum,
        },
        (
            opt(alt((tag("the amount of "), tag("the ")))),
            tag("excess damage dealt to "),
            // CR 120.10 enumerates the three permanent kinds that can be dealt
            // excess damage (creature / planeswalker / battle).
            alt((
                tag("that creature"),
                tag("that planeswalker"),
                tag("that permanent"),
                tag("that battle"),
                tag("it"),
            )),
            tag(" this way"),
        ),
    )
    .parse(input)
}

/// CR 608.2c + CR 608.2i: "the greatest number of cards a player discarded this
/// way" — a look-back read of the completed discard instruction whose
/// SUPERLATIVE names the cross-player reduction. Windfall, Jace's Archivist,
/// Whispering Madness (Scryfall census 2026-08-15: exactly these three,
/// identical clause; zero "least/fewest" counterparts exist).
///
/// The superlative is the AGGREGATE AXIS and must be REPORTED, not consumed and
/// thrown away: the legacy `oracle_quantity.rs` arm matched `greatest|highest`
/// and emitted a bare (Sum-equivalent) ref, so a four-player board with hands
/// 8/7/3/3 drew 21 — the cross-player SUM — instead of 8. Reuses the shipped
/// `parse_max_extremum_adjective` so `greatest`, `highest` and `largest` stay
/// ONE axis rather than three enumerated phrases.
pub(crate) fn parse_greatest_discarded_this_way(input: &str) -> OracleResult<'_, QuantityRef> {
    value(
        QuantityRef::PreviousEffectAmount {
            channel: DamageChannel::Total,
            aggregate: AggregateFunction::Max,
        },
        (
            opt(tag("the ")),
            parse_max_extremum_adjective,
            tag(" number of cards "),
            opt(alt((tag("a player "), tag("any player ")))),
            tag("discarded this way"),
        ),
    )
    .parse(input)
}

/// CR 701.22a + CR 701.22d: "the number of cards looked at while scrying this
/// way" — the effective (post-clamp) look count of the scry that fired the
/// enclosing "whenever you scry" trigger (Elrond, Master of Healing: "put a
/// +1/+1 counter on each of up to X target creatures, where X is the number
/// of cards looked at while scrying this way"). Composed grammar axes rather
/// than a one-card literal: the count-of-cards subject, the "looked at"
/// participle, the "while scrying" action qualifier, and the reflexive
/// "this way" suffix that scopes the reference to the triggering event. The
/// runtime reads the value per-trigger from the trigger's own preserved
/// `PlayerPerformedAction::Scry` event (`game/quantity.rs`), never from a
/// shared global.
pub fn parse_scry_look_count_ref(input: &str) -> OracleResult<'_, QuantityRef> {
    value(
        QuantityRef::TriggeringScryLookCount,
        (
            tag("the number of cards "),
            tag("looked at "),
            tag("while scrying "),
            tag("this way"),
        ),
    )
    .parse(input)
}

/// CR 107.3: "the chosen number" — the number a player named for this object
/// (Liquid Fire's additional cost; Fluros of Myra's Marvels' as-enters choice).
/// `QuantityRef::ChosenNumber` reads `ChosenAttribute::Number` off the source
/// object (game/quantity.rs), which is where the choice is recorded.
fn parse_chosen_number_ref(input: &str) -> OracleResult<'_, QuantityRef> {
    value(QuantityRef::ChosenNumber, tag("the chosen number")).parse(input)
}

/// CR 614.12a + CR 400.7: "the life paid as ~ entered" — the amount paid for
/// the entering object's own as-enters life payment (Phyrexian Processor
/// class), latched pre-entry as `ChosenAttribute::Number` on the object.
/// Reads via the existing `ChosenNumber` channel (game/quantity.rs), like
/// `parse_chosen_number_ref` beside it. Longer subject alts precede the `it`
/// alternative, which carries a word-boundary guard (peek-not-alphanumeric,
/// per `parse_chosen_number_noun`) so "item" cannot false-match.
fn parse_life_paid_as_entered_ref(input: &str) -> OracleResult<'_, QuantityRef> {
    value(
        QuantityRef::ChosenNumber,
        (
            tag("the life paid as "),
            alt((
                tag("this artifact"),
                tag("this creature"),
                tag("~"),
                terminated(
                    tag("it"),
                    nom::combinator::not(nom::character::complete::satisfy(|c: char| {
                        c.is_ascii_alphanumeric()
                    })),
                ),
            )),
            tag(" entered"),
        ),
    )
    .parse(input)
}

/// Digital-only Alchemy (no CR entry): "the noted number" — the resolving
/// player's `Player::noted_number`, written by `Effect::NoteNumber` ("note
/// its power", "note that excess damage") and read when a granted one-time
/// boon triggers ("where X is the noted number", "damage equal to the noted
/// number" — Dragonborn Immolator / Mephit's Enthusiasm / Molten Impact).
/// Reads 0 when nothing was noted. Sits beside `parse_chosen_number_ref`:
/// both are bare "the <adj> number" leaves, and neither collides with the
/// "the number of …" counting arms below (those require "of").
fn parse_noted_number_ref(input: &str) -> OracleResult<'_, QuantityRef> {
    value(QuantityRef::NotedNumber, tag("the noted number")).parse(input)
}

/// CR 608.2c: The amount of energy paid in the immediately preceding
/// resolution-time payment, because resolving instructions follow their written
/// order.
/// `PayAmountChoice` records this value in `last_effect_count` before it resumes
/// the chained effect, which is the runtime carrier for `EventContextAmount`.
///
/// `pub(crate)` (not private) because the exile/destroy-verb fail-closed guard
/// (`target_span_dropped_this_way_anaphor` in `oracle_effect`) runs this
/// combinator over a dispatcher's target span: a "this way" this combinator
/// consumes is quantity-bound (a payment threshold), never a dropped
/// target-identity anaphor, so it must not trip the refusal.
pub(crate) fn parse_paid_energy_this_way_ref(input: &str) -> OracleResult<'_, QuantityRef> {
    value(
        QuantityRef::EventContextAmount,
        preceded(opt(tag("the ")), tag("amount of {e} paid this way")),
    )
    .parse(input)
}

/// CR 706.2 + CR 706.4 + CR 706.6: a die roll's result read by the instruction
/// that rolled it: "the result" of one die, or "the total of those results" of
/// several (the surviving dice's aggregate). Both read the event-context amount,
/// which `die_result_this_resolution` carries.
pub(crate) fn parse_die_result_ref(input: &str) -> OracleResult<'_, QuantityRef> {
    value(
        QuantityRef::EventContextAmount,
        alt((tag("the total of those results"), tag("the result"))),
    )
    .parse(input)
}

/// CR 608.2c + CR 122.1: the shared terminal for "… counter(s) removed this
/// way" quantity references — an optional single-token counter kind (`+1/+1`,
/// `charge`, `eyeball`, …) plus the bare plural/singular head. Both the
/// quantity binder (`try_parse_counters_removed_this_way`) and the fail-closed
/// excisor (`strip_bound_quantity_anaphors`) enter here, so the phrase shape
/// cannot drift between binding and excision.
pub(crate) fn parse_counters_removed_this_way_suffix(input: &str) -> OracleResult<'_, ()> {
    alt((
        // Kind-qualified first ("+1/+1 counters", "charge counters") so the
        // match covers the kind token; `alt` backtracks to the bare arm when
        // the kind arm's terminal fails.
        value(
            (),
            preceded(
                terminated(parse_counter_type_typed, tag(" ")),
                parse_counter_removed_terminal,
            ),
        ),
        parse_counter_removed_terminal,
    ))
    .parse(input)
}

fn parse_counter_removed_terminal(input: &str) -> OracleResult<'_, ()> {
    let (rest, _) = alt((value((), tag("counters")), value((), tag("counter")))).parse(input)?;
    value((), tag(" removed this way")).parse(rest)
}

/// CR 608.2c + CR 122.1: "the number of [kind] counter(s) removed this way"
/// as a bound previous-effect amount (Sarulf, Realm Eater; Simic Manipulator;
/// Molten Hydra…). Returns the same [`QuantityRef::PreviousEffectAmount`]
/// the quantity authority binds, so the fail-closed excisor consumes the
/// phrase through this authority rather than redefining it.
pub(crate) fn parse_counters_removed_this_way_ref(input: &str) -> OracleResult<'_, QuantityRef> {
    value(
        QuantityRef::PreviousEffectAmount {
            channel: DamageChannel::Total,
            aggregate: AggregateFunction::Sum,
        },
        preceded(
            tag("the number of "),
            parse_counters_removed_this_way_suffix,
        ),
    )
    .parse(input)
}

/// CR 101.4 + CR 608.2d: which cross-player extremum a "chosen number" phrase
/// names. The two words are the only leaves of this axis; the aggregation is the
/// existing [`AggregateFunction`], so no extremum enum is minted. Shared with the
/// subject-side restriction grammar (`oracle_effect::lower`) so the two sites
/// cannot drift.
pub fn parse_chosen_number_extremum(input: &str) -> OracleResult<'_, AggregateFunction> {
    alt((
        value(AggregateFunction::Max, tag("highest")),
        value(AggregateFunction::Min, tag("lowest")),
    ))
    .parse(input)
}

/// CR 101.4: the singular head noun of a chosen-number phrase, with a
/// word-boundary guard so `" number"` cannot match the prefix of `" numbers"`.
/// The plural ("the highest and lowest numbers revealed this way") is the
/// bookkeeping sentence's noun, not a value reference, and belongs to the
/// reveal-clause combinator instead.
pub fn parse_chosen_number_noun(input: &str) -> OracleResult<'_, ()> {
    value(
        (),
        terminated(
            tag(" number"),
            nom::combinator::not(nom::character::complete::satisfy(|c: char| {
                c.is_ascii_alphanumeric()
            })),
        ),
    )
    .parse(input)
}

/// CR 101.4 + CR 608.2d: "the highest number" / "the lowest number" — the
/// cross-player extremum of the numbers players secretly chose during this
/// resolution (Wheel of Misfortune, Menacing Ogre, Life at Stake).
/// `QuantityRef::PlayerChosenNumber` under `PlayerScope::AllPlayers { aggregate }`
/// folds `Player::chosen_attributes` over the players who actually chose.
///
/// DELIBERATELY NOT REGISTERED in the context-free `parse_quantity_ref` alt.
/// The wording alone does not identify the concept: Custodi Peacekeeper's "power
/// less than or equal to the highest number YOU NOTED for cards named Custodi
/// Peacekeeper" is a draft-time noted value with no choice behind it, and a
/// wording-only match silently reinterpreted it as a secretly-chosen number.
/// The only caller is the context-gated arm in
/// `oracle_quantity::parse_cda_quantity_with_context`, which fires solely when
/// `ParseContext::pending_choice_type` proves a preceding `NumberRange` choice in
/// the same ability — the same provenance gate `try_parse_guess_clause` uses for
/// "guesses which number you chose".
///
/// Two further guards keep it off phrases that only look alike:
/// `parse_chosen_number_noun`'s word boundary rejects the PLURAL bookkeeping noun
/// ("the highest and lowest numberS revealed this way"), and the trailing
/// `not(tag(" of "))` rejects the counting phrase "the highest number OF
/// &lt;things&gt;" ("… of cards in hand among players").
pub(crate) fn parse_extreme_chosen_number_ref(input: &str) -> OracleResult<'_, QuantityRef> {
    map(
        terminated(
            terminated(
                preceded(tag("the "), parse_chosen_number_extremum),
                parse_chosen_number_noun,
            ),
            nom::combinator::not(tag(" of ")),
        ),
        |aggregate| QuantityRef::PlayerChosenNumber {
            player: crate::types::ability::PlayerScope::AllPlayers {
                aggregate,
                exclude: None,
            },
        },
    )
    .parse(input)
}

pub fn parse_quantity_ref(input: &str) -> OracleResult<'_, QuantityRef> {
    alt((
        alt((
            parse_guessed_number_ref,
            parse_object_count_by_shared_quality,
            parse_chosen_number_ref,
            parse_life_paid_as_entered_ref,
            parse_noted_number_ref,
            parse_paid_energy_this_way_ref,
            parse_intensity_ref,
            // CR 120.10: must precede the generic damage/number arms so the
            // "excess" channel wins over a plain damage reading.
            parse_excess_damage_ref,
        )),
        // CR 701.22a: must precede the generic `parse_the_number_of` so the
        // scry-context "number of cards looked at …" reading wins over a
        // plain object-count reading.
        parse_scry_look_count_ref,
        alt((
            parse_controlled_object_count_extremum,
            parse_extremum_cards_drawn_this_turn,
        )),
        parse_the_number_of,
        // The cast journal is an occurrence population, not a live-object type
        // phrase, so it must win before the generic object aggregate arm.
        alt((
            parse_spell_history_property_aggregate_ref,
            parse_object_property_aggregate_ref,
        )),
        // Group mana-value aggregate parsers to reduce alt arity
        alt((
            parse_linked_exile_mana_value_ref,
            parse_greatest_commander_mana_value_ref,
            parse_commander_mana_value_ref,
            parse_possessive_commander_mana_value_ref,
        )),
        // CR 110.4: "permanent type[s] among cards in <zone>" is a distinct head
        // (it lowers to `ObjectCountDistinct`, not `DistinctCardTypes`) and must
        // precede the card-type head so its leading token is not mis-committed.
        parse_distinct_permanent_types_in_zone,
        // CR 205.2a: one population grammar for every "card type[s] among …"
        // reading. Nested with the distinct-by-quality head to keep the outer
        // `alt` within nom's tuple arity (nom 8.0 max: 21 items).
        alt((
            parse_distinct_card_types_among,
            parse_shared_card_types_with,
            // CR 201.2 + CR 603.4: "different <power|mana value> among <type>"
            // distinct-by-quality count (nested here to stay within nom's
            // tuple arity).
            parse_distinct_quality_among_objects,
        )),
        // CR 406.6: "cards exiled with ~" — must precede `parse_cards_in_zone_ref`
        // so "cards exiled with …" wins over the generic "cards in …" zone phrase.
        parse_cards_exiled_with_source,
        parse_life_total_ref,
        // CR 700.8: party-size phrasings — must precede `parse_speed_ref`
        // and zone counts so the leading "your " possessive routes to the
        // dedicated party combinator instead of a generic zone fallback.
        parse_party_size_ref,
        parse_speed_ref,
        // CR 121.1: bare "card(s) [you('ve) / your opponents have] drawn this
        // turn" (no "the number of" prefix) — reached from the for-each cost-mod
        // path (Heliod, the Warped Eclipse) and other bare-quantity contexts.
        // Nested with `parse_cards_in_zone_ref` to keep the outer `alt` within
        // nom's tuple arity. The draws arm must precede the zone arm: the zone
        // arm requires a " in " tag after the card word and so cannot consume
        // "cards your opponents have …", while the draws arm only fires on the
        // exact complete phrase (no greedy prefix consumption).
        alt((
            parse_number_of_cards_drawn_this_turn,
            parse_number_of_cards_discarded_this_turn,
            parse_number_of_cards_that_player_discarded,
            parse_cards_in_zone_ref,
        )),
        // CR 208.3 / CR 306.5c: source-scoped power / toughness / loyalty
        // self-possessives ("~'s power", "~'s loyalty"), nested with the
        // Equipment/Aura attached-creature possessives ("equipped creature's
        // power", "enchanted creature's power") to stay within nom's
        // top-level `alt` arity (nom 8.0 max: 21 items).
        alt((
            parse_self_characteristic_ref,
            parse_attached_creature_pt_ref,
        )),
        parse_damage_dealt_this_turn_ref,
        parse_life_lost_ref,
        parse_life_gained_ref,
        parse_starting_life_ref,
        parse_object_mana_value_ref,
        // CR 608.2k + CR 400.7j + CR 202.3: previously-referenced object's
        // mana value — must precede `parse_event_context_refs` so the
        // cost/effect referent resolver wins over the generic event-source
        // resolver for sacrificed/exiled/milled possessives (Food Chain, Burnt
        // Offering, Metamorphosis, Heed the Mists). The two cost-paid-object
        // front-forms (possessive "the sacrificed permanent's mana value" and
        // prepositional "the mana value of the sacrificed permanent" —
        // Morbid Curiosity) are nested to keep the outer `alt` within nom 8.0's
        // 21-item tuple arity; both resolve the same `ObjectScope::CostPaidObject`.
        // The chosen/revealed prepositional power/toughness form (the beheld
        // cost-paid object — Close Encounter, Monstrous Emergence) shares the
        // same `ObjectScope::CostPaidObject` referent, so it joins this nest.
        alt((
            parse_cost_paid_object_ref,
            parse_cost_paid_object_prepositional_ref,
            parse_cost_paid_object_chosen_revealed_ref,
            // CR 608.2k + CR 202.3: "that Equipment's mana value" (Captain
            // America's Throw) — demonstrative back-reference to the paid attachment.
            parse_cost_paid_object_demonstrative_ref,
        )),
        parse_event_context_refs,
    ))
    .or(alt((
        parse_target_power_ref,
        parse_target_life_ref,
        parse_basic_land_type_count,
        // Bare suffix form — reachable when a parent combinator has already
        // consumed "there are N " (see `parse_there_are_conditions`). Anaphoric
        // "they control" binds to a target player here (not a for-each scope).
        |i| {
            parse_basic_land_types_among_lands_controlled_by_ref(
                i,
                &PlayerAntecedents::basic_land_type_count(),
            )
        },
        parse_devotion_ref,
        parse_chroma_devotion_ref,
        parse_graveyard_chroma_ref,
        // Bare suffix form — reachable after a parent consumed 'there are N '.
        // CR 608.2c: this context-free registration has no antecedent for an
        // anaphoric 'they control', so it supplies none and the census
        // declines it rather than inventing a player; only a context-aware
        // caller (`parse_quantity_ref_with_context`) can bind one.
        |i| parse_counters_on_population(i, None),
        // CR 105.1 + CR 105.2: bare "colors among <filter>" — reached after a
        // parent has consumed "there are N " (Puca's Eye: "there are five colors
        // among permanents you control"). The tail combinator (`tag("colors
        // among ") + parse_type_phrase_folding`) is shared with the "the number of
        // colors among ..." path; registering it here makes it reachable in the
        // bare-suffix context too.
        parse_distinct_colors_among_tail,
        // CR 202.3: bare "mana value[s] among <filter>" — reached
        // after a parent has consumed "there are N [or more] " (Aven
        // Heartstabber and the SNC graveyard-mana-value-diversity class:
        // "there are five or more mana values among cards in your
        // graveyard"). Mana-value sibling of `parse_distinct_colors_among_tail`
        // immediately above.
        parse_bare_mana_values_among_tail,
        // CR 122.1: bare "different kind[s] of counters {on|among} <filter>" —
        // reached after a parent has consumed "there are N [or more] " (Hundred-
        // Battle Veteran: "as long as there are three or more different kinds of
        // counters among creatures you control, ~ gets +2/+4"). CR 122.1 makes
        // same-named counters interchangeable, which is the basis for
        // de-duplicating counter *kinds* across the population before comparing
        // against the threshold. Counter-side counterpart to
        // `parse_distinct_colors_among_tail` immediately above: the tail
        // combinator (`tag("different kind") + tag(" of counter") + "on"/"among"
        // + parse_type_phrase_folding`) is shared with the "the number of different kinds
        // of counters among ..." path (`parse_number_of_inner`, used by Perrie,
        // the Pulverizer); registering it here makes it reachable in the
        // bare-suffix context too, so `parse_there_are_conditions` can build a
        // `StaticCondition::QuantityComparison` instead of falling back to
        // `StaticCondition::Unrecognized` (which `game/layers.rs` evaluates as
        // unconditionally true — CR 611.3a requires the continuous effect to be
        // re-evaluated live against the actual counter census, not locked in).
        parse_distinct_counter_kinds_among_tail,
        // CR 402.1: "the player with the {most|fewest} cards in hand" — the
        // cross-player hand-size extremum, the hand-zone peer of the life
        // extremum. Distinctive "the player with the " prefix; no ordering
        // hazard with sibling arms.
        parse_player_with_extremum_cards_in_hand,
        // Bare "<type> on the battlefield" object count.
        // Placed LAST (lowest priority) so every specific arm — notably
        // `parse_greatest_commander_mana_value_ref` for "the greatest mana value
        // of a commander you own on the battlefield" — wins first; this fallback
        // only claims a bare type phrase nothing else recognized (Blasphemous
        // Edict's "creatures on the battlefield").
        parse_type_count_on_battlefield,
    )))
    .parse(input)
}

/// "<type> on the battlefield" → count of matching objects on the battlefield.
/// The GE / "N or more" sibling of `parse_no_on_battlefield`
/// (`oracle_nom/condition.rs`, which emits the `== 0` form); reached after a
/// parent combinator (`parse_there_are_conditions`) has consumed the "there are
/// N or more " quantifier, leaving the bare noun phrase (Blasphemous Edict's
/// "creatures on the battlefield").
///
/// The phrase must be fully consumed here. Context-specific callers that own a
/// clause boundary (such as cast-and-condition trigger parsing) split it before
/// using this shared grammar. The competing zone-disjunction form remains
/// rejected so its dedicated commander-mana-value arm can claim it.
fn parse_type_count_on_battlefield(input: &str) -> OracleResult<'_, QuantityRef> {
    parse_type_count_on_battlefield_with_boundary(input, BattlefieldCountBoundary::CompletePhrase)
}

/// The same count grammar when the enclosing caller owns a comma-delimited
/// clause boundary. Keep this separate from `parse_quantity_ref`: generic
/// condition extraction must not consume an effect tail as a quantity suffix.
pub(crate) fn parse_type_count_on_battlefield_clause(input: &str) -> OracleResult<'_, QuantityRef> {
    parse_type_count_on_battlefield_with_boundary(input, BattlefieldCountBoundary::Clause)
}

enum BattlefieldCountBoundary {
    CompletePhrase,
    Clause,
}

fn parse_type_count_on_battlefield_with_boundary(
    input: &str,
    boundary: BattlefieldCountBoundary,
) -> OracleResult<'_, QuantityRef> {
    let (after_anchor, _) = take_until(" on the battlefield").parse(input)?;
    let (rest, _) = tag(" on the battlefield").parse(after_anchor)?;
    let (type_text, needs_battlefield_presence) = match boundary {
        BattlefieldCountBoundary::CompletePhrase => {
            if !rest.trim().is_empty() {
                return Err(oracle_err(input));
            }
            (input, false)
        }
        BattlefieldCountBoundary::Clause => {
            let (rest, _) = peek(alt((eof, tag(",")))).parse(rest)?;
            if rest.is_empty() {
                (input, false)
            } else {
                (&input[..input.len() - after_anchor.len()], true)
            }
        }
    };
    let (filter, type_rest) = parse_type_phrase_folding(type_text);
    if matches!(filter, TargetFilter::Any) || !type_rest.trim().is_empty() {
        return Err(oracle_err(input));
    }
    let filter = if needs_battlefield_presence {
        super::condition::inject_battlefield_presence(filter)
    } else {
        filter
    };
    Ok((rest, QuantityRef::ObjectCount { filter }))
}

/// CR 109.3 + CR 205.3m: Parse "the greatest/fewest/total number of
/// <type-phrase> that have/share [a] <quality> in common" into a grouped
/// object-count quantity.
///
/// The "in common" wrapper is not a target predicate: it asks for the size of
/// quality buckets within the already-matched population. Keep it separate from
/// `FilterProp::SharesQuality`, which validates a chosen group against a
/// reference object/set.
fn parse_object_count_by_shared_quality(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, _) = tag("the ").parse(input)?;
    let (rest, aggregate) = alt((
        value(AggregateFunction::Max, tag("greatest")),
        value(AggregateFunction::Min, tag("fewest")),
        value(AggregateFunction::Sum, tag("total")),
    ))
    .parse(rest)?;
    let (rest, _) = tag(" number of ").parse(rest)?;
    let (rest, type_text) = take_until(" that ").parse(rest)?;
    let (rest, _) = tag(" that ").parse(rest)?;
    let (rest, _) = alt((tag("have "), tag("has "), tag("share "), tag("shares "))).parse(rest)?;
    let (rest, _) = opt(alt((tag("a "), tag("at least one ")))).parse(rest)?;
    let (rest, quality) = parse_shared_quality(rest)?;
    let (rest, _) = tag(" in common").parse(rest)?;

    let (filter, type_remainder) = parse_type_phrase_folding(type_text.trim());
    if !type_remainder.trim().is_empty()
        || matches!(filter, TargetFilter::Any)
        || !quantity_filter_has_meaningful_content(&filter)
    {
        return Err(nom::Err::Error(nom::error::Error::new(
            input,
            nom::error::ErrorKind::Fail,
        )));
    }

    Ok((
        rest,
        QuantityRef::ObjectCountBySharedQuality {
            filter,
            quality,
            aggregate,
        },
    ))
}

/// CR 607.2a: Parse linked-exile mana-value phrases into the shared aggregate
/// building block. `ControllerRef::You` is intentional here: player-scope
/// resolution rebinds the acting controller per owner, so the aggregate reads
/// "cards exiled with source owned by the iterating player" without a
/// Skyclave-specific quantity variant.
fn parse_linked_exile_mana_value_ref(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, _) = alt((
        tag("the mana value of the exiled card"),
        tag("the converted mana cost of the exiled card"),
        tag("the exiled card's mana value"),
        tag("the exiled card's converted mana cost"),
    ))
    .parse(input)?;
    // CR 702.167c: "...the exiled card used to craft it." — the craft-material
    // qualifier is the same linked-exile set, so consume the optional suffix and
    // emit the same aggregate (Jadeheart Attendant).
    let (rest, _) = opt(parse_craft_materials_suffix).parse(rest)?;
    Ok((
        rest,
        QuantityRef::PropertyAggregate(
            crate::types::ability::PropertyAggregate::new(
                AggregateFunction::Sum,
                ObjectProperty::ManaValue,
                crate::types::ability::CardTypeSetSource::Objects {
                    filter: linked_exile_owned_filter(),
                },
            )
            .expect("statically valid property aggregate"),
        ),
    ))
}

/// CR 702.167c: The `And { [ExiledBySource, Owned { You }] }` filter shared by
/// every craft-material / linked-exile reference. `ExiledBySource` resolves the
/// source's linked-exile pool (which includes `ExileLinkKind::CraftMaterial`);
/// `Owned { You }` rebinds per owner under player-scope iteration, matching the
/// existing Skyclave linked-exile precedent (`parse_linked_exile_mana_value_ref`).
/// Also the cast target of "the exiled card's owner may cast that card" (Spell
/// Queller), rebound in `oracle_effect::rewrite_player_scope_refs`.
pub(crate) fn linked_exile_owned_filter() -> TargetFilter {
    TargetFilter::And {
        filters: vec![
            TargetFilter::ExiledBySource,
            TargetFilter::Typed(TypedFilter::default().properties(vec![FilterProp::Owned {
                controller: ControllerRef::You,
            }])),
        ],
    }
}

/// CR 702.167c: Consume the craft-material qualifier "used to craft <self>",
/// where `<self>` is the source self-anaphor (`it` / `~` / `this creature` /
/// `this permanent` / `this artifact` / …). "An ability of a permanent may refer
/// to the exiled cards used to craft it." This is a pure suffix combinator —
/// callers decide which linked-exile ref to emit; it only confirms the qualifier
/// is present and returns the remainder.
fn parse_craft_materials_suffix(input: &str) -> OracleResult<'_, ()> {
    let (rest, _) = tag(" used to craft ").parse(input)?;
    let (rest, _) = parse_source_self_anaphor(rest)?;
    Ok((rest, ()))
}

/// CR 109.5: The source self-anaphor used by craft / linked-exile references:
/// `it`, `~`, or `this <noun>` (creature / permanent / artifact / card). Mirrors
/// the anaphor `alt` already used by `parse_cards_exiled_with_source`, factored
/// out so the craft-suffix and the craft noun-phrase combinator share it.
fn parse_source_self_anaphor(input: &str) -> OracleResult<'_, ()> {
    value(
        (),
        alt((
            tag("~"),
            tag("it"),
            preceded(
                tag("this "),
                take_while1(|c: char| c.is_ascii_alphabetic() || c == '-'),
            ),
        )),
    )
    .parse(input)
}

/// CR 702.167c: Parse the craft-material reference noun phrase
/// "the exiled card[s] used to craft <self>" into the shared linked-exile
/// filter. Single building block reused by the aggregate-property,
/// distinct-colors, and for-each-color (mana) paths so "total power of …",
/// "number of colors among …", and "for each color among …" all resolve over
/// the same `ExileLinkKind::CraftMaterial` pool without per-card phrase tables.
pub(crate) fn parse_craft_materials_filter(input: &str) -> OracleResult<'_, TargetFilter> {
    let (rest, _) = tag("the exiled card").parse(input)?;
    let (rest, _) = opt(tag("s")).parse(rest)?;
    let (rest, _) = parse_craft_materials_suffix(rest)?;
    Ok((rest, linked_exile_owned_filter()))
}

/// CR 202.3: Parse "mana value" or "converted mana cost" phrase.
fn parse_mana_value_phrase(input: &str) -> OracleResult<'_, ObjectProperty> {
    let (rest, _) = alt((tag("mana value"), tag("converted mana cost"))).parse(input)?;
    Ok((rest, ObjectProperty::ManaValue))
}

/// CR 108.3: Parse ownership phrase - handles "you own" and per-player "they own".
/// CR 109.5: "they own" in each-player contexts binds to ScopedPlayer (the iterating player),
/// not Opponent. This ensures "each player ... a commander they own" selects each player's own commander.
fn parse_commander_owner_phrase(input: &str) -> OracleResult<'_, ControllerRef> {
    alt((
        value(ControllerRef::You, tag("you own ")),
        value(ControllerRef::ScopedPlayer, tag("they own ")),
    ))
    .parse(input)
}

/// CR 903.3d: Parse zone disjunction - "on the battlefield or in the command zone".
fn parse_commander_zone_disjunction(input: &str) -> OracleResult<'_, TargetFilter> {
    let (rest, _) = tag("on the battlefield or in the command zone").parse(input)?;

    // Build zone disjunction filter using InAnyZone for efficiency
    Ok((
        rest,
        TargetFilter::Typed(TypedFilter {
            controller: None,
            type_filters: vec![],
            properties: vec![
                FilterProp::IsCommander,
                FilterProp::InAnyZone {
                    zones: vec![Zone::Battlefield, Zone::Command],
                },
            ],
        }),
    ))
}

/// CR 903.3e: A characteristic read of "your commander" finds that player's
/// commander in every zone, including their library and hand, so an aggregate
/// over your commanders names every zone.
///
/// The read does the widening, not the phrase: the shared type-phrase grammar
/// leaves "your commanders" unzoned because it also names a trigger subject
/// ("your commander enters or attacks"). Only the population that "your
/// commanders" and "commanders you own" parse to is widened: a typed filter with
/// no controller, no type filters, and exactly the properties
/// `FilterProp::Owned { controller: ControllerRef::You }` and
/// `FilterProp::IsCommander`, in either order. That is the population of
/// Tangleweave Armor and Cactus Preserve ("where X is the greatest mana value
/// among your commanders"). Every other filter stays as written, among them a
/// controller clause (CR 903.3d: controlling a commander means a permanent on the
/// battlefield), a named zone (CR 903.3d: a commander in a specific zone), a
/// tapped or untapped requirement (CR 110.5d: cards not on the battlefield are
/// neither tapped nor untapped) and any type filter.
fn your_commanders_in_every_zone(filter: TargetFilter) -> TargetFilter {
    match filter {
        TargetFilter::Typed(mut typed)
            if typed.controller.is_none()
                && typed.type_filters.is_empty()
                && matches!(
                    typed.properties.as_slice(),
                    [
                        FilterProp::Owned {
                            controller: ControllerRef::You
                        },
                        FilterProp::IsCommander
                    ] | [
                        FilterProp::IsCommander,
                        FilterProp::Owned {
                            controller: ControllerRef::You
                        }
                    ]
                ) =>
        {
            typed.properties.push(FilterProp::InAnyZone {
                zones: Zone::ALL.to_vec(),
            });
            TargetFilter::Typed(typed)
        }
        other => other,
    }
}

/// Parse "the greatest mana value of a commander you own on the battlefield or in the command zone".
///
/// CR 202.3: Superlative "greatest" requires aggregate-max.
/// CR 903.3d: Commander references by zone.
///
/// Used for flashback costs with "where X is the greatest mana value of a commander you own
/// on the battlefield or in the command zone".
///
/// Maps to `QuantityRef::PropertyAggregate` with Max function to handle partner commanders.
fn parse_greatest_commander_mana_value_ref(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, _) = tag("the greatest ").parse(input)?;
    let (rest, property) = parse_mana_value_phrase(rest)?;
    let (rest, _) = tag(" of a commander ").parse(rest)?;
    let (rest, owner) = parse_commander_owner_phrase(rest)?;
    let (rest, mut zone_filter) = parse_commander_zone_disjunction(rest)?;

    // Add ownership to the zone filter
    if let TargetFilter::Typed(ref mut tf) = zone_filter {
        tf.properties.push(FilterProp::Owned {
            controller: owner.clone(),
        });
    }

    Ok((
        rest,
        QuantityRef::PropertyAggregate(
            PropertyAggregate::new(
                AggregateFunction::Max,
                property,
                CardTypeSetSource::Objects {
                    filter: zone_filter,
                },
            )
            .expect("object populations support every aggregate property"),
        ),
    ))
}

/// CR 903.3d / CR 903.3e: read the zones a commander population names off
/// its `InAnyZone` prop. Total by construction at both call sites (the zone
/// disjunction builds `InAnyZone` unconditionally; the possessive widener
/// echoes the exact documented shape) — a missing prop is a logic bug, so the
/// production fails closed with a named message, never a silent default.
fn commander_population_zones(filter: &TargetFilter) -> Vec<Zone> {
    let TargetFilter::Typed(typed) = filter else {
        panic!("commander population must be a typed filter");
    };
    typed
        .properties
        .iter()
        .find_map(|prop| match prop {
            FilterProp::InAnyZone { zones } => Some(zones.clone()),
            _ => None,
        })
        .expect("commander population must carry its InAnyZone zones")
}

/// Parse "the mana value of a commander you own on the battlefield or in the command zone".
///
/// CR 202.3: Mana value query without superlative.
/// CR 903.3d: Commander references by zone.
///
/// Used for flashback costs with "where X is the mana value of a commander you own
/// on the battlefield or in the command zone" (Stinging Study).
///
/// Maps to `QuantityRef::CommanderManaValue` to select the first matching commander's mana value.
/// The zone disjunction's zones are recorded on the variant, preserving the
/// explicit battlefield-or-command limit.
fn parse_commander_mana_value_ref(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, _) = tag("the ").parse(input)?;
    let (rest, _) = parse_mana_value_phrase(rest)?;
    let (rest, _) = tag(" of a commander ").parse(rest)?;
    let (rest, owner) = parse_commander_owner_phrase(rest)?;
    let (rest, zone_filter) = parse_commander_zone_disjunction(rest)?;
    let zones = commander_population_zones(&zone_filter);

    Ok((rest, QuantityRef::CommanderManaValue { owner, zones }))
}

/// Parse "your commander's mana value" (You Will Know True Suffering).
///
/// CR 202.3: Mana value query without superlative.
/// CR 903.3e: possessive commander reads find the commander in every zone.
///
/// The possessive twin of `parse_commander_mana_value_ref` ("the mana value
/// of a commander you own ..."): no zone disjunction is stated, so the
/// population is widened through `your_commanders_in_every_zone` and its
/// zones recorded explicitly. The singular possessive names the controller's
/// commander, so the owner is `You` unconditionally — the only corpus member
/// is the scheme above.
fn parse_possessive_commander_mana_value_ref(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, _) = tag("your commander's ").parse(input)?;
    let (rest, _) = parse_mana_value_phrase(rest)?;

    let population = TargetFilter::Typed(TypedFilter {
        controller: None,
        type_filters: vec![],
        properties: vec![
            FilterProp::Owned {
                controller: ControllerRef::You,
            },
            FilterProp::IsCommander,
        ],
    });
    let widened = your_commanders_in_every_zone(population);
    let zones = commander_population_zones(&widened);

    Ok((
        rest,
        QuantityRef::CommanderManaValue {
            owner: ControllerRef::You,
            zones,
        },
    ))
}

/// CR 122.1 + CR 109.2 + CR 109.5: the counters of the named kind (every kind
/// when untyped) summed over each object the population names.
///
/// "[kind] counter[s] {on|among} <population>" → `QuantityRef::CountersOnObjects`:
///
/// * untyped — "thirty or more counters among artifacts and creatures you
///   control" (Lux Artillery), "the number of counters on permanents you
///   control" (Hydra Trainer). `counter_type: None` sums every kind.
/// * typed — "for each +1/+1 counter on creatures you control" (Deepwood
///   Denizen), "for each loyalty counter on planeswalkers you control"
///   (Bioessence Hydra), "lore counter among Sagas you control" (Chong and
///   Lily). `counter_type: Some(kind)` narrows the sum to that kind.
///
/// `they_controller` is the referent of an anaphoric "they control" /
/// "that player controls": `Some` when the caller's grammar supplies one (the
/// for-each iterating player, a bare-suffix target player), `None` when it
/// does not — then an anaphoric controller has no referent and the phrase is
/// declined so the context-aware caller can bind it.
pub(crate) fn parse_counters_on_population(
    input: &str,
    they_controller: Option<ControllerRef>,
) -> OracleResult<'_, QuantityRef> {
    let mut ctx = ParseContext {
        relative_player_scope: they_controller,
        ..Default::default()
    };
    parse_counters_on_population_with_ctx(input, &mut ctx)
}

/// CR 122.1 + CR 109.5: [`parse_counters_on_population`] reading its
/// population under the caller's own parse context, whose
/// `relative_player_scope` is the referent of an anaphoric controller (`None`
/// declines one).
pub(crate) fn parse_counters_on_population_with_ctx<'a>(
    input: &'a str,
    ctx: &mut ParseContext,
) -> OracleResult<'a, QuantityRef> {
    let (rest, counter_type) = parse_counter_kind_word(input)?;
    let (population, _) = alt((tag(" on "), tag(" among "))).parse(rest)?;
    // Determiner-led phrases are not populations: single objects ("target",
    // "that", "the", "this", "a") belong to the object-scope arms, and
    // quantifier forms ("each", "any", "another") have no census reading, so
    // they fail closed.
    not(alt((
        tag("target "),
        tag("that "),
        tag("the "),
        tag("this "),
        tag("each "),
        tag("a "),
        tag("an "),
        tag("another "),
        tag("any "),
    )))
    .parse(population)?;
    // Grandfathered structural punctuation cleanup (not dispatch), as in
    // `parse_objects_source`.
    let type_text = population.trim_end_matches('.').trim_end_matches(',');
    let (filter, remainder) = parse_type_phrase_folding_with_ctx(type_text, ctx);
    objects_population_guards(population, &filter)?;
    // CR 122.1: a counter census is read only over a controller- or
    // zone-anchored population. A bare type word or an object-relative phrase
    // ('creatures', 'enchanted creature') is a parser-scope decision: no
    // printed census uses one, so it is declined (fails closed) until a card does.
    // Players ('players and permanents') never reach here — the type-phrase
    // reader has no player reading, so the content guard refuses first.
    if !filter_is_population_anchored(&filter) {
        return Err(oracle_err(population));
    }
    let rest = population_consumed_rest(population, type_text, remainder)?;
    // CR 608.2i: a past-tense controller phrase ("creatures you controlled")
    // looks back at a previous game state, but `CountersOnObjects` counts the
    // objects that match now. The census has no historical reading, so it
    // declines the population rather than drop the tense.
    if consumed_population_names_past_control(type_text, remainder) {
        return Err(oracle_err(population));
    }
    // CR 109.5: with no player context an anaphoric controller has no
    // referent; the context-aware caller binds it.
    if ctx.relative_player_scope.is_none() && population_reads_relative_player(type_text, ctx) {
        return Err(oracle_err(population));
    }
    Ok((
        rest,
        QuantityRef::CountersOnObjects {
            counter_type,
            filter,
        },
    ))
}

/// CR 608.2i: whether the consumed part of a census population (`type_text`
/// up to the type reader's `remainder`) carries a past-tense controller phrase
/// ("you controlled", "they controlled", "an opponent controlled"). The shared
/// controller grammar (`parse_controller_phrase`) is the single authority for
/// the phrase and its tense; the word-boundary scanner finds it anywhere in the
/// population, and a phrase that starts in the unconsumed remainder is not part
/// of the census.
fn consumed_population_names_past_control(type_text: &str, remainder: &str) -> bool {
    scan_at_word_boundaries(type_text, |i: &str| {
        if i.len() <= remainder.len() {
            return Err(oracle_err(i));
        }
        value(
            (),
            verify(parse_controller_phrase, |phrase| {
                phrase.tense == ControllerTense::Past
            }),
        )
        .parse(i)
    })
    .is_some()
}

/// CR 109.5: whether a population's controller phrase is anaphoric — its
/// player is named elsewhere ("they control", "that player controls",
/// "controlled by that player"). The type-phrase reader is the single
/// authority for controller phrases, so the population is read under two
/// distinct relative players: an anaphoric phrase binds to each, any other
/// phrase reads the same under both.
fn population_reads_relative_player(type_text: &str, ctx: &ParseContext) -> bool {
    // The whole reading (filter and remainder) is compared, so a phrase whose
    // consumption differs under the two players is relative as well.
    let read_under = |player: ControllerRef| {
        let mut probe = ctx.clone();
        probe.relative_player_scope = Some(player);
        parse_type_phrase_folding_with_ctx(type_text, &mut probe)
    };
    read_under(ControllerRef::DefendingPlayer {
        reading: AttackRelationReading::Current,
    }) != read_under(ControllerRef::TargetPlayer)
}

/// CR 122.1: Parse "[kind] counters on [object]" after "the number of".
/// Used for patterns like "equal to the number of charge counters on it".
/// Maps to `QuantityRef::CountersOn` with the appropriate scope and counter type.
fn parse_number_of_counters_on_object(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, counter_type) = parse_counter_type_typed(input)?;
    let (rest, _) = tag(" counters on ").parse(rest)?;
    let (rest, scope) = parse_counter_object_scope(rest)?;
    Ok((
        rest,
        QuantityRef::CountersOn {
            scope,
            counter_type: Some(counter_type),
        },
    ))
}

/// CR 603.10a + CR 122.2: Parse the past-tense event-subject counter count
/// after "the number of". Unlike "counters on it", "counters it had" names
/// the creature that just left, so it resolves through the trigger event's
/// departure snapshot rather than the ability source.
///
/// The untyped arm intentionally comes first: the open generic counter parser
/// otherwise accepts `counters` as a counter type and commits before the
/// past-tense grammar can recognize it.
fn parse_number_of_counters_it_had(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, counter_type) = alt((
        value(None, tag("counters it had")),
        map(
            terminated(parse_counter_type_typed, tag(" counters it had")),
            Some,
        ),
    ))
    .parse(input)?;
    let (rest, _) = opt(tag(" on it")).parse(rest)?;
    Ok((
        rest,
        QuantityRef::CountersOn {
            scope: ObjectScope::EventSource,
            counter_type,
        },
    ))
}

/// Parse the object scope for counter references: the granter placeholder, "it",
/// "that creature", "that permanent", etc.
///
/// CR 122.1 + CR 608.2k: A creature's ability that counts "+1/+1 counters on
/// him" / "on her" / "on them" refers to that same source object's counters
/// (Red Hulk's Enrage reflex). The gendered/plural objective pronouns are
/// interchangeable with the neuter "it" for the source — same rationale as
/// `parse_self_possessive`. The it/them/him/her set is routed through the
/// single-authority `parse_object_recipient_pronoun` combinator (composed with
/// the self-reference token `~`) so it cannot drift from the other sites.
fn parse_counter_object_scope(input: &str) -> OracleResult<'_, ObjectScope> {
    alt((
        // CR 201.5a: a granted body's by-name counter read names the granting object.
        value(
            ObjectScope::GrantingObject,
            super::target::parse_granting_object_ref,
        ),
        value(
            ObjectScope::Source,
            alt((tag("~"), super::primitives::parse_object_recipient_pronoun)),
        ),
        value(ObjectScope::Target, tag("that creature")),
        value(ObjectScope::Target, tag("that permanent")),
        value(ObjectScope::Target, tag("that artifact")),
        value(ObjectScope::Target, tag("that enchantment")),
        value(ObjectScope::Target, tag("that land")),
        value(ObjectScope::Target, tag("that planeswalker")),
    ))
    .parse(input)
}

/// Parse "the number of [type] you control" → ObjectCount.
fn parse_the_number_of(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, _) = alt((tag("the total number of "), tag("the number of "))).parse(input)?;
    parse_number_of_inner(rest)
}

/// The maximizing extremum adjective. Oracle text prints several
/// interchangeable superlatives for the same `AggregateFunction::Max`
/// ("greatest power", "highest mana value"); they are one axis, not one phrase
/// each. Verdant Rejuvenation prints "highest".
pub(crate) fn parse_max_extremum_adjective(input: &str) -> OracleResult<'_, ()> {
    value((), alt((tag("greatest"), tag("highest"), tag("largest")))).parse(input)
}

/// CR 208.1 + CR 202.3: The aggregable object properties. Shared by every
/// aggregate form so the property axis is declared once.
pub(crate) fn parse_aggregate_property(input: &str) -> OracleResult<'_, ObjectProperty> {
    alt((
        value(ObjectProperty::Power, tag("power")),
        value(ObjectProperty::Toughness, tag("toughness")),
        parse_mana_value_phrase,
    ))
    .parse(input)
}

/// CR 608.2c: The nouns a chain-set anaphor can name. Plurals precede their
/// singulars — otherwise `tag("card")` would match the prefix of "cards" and
/// strand a trailing "s".
fn parse_tracked_set_noun(input: &str) -> OracleResult<'_, ()> {
    value(
        (),
        alt((
            tag("cards"),
            tag("card"),
            tag("permanents"),
            tag("permanent"),
            tag("creatures"),
            tag("creature"),
        )),
    )
    .parse(input)
}

/// CR 608.2c: The participles that name the action which PUBLISHED the chain
/// tracked set.
///
/// This list is deliberately restricted to the causes the engine actually
/// stamps (`ThisWayCause::{Exiled, Discarded, Sacrificed, Milled}`, stamped via
/// `publish_tracked_set_with_causes`). "goaded" is **excluded on purpose**:
/// `game/effects/goad.rs` publishes no tracked set, so binding "creatures
/// goaded this way" (Havoc Eater) would aggregate over a stale or empty set and
/// silently resolve to 0 — a well-typed lie. It stays an honest red until goad
/// publishes its set.
fn parse_this_way_participle(input: &str) -> OracleResult<'_, ()> {
    value(
        (),
        alt((
            tag("exiled"),
            tag("discarded"),
            tag("sacrificed"),
            tag("milled"),
        )),
    )
    .parse(input)
}

/// CR 608.2c + CR 701.21a: the AGENT an anaphor may interpose between the
/// noun and the participle — "the creature *you* sacrificed this way" (Danse
/// Macabre). One axis, one `alt()`; the value is the existing `ControllerRef`
/// leaf, never a bool and never a new enum. `you` is the ability controller;
/// `they` is the scoped player (Grand Ossuary — the same leaf Oversimplify
/// already exports for the same semantics). No leaf is added without a
/// measured corpus fragment at an aggregate head.
fn parse_this_way_agent(input: &str) -> OracleResult<'_, ControllerRef> {
    alt((
        value(ControllerRef::You, tag("you ")),
        value(ControllerRef::ScopedPlayer, tag("they ")),
    ))
    .parse(input)
}

/// CR 608.2c: The EXPLICIT chain-set anaphor — `[the ]<noun> [agent
/// ]<participle> this way`. The trailing "this way" is what makes it
/// unambiguous: it names the set published by an effect in THIS resolution, so
/// it cannot be confused with the linked-exile pool ("the exiled card" = exiled
/// with the source, persistently) or the cost-paid referent ("the sacrificed
/// permanent" = a cost). That is why this — and not the bare pre-nominal
/// form — is the shape allowed to stand alone as a referent after "the
/// <property> of ".
///
/// Yields the member restriction the agent names, or `None` when no agent is
/// interposed. The noun deliberately contributes nothing: the population's
/// type content is already carried by the publisher and by `caused_by`.
fn parse_this_way_anaphor(input: &str) -> OracleResult<'_, Option<TargetFilter>> {
    let (rest, (_, _, _, agent, _, _)) = (
        opt(tag("the ")),
        parse_tracked_set_noun,
        tag(" "),
        opt(parse_this_way_agent),
        parse_this_way_participle,
        tag(" this way"),
    )
        .parse(input)?;
    Ok((
        rest,
        agent.map(|controller| TargetFilter::Typed(TypedFilter::card().controller(controller))),
    ))
}

/// CR 608.2c: The anaphor that names the chain tracked set published by the
/// immediately-preceding effect in the same ability ("those exiled cards", "the
/// cards discarded this way", "the creatures sacrificed this way").
///
/// Single authority for chain-set anaphora, composed on two independent axes
/// (noun x participle) rather than enumerated as a phrase table. Two
/// grammatical shapes carry the same meaning:
///
/// - post-nominal participle: `[the ]<noun> <participle> this way`
/// - pre-nominal adjective:   `{those|the} exiled <noun>`
///
/// The pre-nominal shape stays exile-only, exactly as before, and is reachable
/// ONLY behind an aggregate prefix ("the total power of …"), where it is
/// unambiguous. It must never be offered as a bare referent: outside that
/// context "the exiled card" is claimed by two OTHER referents — the
/// linked-exile pool (`parse_linked_exile_mana_value_ref` — "the mana value of
/// the exiled card") and the craft-material pool ("… the exiled card used to
/// craft it"). See [`parse_this_way_anaphor`] for the bare-referent form.
fn parse_tracked_set_anaphor(input: &str) -> OracleResult<'_, Option<TargetFilter>> {
    alt((
        // Pre-nominal: "those exiled cards" / "the exiled cards". Unchanged;
        // no agent position exists in this shape, so it yields no restriction.
        value(
            None,
            (
                alt((tag("those "), tag("the "))),
                tag("exiled "),
                parse_tracked_set_noun,
            ),
        ),
        parse_this_way_anaphor,
    ))
    .parse(input)
}

/// CR 608.2c: Parse the surface-only card-set anaphor "those cards".
///
/// Shared by contextual quantity consumers and effect-chain assembly so the
/// surface grammar and antecedent decision cannot drift. The context-free
/// quantity leaf deliberately does not assign this ambiguous anaphor a source.
pub(crate) fn parse_bare_card_set_anaphor(input: &str) -> OracleResult<'_, ()> {
    let (rest, _) = tag("those cards").parse(input)?;
    match rest.chars().next() {
        Some(c) if c.is_ascii_alphanumeric() || c == '\'' => Err(nom::Err::Error(
            nom::error::Error::new(input, nom::error::ErrorKind::Fail),
        )),
        _ => Ok((rest, ())),
    }
}

/// CR 608.2c: the demonstrative population a leading "for each of those
/// <noun>" / "for each of them" names — the set an earlier instruction
/// published. The noun restates that population; it is not a fresh filter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PopulationAnaphor {
    /// "of them" — the bare plural pronoun.
    Pronoun,
    /// "of those <noun>" / "of these <noun>" — a type word restating the
    /// population ("permanents", "cards", "creatures", a subtype).
    Restated(TypeFilter),
    /// "of those tokens" / "of these tokens" — the object-status noun for a
    /// population of tokens (CR 111.1). "Token" is not a card type, so it is
    /// not a [`TypeFilter`] restatement.
    Tokens,
}

/// CR 608.2c: parse the demonstrative population of a leading for-each
/// clause — "of them", "of those permanents", "of these creatures". Callers
/// require it to consume the whole isolated clause, so a qualified population
/// ("of those cards that …", "of those opponents who …") or a noun that is
/// neither a type word nor "tokens" ("of those colors") declines.
pub(crate) fn parse_population_anaphor(input: &str) -> OracleResult<'_, PopulationAnaphor> {
    preceded(tag("of "), parse_population_referent).parse(input)
}

/// CR 608.2c: the demonstrative population itself — "them", "those
/// <noun>", "these <noun>" — without its leading preposition.
fn parse_population_referent(input: &str) -> OracleResult<'_, PopulationAnaphor> {
    alt((
        value(PopulationAnaphor::Pronoun, tag("them")),
        preceded(
            alt((tag("those "), tag("these "))),
            alt((
                // CR 111.1: "tokens" names the objects' token status, tried
                // before the type-word reading.
                value(PopulationAnaphor::Tokens, tag("tokens")),
                map(parse_type_filter_word, PopulationAnaphor::Restated),
            )),
        ),
    ))
    .parse(input)
}

/// CR 608.2c: an object-property aggregate over a demonstrative population —
/// "the total power of those creatures", "the greatest power among them" —
/// whose antecedent the caller has proven to be the chain-published set of
/// `population` objects. A noun naming another population ("those
/// artifacts") declines. Intentionally unavailable to the context-free
/// quantity entry points, which cannot tell what "those" names.
pub(crate) fn parse_restated_population_aggregate_ref<'a>(
    input: &'a str,
    population: &TypeFilter,
) -> OracleResult<'a, QuantityRef> {
    let (rest, (function, property)) = parse_object_property_aggregate_head(input)?;
    let (rest, anaphor) = parse_population_referent(rest)?;
    let restates = match &anaphor {
        PopulationAnaphor::Pronoun => true,
        PopulationAnaphor::Restated(type_filter) => type_filter == population,
        // CR 111.1 + CR 205.2a: "those tokens" identifies tokens, so it cannot
        // restate a `TypeFilter` population.
        PopulationAnaphor::Tokens => false,
    };
    if !restates {
        return Err(oracle_err(input));
    }
    let source = CardTypeSetSource::TrackedSet {
        set: TrackedAnaphorSource::ChainSet,
        caused_by: None,
        filter: None,
    };
    Ok((
        rest,
        QuantityRef::PropertyAggregate(
            PropertyAggregate::new(function, property, source)
                .expect("tracked populations support every aggregate property"),
        ),
    ))
}

fn parse_object_property_aggregate_head(
    input: &str,
) -> OracleResult<'_, (AggregateFunction, ObjectProperty)> {
    // The aggregate axis and the object-property axis are independent, so they
    // are composed rather than enumerated: three properties x N extremum
    // adjectives would otherwise be a permutation table.
    alt((
        // "the {greatest|highest|largest} <property> among "
        map(
            (
                tag("the "),
                parse_max_extremum_adjective,
                tag(" "),
                parse_aggregate_property,
                tag(" among "),
            ),
            |(_, (), _, property, _)| (AggregateFunction::Max, property),
        ),
        // "the total <property> of "
        map(
            (tag("the total "), parse_aggregate_property, tag(" of ")),
            |(_, property, _)| (AggregateFunction::Sum, property),
        ),
    ))
    .parse(input)
}

/// CR 202.3 + CR 601.2i: Parse a mana-value reduction over the controller's
/// per-turn spell-cast journal.
///
/// The aggregate head, current-cast exclusion, spell qualifier, and journal
/// owner are independent grammar axes. Keeping them composed here avoids
/// teaching the generic object-population parser that a past cast is a live
/// battlefield object. `OtherThanTriggerObject` is the typed marker consumed
/// by the cast-occurrence-aware journal evaluator; it does not compare names or
/// storage object ids.
fn parse_spell_history_property_aggregate_ref(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, (function, property)) = parse_object_property_aggregate_head(input)?;
    if property != ObjectProperty::ManaValue {
        return Err(oracle_err(input));
    }
    let (rest, excludes_current) =
        map(opt(tag("other ")), |prefix| prefix.is_some()).parse(rest)?;
    // This card-family grammar uses the printed perfect-tense form. The
    // shared journal parser intentionally accepts broader wording for older
    // cards, so constrain this entry point before delegating to it.
    peek(alt((
        tag::<_, _, OracleError<'_>>("spells you've cast this turn"),
        tag("instant and sorcery spells you've cast this turn"),
    )))
    .parse(rest)?;
    let (rest, source) = parse_turn_journal_source(rest)?;
    let source = match (source, excludes_current) {
        (
            CardTypeSetSource::TurnJournal {
                journal,
                scope,
                filter,
            },
            true,
        ) => {
            let marker = TargetFilter::Typed(
                TypedFilter::card().properties(vec![FilterProp::OtherThanTriggerObject]),
            );
            CardTypeSetSource::TurnJournal {
                journal,
                scope,
                filter: Some(match filter {
                    Some(filter) => TargetFilter::And {
                        filters: vec![filter, marker],
                    },
                    None => marker,
                }),
            }
        }
        (source, _) => source,
    };
    Ok((
        rest,
        QuantityRef::PropertyAggregate(
            PropertyAggregate::new(function, property, source)
                .expect("spell journals support mana-value aggregates"),
        ),
    ))
}

/// Parse an object-property aggregate whose exact surface referent is bare
/// "those cards", using a source proven by the caller's typed chain/trigger
/// context. This is intentionally unavailable to the context-free quantity
/// entry points.
pub(crate) fn parse_contextual_bare_card_aggregate_ref(
    input: &str,
    binding: crate::parser::oracle_ir::context::BareCardAggregateBinding,
) -> OracleResult<'_, QuantityRef> {
    let (rest, (function, property)) = parse_object_property_aggregate_head(input)?;
    let (rest, _) = parse_bare_card_set_anaphor(rest)?;
    // CR 608.2c + CR 115.1: a target-set binding emits the new population
    // axis — the ability's chosen targets — never a chain-set TrackedSet.
    let source = match binding {
        BareCardAggregateBinding::ChainSet(set) => CardTypeSetSource::TrackedSet {
            set,
            caused_by: None,
            filter: None,
        },
        BareCardAggregateBinding::AbilityTargets => {
            CardTypeSetSource::TargetedObjects { slot: None }
        }
    };
    Ok((
        rest,
        QuantityRef::PropertyAggregate(
            PropertyAggregate::new(function, property, source)
                .expect("tracked and targeted populations support every aggregate property"),
        ),
    ))
}

/// CR 208.1 + CR 202.3: Parse object-property aggregate quantities such as
/// "the greatest power among <filter>" and "the total mana value of <filter>".
/// The aggregate axis and object-property axis are independent typed choices,
/// so new siblings extend this combinator instead of adding one-off phrase
/// recognition in the legacy quantity entry points.
fn parse_object_property_aggregate_ref(input: &str) -> OracleResult<'_, QuantityRef> {
    parse_object_property_aggregate(input, None).map(|(rest, qty)| {
        (
            rest,
            qty.expect("context-free aggregate has no binding step"),
        )
    })
}

fn parse_object_property_aggregate<'a>(
    input: &'a str,
    antecedents: Option<&PlayerAntecedents>,
) -> OracleResult<'a, BoundPopulation<QuantityRef>> {
    // CR 608.2c: the SINGULAR "this way" referent — "the <property> of <the
    // noun <participle> this way>" (Ruinous Intrusion, Astarion's Thirst).
    // There is no aggregate adjective here, so it cannot share the
    // extremum/total prefix alt below. It is gated on the anaphor actually
    // matching, which is what keeps it from stealing the cost-paid
    // prepositional form ("the mana value of the sacrificed permanent" —
    // pre-nominal participle, no "this way"; see
    // `parse_cost_paid_object_prepositional_ref`).
    //
    // `Sum` over a one-member set is that member's value; this follows the
    // precedent already set for the singular "the card exiled this way".
    if let (None, Ok((rest, (_, property, _)))) = (
        antecedents,
        (
            tag::<_, _, OracleError<'_>>("the "),
            parse_aggregate_property,
            tag(" of "),
        )
            .parse(input),
    ) {
        // Only the EXPLICIT "this way" anaphor may stand alone here — the bare
        // pre-nominal "the exiled card" belongs to the linked-exile and
        // craft-material referents (see `parse_this_way_anaphor`).
        if let Ok((anaphor_rest, filter)) = parse_this_way_anaphor(rest) {
            return Ok((
                anaphor_rest,
                Ok(QuantityRef::PropertyAggregate(
                    PropertyAggregate::new(
                        AggregateFunction::Sum,
                        property,
                        CardTypeSetSource::TrackedSet {
                            set: TrackedAnaphorSource::ChainSet,
                            caused_by: None,
                            filter,
                        },
                    )
                    .expect("tracked populations support every aggregate property"),
                )),
            ));
        }
    }

    let (rest, (function, property)) = parse_object_property_aggregate_head(input)?;
    // CR 702.167c: "the total power of the exiled cards used to craft it" — the
    // craft-material aggregate (Mastercraft Raptor). Tried before the bare
    // "the exiled cards" tracked-set anaphor because the craft form shares that
    // prefix but reads the persistent `CraftMaterial` linked-exile pool, not the
    // most-recent chain tracked set.
    if let (None, Ok((craft_rest, filter))) = (antecedents, parse_craft_materials_filter(rest)) {
        return Ok((
            craft_rest,
            Ok(QuantityRef::PropertyAggregate(
                PropertyAggregate::new(function, property, CardTypeSetSource::Objects { filter })
                    .expect("object populations support every aggregate property"),
            )),
        ));
    }
    if let (None, Ok((anaphor_rest, filter))) = (antecedents, parse_tracked_set_anaphor(rest)) {
        return Ok((
            anaphor_rest,
            Ok(QuantityRef::PropertyAggregate(
                PropertyAggregate::new(
                    function,
                    property,
                    CardTypeSetSource::TrackedSet {
                        set: TrackedAnaphorSource::ChainSet,
                        caused_by: None,
                        filter,
                    },
                )
                .expect("tracked populations support every aggregate property"),
            )),
        ));
    }
    let (filter, remainder, binding) = read_quantity_population(rest, antecedents);
    let final_remainder = parse_cast_snapshot_suffix(remainder.trim_start())
        .ok()
        .and_then(|(snapshot_rest, _)| snapshot_rest.trim().is_empty().then_some(snapshot_rest))
        .unwrap_or(remainder);
    if !quantity_filter_has_meaningful_content(&filter) {
        return Err(nom::Err::Error(nom::error::Error::new(
            input,
            nom::error::ErrorKind::Fail,
        )));
    }
    let binding = require_relative_population(antecedents, binding, final_remainder)?;
    Ok((
        final_remainder,
        binding.and_then(|()| {
            object_population_aggregate(function, property, your_commanders_in_every_zone(filter))
        }),
    ))
}

fn object_population_aggregate(
    function: AggregateFunction,
    property: ObjectProperty,
    filter: TargetFilter,
) -> BoundPopulation<QuantityRef> {
    PropertyAggregate::new(function, property, CardTypeSetSource::Objects { filter })
        .map(QuantityRef::PropertyAggregate)
        .map_err(|_| InvalidWhereXPlayerPopulation)
}

/// Parse the inner part after "the number of".
fn parse_number_of_inner(input: &str) -> OracleResult<'_, QuantityRef> {
    alt((
        // CR 123.6d + CR 123.6e: first, so no earlier arm can stop `alt` with a
        // stranded remainder; its "unique vowels"/"<letter>'s" + sticker-set
        // language is disjoint from every other arm's.
        parse_name_sticker_letter_count,
        // CR 110.4: the permanent-type head lowers to `ObjectCountDistinct`, not
        // `DistinctCardTypes`, so it must precede the card-type head.
        parse_distinct_permanent_types_in_zone,
        // CR 205.2a: one population grammar for every "card type[s] among …"
        // reading (same ordering as `parse_quantity_ref`).
        alt((
            parse_distinct_card_types_among,
            parse_shared_card_types_with,
        )),
        // CR 205.3 + CR 500 + CR 604.3: counted CDA quantities that read live game
        // state — "different subtypes … among <source>" (Subgoyf) and "turns
        // you've taken this game" (Control Win Condition). Both must precede the
        // generic controlled-type/type-filter arms whose leading token would
        // otherwise commit. Nested together to stay within nom's top-level `alt`
        // arity (nom 8.0 max: 21 items).
        //
        // CR 122.1: "different kind[s] of counters {on|among} <filter>" — the
        // dynamic-quantity reading of the counter-kind cardinality (Perrie, the
        // Pulverizer: "X is the number of different kinds of counters among
        // permanents you control") — shares this nest for the same reason.
        //
        // CR 205.3: "\<category\> type[s] among <population>" (Tam: planeswalker
        // types, CR 205.3j; Hoshi/Saavik: creature types, CR 205.3m) — the
        // category-restricted distinct-subtype count. Reads the population with
        // `TypePhraseGrammar::Legacy` (REQUIRED: "non-Borg ..." needs Legacy's
        // `classify_negation`); only the two attested heads bind, unprinted
        // heads fail closed. Leading tokens are disjoint from every earlier
        // arm's head, so no commit-before-dispatch hazard.
        alt((
            parse_distinct_subtypes_among,
            parse_turns_taken_this_game,
            parse_distinct_counter_kinds_among_tail,
            parse_distinct_category_subtypes_among,
        )),
        // CR 201.2 + CR 603.4: "differently named <type-phrase>" (distinct-by-name)
        // and "different <power|mana value> among <type>" (distinct-by-quality —
        // Celebrate the Harvest's "the number of different powers among ..."
        // routes here after the "the number of " prefix strip). Distinct-
        // population counts that must precede `parse_number_of_controlled_type`
        // so the adjective prefix is consumed before the generic typed-filter
        // fallback. Nested to stay within nom's tuple arity. Named class: Gimbal,
        // Audience with Trostani, Awakened Amalgam, Sandsteppe War Riders,
        // All-Fates Scroll, Fungal Colossus, Euroakus, Neriv, Emil, and other
        // "differently named X" counters.
        alt((
            parse_distinct_named_objects,
            parse_distinct_quality_among_objects,
        )),
        // CR 122.1: "[kind] counters <possessor>" must be tried BEFORE the
        // generic type-filter arm so the typed player-counter ref wins over a
        // "[typeword] you control" misread (no `TypeFilter` for counter kinds).
        parse_player_counter_ref_tail,
        parse_lost_game_player_count,
        // Past-tense event-subject counters must precede the present-tense
        // parser: its open generic counter-type arm would otherwise consume
        // the leading `counters` token. Keep the pair nested to remain within
        // nom's supported top-level `alt` tuple arity.
        alt((
            parse_number_of_counters_it_had,
            // CR 122.1: "[kind] counters on [object]" — counter count on an object.
            // Must precede generic type-filter arm. Used for patterns like
            // "equal to the number of charge counters on it".
            parse_number_of_counters_on_object,
            // CR 122.1 + CR 109.2: "[kind] counters on/among <population>" — the
            // counter census over a population (Hydra Trainer, Dimension X
            // Pizzasaur, Kate Stewart). Context-free: an anaphoric "they control"
            // has no referent here and is declined for the context-aware reader.
            |i| parse_counters_on_population(i, None),
        )),
        // CR 700.8: "creatures in your party" must precede the generic
        // "<type> you control" arm — the trailing "in your party" is what
        // distinguishes party-size from a controlled-creature count.
        parse_creatures_in_your_party_tail,
        // CR 400.7 + CR 700.4 + CR 701.21a: entered-this-turn, died-this-turn,
        // and sacrificed-this-turn zone-change counts share a nested alt to stay
        // within nom's top-level `alt` arity (nom 8.0 max: 21 items).
        // All three arms must precede `parse_number_of_controlled_type` so the
        // leading type-word token does not commit to the generic controlled-type arm.
        // CR 700.2d: the "times you chose a mode for that spell" event-context
        // mode-count (Riku) shares this "times you <verb>" nest with the descended
        // count; both lead with "times you" and must precede the generic arms.
        alt((
            parse_entered_this_turn_ref,
            parse_number_of_creatures_died_this_turn,
            parse_number_of_objects_exiled_under_controller_this_turn,
            // CR 400.7 + CR 608.2h: "<type> that were put into graveyards from
            // the battlefield this turn"; after the creature-died arm above so
            // the creature phrasings keep their existing lowering.
            parse_number_of_objects_put_into_graveyards_from_battlefield,
            parse_number_of_sacrificed_this_turn,
            parse_number_of_descended_this_turn,
            // CR 404.1 + CR 111.7 + CR 303.4b: "cards put into [possessive]
            // graveyard from anywhere this turn" (Fraying Sanity where-X) —
            // must precede the generic controlled-type arm and share the nest
            // with the other this-turn zone-change counts.
            parse_number_of_cards_put_into_graveyard_from_anywhere_this_turn,
            parse_number_of_times_you_chose_a_mode,
        )),
        parse_tokens_created_this_turn_tail,
        parse_distinct_colors_among_tail,
        // CR 107.1 + CR 700.1: "[type] controlled by the player who controls
        // the fewest/most" — must precede `parse_number_of_controlled_type`,
        // whose " you control" suffix would otherwise not match but whose
        // type-word prefix overlaps.
        parse_controlled_by_extremum_player,
        // CR 604.3: "<type> of the chosen type on the battlefield" — global CDA
        // count; must precede `parse_number_of_controlled_type`, whose
        // " you control" suffix does not match the battlefield-wide form.
        parse_number_of_chosen_type_on_battlefield,
        // CR 604.3: "<type> on the battlefield with <keyword>" — global CDA
        // count restricted to a keyword; must precede
        // `parse_number_of_controlled_type`, whose " you control" suffix does
        // not match the battlefield-wide form. Nested with the attachment-count
        // sibling below to stay within nom's top-level `alt` arity (nom 8.0 max:
        // 21 items).
        //
        // CR 301.5 + CR 303.4: "<type> attached to <referent>" (Curse of
        // Thirst's "the number of Curses attached to them", Curse of
        // Surveillance's "... attached to that player") — must precede
        // `parse_number_of_controlled_type`, whose bare controller suffix does
        // not recognize an "attached to" tail and would otherwise strand it as
        // an unconsumed remainder. Shares `parse_for_each_attached_to_source`
        // with the "for each" prefix path so both surface phrasings of the
        // same count resolve identically.
        alt((
            parse_number_of_type_on_battlefield_with_keyword,
            parse_for_each_attached_to_source,
        )),
        // CR 121.1 + CR 701.9 + CR 603.4: "cards you've drawn this turn" and
        // "cards you've discarded this turn" — must precede generic
        // controlled-type arms whose type words could overlap. Nested together
        // to stay within nom's top-level `alt` arity (nom 8.0 max: 21 items).
        alt((
            parse_number_of_cards_drawn_this_turn,
            parse_number_of_cards_discarded_this_turn,
            parse_number_of_cards_that_player_discarded,
        )),
        // CR 109.4: "<type> <controller> with <keyword>" — controller-scoped
        // count restricted to a keyword; must precede
        // `parse_number_of_controlled_type`, whose bare controller suffix would
        // otherwise strand " with <keyword>" as an unconsumed remainder
        // (Axebane Guardian, Doorkeeper, Vent Sentinel).
        parse_number_of_controlled_type_with_keyword,
        parse_number_of_controlled_type,
        parse_cards_exiled_with_source,
        // CR 109.4 + CR 115.7 + CR 402.1: "cards in …" hand/zone counts share a
        // nested alt to stay within nom's top-level `alt` arity (nom 8.0 max: 21
        // items). Ordering within the nest is load-bearing: chosen-player and
        // extremum-hand phrases must precede the generic target-zone and zone
        // arms they share a "cards in " prefix with.
        alt((
            // CR 402.1: "cards in the hand of the {player|opponent} with the
            // {most|fewest} cards in hand" (Adamaro P/T CDA class).
            parse_number_of_cards_in_hand_of_extremum_player,
            parse_number_of_cards_in_target_zone,
            parse_number_of_cards_in_all_players_hands,
            parse_number_of_cards_in_zone,
        )),
        parse_number_of_opponents,
    ))
    .or(alt((
        parse_speed_ref,
        // CR 309.7: "the number of dungeons you've completed"
        value(
            QuantityRef::DungeonsCompleted,
            tag("dungeons you've completed"),
        ),
        // CR 202.2 + CR 601.2h: "the number of colors of mana spent to cast
        // <self>" / "the amount of mana spent to cast <self>" / "the amount of
        // mana from <source> spent to cast <self>". Delegates to the shared
        // `parse_mana_spent_to_cast_ref` combinator that backs the "for each"
        // path so all three metrics (DistinctColors, Total, FromSource) and
        // every self-subject anaphor (`it`, `this spell`, `this creature`,
        // `this permanent`, `them`, `~`) are covered. Class: Converge
        // (Painful Truths, Bring to Light, Radiant Flames), Sunburst, and
        // related "X is the number of colors of mana spent to cast this spell"
        // riders.
        parse_mana_spent_to_cast_ref,
        parse_number_of_object_name_words_tail,
        parse_number_of_object_colors_tail,
    )))
    .parse(input)
}

/// CR 105.1 + CR 105.2: "colors among \<population\>" →
/// [`QuantityRef::DistinctColorsAmong`].
///
/// Reached both from "the number of colors among …" and from the bare-suffix
/// context a parent has already stripped "there are N " from (Puca's Eye).
/// Parameterized onto the shared population grammar so First Family's union
/// ("permanents you control and spells you've cast this turn") is expressible;
/// `|A ∪ B| != |A| + |B|`, so the union must be inside the population, not
/// above it.
fn parse_distinct_colors_among_tail(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, _) = tag("colors among ").parse(input)?;
    // CR 702.167c + CR 105.1: "the number of colors among the exiled cards used
    // to craft it" — distinct colors over the craft-material linked-exile pool
    // (Sunbird Effigy P/T). Tried before the generic population grammar so the
    // craft noun phrase wins.
    if let Ok((craft_rest, filter)) = parse_craft_materials_filter(rest) {
        if matches!(craft_rest.trim(), "" | "." | ",") {
            return Ok((
                "",
                QuantityRef::DistinctColorsAmong {
                    source: CardTypeSetSource::Objects { filter },
                },
            ));
        }
    }
    // CR 105.1: STRICT grammar. This head reads with
    // `oracle_nom::target::parse_type_phrase` and must keep doing so. Switching
    // to Legacy would silently accept anaphors ("those creatures"), turning
    // General Tazri's honest `Unimplemented{where_x_binding}` into a confident
    // count over a `TrackedSet(0)` sentinel that has no published set in an
    // activated-ability context — an honest gap traded for a silent misparse.
    let (remainder, source) =
        parse_characteristic_set_source_list(rest, TypePhraseGrammar::Strict)?;
    // UNCHANGED head guard: this head owns the whole clause.
    if !matches!(remainder.trim(), "" | "." | ",") {
        return Err(oracle_err(input));
    }
    Ok(("", QuantityRef::DistinctColorsAmong { source }))
}

/// CR 202.3: Parse bare "mana value\[s\] among
/// \<population\>" → `QuantityRef::ObjectCountDistinct { filter, qualities:
/// [ManaValue] }`.
///
/// Reached from the bare-suffix context after a parent combinator (typically
/// `parse_there_are_conditions`) has consumed "there are N \[or more\] " — the
/// mana-value sibling of `parse_distinct_colors_among_tail` immediately above.
/// No "different" qualifier precedes the plural noun: the plural itself
/// supplies the distinct-value reading, exactly as "there are five colors
/// among permanents you control" (Puca's Eye) does for colors. Covers the
/// Streets of New Capenna "graveyard mana-value diversity" class: "there are
/// five or more mana values among cards in your graveyard" (Aven Heartstabber,
/// Snooping Newsie, Syndicate Infiltrator, Graveyard Shift, and their Alchemy
/// variants). Uses the Legacy type-phrase grammar (a single zone/type
/// population, not a union) to mirror `parse_distinct_quality_among_objects`'s
/// "different \<quality\> among \<type-phrase\>" sibling, which already reads
/// the singular "different mana value among …" form (Sudden Insight, Lunar
/// Insight) — this bare arm is the plural, "different"-less counterpart.
fn parse_bare_mana_values_among_tail(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, _) = tag("mana value").parse(input)?;
    let (rest, _) = opt(tag("s")).parse(rest)?;
    let (rest, _) = tag(" among ").parse(rest)?;
    let (filter, remainder) = parse_type_phrase_folding(rest);
    if !remainder.trim().is_empty() || !quantity_filter_has_meaningful_content(&filter) {
        return Err(nom::Err::Error(nom::error::Error::new(
            input,
            nom::error::ErrorKind::Fail,
        )));
    }
    Ok((
        "",
        QuantityRef::ObjectCountDistinct {
            filter,
            qualities: vec![SharedQuality::ManaValue],
        },
    ))
}

/// CR 122.1: The shared head of a counter-kind census — "kind of counter on " /
/// "kind of counter among ". Both surface forms are accepted.
fn parse_counter_kinds_head(input: &str) -> OracleResult<'_, ()> {
    value(
        (),
        pair(tag("kind of counter "), alt((tag("on "), tag("among ")))),
    )
    .parse(input)
}

/// CR 122.1: Parse the iteration source "kind of counter on/among <filter>" →
/// `QuantityRef::DistinctCounterKindsAmong { filter }`. Counter-side analogue of
/// `parse_distinct_colors_among_tail`. Used by Bribe
/// Taker's "for each kind of counter on permanents you control" — the filter is
/// any controlled-permanent type phrase, so the combinator covers the whole
/// class, not one card.
///
/// CR 608.2k: a bare object pronoun ("kind of counter on it") is declined here.
/// Which object it names depends on the clause context (the trigger subject, an
/// earlier object reference), which this context-free combinator cannot see; the
/// context-carrying entries recognize it through
/// [`parse_counter_kinds_on_object_pronoun`] and bind the antecedent themselves.
fn parse_for_each_distinct_counter_kinds_among(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, _) = parse_counter_kinds_head(input)?;
    // The type-phrase fallback below must not reinterpret the pronoun.
    let (rest, _) = not(super::primitives::parse_object_recipient_pronoun).parse(rest)?;
    let (filter, remainder) = parse_type_phrase_folding(rest);
    if !remainder.trim().is_empty() || matches!(filter, TargetFilter::Any) {
        return Err(nom::Err::Error(nom::error::Error::new(
            input,
            nom::error::ErrorKind::Fail,
        )));
    }
    Ok(("", QuantityRef::DistinctCounterKindsAmong { filter }))
}

/// CR 122.1 + CR 608.2k: Recognize the counter-kind census of a bare object
/// pronoun — "kind of counter on/among it/them/him/her" — and report the
/// pronoun's grammatical number. The pronoun's referent is NOT decided here: the
/// caller binds it from its own clause context (an effect's antecedent via
/// `resolve_it_pronoun`, a static's affected set via its lowering) and declines
/// when it has none.
pub(crate) fn parse_counter_kinds_on_object_pronoun(
    input: &str,
) -> OracleResult<'_, AnaphorNumber> {
    preceded(
        parse_counter_kinds_head,
        super::primitives::parse_object_recipient_pronoun_number,
    )
    .parse(input)
}

/// CR 201.2 + CR 603.4: Parse "differently named <type-phrase>" after
/// "the number of" → `QuantityRef::ObjectCountDistinct { filter, qualities: [Name] }`.
///
/// Composes by delegating the inner type phrase to the shared
/// `oracle_target::parse_type_phrase_folding` so any combination of supertype, color,
/// negation, type words, "tokens" property suffix, and controller suffix
/// ("you control", "an opponent controls", etc.) flows through one parser —
/// no per-card phrasing arms. The remainder must be empty (or only trailing
/// punctuation) and the filter must carry meaningful content; otherwise the
/// combinator fails so a downstream alt() arm can re-try.
///
/// Examples:
/// - "differently named artifact tokens you control" (Gimbal, Gremlin Prodigy;
///   Sandsteppe War Riders) → `Typed(Artifact, You, [Token])` deduped by Name
/// - "differently named lands you control" (Awakened Amalgam, All-Fates
///   Scroll, Fungal Colossus, Euroakus, Emil) → `Typed(Land, You)` deduped by Name
/// - "differently named creature tokens you control" (Audience with Trostani)
///   → `Typed(Creature, You, [Token])` deduped by Name
/// - "differently named tokens you control" (Neriv) → `Typed(Any, You, [Token])`
///   deduped by Name
fn parse_distinct_named_objects(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, _) = tag("differently named ").parse(input)?;
    let type_text = rest.trim_end_matches('.').trim_end_matches(',');
    let (filter, remainder) = parse_type_phrase_folding(type_text);
    if !remainder.trim().is_empty() || !quantity_filter_has_meaningful_content(&filter) {
        return Err(nom::Err::Error(nom::error::Error::new(
            input,
            nom::error::ErrorKind::Fail,
        )));
    }
    let consumed = remainder.as_ptr() as usize - input.as_ptr() as usize;
    Ok((
        &input[consumed..],
        QuantityRef::ObjectCountDistinct {
            filter,
            qualities: vec![SharedQuality::Name],
        },
    ))
}

/// CR 107.1 + CR 700.1: Parse "[type-phrase] controlled by the player who
/// controls the fewest" (and "… the most") after "the number of" →
/// `QuantityRef::ControlledByEachPlayer { filter, aggregate, relation: All }`.
///
/// Used by Balance / Restore Balance / Balancing Act for the equalization
/// minimum ("a number of lands they control equal to the number of lands
/// controlled by the player who controls the fewest"). Battlefield-scoped: the
/// hand-zone analogue is `HandSize { AllPlayers { aggregate } }`, parsed by
/// [`parse_player_with_extremum_cards_in_hand`].
fn parse_controlled_by_extremum_player(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, filter) = super::target::parse_type_phrase(input)?;
    if !quantity_filter_has_meaningful_content(&filter) {
        return Err(nom::Err::Error(nom::error::Error::new(
            input,
            nom::error::ErrorKind::Fail,
        )));
    }
    let (rest, aggregate) = preceded(
        tag(" controlled by the player who controls the "),
        alt((
            value(AggregateFunction::Min, tag("fewest")),
            value(AggregateFunction::Max, tag("most")),
        )),
    )
    .parse(rest)?;
    Ok((
        rest,
        QuantityRef::ControlledByEachPlayer {
            filter,
            aggregate,
            relation: PlayerRelation::All,
        },
    ))
}

/// CR 107.1 + CR 102.1/102.2/102.3 + CR 109.5: Parse the greatest per-player
/// controlled-object count: "the greatest number of artifacts an opponent
/// controls" and "the greatest number of creatures a player controls".
///
/// This is the subject-after-extremum sibling of
/// [`parse_controlled_by_extremum_player`]. Both lower to the same typed
/// `ControlledByEachPlayer` authority; `relation` selects the player population
/// before the per-player counts are reduced. The type phrase is kept bare
/// because the resolver itself supplies each candidate player's controller gate.
fn parse_controlled_object_count_extremum(input: &str) -> OracleResult<'_, QuantityRef> {
    let (input, _) = tag("the ").parse(input)?;
    let (input, _) = parse_max_extremum_adjective(input)?;
    let (input, _) = tag(" number of ").parse(input)?;
    let (rest, (type_text, relation)) = alt((
        map(
            terminated(
                take_until(" an opponent controls"),
                tag(" an opponent controls"),
            ),
            |type_text| (type_text, PlayerRelation::Opponent),
        ),
        map(
            terminated(take_until(" a player controls"), tag(" a player controls")),
            |type_text| (type_text, PlayerRelation::All),
        ),
    ))
    .parse(input)?;
    let (filter, filter_remainder) = parse_type_phrase_folding(type_text);
    if !filter_remainder.trim().is_empty() || !quantity_filter_has_meaningful_content(&filter) {
        return Err(oracle_err(input));
    }
    Ok((
        rest,
        QuantityRef::ControlledByEachPlayer {
            filter,
            aggregate: AggregateFunction::Max,
            relation,
        },
    ))
}

/// CR 402.1 + CR 102.2/102.3: Shared core for cross-player hand-size extrema.
/// Two independent nom axes — population scope (`player` ↔ `opponent`) and
/// aggregate direction (`most` ↔ `fewest`) — plus the fixed "cards in hand"
/// zone suffix (CR 402). The hand-zone peer of `parse_cross_player_life_extremum`
/// (the life axis, CR 119): routes to `HandSize`/`PlayerScope`, never the CR
/// 208/202 object-property `Aggregate`.
fn parse_extremum_hand_size_scope_and_aggregate(input: &str) -> OracleResult<'_, PlayerScope> {
    let (rest, player) = alt((
        map(
            (
                tag("player"),
                tag(" with the "),
                alt((
                    value(AggregateFunction::Max, tag("most")),
                    value(AggregateFunction::Min, tag("fewest")),
                )),
            ),
            |(_, _, aggregate)| PlayerScope::AllPlayers {
                aggregate,
                exclude: None,
            },
        ),
        map(
            (
                tag("opponent"),
                tag(" with the "),
                alt((
                    value(AggregateFunction::Max, tag("most")),
                    value(AggregateFunction::Min, tag("fewest")),
                )),
            ),
            |(_, _, aggregate)| PlayerScope::Opponent { aggregate },
        ),
    ))
    .parse(input)?;
    let (rest, _) = tag(" cards in hand").parse(rest)?;
    Ok((rest, player))
}

/// CR 402.1: Parse "the {player|opponent} with the {most|fewest} cards in hand"
/// → `QuantityRef::HandSize`. Used by the catch-up-draw interceptor (Tales of
/// the Ancestors) and any card naming the short cross-player hand-size extremum.
pub(crate) fn parse_player_with_extremum_cards_in_hand(
    input: &str,
) -> OracleResult<'_, QuantityRef> {
    let (rest, _) = tag("the ").parse(input)?;
    let (rest, player) = parse_extremum_hand_size_scope_and_aggregate(rest)?;
    Ok((rest, QuantityRef::HandSize { player }))
}

/// CR 402.1: Parse "cards in the hand of the {player|opponent} with the
/// {most|fewest} cards in hand" after "the number of" → `QuantityRef::HandSize`.
/// Verbose wrapper for P/T CDAs (Adamaro, First to Desire).
fn parse_number_of_cards_in_hand_of_extremum_player(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, _) = tag("cards in the hand of the ").parse(input)?;
    let (rest, player) = parse_extremum_hand_size_scope_and_aggregate(rest)?;
    Ok((rest, QuantityRef::HandSize { player }))
}

/// CR 109.4: Parse "<type> <controller> with <keyword>" after "the number of"
/// -> a controller-scoped population count of permanents of the given type that
/// have the named keyword.
///
/// The controller-scoped sibling of `parse_number_of_type_on_battlefield_with_keyword`
/// (the battlefield-wide "on the battlefield with <keyword>" form) and the
/// keyword-qualified counterpart of `parse_number_of_controlled_type` (whose
/// bare controller suffix would otherwise strand " with <keyword>" as an
/// unconsumed remainder, dropping the count). The controller axis is generalized
/// via `parse_quantity_controller_suffix` (you control / your opponents control /
/// the chosen player controls) and the keyword axis over the whole `KEYWORDS`
/// table via `parse_keyword_name` + `FilterProp::WithKeyword`, so it covers the
/// class rather than one card. Backs the "the number of creatures you control
/// with defender" cycle: Axebane Guardian, Doorkeeper, Coral Colony, Vent
/// Sentinel.
fn parse_number_of_controlled_type_with_keyword(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, head) = parse_type_filter_word(input)?;
    let (rest, controller) = parse_quantity_controller_suffix(rest)?;
    let (rest, _) = tag(" with ").parse(rest)?;
    // Map the keyword name through `Keyword`'s `FromStr` with `map_res` so an
    // unconvertible name fails the parse gracefully rather than panicking.
    let (rest, keyword) =
        map_res(parse_keyword_name, |s: &str| s.parse::<Keyword>()).parse(rest)?;
    Ok((
        rest,
        QuantityRef::ObjectCount {
            filter: TargetFilter::Typed(TypedFilter {
                type_filters: vec![head],
                controller: Some(controller),
                properties: vec![FilterProp::WithKeyword { value: keyword }],
            }),
        },
    ))
}

/// Parse "[type(s)] you control" / "[type(s)] the chosen player controls" after
/// "the number of". CR 613.1: "the chosen player" is the player persisted on the
/// source via `ChosenAttribute::Player` (Skyshroud War Beast, Lost Order of
/// Jarkeld), distinct from the controller ("you control").
fn parse_number_of_controlled_type(input: &str) -> OracleResult<'_, QuantityRef> {
    if let Ok(parsed) = parse_qualified_controlled_type(input) {
        return Ok(parsed);
    }

    let (rest, head) = parse_type_filter_word(input)?;
    let (rest, controller) = parse_quantity_controller_suffix(rest)?;
    // CR 205.2b: "<head> you control that are <t1> and/or <t2>" restricts the
    // controlled population to objects that have any of the listed card types.
    // CR 205.2b makes a multi-type object satisfy any of its types, so a
    // permanent that is both a creature and a Vehicle is counted once via the
    // `AnyOf` disjunction (Collision Course). When the relative clause names a
    // single type, that type alone replaces the head. A non-type "that are"
    // clause (e.g. "that are tapped") leaves the suffix unconsumed so a later
    // arm can handle it rather than mis-parsing it here.
    let (rest, type_filters) =
        match opt(preceded(tag(" that are "), parse_type_filter_list)).parse(rest)? {
            (r, Some(list)) if list.len() > 1 => (r, vec![TypeFilter::AnyOf(list)]),
            (r, Some(list)) => (r, list),
            (r, None) => (r, vec![head]),
        };
    Ok((
        rest,
        QuantityRef::ObjectCount {
            filter: TargetFilter::Typed(TypedFilter {
                type_filters,
                controller: Some(controller),
                properties: Vec::new(),
            }),
        },
    ))
}

type BoundPopulation<T> = Result<T, InvalidWhereXPlayerPopulation>;

fn read_quantity_population<'a>(
    input: &'a str,
    antecedents: Option<&PlayerAntecedents>,
) -> (TargetFilter, &'a str, Option<BoundPopulation<()>>) {
    let mut ctx = ParseContext {
        population_controller_binding: antecedents.map(|antecedents| PopulationControllerBinding {
            antecedents: antecedents.clone(),
            resolved: None,
        }),
        ..Default::default()
    };
    let (filter, rest) = parse_type_phrase_folding_with_ctx(input, &mut ctx);
    let binding = ctx
        .population_controller_binding
        .and_then(|binding| binding.resolved);
    (filter, rest, binding)
}

fn require_relative_population<'a>(
    antecedents: Option<&PlayerAntecedents>,
    binding: Option<BoundPopulation<()>>,
    rest: &'a str,
) -> Result<BoundPopulation<()>, nom::Err<OracleError<'a>>> {
    if antecedents.is_some() {
        binding
            .map(|binding| {
                binding.and_then(|()| {
                    if rest.trim().is_empty() {
                        Ok(())
                    } else {
                        Err(InvalidWhereXPlayerPopulation)
                    }
                })
            })
            .ok_or_else(|| oracle_err(rest))
    } else {
        Ok(Ok(()))
    }
}

fn parse_chosen_creature_type_suffix(input: &str) -> OracleResult<'_, FilterProp> {
    value(
        FilterProp::CHOSEN_CREATURE_TYPE,
        alt((tag(" of that type"), tag(" of the chosen type"))),
    )
    .parse(input)
}

pub(crate) fn where_x_names_player_population(input: &str) -> bool {
    bind_where_x_player_population(input, &PlayerAntecedents::default()).is_some()
}

fn bind_where_x_player_population(
    input: &str,
    antecedents: &PlayerAntecedents,
) -> Option<BoundPopulation<QuantityRef>> {
    let input = input.trim().trim_end_matches('.');
    alt((
        |input| parse_object_property_aggregate(input, Some(antecedents)),
        preceded(
            tag("the number of "),
            alt((
                |input| parse_qualified_controlled_population(input, Some(antecedents)),
                |input| {
                    parse_zone_card_population(
                        input,
                        ZoneCardPopulationContext::WhereX(antecedents),
                    )
                },
            )),
        ),
    ))
    .parse(input)
    .ok()
    .map(|(_, bound)| bound)
}

/// A recognized where-X quantity whose player antecedent could not be bound.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidWhereXPlayerPopulation;

/// CR 201.2 + CR 109.2: Parse qualified controlled object counts like
/// "permanents named Food Fight you control" or "other creature named Seven
/// Dwarves you control". The named/card-quality parser (`parse_type_phrase_folding`)
/// owns the object description — type word plus any `other`/`named X`
/// qualifier — and this quantity parser owns the trailing controller scope.
/// Shared by the "the number of … you control" and "for each … you control"
/// paths: a `named X` qualifier sits between the type word and the controller
/// suffix, which the bare-`parse_type_filter_word` arms cannot reach.
fn parse_qualified_controlled_type(input: &str) -> OracleResult<'_, QuantityRef> {
    parse_qualified_controlled_population(input, None)
        .map(|(rest, qty)| (rest, qty.expect("context-free count has no binding step")))
}

fn parse_qualified_controlled_population<'a>(
    input: &'a str,
    antecedents: Option<&PlayerAntecedents>,
) -> OracleResult<'a, BoundPopulation<QuantityRef>> {
    let (mut filter, rest, binding) = read_quantity_population(input, antecedents);
    if !quantity_filter_has_meaningful_content(&filter) {
        return Err(nom::Err::Error(nom::error::Error::new(
            input,
            nom::error::ErrorKind::Fail,
        )));
    }

    if antecedents.is_some() {
        let binding = require_relative_population(antecedents, binding, rest)?;
        return Ok((rest, binding.map(|()| QuantityRef::ObjectCount { filter })));
    }
    let (rest, chosen_prop) = opt(parse_pre_controller_chosen_filter_suffix).parse(rest)?;
    let (rest, controller) = parse_quantity_controller_suffix(rest)?;
    if let Some(prop) = chosen_prop {
        attach_property_to_quantity_filter(&mut filter, prop);
    }
    attach_controller_to_quantity_filter(&mut filter, controller);
    Ok((rest, Ok(QuantityRef::ObjectCount { filter })))
}

/// CR 604.3 + CR 613.1: Parse "<type> of the chosen type [on the battlefield]"
/// after "the number of" → a battlefield-wide (any-controller) population count
/// of permanents whose subtypes include the source's chosen creature type.
///
/// Distinct from `parse_number_of_controlled_type`, whose " you control" suffix
/// restricts the count to a single controller. This is the global form that
/// backs characteristic-defining power/toughness abilities such as Caller of
/// the Hunt ("~'s power and toughness are each equal to the number of creatures
/// of the chosen type on the battlefield"). The chosen type is read at
/// evaluation time via `FilterProp::IsChosenCreatureType` (mirrors the existing
/// "<type> you control of the chosen type" filter), so this covers every CDA in
/// the class, not a single card.
///
/// Prefix variants such as "other"/"another"/"non-X"/"legendary" are
/// intentionally out of scope for this global chosen-type CDA class; this mirrors
/// the controlled chosen-type sibling below and avoids shadowing its controller
/// suffix.
fn parse_number_of_chosen_type_on_battlefield(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, head) = parse_type_filter_word(input)?;
    let (rest, _) = alt((tag(" of the chosen type"), tag(" of that type"))).parse(rest)?;
    // CR 400.1: the population is battlefield-wide; tolerate an explicit
    // " on the battlefield" scope phrase without altering the default
    // battlefield zone of the resulting `ObjectCount`.
    let (rest, _) = opt(tag(" on the battlefield")).parse(rest)?;
    Ok((
        rest,
        QuantityRef::ObjectCount {
            filter: TargetFilter::Typed(TypedFilter {
                type_filters: vec![head],
                controller: None,
                properties: vec![FilterProp::CHOSEN_CREATURE_TYPE],
            }),
        },
    ))
}

/// CR 604.3: Parse "<type> on the battlefield with <keyword>" after "the
/// number of" → a battlefield-wide (any-controller) population count of
/// permanents of the given type that have the named keyword.
///
/// Sibling of `parse_number_of_chosen_type_on_battlefield`: same global
/// (`controller: None`) battlefield population, but the predicate is a keyword
/// rather than the chosen creature type. Backs characteristic-defining
/// power/toughness abilities such as Dauthi Warlord ("~'s power is equal to the
/// number of creatures on the battlefield with shadow"). Generalized over every
/// evergreen keyword via `parse_keyword_name` + `FilterProp::WithKeyword`, so it
/// covers the whole class, not one card.
fn parse_number_of_type_on_battlefield_with_keyword(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, head) = parse_type_filter_word(input)?;
    let (rest, _) = tag(" on the battlefield with ").parse(rest)?;
    let (rest, keyword_name) = parse_keyword_name(rest)?;
    let keyword: Keyword = keyword_name.parse().unwrap();
    Ok((
        rest,
        QuantityRef::ObjectCount {
            filter: TargetFilter::Typed(TypedFilter {
                type_filters: vec![head],
                controller: None,
                properties: vec![FilterProp::WithKeyword { value: keyword }],
            }),
        },
    ))
}

/// Parse "cards in your graveyard" / "creature cards in your graveyard" after "the number of".
fn parse_number_of_cards_in_zone(input: &str) -> OracleResult<'_, QuantityRef> {
    parse_zone_card_count(input)
}

/// CR 109.4 + CR 115.7: Parse "cards in their <zone>" / "cards in that player's <zone>"
/// into `QuantityRef::TargetZoneCardCount`. The possessive refers to the enclosing
/// effect's player target (e.g., Sword of War and Peace's "deals damage to that
/// player equal to the number of cards in their hand"), so the count must resolve
/// against the first `TargetRef::Player` in `ability.targets`, not against a
/// zone-wide `InZone` filter.
///
/// Mirrors `parse_their_tail` but is reachable after a leading `"cards in "`
/// prefix — the compound form used by "the number of cards in ..." expressions.
fn parse_number_of_cards_in_target_zone(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, _) = tag("cards in ").parse(input)?;
    let (rest, _) = alt((tag("their "), tag("that player's "))).parse(rest)?;
    map(parse_zone_ref_singular, |zone| {
        QuantityRef::TargetZoneCardCount {
            zone,
            scope: ControllerRef::TargetPlayer,
            binding: CountBinding::Anaphoric,
        }
    })
    .parse(rest)
}

fn parse_number_of_cards_in_all_players_hands(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, _) = alt((tag("cards"), tag("card"))).parse(input)?;
    let (rest, _) = tag(" in all players' hand").parse(rest)?;
    let (rest, _) = opt(tag("s")).parse(rest)?;
    Ok((
        rest,
        QuantityRef::HandSize {
            player: PlayerScope::AllPlayers {
                aggregate: AggregateFunction::Sum,
                exclude: None,
            },
        },
    ))
}

/// CR 115.1: Parse "target opponent's <zone>" / "target player's <zone>"
/// possessive into a `TargetZoneCardCount`, preserving which announced player
/// the count reads via the `scope` legality axis (`TargetOpponent` /
/// `TargetPlayer` — runtime-read-identical, slot-legality-distinct). Used as
/// a target-bound branch of `parse_zone_card_count` for "card in target
/// opponent's hand" expressions (Jeska's Will mode 1). Does not consume the
/// leading "card in " — the caller has already stripped that prefix and is
/// positioned at the possessive.
fn parse_target_player_possessive_zone(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, scope) = alt((
        value(ControllerRef::TargetOpponent, tag("target opponent's ")),
        value(ControllerRef::TargetPlayer, tag("target player's ")),
    ))
    .parse(input)?;
    let (rest, zone) = parse_zone_ref_singular(rest)?;
    Ok((
        rest,
        QuantityRef::TargetZoneCardCount {
            zone,
            scope,
            binding: CountBinding::Explicit,
        },
    ))
}

/// CR 115.1: the target possessive's restriction survives
/// lowering — "target opponent's ..." scopes to the announced opponent,
/// "target player's ..." to any announced player. Runtime resolution is
/// identical for both; only the companion slot's legality differs.
#[test]
fn target_player_possessive_zone_preserves_opponent_vs_player_scope() {
    let (rest, opponent_qty) =
        parse_target_player_possessive_zone("target opponent's hand").unwrap();
    assert_eq!(rest, "");
    assert_eq!(
        opponent_qty,
        QuantityRef::TargetZoneCardCount {
            zone: ZoneRef::Hand,
            scope: crate::types::ability::ControllerRef::TargetOpponent,
            binding: CountBinding::Explicit,
        }
    );
    let (rest, player_qty) =
        parse_target_player_possessive_zone("target player's graveyard").unwrap();
    assert_eq!(rest, "");
    assert_eq!(
        player_qty,
        QuantityRef::TargetZoneCardCount {
            zone: ZoneRef::Graveyard,
            scope: crate::types::ability::ControllerRef::TargetPlayer,
            binding: CountBinding::Explicit,
        }
    );
}

/// CR 109.4: the controller of the object a recipient-relative read is
/// evaluated against ("its controller", "that creature's controller", …).
/// Shared subject of the possessive ("<subject>'s ") and the player-counter
/// "<subject> has" reads, so both accept the same subject set.
fn parse_recipient_controller_subject(input: &str) -> OracleResult<'_, ()> {
    value(
        (),
        (
            alt((
                tag("its"),
                tag("their"),
                terminated(
                    alt((
                        terminated(alt((tag("enchanted"), tag("equipped"))), tag(" creature")),
                        preceded(tag("that "), alt((tag("creature"), tag("permanent")))),
                    )),
                    tag("'s"),
                ),
            )),
            tag(" controller"),
        ),
    )
    .parse(input)
}

fn parse_recipient_controller_possessive(input: &str) -> OracleResult<'_, &str> {
    recognize(terminated(parse_recipient_controller_subject, tag("'s "))).parse(input)
}

/// CR 303.4m + CR 613.4c: Parse recipient-relative hand counts such as
/// "card in its controller's hand". In layer-evaluated Aura/Equipment statics,
/// "its" refers to the affected object ("enchanted creature"), not the Aura
/// source controller.
fn parse_recipient_controller_hand_count(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, _) = parse_recipient_controller_possessive(input)?;
    let (rest, _) = tag("hand").parse(rest)?;
    Ok((
        rest,
        QuantityRef::HandSize {
            player: PlayerScope::RecipientController,
        },
    ))
}

/// CR 108.4a + CR 109.4: Read the graveyard of the object referent's controller.
pub(crate) fn parse_recipient_controller_graveyard_count(
    input: &str,
) -> OracleResult<'_, QuantityRef> {
    let (rest, _) = tag("the number of cards in ").parse(input)?;
    let (rest, _) = parse_recipient_controller_possessive(rest)?;
    let (rest, _) = tag("graveyard").parse(rest)?;
    Ok((
        rest,
        QuantityRef::GraveyardSize {
            player: PlayerScope::RecipientController,
        },
    ))
}

/// CR 506.2 + CR 402: Parse "defending player's hand" → defending-player hand
/// size. Mr. Foxglove's "the number of cards in defending player's hand" — the
/// possessive references the player being attacked (CR 506.2 defines the
/// defending player), resolved at runtime via `PlayerScope::DefendingPlayer`.
/// Does not consume the leading "cards in " — the caller
/// (`parse_zone_card_count`) has stripped that prefix.
fn parse_defending_player_hand_count(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, _) = tag("defending player's ").parse(input)?;
    let (rest, _) = tag("hand").parse(rest)?;
    Ok((
        rest,
        QuantityRef::HandSize {
            player: PlayerScope::DefendingPlayer {
                reading: AttackRelationReading::Current,
            },
        },
    ))
}

/// Limits the filtered zone-count bridge to card descriptions whose semantics
/// remain valid in every counted zone. All other filter forms deliberately fall
/// through to the legacy quantity grammar instead of being partially accepted.
///
/// CR 109.2a + CR 404.1: a card description that names a zone counts matching
/// cards in that zone.
/// CR 205.1 + CR 205.2a + CR 205.3m: juxtaposed subtype + non-`Card` core type
/// ("Zombie creature cards") is a type-line conjunction (creature AND the
/// Zombie creature type). Empty-`properties` nouns are admitted only in that
/// shape, encoded as `filter: Some(Typed { .. })` so `matches_target_filter`
/// ANDs the type filters. Property-free core-only ("creature cards") or
/// subtype-only ("Lesson cards" / "Zombie cards") nouns stay on the legacy
/// `card_types` path.
pub(crate) fn is_admissible_zone_card_count_filter(filter: &TargetFilter) -> bool {
    match filter {
        TargetFilter::Typed(TypedFilter {
            type_filters,
            controller,
            properties,
        }) => {
            controller.is_none()
                && !type_filters.is_empty()
                && !type_filters.iter().any(type_filter_contains_any)
                && if properties.is_empty() {
                    type_filters_are_juxtaposed_subtype_and_core(type_filters)
                } else {
                    properties
                        .iter()
                        .all(is_admissible_zone_card_count_property)
                }
        }
        TargetFilter::Or { filters } => {
            !filters.is_empty() && filters.iter().all(is_admissible_zone_card_count_filter)
        }
        TargetFilter::None
        | TargetFilter::Any
        | TargetFilter::Player
        | TargetFilter::Controller
        | TargetFilter::SourceController
        | TargetFilter::ControllerAndControlledPermanents { .. }
        | TargetFilter::Opponent
        | TargetFilter::SelfRef
        | TargetFilter::GrantingObject { .. }
        | TargetFilter::SourceOrPaired
        | TargetFilter::Not { .. }
        | TargetFilter::And { .. }
        | TargetFilter::StackAbility { .. }
        | TargetFilter::StackSpell
        | TargetFilter::CastingSpell
        | TargetFilter::SpecificObject { .. }
        | TargetFilter::SpecificPlayer { .. }
        | TargetFilter::PlayerWhoChoseLabel { .. }
        | TargetFilter::PlayerMatching { .. }
        | TargetFilter::Neighbor { .. }
        | TargetFilter::ScopedPlayer
        | TargetFilter::AttachedTo
        | TargetFilter::LastCreated
        | TargetFilter::LastRevealed
        | TargetFilter::LastZoneChanged
        | TargetFilter::CostPaidObject
        | TargetFilter::AmassedArmy
        | TargetFilter::ChosenCard
        | TargetFilter::TrackedSet { .. }
        | TargetFilter::TrackedSetFiltered { .. }
        | TargetFilter::ChoiceResult
        | TargetFilter::ChoiceAssignment { .. }
        | TargetFilter::ExiledBySource
        | TargetFilter::ExiledCardByIndex { .. }
        | TargetFilter::TriggeringSpellController
        | TargetFilter::TriggeringSpellOwner
        | TargetFilter::TriggeringPlayer
        | TargetFilter::TriggeringSource
        | TargetFilter::AttackedPlayerOrPlaneswalker
        | TargetFilter::EventTarget
        | TargetFilter::TriggeringSourceController
        | TargetFilter::EventTargetController
        | TargetFilter::ParentTarget
        | TargetFilter::ParentTargetSlot { .. }
        | TargetFilter::DeclaredPlayer { .. }
        | TargetFilter::ParentTargetController
        | TargetFilter::ParentTargetOwner
        | TargetFilter::AffectedObjectOwner
        | TargetFilter::SourceChosenPlayer
        | TargetFilter::OriginalController
        | TargetFilter::OriginalSource
        | TargetFilter::PostReplacementSourceController
        | TargetFilter::PostReplacementDamageSource
        | TargetFilter::PostReplacementDamageTarget
        | TargetFilter::PostReplacementDamageTargetOwner
        | TargetFilter::DefendingPlayer { .. }
        | TargetFilter::HasChosenName
        | TargetFilter::ChosenDamageSource { .. }
        | TargetFilter::Named { .. }
        | TargetFilter::Owner
        | TargetFilter::AllPlayers => false,
    }
}

/// `TypeFilter::Any` would make this bridge a broad unfiltered count. Descend
/// through its recursive variants so nested `Any` filters cannot bypass that
/// boundary.
fn type_filter_contains_any(filter: &TypeFilter) -> bool {
    match filter {
        TypeFilter::Any => true,
        TypeFilter::Non(filter) => type_filter_contains_any(filter),
        TypeFilter::AnyOf(filters) => filters.iter().any(type_filter_contains_any),
        TypeFilter::Creature
        | TypeFilter::Land
        | TypeFilter::Artifact
        | TypeFilter::Enchantment
        | TypeFilter::Instant
        | TypeFilter::Sorcery
        | TypeFilter::Planeswalker
        | TypeFilter::Battle
        | TypeFilter::Kindred
        | TypeFilter::Scheme
        | TypeFilter::Permanent
        | TypeFilter::Card
        | TypeFilter::Subtype(_) => false,
    }
}

/// CR 205.2a: non-`Card` core types that can juxtapose with a subtype in a
/// zone-card description. `Card` / `Any` / `Subtype` / `Non` / `AnyOf` are not
/// cores for this gate — admitting them would steal `"creature cards"` /
/// `"Lesson cards"` / `"instant or sorcery cards"` onto the filtered bridge.
fn type_filter_is_non_card_core(filter: &TypeFilter) -> bool {
    match filter {
        TypeFilter::Creature
        | TypeFilter::Land
        | TypeFilter::Artifact
        | TypeFilter::Enchantment
        | TypeFilter::Instant
        | TypeFilter::Sorcery
        | TypeFilter::Planeswalker
        | TypeFilter::Battle
        | TypeFilter::Kindred
        // CR 205.2a: Scheme is a core card type distinct from `Card`.
        | TypeFilter::Scheme
        | TypeFilter::Permanent => true,
        TypeFilter::Card
        | TypeFilter::Any
        | TypeFilter::Subtype(_)
        | TypeFilter::Non(_)
        | TypeFilter::AnyOf(_) => false,
    }
}

/// CR 205.1 + CR 205.3m: a juxtaposed subtype + non-`Card` core type
/// ("Zombie creature") is a type-line conjunction, not a disjunction.
fn type_filters_are_juxtaposed_subtype_and_core(type_filters: &[TypeFilter]) -> bool {
    type_filters
        .iter()
        .any(|filter| matches!(filter, TypeFilter::Subtype(_)))
        && type_filters.iter().any(type_filter_is_non_card_core)
}

/// Only static card-description properties can be evaluated meaningfully in a
/// named card zone. The default is intentionally reject-by-default so a future
/// property cannot widen this parser without an explicit admissibility decision.
fn is_admissible_zone_card_count_property(property: &FilterProp) -> bool {
    match property {
        FilterProp::Historic
        | FilterProp::NotHistoric
        | FilterProp::HasSupertype { .. }
        | FilterProp::NotSupertype { .. }
        // CR 105.2: the number of colors is a characteristic a card has in any zone.
        | FilterProp::ColorCount { .. }
        | FilterProp::Cmc {
            value: QuantityExpr::Fixed { .. },
            ..
        } => true,
        FilterProp::AnyOf { props } => {
            !props.is_empty() && props.iter().all(is_admissible_zone_card_count_property)
        }
        FilterProp::Token
        | FilterProp::NonToken
        | FilterProp::RepresentedByCard
        | FilterProp::ControllerChoseLabel { .. }
        | FilterProp::TopmostInGraveyard { .. }
        | FilterProp::ControllerMatches { .. }
        | FilterProp::WasPlayed
        | FilterProp::CastFromZone { .. }
        | FilterProp::CastThisTurn { .. }
        | FilterProp::Attacking { .. }
        | FilterProp::Blocking
        | FilterProp::BlockingSource
        | FilterProp::CombatRelation { .. }
        | FilterProp::BlockStatus { .. }
        | FilterProp::AttackingAlone
        | FilterProp::BlockingAlone
        | FilterProp::Tapped
        | FilterProp::Untapped
        | FilterProp::IsSaddled
        | FilterProp::SaddledSource
        | FilterProp::CrewedThisTurn { .. }
        | FilterProp::ConvokedSource
        | FilterProp::ProtectorMatches { .. }
        | FilterProp::HasHasteOrControlledSinceTurnBegan
        | FilterProp::WithKeyword { .. }
        | FilterProp::HasKeywordKind { .. }
        | FilterProp::WithoutKeyword { .. }
        | FilterProp::WithoutKeywordKind { .. }
        | FilterProp::CanEnchant { .. }
        | FilterProp::Counters { .. }
        | FilterProp::Cmc { .. }
        | FilterProp::ManaValueParity { .. }
        | FilterProp::ManaCostIn { .. }
        | FilterProp::InZone { .. }
        | FilterProp::Owned { .. }
        | FilterProp::Foretold
        | FilterProp::HasAdventure
        | FilterProp::EnchantedBy
        | FilterProp::EquippedBy
        | FilterProp::AttachedTo { .. }
        | FilterProp::HasAttachment { .. }
        | FilterProp::HasAnyAttachmentOf { .. }
        | FilterProp::Another
        | FilterProp::Unpaired
        | FilterProp::OtherThanEarlierTargets
        | FilterProp::OtherThanTriggerObject
        | FilterProp::HasColor { .. }
        | FilterProp::PowerGTSource
        | FilterProp::CardTypeCount { .. }
        | FilterProp::ManaSymbolCount { .. }
        | FilterProp::IsChosenCreatureType { .. }
        | FilterProp::MostPrevalentCreatureTypeIn { .. }
        | FilterProp::IsChosenColor { .. }
        | FilterProp::IsChosenCardType
        | FilterProp::MatchesLastChosenCardPredicate
        | FilterProp::HasSingleTarget
        | FilterProp::Modal
        | FilterProp::PrepareSpell
        | FilterProp::NotColor { .. }
        | FilterProp::Suspected
        | FilterProp::Renowned
        | FilterProp::Goaded
        | FilterProp::Prepared
        | FilterProp::ToughnessGTPower
        | FilterProp::PowerExceedsBase
        | FilterProp::PtComparison { .. }
        | FilterProp::Not { .. }
        | FilterProp::InTrackedSet { .. }
        | FilterProp::Modified
        | FilterProp::DifferentNameFrom { .. }
        | FilterProp::DistinctFrom { .. }
        | FilterProp::InAnyZone { .. }
        | FilterProp::SharesQuality { .. }
        | FilterProp::WasDealtDamageThisTurn
        | FilterProp::DealtDamageThisTurn { .. }
        | FilterProp::EnteredThisTurn
        | FilterProp::ControlledContinuouslySinceTurnBegan
        | FilterProp::ZoneChangedThisTurn { .. }
        | FilterProp::AttackedThisTurn { .. }
        | FilterProp::BlockedThisTurn
        | FilterProp::FoughtThisTurn
        | FilterProp::HadToAttackThisCombat
        | FilterProp::AttackedOrBlockedThisTurn
        | FilterProp::CountersPutOnThisTurn { .. }
        | FilterProp::FaceDown
        | FilterProp::Transformed
        | FilterProp::TargetsOnly { .. }
        | FilterProp::Targets { .. }
        | FilterProp::CastWithManaFrom { .. }
        | FilterProp::CouldBeTargetedByTriggeringSpell
        | FilterProp::HasXInManaCost
        | FilterProp::HasXInActivationCost
        | FilterProp::WasKicked
        | FilterProp::HasManaAbility
        | FilterProp::HasNoAbilities
        | FilterProp::Named { .. }
        | FilterProp::SameName
        | FilterProp::SameNameAsParentTarget
        | FilterProp::SameNameAsExiledBySource
        | FilterProp::NameMatchesAnyPermanent { .. }
        | FilterProp::IsCommander
        | FilterProp::SharesCreatureTypeWithCommander
        | FilterProp::Other { .. } => false,
    }
}

/// CR 202.3: A zone-card count's numeric mana-value qualifier is valid only
/// for literal thresholds. X and contextual quantities belong to target
/// filters, not this hand/graveyard/library census class.
fn parse_zone_card_count_mana_value_suffix(input: &str) -> OracleResult<'_, Option<FilterProp>> {
    let (rest, head) = opt(alt((
        tag(" with mana value "),
        tag(" with converted mana cost "),
    )))
    .parse(input)?;
    let Some(_) = head else {
        return Ok((rest, None));
    };
    let (rest, property) = nom_filter::parse_mana_value_comparison_tail(rest)?;
    if is_admissible_zone_card_count_property(&property) {
        Ok((rest, Some(property)))
    } else {
        Err(oracle_err(input))
    }
}

/// CR 201.2a + CR 608.2k: accept the shared same-name grammar's trigger-source
/// binding and reject other bindings so the count cannot widen to every card in
/// the zone. The printed Shrine abilities bind the spell that triggered them.
fn parse_zone_card_count_name_suffix(input: &str) -> OracleResult<'_, Option<FilterProp>> {
    let (rest, head) =
        opt(terminated(tag(" "), peek(tag("with the same name as ")))).parse(input)?;
    let Some(_) = head else {
        return Ok((rest, None));
    };
    let (rest, property) = parse_search_name_reference_suffix(rest, None)?;
    if matches!(
        &property,
        FilterProp::SharesQuality { reference: Some(reference), .. }
            if **reference == TargetFilter::TriggeringSource
    ) {
        Ok((rest, Some(property)))
    } else {
        Err(oracle_err(input))
    }
}

fn add_zone_card_count_property(
    filter: Option<TargetFilter>,
    property: FilterProp,
) -> TargetFilter {
    match filter {
        None => TargetFilter::Typed(TypedFilter::default().properties(vec![property])),
        Some(TargetFilter::Typed(mut typed)) => {
            typed.properties.push(property);
            TargetFilter::Typed(typed)
        }
        Some(TargetFilter::Or { filters }) => TargetFilter::Or {
            filters: filters
                .into_iter()
                .map(|filter| add_zone_card_count_property(Some(filter), property.clone()))
                .collect(),
        },
        Some(
            filter @ (TargetFilter::None
            | TargetFilter::Any
            | TargetFilter::Player
            | TargetFilter::Controller
            | TargetFilter::SourceController
            | TargetFilter::ControllerAndControlledPermanents { .. }
            | TargetFilter::Opponent
            | TargetFilter::SelfRef
            | TargetFilter::GrantingObject { .. }
            | TargetFilter::SourceOrPaired
            | TargetFilter::Not { .. }
            | TargetFilter::And { .. }
            | TargetFilter::StackAbility { .. }
            | TargetFilter::StackSpell
            | TargetFilter::CastingSpell
            | TargetFilter::SpecificObject { .. }
            | TargetFilter::SpecificPlayer { .. }
            | TargetFilter::PlayerWhoChoseLabel { .. }
            | TargetFilter::PlayerMatching { .. }
            | TargetFilter::Neighbor { .. }
            | TargetFilter::ScopedPlayer
            | TargetFilter::AttachedTo
            | TargetFilter::LastCreated
            | TargetFilter::LastRevealed
            | TargetFilter::LastZoneChanged
            | TargetFilter::CostPaidObject
            | TargetFilter::AmassedArmy
            | TargetFilter::ChosenCard
            | TargetFilter::TrackedSet { .. }
            | TargetFilter::TrackedSetFiltered { .. }
            | TargetFilter::ChoiceResult
            | TargetFilter::ChoiceAssignment { .. }
            | TargetFilter::ExiledBySource
            | TargetFilter::ExiledCardByIndex { .. }
            | TargetFilter::TriggeringSpellController
            | TargetFilter::TriggeringSpellOwner
            | TargetFilter::TriggeringPlayer
            | TargetFilter::TriggeringSource
            | TargetFilter::AttackedPlayerOrPlaneswalker
            | TargetFilter::EventTarget
            | TargetFilter::TriggeringSourceController
            | TargetFilter::EventTargetController
            | TargetFilter::ParentTarget
            | TargetFilter::ParentTargetSlot { .. }
            | TargetFilter::DeclaredPlayer { .. }
            | TargetFilter::ParentTargetController
            | TargetFilter::ParentTargetOwner
            | TargetFilter::AffectedObjectOwner
            | TargetFilter::SourceChosenPlayer
            | TargetFilter::OriginalController
            | TargetFilter::OriginalSource
            | TargetFilter::PostReplacementSourceController
            | TargetFilter::PostReplacementDamageSource
            | TargetFilter::PostReplacementDamageTarget
            | TargetFilter::PostReplacementDamageTargetOwner
            | TargetFilter::DefendingPlayer { .. }
            | TargetFilter::HasChosenName
            | TargetFilter::ChosenDamageSource { .. }
            | TargetFilter::Named { .. }
            | TargetFilter::Owner
            | TargetFilter::AllPlayers),
        ) => TargetFilter::And {
            filters: vec![
                filter,
                TargetFilter::Typed(TypedFilter::default().properties(vec![property])),
            ],
        },
    }
}

/// Keep the scoped zone-card grammar authoritative even when it declines a
/// noun qualifier or leaves a trailing clause. A general object-count retry
/// would otherwise bypass its admissibility and full-consumption checks.
pub(crate) fn has_opponents_zone_card_count_scope(input: &str) -> bool {
    scan_at_word_boundaries(input, |word| {
        (
            terminated(parse_card_word, tag(" ")),
            parse_zone_in_or_from,
            nom::combinator::verify(parse_scoped_zone_ref, |(_, scope)| {
                *scope == CountScope::Opponents
            }),
        )
            .parse(word)
    })
    .is_some()
}

fn parse_zone_card_count(input: &str) -> OracleResult<'_, QuantityRef> {
    parse_zone_card_population(input, ZoneCardPopulationContext::ContextFree).map(|(rest, qty)| {
        (
            rest,
            qty.expect("context-free zone count has no binding step"),
        )
    })
}

#[derive(Clone, Copy)]
enum ZoneCardPopulationContext<'a> {
    ContextFree,
    WhereX(&'a PlayerAntecedents),
    Clause(&'a PlayerAntecedents),
}

pub(crate) fn parse_contextual_zone_card_count<'a>(
    input: &'a str,
    antecedents: &PlayerAntecedents,
) -> OracleResult<'a, QuantityRef> {
    let (rest, bound) =
        parse_zone_card_population(input, ZoneCardPopulationContext::Clause(antecedents))?;
    let qty = bound.map_err(|_| oracle_err(input))?;
    Ok((rest, qty))
}

/// Preserve the direct mill representation after the caller proves that
/// the quantity and mill recipient refer to the same player declaration.
pub(crate) fn legacy_anaphoric_target_zone_count(expression: &str) -> Option<QuantityRef> {
    let lower = expression.trim().trim_end_matches('.').to_ascii_lowercase();
    let (_, count) = all_consuming(preceded(
        tag("the number of "),
        parse_number_of_cards_in_target_zone,
    ))
    .parse(lower.as_str())
    .ok()?;
    Some(count)
}

fn parse_zone_card_anaphor(input: &str) -> OracleResult<'_, PlayerAnaphor> {
    alt((
        value(PlayerAnaphor::They, tag("their ")),
        value(
            PlayerAnaphor::ThatPlayer,
            parse_demonstrative_player_possessive,
        ),
    ))
    .parse(input)
}

fn parse_zone_card_population<'a>(
    input: &'a str,
    context: ZoneCardPopulationContext<'_>,
) -> OracleResult<'a, BoundPopulation<QuantityRef>> {
    let qualified_card = |input| {
        let (rest, noun) = terminated(take_until(" card"), parse_card_word).parse(input)?;
        let (filter, remainder) = parse_type_phrase_folding(noun);
        let admissible = if matches!(context, ZoneCardPopulationContext::WhereX(_)) {
            quantity_filter_has_meaningful_content(&filter)
        } else {
            // CR 105.2c + CR 109.2a: "a colorless creature card in your graveyard"
            // describes a card in that zone by its number of colors.
            matches!(&filter, TargetFilter::Typed(TypedFilter { properties, .. })
                if is_admissible_zone_card_count_filter(&filter)
                    && properties.iter().any(|property| matches!(property,
                        FilterProp::HasSupertype { .. }
                            | FilterProp::NotSupertype { .. }
                            | FilterProp::ColorCount { .. })))
        };
        if !remainder.trim().is_empty() || !admissible {
            return Err(oracle_err(input));
        }
        Ok((rest, (Vec::new(), Some(filter))))
    };
    let (rest, (card_types, base_filter)) = alt((
        map(
            terminated(parse_type_filter_list, parse_card_word),
            |types| (types, None),
        ),
        map(parse_card_word, |()| (Vec::new(), None)),
        qualified_card,
    ))
    .parse(input)?;
    let (rest, _) = tag(" in ").parse(rest)?;
    let relative_zone = |input| {
        let (rest, anaphor) = match context {
            ZoneCardPopulationContext::WhereX(_) => value(
                PlayerAnaphor::ThatPlayer,
                parse_demonstrative_player_possessive,
            )
            .parse(input)?,
            ZoneCardPopulationContext::Clause(_) => parse_zone_card_anaphor(input)?,
            ZoneCardPopulationContext::ContextFree => return Err(oracle_err(input)),
        };
        let (rest, zone) = verify(parse_zone_ref_singular, |zone: &ZoneRef| {
            zone.zone().is_per_player()
        })
        .parse(rest)?;
        Ok((rest, (anaphor, zone)))
    };
    let relative = match context {
        ZoneCardPopulationContext::WhereX(antecedents) => {
            let (rest, (anaphor, zone)) = all_consuming(relative_zone).parse(rest)?;
            Some((rest, zone, bind_player_anaphor(anaphor, antecedents)))
        }
        ZoneCardPopulationContext::Clause(antecedents) => {
            let (rest, (anaphor, zone)) = all_consuming(relative_zone).parse(rest)?;
            let owner =
                bind_player_anaphor(anaphor, antecedents).ok_or_else(|| oracle_err(input))?;
            Some((rest, zone, Some(owner)))
        }
        ZoneCardPopulationContext::ContextFree => None,
    };
    if let Some((rest, zone, owner)) = relative {
        // CR 608.2c: resolve possessives against the same antecedents as
        // subject pronouns before building the owned population.
        let bound = owner.ok_or(InvalidWhereXPlayerPopulation);
        return Ok((
            rest,
            bound.map(|owner| {
                let mut filter = base_filter.unwrap_or_else(|| {
                    let typed = |card_type| TargetFilter::Typed(TypedFilter::new(card_type));
                    match card_types.as_slice() {
                        [] => typed(TypeFilter::Card),
                        [only] => typed(only.clone()),
                        _ => TargetFilter::Or {
                            filters: card_types.into_iter().map(typed).collect(),
                        },
                    }
                });
                for property in owned_zone_props(FilterProp::InZone { zone: zone.zone() }, owner) {
                    attach_property_to_quantity_filter(&mut filter, property);
                }
                QuantityRef::ObjectCount { filter }
            }),
        ));
    }
    // CR 115.1 + CR 115.7: "card in target opponent's <zone>" / "card in target
    // player's <zone>" — possessive references the spell's player target. Only
    // applies when no card-type filters were captured (target-bound counts are
    // type-agnostic over the targeted zone). Resolves dynamically via
    // `ability.targets`. Tried before `parse_scoped_zone_ref`, which has no
    // `target opponent's` arm and would otherwise fall through to the bare
    // singular zone (`CountScope::All`) and silently misroute the count.
    if base_filter.is_none() && (card_types.is_empty() || card_types == vec![TypeFilter::Card]) {
        if let Ok((after_zone, q)) = parse_recipient_controller_hand_count(rest) {
            return Ok((after_zone, Ok(q)));
        }
        if let Ok((after_zone, q)) = parse_defending_player_hand_count(rest) {
            return Ok((after_zone, Ok(q)));
        }
    }
    if base_filter.is_none() && card_types.is_empty() {
        if let Ok((after_zone, q)) = parse_target_player_possessive_zone(rest) {
            return Ok((after_zone, Ok(q)));
        }
    }
    let (rest, (zone, scope)) = parse_scoped_zone_ref(rest)?;
    // CR 716.2: Hearth Elemental counts cards that are instants, sorceries,
    // and/or have an Adventure. Adventure cards have their permanent face's
    // types in the graveyard, so type filters alone undercount this set.
    let (rest, includes_adventure) = opt(nom::bytes::complete::tag_no_case(
        " that are instant cards, sorcery cards, and/or have an adventure",
    ))
    .parse(rest)?;
    let (card_types, filter) = if includes_adventure.is_some() {
        (
            Vec::new(),
            Some(TargetFilter::Or {
                filters: vec![
                    TargetFilter::Typed(TypedFilter::new(TypeFilter::AnyOf(vec![
                        TypeFilter::Instant,
                        TypeFilter::Sorcery,
                    ]))),
                    TargetFilter::Typed(
                        TypedFilter::card().properties(vec![FilterProp::HasAdventure]),
                    ),
                ],
            }),
        )
    } else {
        (card_types, base_filter)
    };
    let (rest, mana_value_filter) = parse_zone_card_count_mana_value_suffix(rest)?;
    let (rest, name_filter) = parse_zone_card_count_name_suffix(rest)?;
    let filter = [mana_value_filter, name_filter]
        .into_iter()
        .flatten()
        .fold(filter, |filter, property| {
            Some(add_zone_card_count_property(filter, property))
        });
    Ok((
        rest,
        Ok(QuantityRef::ZoneCardCount {
            zone,
            card_types,
            scope,
            filter,
        }),
    ))
}

fn parse_cards_in_zone_ref(input: &str) -> OracleResult<'_, QuantityRef> {
    parse_zone_card_count(input)
}

/// CR 109.2: Which of the two production type-phrase grammars an `Objects`
/// source reads with.
///
/// NOT a stylistic choice, and NOT interchangeable. Measured differences:
///
/// | phrase | Legacy | Strict |
/// |---|---|---|
/// | `creatures and planeswalkers they control` | FOLDED into one `Or[..]`, consumed whole | `Typed{Creature}`, remainder `" and planeswalkers …"` |
/// | `permanents you control and spells …` | not folded (the controller suffix intervenes) | same |
/// | `those creatures` / `them` | EMPTY `TypedFilter` + the whole input (its infallible failure shape) | `Err` |
///
/// A characteristic head that switches grammars therefore changes which cards it
/// accepts. Each head keeps the grammar it is wired to, expressed as a typed
/// parameter rather than left to whichever import happened to be in scope.
#[derive(Clone, Copy, PartialEq, Eq)]
enum TypePhraseGrammar {
    /// [`crate::parser::oracle_nom::target::parse_type_phrase`] — `" or "`-only
    /// type lists (`parse_type_list`), no ownership / token / combat-relation
    /// grammar, fails with `Err`. The colours head reads with this.
    Strict,
    /// [`crate::parser::oracle_target::parse_type_phrase_folding`] — folds
    /// `" and "` / `" and/or "` into type unions (`TYPE_SEPARATORS`) and carries
    /// ownership / token / combat-relation grammar. INFALLIBLE: on failure it
    /// yields an EMPTY `TypedFilter` plus the whole input — NOT
    /// `TargetFilter::Any`, which is why the emptiness guard in
    /// [`parse_objects_source`], not the `Any` guard, is what declines an
    /// unrecognized phrase. The card-type and subtype heads read with this.
    Legacy,
}

/// CR 109.2 + CR 400.1: How far an `Objects` source must reach.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ObjectsSourceExtent {
    /// Single-source reading: the type phrase must consume the whole "among …"
    /// clause (modulo the grandfathered trailing `.`/`,` trim).
    WholeClause,
    /// Union member: the type phrase stops at the population conjunction; the
    /// terminal anchor is supplied by the LIST, not by this arm.
    UnionMember,
}

/// CR 109.2 + CR 400.1: Is this type phrase a POPULATION rather than a bare type?
///
/// A population is anchored to a controller ("permanents you control") or to a
/// zone ("cards in your graveyard"). A bare type word ("creatures") names a
/// TYPE, not a population.
///
/// Applied under `Strict` union members (`parse_objects_source`) and by the
/// counter-census population arm (`parse_counters_on_population`, Legacy
/// reader), where it declines bare and object-relative type phrases.
fn filter_is_population_anchored(filter: &TargetFilter) -> bool {
    if filter.extract_in_zone().is_some() {
        return true;
    }
    match filter {
        TargetFilter::Typed(typed) => typed.controller.is_some(),
        TargetFilter::And { filters } | TargetFilter::Or { filters } => {
            !filters.is_empty() && filters.iter().all(filter_is_population_anchored)
        }
        TargetFilter::Not { filter } => filter_is_population_anchored(filter),
        // Every remaining variant is a LEAF that is neither controller-anchored
        // nor zone-anchored (the zone case already returned above). Enumerated
        // explicitly rather than defaulted, so a future variant that IS a
        // population anchor has to be classified here instead of being silently
        // declined. Not merged with the zone-bearing leaves above: those exit
        // through `extract_in_zone` and never reach this match.
        TargetFilter::None
        | TargetFilter::Any
        | TargetFilter::Player
        | TargetFilter::Controller
        | TargetFilter::SourceController
        | TargetFilter::ControllerAndControlledPermanents { .. }
        | TargetFilter::Opponent
        | TargetFilter::SelfRef
        | TargetFilter::GrantingObject { .. }
        | TargetFilter::SourceOrPaired
        | TargetFilter::StackAbility { .. }
        | TargetFilter::StackSpell
        | TargetFilter::SpecificObject { .. }
        | TargetFilter::SpecificPlayer { .. }
        | TargetFilter::PlayerWhoChoseLabel { .. }
        | TargetFilter::PlayerMatching { .. }
        | TargetFilter::Neighbor { .. }
        | TargetFilter::ScopedPlayer
        | TargetFilter::AttachedTo
        | TargetFilter::LastCreated
        | TargetFilter::LastRevealed
        | TargetFilter::LastZoneChanged
        | TargetFilter::CostPaidObject
        | TargetFilter::AmassedArmy
        | TargetFilter::ChosenCard
        | TargetFilter::TrackedSet { .. }
        | TargetFilter::TrackedSetFiltered { .. }
        | TargetFilter::ChoiceResult
        | TargetFilter::ChoiceAssignment { .. }
        | TargetFilter::ExiledBySource
        | TargetFilter::ExiledCardByIndex { .. }
        | TargetFilter::TriggeringSpellController
        | TargetFilter::TriggeringSpellOwner
        | TargetFilter::TriggeringPlayer
        | TargetFilter::TriggeringSource
        | TargetFilter::CastingSpell
        | TargetFilter::EventTarget
        | TargetFilter::TriggeringSourceController
        | TargetFilter::EventTargetController
        | TargetFilter::ParentTarget
        | TargetFilter::ParentTargetSlot { .. }
        | TargetFilter::DeclaredPlayer { .. }
        | TargetFilter::ParentTargetController
        | TargetFilter::ParentTargetOwner
        // CR 108.3 + CR 508.1d: per-member owner anchor — not a population
        // domain this classifier looks for.
        | TargetFilter::AffectedObjectOwner
        | TargetFilter::SourceChosenPlayer
        | TargetFilter::OriginalController
        | TargetFilter::OriginalSource
        | TargetFilter::PostReplacementSourceController
        | TargetFilter::PostReplacementDamageSource
        | TargetFilter::PostReplacementDamageTarget
        | TargetFilter::PostReplacementDamageTargetOwner
        | TargetFilter::DefendingPlayer { .. }
        | TargetFilter::AttackedPlayerOrPlaneswalker
        | TargetFilter::HasChosenName
        | TargetFilter::ChosenDamageSource { .. }
        | TargetFilter::Named { .. }
        | TargetFilter::Owner
        | TargetFilter::AllPlayers => false,
    }
}

/// CR 400.1 + CR 109.2: Does this `Objects` filter denote ONE population domain?
///
/// REASON UPDATED — the original one is obsolete. This guard was written because
/// `visit_characteristic_source` derived a single zone via `extract_in_zone` and
/// would silently drop the other leg of a cross-zone `Or`. That collapse is
/// gone: the walk now enumerates every zone in
/// [`CardTypeSetSource::population_zones`].
///
/// What remains, and what this still guards, is narrower and lives one level
/// down. `population_zones` returns a FLAT zone list for the whole filter, so it
/// cannot express "battlefield for this branch, graveyard for that one". A
/// PARTIALLY zone-constrained `Or` — `Or[Typed{Creature}, Typed{Card,
/// InZone(Graveyard)}]`, "creatures and cards in your graveyard" — yields
/// `[Graveyard]`, which is non-empty, so the battlefield default never applies
/// and the unconstrained disjunct's permanents are dropped. Refused, so the card
/// surfaces as an honest gap instead of a confident undercount. Cross-zone
/// populations ARE expressible as [`CardTypeSetSource::AnyOf`], where each
/// member carries its own zone.
///
/// (`game::quantity::filter_candidate_universe` solves the same problem the
/// other way, by recursing per branch so an unconstrained branch keeps its
/// battlefield domain. Teaching `population_zones` that shape would retire this
/// guard and widen coverage; it is deliberately NOT done here, because it
/// changes which cards parse and belongs in its own change.)
///
/// A GRAMMAR-REACHABILITY guard, not a card-driven one, and deliberately not
/// claimed to be more: measured, Legacy's `TYPE_SEPARATORS` fold of "creatures
/// and cards in your graveyard" distributes the zone across BOTH members, so
/// that particular phrase is zone-unambiguous by the time it reaches here. The
/// guard exists because nothing in the type-phrase grammar GUARANTEES that
/// distribution, and the failure it would cause is silent.
pub fn objects_filter_zone_is_unambiguous(filter: &TargetFilter) -> bool {
    match filter {
        // CR 601.2b: each disjunct is its OWN domain, so a zone-free disjunct
        // means the battlefield (CR 110.1) and genuinely conflicts with a
        // zone-bearing sibling. `None` participates in the comparison.
        TargetFilter::Or { filters } => {
            if !filters.iter().all(objects_filter_zone_is_unambiguous) {
                return false;
            }
            let mut zones = filters.iter().map(TargetFilter::extract_in_zone);
            match zones.next() {
                None => true,
                Some(first) => zones.all(|zone| zone == first),
            }
        }
        // An `And` is ONE domain intersected, not two: a zone-free conjunct adds
        // a constraint ("creature") to whatever zone its sibling names, rather
        // than contributing a second population. So `None` members are IGNORED
        // and only two DISTINCT named zones conflict — and such a conjunction is
        // empty anyway, since an object occupies one zone (CR 400.1).
        //
        // Comparing `None` here (as this arm used to, sharing the `Or` path)
        // rejected EVERY conjunction that pairs a zone-bearing member with a
        // zone-free constraint — the `And[<zone-bearing>, Typed{…}]` shape, of
        // which `linked_exile_owned_filter`'s `And[ExiledBySource,
        // Typed{Owned{You}}]` is the built example. That particular filter is
        // reached through the craft head, which returns before this guard runs,
        // so the false-reject is latent rather than card-visible today; it would
        // bite the first such conjunction that arrives via the generic
        // population grammar.
        TargetFilter::And { filters } => {
            if !filters.iter().all(objects_filter_zone_is_unambiguous) {
                return false;
            }
            let mut named = filters.iter().filter_map(TargetFilter::extract_in_zone);
            match named.next() {
                None => true,
                Some(first) => named.all(|zone| zone == first),
            }
        }
        TargetFilter::Not { filter } => objects_filter_zone_is_unambiguous(filter),
        // A `Typed` leaf carries at most one `InZone`, so it names one domain.
        TargetFilter::Typed(_) => true,
        // Every remaining variant is a LEAF: it denotes at most one zone by
        // construction, so it cannot be INTERNALLY ambiguous — ambiguity is a
        // property of composites. Enumerated rather than defaulted so that a
        // future variant denoting MULTIPLE zones has to be classified here; the
        // old `_ => true` would have called it unambiguous with no compile
        // error, which is the fail-open direction this guard exists to close.
        TargetFilter::None
        | TargetFilter::Any
        | TargetFilter::Player
        | TargetFilter::Controller
        | TargetFilter::SourceController
        | TargetFilter::ControllerAndControlledPermanents { .. }
        | TargetFilter::Opponent
        | TargetFilter::SelfRef
        | TargetFilter::GrantingObject { .. }
        | TargetFilter::SourceOrPaired
        | TargetFilter::StackAbility { .. }
        | TargetFilter::StackSpell
        | TargetFilter::SpecificObject { .. }
        | TargetFilter::SpecificPlayer { .. }
        | TargetFilter::PlayerWhoChoseLabel { .. }
        | TargetFilter::PlayerMatching { .. }
        | TargetFilter::Neighbor { .. }
        | TargetFilter::ScopedPlayer
        | TargetFilter::AttachedTo
        | TargetFilter::LastCreated
        | TargetFilter::LastRevealed
        | TargetFilter::LastZoneChanged
        | TargetFilter::CostPaidObject
        | TargetFilter::AmassedArmy
        | TargetFilter::ChosenCard
        | TargetFilter::TrackedSet { .. }
        | TargetFilter::TrackedSetFiltered { .. }
        | TargetFilter::ChoiceResult
        | TargetFilter::ChoiceAssignment { .. }
        | TargetFilter::ExiledBySource
        | TargetFilter::ExiledCardByIndex { .. }
        | TargetFilter::TriggeringSpellController
        | TargetFilter::TriggeringSpellOwner
        | TargetFilter::TriggeringPlayer
        | TargetFilter::TriggeringSource
        | TargetFilter::CastingSpell
        | TargetFilter::EventTarget
        | TargetFilter::TriggeringSourceController
        | TargetFilter::EventTargetController
        | TargetFilter::ParentTarget
        | TargetFilter::ParentTargetSlot { .. }
        | TargetFilter::DeclaredPlayer { .. }
        | TargetFilter::ParentTargetController
        | TargetFilter::ParentTargetOwner
        // CR 108.3 + CR 508.1d: per-member owner anchor — contributes no zone
        // claim, so the domain stays unambiguous like the neighboring anchors.
        | TargetFilter::AffectedObjectOwner
        | TargetFilter::SourceChosenPlayer
        | TargetFilter::OriginalController
        | TargetFilter::OriginalSource
        | TargetFilter::PostReplacementSourceController
        | TargetFilter::PostReplacementDamageSource
        | TargetFilter::PostReplacementDamageTarget
        | TargetFilter::PostReplacementDamageTargetOwner
        | TargetFilter::DefendingPlayer { .. }
        | TargetFilter::AttackedPlayerOrPlaneswalker
        | TargetFilter::HasChosenName
        | TargetFilter::ChosenDamageSource { .. }
        | TargetFilter::Named { .. }
        | TargetFilter::Owner
        | TargetFilter::AllPlayers => true,
    }
}

/// CR 601.2a + CR 112.1: the per-turn cast journal as a population —
/// "\[\<qualifier\> \]spell\[s\] you\['ve\] cast this turn".
///
/// The noun phrase is located by its VERB phrase (a typed separator, not a
/// verbatim whole-clause match), then the qualifier is read by the shared
/// spell-history filter grammar, so this arm and `QuantityRef::SpellsCast`
/// name the same population by the same rules rather than by two drifting
/// readings. A qualifier that grammar rejects makes the arm DECLINE, which is
/// what stops "permanents you control and spells" from being swallowed as a
/// journal noun.
fn parse_turn_journal_source(input: &str) -> OracleResult<'_, CardTypeSetSource> {
    let (rest, noun) = alt((
        terminated(
            take_until::<_, _, OracleError<'_>>(" you've cast this turn"),
            tag(" you've cast this turn"),
        ),
        terminated(
            take_until::<_, _, OracleError<'_>>(" you cast this turn"),
            tag(" you cast this turn"),
        ),
    ))
    .parse(input)?;
    // A bare spell noun is the unfiltered journal, mirroring
    // `parse_spell_history_clause`'s bare-noun contract.
    let filter = match noun.trim() {
        "spell" | "spells" => None,
        qualified => Some(
            super::condition::parse_spell_history_filter(qualified)
                .ok_or_else(|| oracle_err(input))?,
        ),
    };
    Ok((
        rest,
        CardTypeSetSource::TurnJournal {
            journal: TurnJournalKind::SpellsCast,
            // CR 109.4: "you've cast" is the ability controller's journal.
            scope: CountScope::Controller,
            filter,
        },
    ))
}

/// CR 400.1 + CR 607.2a + CR 608.2c: the three `cards …`-prefixed populations,
/// nested under their shared prefix so it is matched once.
fn parse_cards_prefixed_source(input: &str) -> OracleResult<'_, CardTypeSetSource> {
    preceded(
        tag("cards "),
        alt((
            map(
                preceded(tag("in "), parse_scoped_zone_ref),
                |(zone, scope)| CardTypeSetSource::Zone { zone, scope },
            ),
            value(
                CardTypeSetSource::ExiledBySource,
                preceded(tag("exiled with "), parse_exile_link_self_ref),
            ),
            parse_tracked_set_this_way_source,
        )),
    )
    .parse(input)
}

/// CR 607.2a: the self-reference naming the exile link ("~", "it", "this X").
fn parse_exile_link_self_ref(input: &str) -> OracleResult<'_, &str> {
    alt((
        tag("~"),
        tag("it"),
        preceded(
            tag("this "),
            take_while1(|c: char| c.is_ascii_alphabetic() || c == '-'),
        ),
    ))
    .parse(input)
}

/// CR 608.2c + CR 205.2a: "\<verb\> this way" → the cause-filtered chain tracked
/// set. Called with the shared `cards ` prefix already consumed.
fn parse_tracked_set_this_way_source(input: &str) -> OracleResult<'_, CardTypeSetSource> {
    let (rest, cause) = alt((
        value(ThisWayCause::Discarded, tag("discarded")),
        value(ThisWayCause::Exiled, tag("exiled")),
        value(ThisWayCause::Milled, tag("milled")),
        value(ThisWayCause::Destroyed, tag("destroyed")),
        value(ThisWayCause::Sacrificed, tag("sacrificed")),
    ))
    .parse(input)?;
    let (rest, _) = tag(" this way").parse(rest)?;
    Ok((
        rest,
        CardTypeSetSource::TrackedSet {
            set: TrackedAnaphorSource::ChainSet,
            caused_by: Some(cause),
            filter: None,
        },
    ))
}

/// CR 109.2: the `Objects` population arm — a type phrase read with the head's
/// own grammar, to the head's own extent.
fn parse_objects_source(
    input: &str,
    grammar: TypePhraseGrammar,
    extent: ObjectsSourceExtent,
) -> OracleResult<'_, CardTypeSetSource> {
    // Grandfathered structural punctuation cleanup (not dispatch), preserved from
    // the per-head combinators this arm replaces.
    let type_text = input.trim_end_matches('.').trim_end_matches(',');
    let (filter, remainder) = match grammar {
        // `(filter, remainder)`, INFALLIBLE — never transpose with the Strict arm.
        TypePhraseGrammar::Legacy => parse_type_phrase_folding(type_text),
        // `OracleResult` = `(remainder, filter)`.
        TypePhraseGrammar::Strict => {
            let (rem, filter) = super::target::parse_type_phrase(type_text)?;
            (filter, rem)
        }
    };
    objects_population_guards(input, &filter)?;
    match extent {
        ObjectsSourceExtent::WholeClause => {
            if !remainder.trim().is_empty() {
                return Err(oracle_err(input));
            }
        }
        ObjectsSourceExtent::UnionMember => {
            if grammar == TypePhraseGrammar::Strict && !filter_is_population_anchored(&filter) {
                return Err(oracle_err(input));
            }
        }
    }
    let rest = population_consumed_rest(input, type_text, remainder)?;
    Ok((rest, CardTypeSetSource::Objects { filter }))
}

/// CR 109.2 + CR 400.1: the guards every object-population reading of a type
/// phrase shares, in order — not the match-anything filter, not an empty
/// (unrecognized) phrase, and one zone domain.
fn objects_population_guards<'a>(
    input: &'a str,
    filter: &TargetFilter,
) -> Result<(), nom::Err<OracleError<'a>>> {
    // Retained from the per-head combinators this arm replaces.
    if matches!(filter, TargetFilter::Any) {
        return Err(oracle_err(input));
    }
    // BOTH grammars. The colours head already carried this guard; the card-type
    // and subtype heads relied on their whole-clause remainder check instead,
    // which is not available in `UnionMember` extent. It is load-bearing there:
    // Legacy's infallible failure shape is an EMPTY `TypedFilter` plus the WHOLE
    // input, so without this a union member would "match" while consuming
    // nothing and contributing an empty population.
    if !quantity_filter_has_meaningful_content(filter) {
        return Err(oracle_err(input));
    }
    // CR 400.1 + CR 109.2: both grammars, both extents — a partially
    // zone-constrained fold has no single correct zone list, so it would drop
    // its unconstrained branch. See `objects_filter_zone_is_unambiguous`.
    if !objects_filter_zone_is_unambiguous(filter) {
        return Err(oracle_err(input));
    }
    Ok(())
}

/// The unconsumed tail of `input` once a type-phrase reader has read
/// `type_text` (a leading slice of `input`) down to `remainder`.
fn population_consumed_rest<'a>(
    input: &'a str,
    type_text: &'a str,
    remainder: &'a str,
) -> Result<&'a str, nom::Err<OracleError<'a>>> {
    // `type_text` is a leading slice of `input` (only trailing `.`/`,` trimmed).
    // The consumed prefix is whatever `type_text` has in front of `remainder` —
    // derived by STRIPPING the remainder rather than by subtracting lengths.
    //
    // The two grammars establish that relationship differently, and only one of
    // them guarantees it. `Strict` returns a nom remainder, which is a genuine
    // byte suffix. `Legacy` hand-builds its `(filter, remainder)` pair, and no
    // signature or contract says the remainder is a suffix of what it was given.
    // Under length subtraction a re-derived or trimmed `Legacy` remainder either
    // panics on underflow or, worse, silently yields a wrong offset that
    // over-consumes the population. `strip_suffix` fails CLOSED instead: no
    // suffix relationship, no source.
    // Nothing here consumes input or decides a branch: both grammars have
    // already run, and this only measures how much of `type_text` they took. A
    // combinator cannot express the question, because the text was read by a
    // foreign (Legacy) reader whose returned remainder is the only evidence of
    // its own consumption.
    // allow-noncombinator: structural offset derivation from an already-parsed remainder, not parsing dispatch.
    let Some(consumed) = type_text.strip_suffix(remainder) else {
        return Err(oracle_err(input));
    };
    Ok(&input[consumed.len()..])
}

/// CR 109.2 + CR 400.1 + CR 601.2a: the single-source population grammar — one
/// arm per population, nested by prefix.
///
/// The journal arm is ordered BEFORE the objects arm so "noncreature spells
/// you've cast this turn" is not mis-consumed as a type phrase.
fn parse_source_arms(
    input: &str,
    grammar: TypePhraseGrammar,
    extent: ObjectsSourceExtent,
) -> OracleResult<'_, CardTypeSetSource> {
    alt((
        parse_cards_prefixed_source,
        parse_turn_journal_source,
        |i| parse_objects_source(i, grammar, extent),
    ))
    .parse(input)
}

/// CR 109.2: the population conjunction. Longest-first so `" and/or "` is not
/// mis-split by `" and "`.
fn parse_population_conjunction(input: &str) -> OracleResult<'_, ()> {
    value((), alt((tag(" and/or "), tag(" and ")))).parse(input)
}

/// CR 608.2c: the end of an "among …" clause. A `peek`, so the remainder is left
/// for the caller — a sentence-continuation `" and "` must stay parseable.
fn parse_clause_terminal(input: &str) -> OracleResult<'_, ()> {
    value((), peek(alt((eof, tag("."), tag(","))))).parse(input)
}

/// CR 109.2: the population grammar, in two tiers.
///
/// The UNION tier is tried first (longest match): two or more population members
/// joined by `" and "` / `" and/or "`, anchored by a clause terminal. If it does
/// not form, the single-source tier is byte-for-byte the grammar each head had
/// before, including its partial-consumption behavior — which is what keeps a
/// sentence-continuation `" and "` (the goyf family's "… and its toughness is
/// equal to that number plus 1") returned to the caller instead of eaten.
fn parse_characteristic_set_source_list(
    input: &str,
    grammar: TypePhraseGrammar,
) -> OracleResult<'_, CardTypeSetSource> {
    alt((
        map_res(
            terminated(
                nom::combinator::verify(
                    separated_list1(parse_population_conjunction, move |i| {
                        parse_source_arms(i, grammar, ObjectsSourceExtent::UnionMember)
                    }),
                    |members: &Vec<CardTypeSetSource>| members.len() >= 2,
                ),
                parse_clause_terminal,
            ),
            |members| CardTypeSetSource::any_of(members).ok_or(()),
        ),
        move |i| parse_source_arms(i, grammar, ObjectsSourceExtent::WholeClause),
    ))
    .parse(input)
}

/// CR 205.2a: "card type\[s\] among \<population\>" →
/// [`QuantityRef::DistinctCardTypes`].
///
/// One combinator over the shared population grammar, replacing the three
/// per-population heads (`… among cards in <zone>`, `… among cards exiled with
/// ~`, `… among <type phrase>`) that had drifted into a product form. Reads with
/// [`TypePhraseGrammar::Legacy`], the grammar this head has always used.
fn parse_distinct_card_types_among(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, _) = tag("card type").parse(input)?;
    let (rest, _) = opt(tag("s")).parse(rest)?;
    let (rest, _) = tag(" among ").parse(rest)?;
    let (rest, source) = parse_characteristic_set_source_list(rest, TypePhraseGrammar::Legacy)?;
    Ok((rest, QuantityRef::DistinctCardTypes { source }))
}

/// CR 205.2a + CR 607.2a: "card type\[s\] they share with \<population\>" →
/// [`QuantityRef::SharedCardTypes`].
///
/// The cemetery-prowler reading — "for each card type they share with cards
/// exiled with ~" counts the intersection of the spell's own card types with the
/// population's, NOT the population's distinct-type count. Shares the same
/// population grammar as [`parse_distinct_card_types_among`] but lowers to the
/// intersection variant, so the two separators are not collapsed.
fn parse_shared_card_types_with(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, _) = tag("card type").parse(input)?;
    let (rest, _) = opt(tag("s")).parse(rest)?;
    let (rest, _) = tag(" they share with ").parse(rest)?;
    let (rest, source) = parse_characteristic_set_source_list(rest, TypePhraseGrammar::Legacy)?;
    Ok((rest, QuantityRef::SharedCardTypes { source }))
}

fn zone_ref_to_zone(zone: ZoneRef) -> Zone {
    match zone {
        ZoneRef::Graveyard => Zone::Graveyard,
        ZoneRef::Exile => Zone::Exile,
        ZoneRef::Library => Zone::Library,
        ZoneRef::Hand => Zone::Hand,
    }
}

fn scoped_zone_card_filter(zone: ZoneRef, scope: CountScope) -> TargetFilter {
    let mut filter = TypedFilter::new(TypeFilter::Card).properties(vec![FilterProp::InZone {
        zone: zone_ref_to_zone(zone),
    }]);
    filter.controller = match scope {
        CountScope::Controller | CountScope::Owner => Some(ControllerRef::You),
        CountScope::Opponents => Some(ControllerRef::Opponent),
        CountScope::All => None,
        CountScope::ScopedPlayer => Some(ControllerRef::ScopedPlayer),
        CountScope::SourceChosenPlayer => None,
    };
    TargetFilter::Typed(filter)
}

fn parse_distinct_permanent_types_in_zone(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, _) = tag("permanent type").parse(input)?;
    let (rest, _) = opt(tag("s")).parse(rest)?;
    let (rest, _) = tag(" among cards in ").parse(rest)?;
    let (rest, (zone, scope)) = parse_scoped_zone_ref(rest)?;
    Ok((
        rest,
        // CR 110.4: permanent types are the six battlefield-capable card types.
        QuantityRef::ObjectCountDistinct {
            filter: scoped_zone_card_filter(zone, scope),
            qualities: vec![SharedQuality::PermanentType],
        },
    ))
}

/// CR 608.2c + CR 205.2a: "card type[s] among cards \<verb\> this way" → distinct
/// card types among the chain tracked set, cause-filtered to \<verb\> (Occult
/// Epiphany #3307).
///
/// DELIBERATELY NOT merged into [`parse_distinct_card_types_among`]. Its two
/// external callers — `oracle_effect::token`'s "for each … this way" token
/// context and `oracle_quantity`'s `TrackedSetSize` fallback chain — both
/// deliberately restrict the source axis to the tracked set and both gate on
/// whole consumption. Repointing this symbol at the merged combinator would
/// silently give both call sites `Zone` / `Objects` / `TurnJournal` / `AnyOf`
/// sources inside a "this way" context, changing what a token count means.
/// Preserving the NAME is insufficient; the narrow CONTRACT is the point.
pub(crate) fn parse_distinct_card_types_among_tracked_set(
    input: &str,
) -> OracleResult<'_, QuantityRef> {
    let (rest, _) = tag("card type").parse(input)?;
    let (rest, _) = opt(tag("s")).parse(rest)?;
    let (rest, _) = tag(" among cards ").parse(rest)?;
    let (rest, source) = parse_tracked_set_this_way_source(rest)?;
    Ok((rest, QuantityRef::DistinctCardTypes { source }))
}

/// CR 205.3 + CR 604.3: "different subtype[s] [other than creature types] among
/// cards in <zone>" / "... among <objects>" → [`QuantityRef::DistinctSubtypes`].
///
/// The subtype peer of [`parse_distinct_card_types_in_zone`] /
/// [`parse_distinct_card_types_among_objects`]: same `among cards in <zone>` /
/// `among <type-phrase>` source axis, but tallies distinct `subtypes` (CR 205.3)
/// instead of card types (CR 205.2). The optional "other than creature types"
/// rider (CR 205.3m) sets `exclude = CreatureTypes` — Subgoyf: "the number of
/// different subtypes other than creature types among cards in all graveyards".
/// Combinator-composed from `alt`/`opt` — no string dispatch.
fn parse_distinct_subtypes_among(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, _) = tag("different subtype").parse(input)?;
    let (rest, _) = opt(tag("s")).parse(rest)?;
    // CR 205.3m: "other than creature types" narrows the count to non-creature
    // subtypes. Absent → count every distinct subtype value.
    let (rest, exclude) = map(opt(tag(" other than creature types")), |o| {
        o.map_or(SubtypeExclusion::None, |_| SubtypeExclusion::CreatureTypes)
    })
    .parse(rest)?;
    let (rest, _) = tag(" among ").parse(rest)?;
    // CR 400.1 / CR 109.2 / CR 601.2a: the shared population grammar. Reads with
    // `TypePhraseGrammar::Legacy`, the grammar this head has always used.
    let (rest, source) = parse_characteristic_set_source_list(rest, TypePhraseGrammar::Legacy)?;
    Ok((
        rest,
        QuantityRef::DistinctSubtypes {
            source,
            exclude,
            restrict: None,
        },
    ))
}

/// CR 205.3: "\<category\> type\[s\] among \<population\>" →
/// [`QuantityRef::DistinctSubtypes`] with `restrict: Some(set)`.
///
/// The category-restricted dual of [`parse_distinct_subtypes_among`]: Tam, the
/// Possibility ("the number of planeswalker types among planeswalkers you
/// control", CR 205.3j) and Hoshi Sato / Saavik ("creature types among
/// non-Borg creatures you control", CR 205.3m). Reads with
/// [`TypePhraseGrammar::Legacy`] — REQUIRED, not Strict: "non-Borg creatures
/// you control" needs Legacy's `classify_negation` (unknown →
/// `Non(Subtype(..))`). Only the two attested heads bind; unprinted heads
/// ("land types", "artifact types", ...) fail closed (no producer).
/// Combinator-composed from `alt`/`value`/`opt` — no string dispatch.
fn parse_distinct_category_subtypes_among(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, set) = alt((
        value(SubtypeSet::Creature, tag("creature")),
        value(SubtypeSet::Planeswalker, tag("planeswalker")),
    ))
    .parse(input)?;
    let (rest, _) = tag(" type").parse(rest)?;
    let (rest, _) = opt(tag("s")).parse(rest)?;
    let (rest, _) = tag(" among ").parse(rest)?;
    let (rest, source) = parse_characteristic_set_source_list(rest, TypePhraseGrammar::Legacy)?;
    Ok((
        rest,
        QuantityRef::DistinctSubtypes {
            source,
            exclude: SubtypeExclusion::None,
            restrict: Some(set),
        },
    ))
}

/// CR 122.1: Parse "different kind[s] of counters {on|among} <filter>" after
/// "the number of" → [`QuantityRef::DistinctCounterKindsAmong`].
///
/// Dynamic-quantity counterpart to `parse_for_each_distinct_counter_kinds_among`
/// (which covers the "for each kind of counter on/among <filter>" repeat-source
/// reading): same counter-kind cardinality, reached from the "where X is the
/// number of …" CDA quantity path instead of a `repeat_for` loop. Perrie, the
/// Pulverizer: "X is the number of different kinds of counters among permanents
/// you control". Combinator-composed — no string dispatch.
fn parse_distinct_counter_kinds_among_tail(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, _) = tag("different kind").parse(input)?;
    let (rest, _) = opt(tag("s")).parse(rest)?;
    let (rest, _) = tag(" of counter").parse(rest)?;
    let (rest, _) = opt(tag("s")).parse(rest)?;
    let (rest, _) = tag(" ").parse(rest)?;
    let (rest, _) = alt((tag("on "), tag("among "))).parse(rest)?;
    let (filter, remainder) = parse_type_phrase_folding(rest);
    if matches!(filter, TargetFilter::Any) || !remainder.trim().is_empty() {
        return Err(nom::Err::Error(nom::error::Error::new(
            input,
            nom::error::ErrorKind::Fail,
        )));
    }
    Ok(("", QuantityRef::DistinctCounterKindsAmong { filter }))
}

/// CR 500: "turns you've taken this game" → [`QuantityRef::TurnsTaken`] (Control
/// Win Condition CDA). The parser already emits `TurnsTaken` for casting
/// prohibitions (oracle_casting.rs); this arm reaches it from the CDA
/// "the number of " quantity path. The "this game" tail is optional so the
/// possessor-qualified "turns you've/you have taken" phrase always parses.
fn parse_turns_taken_this_game(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, _) = tag("turns ").parse(input)?;
    let (rest, _) = alt((tag("you've taken"), tag("you have taken"))).parse(rest)?;
    let (rest, _) = opt(tag(" this game")).parse(rest)?;
    Ok((rest, QuantityRef::TurnsTaken))
}

/// CR 406.6 + CR 607.1: Parse bare "cards exiled with ~" (or "cards exiled with this X")
/// → `QuantityRef::CardsExiledBySource`.
///
/// Reached after a parent combinator (typically `parse_there_are_conditions` after
/// "there are N [or more] ") has consumed the leading quantity. Composes with
/// `StaticCondition::QuantityComparison` to express thresholds over the source's
/// linked-exile pile (Veteran Survivor: "three or more cards exiled with ~").
fn parse_cards_exiled_with_source(input: &str) -> OracleResult<'_, QuantityRef> {
    // CR 406.6 + CR 607.2a + CR 205.2a: "[<type phrase>] cards exiled with
    // <self>" — the bare head ("cards exiled with ~") counts every linked
    // card; a type infix ("creature cards exiled with ~" — Negative Zone
    // Portal) narrows via the shared zone-count type-text authority (the
    // same Or-flattening "instant and/or sorcery" reading ZoneCardCount
    // uses). An infix that yields no types declines rather than silently
    // counting everything, so neighboring heads ("all cards exiled with ~",
    // the share-quality arm's) keep routing past this production.
    if let Ok((after_types, type_text)) =
        take_until::<_, _, OracleError<'_>>(" cards exiled with ").parse(input)
    {
        let (rest, _) = tag::<_, _, OracleError<'_>>(" cards exiled with ").parse(after_types)?;
        let (rest, _) = parse_exile_link_self_ref(rest)?;
        let card_types = super::condition::parse_zone_card_type_text(type_text);
        if card_types.is_empty() {
            return Err(oracle_err(input));
        }
        return Ok((rest, QuantityRef::CardsExiledBySource { card_types }));
    }
    let (rest, _) = tag("cards exiled with ").parse(input)?;
    let (rest, _) = parse_exile_link_self_ref(rest)?;
    Ok((
        rest,
        QuantityRef::CardsExiledBySource {
            card_types: Vec::new(),
        },
    ))
}

/// Parse "opponents" / "opponents you have" after "the number of".
fn parse_number_of_opponents(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, _) = tag("opponents").parse(input)?;
    Ok((
        rest,
        QuantityRef::PlayerCount {
            filter: PlayerFilter::Opponent,
        },
    ))
}

/// CR 104.3 + CR 104.5: A player who has lost the game is counted after leaving
/// the game for effects that refer to players who have lost.
fn parse_lost_game_player_count(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, _) = alt((tag("players "), tag("player "))).parse(input)?;
    let (rest, _) = alt((tag("who "), tag("that "))).parse(rest)?;
    let (rest, _) = alt((tag("has "), tag("have "))).parse(rest)?;
    let (rest, _) = tag("lost the game").parse(rest)?;
    Ok((
        rest,
        QuantityRef::PlayerCount {
            filter: PlayerFilter::HasLostTheGame,
        },
    ))
}

/// CR 119.3: Which direction of this-turn life change a "for each" player
/// predicate reads. A parse-local axis, not an engine type: the two values
/// select between existing `PlayerFilter` / `QuantityRef` carriers below and
/// never reach the AST themselves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LifeChangeDirection {
    Lost,
    Gained,
}

/// CR 119.3 + CR 608.2c + CR 608.2h: Parse a "for each" player-population
/// clause qualified by a life-change predicate — "(of your) opponents who
/// lost/gained life this turn" and "players who lost/gained life this turn".
/// Reached by the for-each clause path (Belbe, Corrupted Observer: "{C}{C} for
/// each of your opponents who lost life this turn"; Reaper's Scythe: "put a
/// soul counter on this Equipment for each player who lost life this turn").
/// Population and direction are independent `alt()` axes — no permutation
/// enumeration. The possessive "of your "/"of " prefix is part of the OPPONENT
/// arm only: "for each of your opponents who …" is the printed grammar, while
/// the all-players spelling is bare ("for each player who …"); no card says
/// "of your players who …".
///
/// The two populations carry the same predicate but different existing wire
/// forms: the opponent spellings keep their dedicated
/// `PlayerFilter::OpponentLostLife` / `OpponentGainedLife` variants (their
/// historical representation, byte-identical card data), while the
/// all-players spelling composes the general per-candidate attribute
/// predicate `PlayerFilter::PlayerAttribute` with
/// `QuantityRef::LifeLost` / `LifeGained` compared `GE 1`
/// ("lost/gained life this turn" is `> 0`). That is the same
/// `PlayerRelation::All` census `parse_for_each_graveyard_size_clause` uses,
/// and it correctly includes the ability's controller — "each player" is not
/// "each opponent".
fn parse_for_each_life_change_players(input: &str) -> OracleResult<'_, QuantityRef> {
    // Population axis: singular and plural spellings of the same population
    // resolve identically (Gev, Scaled Scorch's singular "opponent who lost
    // life this turn" and Belbe's plural "opponents who …").
    let (rest, relation) = alt((
        preceded(
            opt(alt((tag("of your "), tag("of ")))),
            value(
                PlayerRelation::Opponent,
                alt((tag("opponents "), tag("opponent "))),
            ),
        ),
        value(PlayerRelation::All, alt((tag("players "), tag("player ")))),
    ))
    .parse(input)?;
    let (rest, direction) = alt((
        value(LifeChangeDirection::Lost, tag("who lost life this turn")),
        value(
            LifeChangeDirection::Gained,
            tag("who gained life this turn"),
        ),
    ))
    .parse(rest)?;
    let filter = match (relation, direction) {
        (PlayerRelation::Opponent, LifeChangeDirection::Lost) => PlayerFilter::OpponentLostLife,
        (PlayerRelation::Opponent, LifeChangeDirection::Gained) => PlayerFilter::OpponentGainedLife,
        (PlayerRelation::All, direction) => PlayerFilter::PlayerAttribute {
            relation,
            attr: Box::new(match direction {
                LifeChangeDirection::Lost => QuantityRef::LifeLost {
                    player: PlayerScope::ScopedPlayer,
                    window: TurnWindow::ThisTurn,
                },
                LifeChangeDirection::Gained => QuantityRef::LifeGained {
                    basis: LifeGainBasis::ThisTurn(PlayerScope::ScopedPlayer),
                },
            }),
            comparator: Comparator::GE,
            value: Box::new(QuantityExpr::Fixed { value: 1 }),
        },
        // The population axis above yields only Opponent or All; a Controller
        // population has no "for each player" reading and is not constructible
        // here. Fail closed rather than fabricate a filter.
        (PlayerRelation::Controller, _) => {
            return Err(oracle_err(input));
        }
    };
    Ok((rest, QuantityRef::PlayerCount { filter }))
}

/// CR 119.3 (+ CR 601.2f for the cost reductions): "for each 1 life … this
/// turn" counts the life each player lost or gained this turn, not the number
/// of objects or a single triggering event.
/// The phrase tables `parse_life_lost_ref` / `parse_life_gained_ref` are not
/// reused here: they also accept the duration-stripped "life you lost", which
/// after "1 " is `parse_for_each_one_life_changed`'s event-scoped class. This
/// grammar requires the literal "this turn", so it never claims that class.
fn parse_for_each_one_life_changed_this_turn(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, _) = alt((tag("1 life "), tag("one life "))).parse(input)?;
    let (rest, player) = alt((
        value(
            PlayerScope::Opponent {
                aggregate: AggregateFunction::Sum,
            },
            tag("your opponents have "),
        ),
        value(PlayerScope::Controller, tag("you ")),
    ))
    .parse(rest)?;
    alt((
        value(
            QuantityRef::LifeLost {
                player: player.clone(),
                window: TurnWindow::ThisTurn,
            },
            tag("lost this turn"),
        ),
        value(
            QuantityRef::LifeGained {
                basis: LifeGainBasis::ThisTurn(player),
            },
            tag("gained this turn"),
        ),
    ))
    .parse(rest)
}

/// CR 119.3 + CR 603.2c: "1 life you gained" / "1 life you lost" — the per-1
/// multiplier in a "for each 1 life you gained/lost" clause on a
/// `Whenever you gain/lose life` trigger. The triggering `GameEvent::LifeChanged`
/// carries the gained/lost magnitude, which `EventContextAmount` resolves via
/// `extract_amount_from_event` (`game/targeting.rs`: `LifeChanged` => `amount.abs()`).
/// The leading "1 "/"one " disambiguates from the duration class "life you
/// gained/lost this turn" (`LifeGained`/`LifeLost`), whose
/// "for each 1 life ... this turn" form `parse_for_each_one_life_changed_this_turn`
/// claims first, and from Blood Tyrant's "1 life lost or gained this way" (no
/// "you"; handled by the `TrackedSetSize` "this way" block). The subject is
/// the triggering player either way: "you" on the controller's own trigger,
/// the anaphoric "they" on a trigger about another player ("that player loses
/// 2 life for each 1 life they gained" — False Cure).
fn parse_for_each_one_life_changed(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, _) = alt((tag("1 life "), tag("one life "))).parse(input)?;
    let (rest, _) = alt((tag("you "), tag("they "))).parse(rest)?;
    value(
        QuantityRef::EventContextAmount,
        alt((tag("gained"), tag("lost"))),
    )
    .parse(rest)
}

/// Parse "your life total".
fn parse_life_total_ref(input: &str) -> OracleResult<'_, QuantityRef> {
    value(
        QuantityRef::LifeTotal {
            player: PlayerScope::Controller,
        },
        tag("your life total"),
    )
    .parse(input)
}

/// CR 700.8: Standalone "your party" phrasings → `QuantityRef::PartySize`.
///
/// Covers the surface forms used by ZNR Party cards as full-quantity
/// expressions (not the post-"for each" form, which is handled by
/// [`parse_creature_in_party_for_each`]):
/// - `"your party's size"` (Cleric of Life's Bond, Coveted Prize, Tazri…)
/// - `"the size of your party"` (rarer rewording)
///
/// Composes a single `tag` per phrasing under one `alt` — no permutation
/// enumeration. The possessive axis is intentionally limited to `your` here:
/// no printed card today reads "an opponent's party's size", so the
/// `PlayerScope::Opponent { .. }` branch is unlocked at the type layer
/// without needing dedicated parser surface.
fn parse_party_size_ref(input: &str) -> OracleResult<'_, QuantityRef> {
    value(
        QuantityRef::PartySize {
            player: PlayerScope::Controller,
        },
        alt((tag("your party's size"), tag("the size of your party"))),
    )
    .parse(input)
}

/// CR 700.8: Inner form reached after `parse_the_number_of` has consumed
/// `"the number of "` — recognizes `"creatures in your party"` and the
/// (rare) singular `"creature in your party"`. Returns `PartySize`
/// (`PlayerScope::Controller`); see [`parse_party_size_ref`] for the
/// possessive-axis discussion.
fn parse_creatures_in_your_party_tail(input: &str) -> OracleResult<'_, QuantityRef> {
    value(
        QuantityRef::PartySize {
            player: PlayerScope::Controller,
        },
        alt((
            tag("creatures in your party"),
            tag("creature in your party"),
        )),
    )
    .parse(input)
}

/// CR 700.8: Reached after `for each ` has been consumed. Recognizes
/// `"creature in your party"` (singular per Oracle templating) and returns
/// the party-size ref so "for each creature in your party" composes to the
/// same scaling expression as "equal to your party's size".
fn parse_creature_in_party_for_each(input: &str) -> OracleResult<'_, QuantityRef> {
    value(
        QuantityRef::PartySize {
            player: PlayerScope::Controller,
        },
        alt((
            tag("creature in your party"),
            tag("creatures in your party"),
        )),
    )
    .parse(input)
}

pub(crate) fn parse_card_word(input: &str) -> OracleResult<'_, ()> {
    value(
        (),
        alt((tag(" cards"), tag(" card"), tag("cards"), tag("card"))),
    )
    .parse(input)
}

/// Parse a list of type filters joined by `" and "`, `" or "`, or `" and/or "`.
///
/// CR 604.3: In zone-count contexts ("two or more instant and/or sorcery cards
/// in your graveyard"), the joining conjunction is semantically a disjunction
/// — a card matches if it has any of the listed types. The result
/// `Vec<TypeFilter>` is consumed by `game::quantity::matches_zone_card_filter`,
/// which uses `.iter().any(...)` (logical OR).
///
/// All three separators (`and`, `or`, `and/or`) are accepted so the combinator
/// covers the grammatical variants Wizards uses across templating eras
/// (e.g. "instant and/or sorcery", "instant or sorcery", "creatures and
/// artifacts"). The longest-prefix-first ordering (`and/or` before `and`) is
/// load-bearing — without it, `tag(" and ")` would consume the `" and "` head
/// of `" and/or "` and the `/or` tail would derail `parse_type_filter_word`.
pub(crate) fn parse_type_filter_list(input: &str) -> OracleResult<'_, Vec<TypeFilter>> {
    let (mut rest, first) = parse_type_filter_word(input)?;
    let mut filters = vec![first];
    loop {
        let sep = tag::<_, _, OracleError<'_>>(" and/or ")
            .parse(rest)
            .or_else(|_| tag::<_, _, OracleError<'_>>(" and ").parse(rest))
            .or_else(|_| tag::<_, _, OracleError<'_>>(" or ").parse(rest));
        let Ok((next_rest, _)) = sep else { break };
        let Ok((after_type, next)) = parse_type_filter_word(next_rest) else {
            break;
        };
        filters.push(next);
        rest = after_type;
    }
    Ok((rest, filters))
}

pub(crate) fn parse_zone_ref_singular(input: &str) -> OracleResult<'_, ZoneRef> {
    alt((
        value(ZoneRef::Graveyard, tag("graveyard")),
        value(ZoneRef::Exile, tag("exile")),
        value(ZoneRef::Library, tag("library")),
        value(ZoneRef::Hand, tag("hand")),
    ))
    .parse(input)
}

fn parse_zone_ref_plural(input: &str) -> OracleResult<'_, ZoneRef> {
    alt((
        value(ZoneRef::Graveyard, tag("graveyards")),
        value(ZoneRef::Exile, tag("exiles")),
        value(ZoneRef::Library, tag("libraries")),
        value(ZoneRef::Hand, tag("hands")),
    ))
    .parse(input)
}

/// CR 614.12a, Nameless-Race-local: "their \<zone-plural\>" — the opponents'
/// zones, bound positionally to the "your opponents" named in the payment
/// cap's left half. Deliberately NOT registered in any global alt: the bare
/// "their" possessive stays TargetPlayer-anaphoric everywhere else (see
/// `parse_self_possessive`'s "their" arm, which reads the ability source).
/// Sole caller: the Nameless cap composer in `oracle_replacement.rs`.
pub(crate) fn parse_their_opponents_zone_ref(
    input: &str,
) -> OracleResult<'_, (ZoneRef, CountScope)> {
    map(preceded(tag("their "), parse_zone_ref_plural), |zone| {
        (zone, CountScope::Opponents)
    })
    .parse(input)
}

fn parse_scoped_zone_ref(input: &str) -> OracleResult<'_, (ZoneRef, CountScope)> {
    alt((
        map(preceded(tag("your "), parse_zone_ref_singular), |zone| {
            (zone, CountScope::Controller)
        }),
        map(
            preceded(
                (opt(tag("your ")), parse_opponents_possessive),
                parse_zone_ref_plural,
            ),
            |zone| (zone, CountScope::Opponents),
        ),
        // CR 613.1: "the chosen player's <zone>" — the player persisted on the
        // source via an earlier "choose a player" (Haunting Apparition:
        // "green creature cards in the chosen player's graveyard"). Placed on the
        // shared scoped-zone path so card-type/color filters compose uniformly,
        // rather than a separate unfiltered-only arm.
        map(
            preceded(tag("the chosen player's "), parse_zone_ref_singular),
            |zone| (zone, CountScope::SourceChosenPlayer),
        ),
        map(preceded(tag("all "), parse_zone_ref_plural), |zone| {
            (zone, CountScope::All)
        }),
        map(parse_zone_ref_singular, |zone| (zone, CountScope::All)),
    ))
    .parse(input)
}

/// Parse the possessive form of a source self-reference: "its", "~'s",
/// "this creature's", "this card's", or a gendered/plural pronoun ("his",
/// "her", "their").
///
/// CR 208.3 + CR 608.2k: A creature's ability that says "his power" / "her
/// power" / "their power" refers to that same source object's power (recently
/// templated this way on Marvel's Spider-Man cards such as Iron Fist, Living
/// Weapon). The gendered/plural pronouns are interchangeable with the neuter
/// "its" for the purpose of referencing the ability's own source — modern
/// templating used "its" exclusively, so admitting the gendered forms here
/// keeps the whole "his/her/their <characteristic>" class on one path rather
/// than special-casing one card.
pub(crate) fn parse_self_possessive(input: &str) -> OracleResult<'_, ()> {
    value(
        (),
        alt((
            tag("its"),
            tag("~'s"),
            tag("this creature's"),
            tag("this card's"),
            tag("his"),
            tag("her"),
            tag("their"),
        )),
    )
    .parse(input)
}

/// Parse a self-possessive characteristic: power, toughness, or loyalty.
///
/// CR 400.7 + CR 208.3: Scavenge and other graveyard-activated effects reference
/// the source via "this card's power" because the source is a card (not a
/// creature) when the ability is activated. `SelfPower` is LKI-aware at
/// resolution time (see `game/quantity.rs`). CR 306.5c makes a planeswalker's
/// loyalty its number of loyalty counters, represented by `CountersOn` rather
/// than a new characteristic reference. See `parse_self_possessive` for the
/// gendered-pronoun rationale.
pub(crate) fn parse_self_characteristic_ref(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, _) = parse_self_possessive(input)?;
    alt((
        value(
            QuantityRef::Power {
                scope: ObjectScope::Source,
                target_slot: crate::types::ability::PowerTargetSlot::Derived,
            },
            tag(" power"),
        ),
        value(
            QuantityRef::Toughness {
                scope: ObjectScope::Source,
            },
            tag(" toughness"),
        ),
        value(
            QuantityRef::CountersOn {
                scope: ObjectScope::Source,
                counter_type: Some(CounterType::Loyalty),
            },
            tag(" loyalty"),
        ),
    ))
    .parse(rest)
}

/// CR 608.2k: possessive-PRONOUN characteristic bound to a caller-supplied
/// owner ("its"/"his"/"her"/"their power|toughness|loyalty|mana value").
/// The owner-threaded twin of [`parse_self_characteristic_ref`]: identical
/// characteristic arms, but the scope comes from the parse context (set by
/// `parse_where_x_quantity_expression_with_owner` for boon-granted "it"/"that"
/// tails, or by the where-X antecedent rung in a trigger body whose "it" names
/// the trigger event's object; in both the pronoun names the triggering
/// object) instead of being hardcoded to `Source`.
///
/// The pronoun set is DELIBERATELY narrower than [`parse_self_possessive`]:
/// only the four genuinely anaphoric surfaces are accepted here. Explicit
/// self-references ("~'s", "this creature's", "this card's") name the ability
/// source regardless of clause position, so they must keep their `Source`
/// binding even in owner mode — accepting them here would corrupt that.
/// Mana value mirrors the `" mana value"` / `" converted mana cost"` synonym
/// pair of the possessive mana-value arm below (CR 202.3).
pub(crate) fn parse_pronoun_characteristic_ref_with_scope(
    input: &str,
    scope: ObjectScope,
) -> OracleResult<'_, QuantityRef> {
    let (rest, _) = alt((tag("its"), tag("his"), tag("her"), tag("their"))).parse(input)?;
    alt((
        value(
            QuantityRef::Power {
                scope,
                target_slot: crate::types::ability::PowerTargetSlot::Derived,
            },
            tag(" power"),
        ),
        value(QuantityRef::Toughness { scope }, tag(" toughness")),
        value(
            QuantityRef::CountersOn {
                scope,
                counter_type: Some(CounterType::Loyalty),
            },
            tag(" loyalty"),
        ),
        value(
            QuantityRef::ObjectManaValue { scope },
            alt((tag(" mana value"), tag(" converted mana cost"))),
        ),
    ))
    .parse(rest)
}

/// CR 122.1 + CR 608.2k: "the number of [kind] counters on it", counted on `scope`.
/// `~` doesn't match, so it keeps naming the source.
pub(crate) fn parse_number_of_counters_on_pronoun_with_scope(
    input: &str,
    scope: ObjectScope,
) -> OracleResult<'_, QuantityRef> {
    let (rest, counter_type) =
        preceded(tag("the number of "), parse_counter_kind_word).parse(input)?;
    let (rest, _) = preceded(
        tag(" on "),
        super::primitives::parse_object_recipient_pronoun,
    )
    .parse(rest)?;
    Ok((
        rest,
        QuantityRef::CountersOn {
            scope,
            counter_type,
        },
    ))
}

/// CR 301.5f + CR 303.4m + CR 208.1: Parse "equipped creature's power/toughness"
/// and "enchanted creature's power/toughness" — a dynamic quantity bound to
/// whatever creature the ability's Equipment/Aura source is CURRENTLY attached
/// to (Glamdring, Foe-hammer's "cost {X} less ..., where X is equipped
/// creature's power"). CR 301.5f / CR 303.4m: "equipped creature" / "enchanted
/// creature" refers to whatever creature the permanent is attached to.
///
/// Modeled as `PropertyAggregate` over a `CardTypeSetSource::Objects` population
/// filtered by `FilterProp::EquippedBy`/`EnchantedBy`, not a dedicated
/// `ObjectScope` — CR 301.5f / CR 303.4m
/// define "equipped"/"enchanted creature" only in terms of an attachment, so
/// there is no such creature when the source is unattached, and `Sum` over
/// that empty population is 0 by definition, exactly the "no reduction"
/// outcome an unattached Equipment/Aura requires. A single-object
/// `ObjectScope` would have no object to resolve against in that case.
/// `EquippedBy`/`EnchantedBy` are source-relative (`game/filter.rs`), so this
/// reads the board fresh every time the enclosing quantity is resolved — never
/// a parse-time snapshot — per CR 611.3a (a static ability's continuous effect
/// isn't locked in).
fn parse_attached_creature_pt_ref(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, attachment_prop) = alt((
        value(FilterProp::EquippedBy, tag("equipped creature's ")),
        value(FilterProp::EnchantedBy, tag("enchanted creature's ")),
    ))
    .parse(input)?;
    let (rest, property) = alt((
        value(ObjectProperty::Power, tag("power")),
        value(ObjectProperty::Toughness, tag("toughness")),
    ))
    .parse(rest)?;
    Ok((
        rest,
        QuantityRef::PropertyAggregate(
            PropertyAggregate::new(
                AggregateFunction::Sum,
                property,
                CardTypeSetSource::Objects {
                    filter: TargetFilter::Typed(
                        TypedFilter::creature().properties(vec![attachment_prop]),
                    ),
                },
            )
            .expect("object populations support every aggregate property"),
        ),
    ))
}

/// Parse damage-history references such as Chandra's Incinerator's
/// "total amount of noncombat damage dealt to your opponents this turn" and
/// Knollspine Dragon's "damage dealt to target opponent this turn".
///
/// CR 120.9 + CR 115.1: "damage dealt" refers only to damage dealt to the
/// specified target opponent (115.1 targeting); the count aggregates all such
/// damage this turn (120.9 specified-source semantics).
fn parse_damage_dealt_this_turn_ref(input: &str) -> OracleResult<'_, QuantityRef> {
    let (input, _) = opt(tag("the ")).parse(input)?;
    alt((
        value(
            QuantityRef::DamageDealtThisTurn {
                source: Box::new(TargetFilter::Any),
                target: Box::new(TargetFilter::And {
                    filters: vec![
                        TargetFilter::Player,
                        TargetFilter::Typed(
                            TypedFilter::default().controller(ControllerRef::Opponent),
                        ),
                    ],
                }),
                aggregate: AggregateFunction::Sum,
                group_by: None,
                damage_kind: DamageKindFilter::NoncombatOnly,

                channel: DamageChannel::Total,
                window: TurnWindow::ThisTurn,
            },
            tag("total amount of noncombat damage dealt to your opponents this turn"),
        ),
        value(
            QuantityRef::DamageDealtThisTurn {
                source: Box::new(TargetFilter::Any),
                target: Box::new(TargetFilter::And {
                    filters: vec![
                        TargetFilter::Player,
                        TargetFilter::Typed(
                            TypedFilter::default().controller(ControllerRef::TargetPlayer),
                        ),
                    ],
                }),
                aggregate: AggregateFunction::Sum,
                group_by: None,
                damage_kind: DamageKindFilter::Any,

                channel: DamageChannel::Total,
                window: TurnWindow::ThisTurn,
            },
            tag("damage dealt to target opponent this turn"),
        ),
    ))
    .parse(input)
}

/// CR 119.3 + CR 608.2c: "life they|that player <verb> [this turn]" — the
/// third-person anaphor names the clause's target player ("Target opponent
/// loses life equal to the amount of life they lost this turn", Astarion), so
/// the callers map it to `PlayerScope::Target`, which a per-player loop rebinds
/// to `ScopedPlayer`.
fn parse_third_person_life_change<'a>(input: &'a str, verb: &str) -> OracleResult<'a, ()> {
    let (input, _) = tag("life ").parse(input)?;
    let (input, _) = alt((tag("they "), tag("that player "))).parse(input)?;
    let (input, _) = tag(verb).parse(input)?;
    let (input, _) = nom::combinator::opt(tag(" this turn")).parse(input)?;
    Ok((input, ()))
}

/// Parse life-lost references: "the life you've lost this turn", "life you've lost", etc.
/// Includes duration-stripped forms (without "this turn") for post-duration-stripping contexts.
/// Accepts an optional "(the) amount of " prefix so phrases like
/// "the amount of life you lost this turn" (Hope Estheim class) parse uniformly.
fn parse_life_lost_ref(input: &str) -> OracleResult<'_, QuantityRef> {
    // CR 119.3: Optional "the amount of " / "amount of " prefix before the base
    // life-lost phrase. Shared combinator absorbs the prefix once so every
    // downstream variant automatically supports it.
    let (input, _) =
        nom::combinator::opt(alt((tag("the amount of "), tag("amount of ")))).parse(input)?;
    if let Ok((rest, ())) = parse_third_person_life_change(input, "lost") {
        return Ok((
            rest,
            QuantityRef::LifeLost {
                player: PlayerScope::Target,
                window: TurnWindow::ThisTurn,
            },
        ));
    }
    alt((
        value(
            QuantityRef::LifeLost {
                player: PlayerScope::Opponent {
                    aggregate: AggregateFunction::Sum,
                },
                window: TurnWindow::ThisTurn,
            },
            tag("the total amount of life your opponents have lost this turn"),
        ),
        value(
            QuantityRef::LifeLost {
                player: PlayerScope::Opponent {
                    aggregate: AggregateFunction::Sum,
                },
                window: TurnWindow::ThisTurn,
            },
            tag("total amount of life your opponents have lost this turn"),
        ),
        // CR 119.3 + CR 608.2h: total the selected players' losses at resolution.
        map(
            preceded(
                (opt(tag("the ")), tag("total life lost by ")),
                terminated(
                    alt((
                        value(
                            PlayerScope::Opponent {
                                aggregate: AggregateFunction::Sum,
                            },
                            tag("your opponents"),
                        ),
                        value(
                            PlayerScope::AllPlayers {
                                aggregate: AggregateFunction::Sum,
                                exclude: None,
                            },
                            tag("all players"),
                        ),
                    )),
                    tag(" this turn"),
                ),
            ),
            |player| QuantityRef::LifeLost {
                player,
                window: TurnWindow::ThisTurn,
            },
        ),
        value(
            QuantityRef::LifeLost {
                player: PlayerScope::Controller,
                window: TurnWindow::ThisTurn,
            },
            tag("total life you lost this turn"),
        ),
        value(
            QuantityRef::LifeLost {
                player: PlayerScope::Controller,
                window: TurnWindow::ThisTurn,
            },
            tag("total life you've lost this turn"),
        ),
        value(
            QuantityRef::LifeLost {
                player: PlayerScope::Controller,
                window: TurnWindow::ThisTurn,
            },
            tag("the life you've lost this turn"),
        ),
        value(
            QuantityRef::LifeLost {
                player: PlayerScope::Controller,
                window: TurnWindow::ThisTurn,
            },
            tag("the life you lost this turn"),
        ),
        value(
            QuantityRef::LifeLost {
                player: PlayerScope::Controller,
                window: TurnWindow::ThisTurn,
            },
            tag("life you've lost this turn"),
        ),
        value(
            QuantityRef::LifeLost {
                player: PlayerScope::Controller,
                window: TurnWindow::ThisTurn,
            },
            tag("life you lost this turn"),
        ),
        // Duration-stripped forms (after strip_trailing_duration removes "this turn")
        value(
            QuantityRef::LifeLost {
                player: PlayerScope::Controller,
                window: TurnWindow::ThisTurn,
            },
            tag("the life you've lost"),
        ),
        value(
            QuantityRef::LifeLost {
                player: PlayerScope::Controller,
                window: TurnWindow::ThisTurn,
            },
            tag("the life you lost"),
        ),
        value(
            QuantityRef::LifeLost {
                player: PlayerScope::Controller,
                window: TurnWindow::ThisTurn,
            },
            tag("life you've lost"),
        ),
        value(
            QuantityRef::LifeLost {
                player: PlayerScope::Controller,
                window: TurnWindow::ThisTurn,
            },
            tag("life you lost"),
        ),
        // CR 115.1 + CR 115.10 + CR 119.3 + CR 608.2c: Third-person "they" / "that
        // player" anaphor in a life-change clause refers to the player the
        // surrounding LoseLife/GainLife AFFECTS, never the source's controller. In
        // a TARGETED clause ("target opponent loses life equal to the life that
        // player lost this turn" — Blitzwing, Cruel Tormentor; Astarion Feed) that
        // is the player TARGET (CR 115.1), read from `ability.targets`. In a
        // per-opponent ITERATION ("each opponent loses life equal to the life they
        // lost this turn" — Wound Reflection, Archfiend of Despair, Warlock Class
        // L3) the affected player is not a target (CR 115.10a);
        // `rewrite_player_scope_refs` rebinds this `Target` form to `ScopedPlayer`
        // under the lifted `player_scope` loop, mirroring the "each opponent loses
        // half their life" (Betor / Blood Tribute) `LifeTotal` rewrite. Emitting
        // `Target` here (not `Controller`) is what lets both the targeted and the
        // iterated context resolve to each affected player's OWN life lost this
        // turn. (`LifeGained` has no third-person printing today; this is
        // its symmetric extension point should one appear.)
        value(
            QuantityRef::LifeLost {
                player: PlayerScope::Target,
                window: TurnWindow::ThisTurn,
            },
            tag("the life that player lost this turn"),
        ),
        value(
            QuantityRef::LifeLost {
                player: PlayerScope::Target,
                window: TurnWindow::ThisTurn,
            },
            tag("the life they lost this turn"),
        ),
        value(
            QuantityRef::LifeLost {
                player: PlayerScope::Target,
                window: TurnWindow::ThisTurn,
            },
            tag("the amount of life they lost this turn"),
        ),
        value(
            QuantityRef::LifeLost {
                player: PlayerScope::Target,
                window: TurnWindow::ThisTurn,
            },
            tag("the life that player lost"),
        ),
        value(
            QuantityRef::LifeLost {
                player: PlayerScope::Target,
                window: TurnWindow::ThisTurn,
            },
            tag("the life they lost"),
        ),
    ))
    .parse(input)
}

fn life_amount_prefix(input: &str) -> OracleResult<'_, ()> {
    value((), opt((opt(tag("the ")), tag("amount of ")))).parse(input)
}

fn controller_life_gain(input: &str) -> OracleResult<'_, Option<TurnWindow>> {
    let (input, total) = opt(tag("total ")).parse(input)?;
    let input = if total.is_some() {
        input
    } else {
        opt(tag("the ")).parse(input)?.0
    };
    let (input, _) = (tag("life you"), opt(tag("'ve")), tag(" gained")).parse(input)?;
    let window = value(TurnWindow::ThisTurn, tag(" this turn"));
    if total.is_some() {
        map(window, Some).parse(input)
    } else {
        opt(window).parse(input)
    }
}

/// CR 119.9 + CR 608.2c: an intact where-X clause distinguishes a turn
/// total from a single gain. Commit a missing antecedent before either
/// the count slot or the general interpreter can retry the legacy grammar.
pub(crate) fn bind_where_x_player_quantity(
    input: &str,
    antecedents: &PlayerAntecedents,
) -> Option<BoundPopulation<QuantityRef>> {
    let input = input.trim().trim_end_matches('.');
    if let Ok((_, window)) =
        all_consuming(preceded(life_amount_prefix, controller_life_gain)).parse(input)
    {
        return Some(match window {
            Some(_) => Ok(QuantityRef::LifeGained {
                basis: LifeGainBasis::ThisTurn(PlayerScope::Controller),
            }),
            None if antecedents.life_gain_player == Some(PlayerScope::Controller) => {
                Ok(QuantityRef::LifeGained {
                    basis: LifeGainBasis::TriggeringEvent,
                })
            }
            None => Err(InvalidWhereXPlayerPopulation),
        });
    }
    bind_where_x_player_population(input, antecedents)
}

/// Legacy quantity callers also accept forms with the duration already stripped.
fn parse_life_gained_ref(input: &str) -> OracleResult<'_, QuantityRef> {
    let (input, ()) = life_amount_prefix(input)?;
    alt((
        value(
            QuantityRef::LifeGained {
                basis: LifeGainBasis::ThisTurn(PlayerScope::Target),
            },
            |i| parse_third_person_life_change(i, "gained"),
        ),
        value(
            QuantityRef::LifeGained {
                basis: LifeGainBasis::ThisTurn(PlayerScope::Controller),
            },
            controller_life_gain,
        ),
    ))
    .parse(input)
}

/// CR 103.4: Parse "your/their starting life total". "Their" is scoped to
/// the candidate player; "your" remains bound to the ability controller.
fn parse_starting_life_ref(input: &str) -> OracleResult<'_, QuantityRef> {
    alt((
        value(
            QuantityRef::StartingLifeTotal {
                player: PlayerScope::Controller,
            },
            tag::<_, _, OracleError<'_>>("your starting life total"),
        ),
        value(
            QuantityRef::StartingLifeTotal {
                player: PlayerScope::ScopedPlayer,
            },
            tag("their starting life total"),
        ),
    ))
    .parse(input)
}

/// CR 202.3 + CR 608.2k: a typed demonstrative names the event object when
/// its noun matches the condition's singular antecedent. Comparisons can omit
/// the possessive property when the head already says "mana value".
pub(crate) fn parse_event_subject_mana_value<'a>(
    input: &'a str,
    subject_types: &[TypeFilter],
) -> OracleResult<'a, (QuantityRef, Option<ObjectProperty>)> {
    let (rest, _) = preceded(
        tag("that "),
        verify(parse_type_filter_word, |noun| subject_types.contains(noun)),
    )
    .parse(input)?;
    let (rest, property) = opt(preceded(
        (parse_apostrophe_s, tag(" ")),
        parse_mana_value_phrase,
    ))
    .parse(rest)?;
    not(parse_apostrophe).parse(rest)?;
    Ok((
        rest,
        (
            QuantityRef::ObjectManaValue {
                scope: ObjectScope::EventSource,
            },
            property,
        ),
    ))
}

/// CR 202.3: Object mana value references in continuous effects.
///
/// Composes the existing object-scope possessive grammar with the mana-value
/// property, so per-recipient animation effects ("its mana value") and target
/// references ("that creature's mana value") lower through the same
/// `QuantityRef::ObjectManaValue` building block.
fn parse_object_mana_value_ref(input: &str) -> OracleResult<'_, QuantityRef> {
    // CR 202.3 + CR 115.1: "mana value of target <filter>" — a count whose value
    // reads the object chosen for this ref's OWN target slot (Fateful Handoff,
    // Knollspine Dragon). Tried before the bare possessive scope so the
    // "target ..." object phrase is captured via the shared `parse_target`
    // building block. Only fires when the phrase actually used the "target"
    // keyword; the bare "that creature's mana value" possessive stays
    // `ObjectManaValue { scope: Target }`.
    // Optional leading article for the prepositional "the mana value of ..."
    // form (mirrors `parse_cost_paid_object_prepositional_ref`). The possessive
    // fallback below re-parses from the ORIGINAL `input`, so consuming the
    // article here only affects the "of"-form branch.
    let (of_form_input, _) = opt(tag::<_, _, OracleError<'_>>("the ")).parse(input)?;
    if let Ok((rest, _)) = alt((
        tag::<_, _, OracleError<'_>>("mana value of "),
        tag("converted mana cost of "),
    ))
    .parse(of_form_input)
    {
        // CR 608.2c + CR 701.20b: "the card revealed by the other player" — the
        // OTHER revealer's revealed card in an exactly-two-target symmetric reveal
        // (Parker Luck). A post-nominal participle-with-agent that the bare
        // possessive scope grammar cannot express; each axis is a single tag/alt
        // (agent phrasing left open for future "the other players" wording).
        if let Ok((after, _)) = (
            tag::<_, _, OracleError<'_>>("the card revealed by "),
            alt((tag("the other player"), tag("the other players"))),
        )
            .parse(rest)
        {
            return Ok((
                after,
                QuantityRef::ObjectManaValue {
                    scope: ObjectScope::OtherRevealedCard,
                },
            ));
        }
        // CR 202.3 + CR 115.1: targeted of-form ("the mana value of target
        // <filter>") reads the ref's own target slot.
        if let Ok((after, filter)) = parse_target_with_syntax_target_keyword(rest) {
            return Ok((
                after,
                QuantityRef::TargetObjectManaValue {
                    filter: Box::new(filter),
                },
            ));
        }
        // CR 202.3 + CR 608.2c: non-target prepositional anaphor — "the mana
        // value of that spell" (Ovika, Enigma Goliath). Delegates to the SHARED
        // prepositional object-scope grammar `parse_object_prepositional_scope`
        // (the one `parse_color_of_object_for_each` /
        // `parse_object_typeline_scope` already use), so the mana-value axis
        // inherits its full sibling coverage — `it` / `the enchanted creature` /
        // `the equipped creature` recipient forms and the demonstrative /
        // triggering-spell referents — instead of a parallel table that would
        // drift. Without this branch the clause errored out and the whole
        // "create X … tokens, where X is …" effect dropped to `Unimplemented`.
        let (after, scope) = parse_object_prepositional_scope(rest)?;
        return Ok((after, QuantityRef::ObjectManaValue { scope }));
    }

    let (rest, scope) = parse_object_possessive_scope(input)?;
    let (rest, _) = alt((tag(" mana value"), tag(" converted mana cost"))).parse(rest)?;
    Ok((rest, QuantityRef::ObjectManaValue { scope }))
}

/// Bridge the `parse_target` building block into the nom `OracleResult` world,
/// requiring the phrase to have used the "target" keyword (CR 115.1). Returns
/// `oracle_err` when the remainder is not a targeted object phrase so the caller
/// falls through to the bare-possessive path.
fn parse_target_with_syntax_target_keyword(input: &str) -> OracleResult<'_, TargetFilter> {
    let mut ctx = ParseContext::default();
    let (filter, rest, syntax) = parse_target_with_syntax(input, &mut ctx);
    if syntax != TargetSyntax::TargetKeyword {
        return Err(oracle_err(input));
    }
    Ok((rest, filter))
}

/// CR 608.2k + CR 400.7j + CR 202.3: Previously-referenced object's mana value.
///
/// Composes the prefix grammar
/// `[the] (sacrificed|exiled|discarded|milled) (creature|card|permanent|artifact|enchantment|planeswalker|land)'s (mana value|converted mana cost|power|toughness)`
/// into a single typed combinator. Each axis is a single `alt()` over
/// independent variants — adding a new participle, a new noun, or the British
/// spelling of "mana value" extends one alt branch rather than adding a new
/// top-level arm.
///
/// Used by Food Chain ("1 plus the exiled creature's mana value"),
/// Burnt Offering / Metamorphosis ("the sacrificed creature's mana value"),
/// Heed the Mists ("the milled card's mana value"),
/// and the broader cost-paid-by-property class.
///
/// CR 701.17a + CR 701.17c + CR 400.7j: "milled" card refers to the
/// object that moved from the library to the graveyard; its mana value is read
/// from that public-zone object or LKI as needed.
fn parse_cost_paid_object_ref(input: &str) -> OracleResult<'_, QuantityRef> {
    // Possessive form: "[the] (sacrificed|…) (permanent|…)'s (mana value|power|…)"
    let (rest, _) = opt(tag("the ")).parse(input)?;
    let (rest, _) = parse_cost_paid_participle_noun(rest)?;
    let (rest, property) = parse_object_property_possessive_suffix(rest)?;
    let qty = match property {
        ObjectProperty::Power => QuantityRef::Power {
            scope: ObjectScope::CostPaidObject,
            target_slot: crate::types::ability::PowerTargetSlot::Derived,
        },
        ObjectProperty::Toughness => QuantityRef::Toughness {
            scope: ObjectScope::CostPaidObject,
        },
        ObjectProperty::ManaValue => QuantityRef::ObjectManaValue {
            scope: ObjectScope::CostPaidObject,
        },
        // ManaSymbolCount is produced only via `QuantityRef::PropertyAggregate`, never
        // as a single cost-paid-object reference.
        ObjectProperty::ManaSymbolCount(_) => return Err(oracle_err(input)),
    };
    Ok((rest, qty))
}

/// CR 202.3 + CR 608.2k + CR 400.7j: Prepositional cost-paid mana-value form,
/// e.g. Morbid Curiosity's "the mana value of the sacrificed permanent".
///
/// Mirrors the possessive `parse_cost_paid_object_ref` but reads
/// `[the] mana value of the (sacrificed|exiled|discarded|milled) (creature|permanent|…)`.
/// Reuses the shared participle+noun combinator so both prepositional and
/// possessive front-forms resolve the same `ObjectScope::CostPaidObject` ref.
/// Power/toughness have no idiomatic prepositional Oracle phrasing, so this arm
/// only emits the mana-value reference.
fn parse_cost_paid_object_prepositional_ref(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, _) = opt(tag("the ")).parse(input)?;
    let (rest, _) = alt((
        tag("mana value of the "),
        tag("converted mana cost of the "),
    ))
    .parse(rest)?;
    let (rest, _) = parse_cost_paid_participle_noun(rest)?;
    Ok((
        rest,
        QuantityRef::ObjectManaValue {
            scope: ObjectScope::CostPaidObject,
        },
    ))
}

/// CR 208.1 + CR 608.2 + CR 608.2k + CR 400.7j: Prepositional power/toughness of
/// the additional-cost CHOSEN-or-REVEALED (beheld) object.
///
/// Covers the "behold an object as a cost, then deal damage equal to its power"
/// class where the spell body refers to the beheld object by the choose/reveal
/// verbs rather than the sacrifice/exile/mill participles handled by
/// `parse_cost_paid_object_ref`:
///   - "the power of the chosen creature or card"               (Close Encounter)
///   - "the power of the creature you chose or the card you revealed" (Monstrous Emergence)
///
/// CR 608.2k: The spell can refer to the object named by its cost, so the
/// quantity uses `ObjectScope::CostPaidObject`. CR 608.2h: a permanent chosen
/// on the battlefield supplies current characteristics or departure LKI. The leading
/// "the {power|toughness} of " preposition mirrors
/// `parse_cost_paid_object_prepositional_ref` (mana value); the object phrase is
/// its own `alt()` axis so a new beheld-object phrasing extends one branch.
fn parse_cost_paid_object_chosen_revealed_ref(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, _) = opt(tag("the ")).parse(input)?;
    let (rest, property) = alt((
        value(ObjectProperty::Power, tag("power of ")),
        value(ObjectProperty::Toughness, tag("toughness of ")),
    ))
    .parse(rest)?;
    let (rest, _) = parse_chosen_revealed_object_phrase(rest)?;
    let qty = match property {
        ObjectProperty::Power => QuantityRef::Power {
            scope: ObjectScope::CostPaidObject,
            target_slot: crate::types::ability::PowerTargetSlot::Derived,
        },
        ObjectProperty::Toughness => QuantityRef::Toughness {
            scope: ObjectScope::CostPaidObject,
        },
        // The leading `alt` only emits Power/Toughness; ManaValue and
        // ManaSymbolCount are unreachable here.
        ObjectProperty::ManaValue | ObjectProperty::ManaSymbolCount(_) => {
            return Err(oracle_err(input))
        }
    };
    Ok((rest, qty))
}

/// CR 608.2k + CR 202.3: Demonstrative back-reference to the attachment paid as
/// this ability's cost. "that Equipment's mana value" / "that Aura's power" —
/// "that <attachment-type>" points at the object unattached (or otherwise paid)
/// as the cost (Captain America's Throw: "Unattach an Equipment from ~ … that
/// Equipment's mana value"). Restricted to attachment subtypes (Equipment / Aura
/// / Fortification) so it never collides with target demonstratives like "that
/// creature". Resolves against the same `ObjectScope::CostPaidObject` referent as
/// the participle possessive form above.
fn parse_cost_paid_object_demonstrative_ref(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, _) = tag("that ").parse(input)?;
    let (rest, _) = alt((tag("equipment"), tag("aura"), tag("fortification"))).parse(rest)?;
    let (rest, property) = parse_object_property_possessive_suffix(rest)?;
    let qty = match property {
        ObjectProperty::ManaValue => QuantityRef::ObjectManaValue {
            scope: ObjectScope::CostPaidObject,
        },
        ObjectProperty::Power => QuantityRef::Power {
            scope: ObjectScope::CostPaidObject,
            target_slot: crate::types::ability::PowerTargetSlot::Derived,
        },
        ObjectProperty::Toughness => QuantityRef::Toughness {
            scope: ObjectScope::CostPaidObject,
        },
        // `parse_object_property_possessive_suffix` never emits ManaSymbolCount.
        ObjectProperty::ManaSymbolCount(_) => return Err(oracle_err(input)),
    };
    Ok((rest, qty))
}

/// Object phrase for the choose/reveal behold referent. Each form names the same
/// single beheld object (CR 608.2k) via the disjunction printed on the card:
///   - "the chosen creature or card"                     (Close Encounter)
///   - "the creature you chose or the card you revealed" (Monstrous Emergence)
///
/// The two legs of each disjunction are alternative descriptions of the SAME
/// stamped `cost_paid_object` (a creature chosen on the battlefield OR a card
/// chosen/revealed elsewhere), so the whole phrase collapses to one referent
/// rather than a multi-object set.
fn parse_chosen_revealed_object_phrase(input: &str) -> OracleResult<'_, ()> {
    alt((
        value((), tag("the chosen creature or card")),
        value((), tag("the creature you chose or the card you revealed")),
        value(
            (),
            preceded(
                tag("that "),
                alt((tag("card or creature"), tag("creature or card"))),
            ),
        ),
    ))
    .parse(input)
}

/// Shared participle + noun matcher for the cost-paid / event-context object
/// class. Each axis is a single `alt()` over independent variants — adding a
/// participle or noun extends one branch and both the possessive and
/// prepositional arms inherit it.
///
/// CR 701.17a: "milled" — card moved library → graveyard by the mill action.
/// "returned" names an object moved to another zone by a previous instruction.
fn parse_cost_paid_participle_noun(input: &str) -> OracleResult<'_, ()> {
    let (rest, _) = alt((
        alt((
            tag("sacrificed "),
            tag("exiled "),
            tag("discarded "),
            tag("milled "),
            tag("targeted "),
        )),
        alt((
            tag("destroyed "),
            tag("countered "),
            tag("returned "),
            tag("revealed "),
            tag("drawn "),
            tag("copied "),
            tag("discovered "),
        )),
    ))
    .parse(input)?;
    let (rest, _) = alt((
        tag("creature"),
        tag("card"),
        tag("permanent"),
        tag("artifact"),
        tag("enchantment"),
        tag("planeswalker"),
        tag("land"),
    ))
    .parse(rest)?;
    Ok((rest, ()))
}

fn parse_object_property_possessive_suffix(input: &str) -> OracleResult<'_, ObjectProperty> {
    alt((
        value(ObjectProperty::ManaValue, tag("'s mana value")),
        value(ObjectProperty::ManaValue, tag("'s converted mana cost")),
        value(ObjectProperty::Power, tag("'s power")),
        value(ObjectProperty::Toughness, tag("'s toughness")),
    ))
    .parse(input)
}

fn parse_anaphoric_target_card_property_ref(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, _) = tag("that ").parse(input)?;
    let (rest, has_power_toughness) = alt((
        value(true, tag("creature card")),
        value(false, tag("artifact card")),
        value(false, tag("enchantment card")),
        value(false, tag("planeswalker card")),
        value(false, tag("land card")),
        value(false, tag("card")),
    ))
    .parse(rest)?;
    let (rest, property) = parse_object_property_possessive_suffix(rest)?;
    let qty = match property {
        ObjectProperty::Power if has_power_toughness => QuantityRef::Power {
            scope: ObjectScope::Target,
            target_slot: crate::types::ability::PowerTargetSlot::Derived,
        },
        ObjectProperty::Toughness if has_power_toughness => QuantityRef::Toughness {
            scope: ObjectScope::Target,
        },
        ObjectProperty::ManaValue => QuantityRef::ObjectManaValue {
            scope: ObjectScope::Target,
        },
        ObjectProperty::Power | ObjectProperty::Toughness | ObjectProperty::ManaSymbolCount(_) => {
            return Err(nom::Err::Error(OracleError::new(
                input,
                nom::error::ErrorKind::Tag,
            )));
        }
    };
    Ok((rest, qty))
}

fn parse_amassed_army_property_ref(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, _) = alt((
        tag("the amassed Army"),
        tag("the amassed army"),
        tag("the Army you amassed"),
        tag("the army you amassed"),
    ))
    .parse(input)?;
    alt((
        value(
            QuantityRef::Power {
                scope: ObjectScope::AmassedArmy,
                target_slot: crate::types::ability::PowerTargetSlot::Derived,
            },
            tag("'s power"),
        ),
        value(
            QuantityRef::Toughness {
                scope: ObjectScope::AmassedArmy,
            },
            tag("'s toughness"),
        ),
    ))
    .parse(rest)
}

/// CR 122.1 + CR 608.2 + CR 608.2h: leaf demonstrative amount "that much"/"that
/// many" → the triggering event's amount (`QuantityRef::EventContextAmount`).
/// Single authority for the count-prefix slot shared by the player-counter,
/// counter-removal, and mana-production arms. Matches the bare quantifier
/// WITHOUT a trailing space; callers `.trim_start()` the remainder. Narrower
/// than `parse_event_context_refs` (which also matches "that damage"/"the
/// damage dealt"/power/toughness/amass — invalid in a pure count slot). Per CR
/// 608.2h the referenced amount is determined once, when the effect is applied.
pub fn parse_that_much_or_many(input: &str) -> OracleResult<'_, QuantityRef> {
    alt((
        value(QuantityRef::EventContextAmount, tag("that much")),
        value(QuantityRef::EventContextAmount, tag("that many")),
    ))
    .parse(input)
}

/// Parse event-context quantity references.
///
/// Two referent kinds under two different rules. CR 608.2h governs the VALUE forms
/// ("that much", "the damage dealt"): information from the game is determined once, when the
/// effect applies. CR 608.2k governs the OBJECT forms ("that creature's power").
/// Without clause antecedents, the bare P/T forms provisionally use CostPaidObject.
/// Where-X lowering binds a known trigger object directly to EventSource.
fn parse_event_context_refs(input: &str) -> OracleResult<'_, QuantityRef> {
    alt((
        // CR 608.2h: bare demonstrative amount — delegate to the shared
        // single-authority combinator (also used by the player-counter,
        // counter-removal, and mana-production count-prefix slots).
        parse_that_much_or_many,
        value(QuantityRef::EventContextAmount, tag("that damage")),
        // CR 608.2h: "the damage dealt" bare form in a triggered ability
        // body — refers to the total from the triggering damage event, an
        // amount determined once when the effect is
        // applied. Accepts an optional "the amount of " / "amount of " / bare
        // "the " determiner prefix ahead of the "damage dealt" phrase, so
        // both the original bare form ("the damage dealt" — Primo, the
        // Unbounded) and the paraphrase "the amount of damage dealt" (Kotis,
        // the Fangkeeper: "exile the top X cards of their library, where X
        // is the amount of damage dealt") parse uniformly — the prefix is
        // factored once ahead of the phrase via `preceded` + `opt(alt(...))`,
        // mirroring `parse_life_lost_ref` / `parse_life_gained_ref`'s
        // "(the) amount of " prefix handling for the analogous life-change
        // quantities (the bare "the " arm has no counterpart there because
        // those functions spell "the " into each downstream full-phrase tag
        // instead of a single bare-phrase tag). Distinct from "that damage"
        // (different article+verb) and "damage dealt this way"
        // (PreviousEffectAmount). The longer qualified forms ("the amount of
        // damage dealt to/by <object> this turn [by <source>]" — Blazing
        // Effigy, Grothama, All-Devouring, Impact Resonance, Tangled Colony)
        // are not swallowed here: `parse_quantity_ref_complete`
        // (`oracle_effect/lower.rs`) requires the where-X expression to be
        // fully consumed, and this arm only matches when nothing follows
        // "damage dealt".
        //
        // CR 120.9 + CR 608.2c: the explicit "the amount of damage those
        // creatures dealt to that player" (Quartzwood Crasher) names the
        // triggering sources and recipient of a batched combat-damage trigger;
        // it reads the same per-occurrence amount. Only the printed wording is
        // admitted, so it requires "the amount of" and "to that player".
        value(
            QuantityRef::EventContextAmount,
            alt((
                preceded(
                    tag("the amount of "),
                    preceded(
                        tag("damage "),
                        preceded(tag("those creatures dealt "), tag("to that player")),
                    ),
                ),
                preceded(
                    opt(alt((tag("the amount of "), tag("amount of "), tag("the ")))),
                    tag("damage dealt"),
                ),
            )),
        ),
        // CR 701.47c: amass-specific definite phrases name the Army chosen by
        // the current amass instruction, not the generic demonstrative referent.
        parse_amassed_army_property_ref,
        value(
            QuantityRef::Power {
                scope: ObjectScope::CostPaidObject,
                target_slot: crate::types::ability::PowerTargetSlot::Derived,
            },
            tag("that creature's power"),
        ),
        value(
            QuantityRef::Toughness {
                scope: ObjectScope::CostPaidObject,
            },
            tag("that creature's toughness"),
        ),
        // CR 608.2k + CR 700.4: of-genitive form of the dies-trigger referent's
        // P/T ("the power of the creature that died" — Death's Presence). The
        // property axis is composed from the object phrase rather than enumerated
        // as full-phrase tags — see `parse_died_creature_property_ref`.
        parse_died_creature_property_ref,
        // "Whenever you cast an enchantment spell, ... equal to that spell's
        // mana value" (Dusty Parlor) — the SpellCast event's source object is
        // the spell itself, so CMC reads cleanly off it.
        value(
            QuantityRef::ObjectManaValue {
                scope: ObjectScope::CostPaidObject,
            },
            tag("that spell's mana value"),
        ),
        // CR 208.3 + CR 608.2k: "that spell's power"/"toughness" — the cast
        // event's source object IS the spell on the stack, and a creature spell
        // has the power/toughness printed on its card (CR 208.3), so these read
        // directly off the trigger-condition referent (CostPaidObject, the same
        // CR 608.2k scope as "that creature's power"/"mana value" above). Covers
        // the class of "Whenever you cast a creature spell, if that spell's
        // power is N or greater, …" cards (Eshki, Temur's Roar — issue #2009).
        value(
            QuantityRef::Power {
                scope: ObjectScope::CostPaidObject,
                target_slot: crate::types::ability::PowerTargetSlot::Derived,
            },
            tag("that spell's power"),
        ),
        value(
            QuantityRef::Toughness {
                scope: ObjectScope::CostPaidObject,
            },
            tag("that spell's toughness"),
        ),
        // CR 109.2a + CR 608.2c: "that [type] card's [property]" — anaphoric
        // reference to a card selected by an earlier instruction in the same
        // resolution sequence.
        parse_anaphoric_target_card_property_ref,
    ))
    .parse(input)
}

/// CR 608.2k + CR 700.4: Parse the of-genitive form of a dies-trigger's dead
/// creature P/T reference — "the power/toughness of the creature that died
/// [this turn]" (Death's Presence: "put X +1/+1 counters …, where X is the power
/// of the creature that died").
///
/// Composes the property axis (`power` ↔ `toughness`) with the fixed
/// died-creature event phrase rather than enumerating full-phrase tags, so the
/// next equivalent wording reuses this one combinator instead of adding another
/// verbatim string. Both properties resolve through `ObjectScope::CostPaidObject`
/// — the trigger event's source (the same referent as the possessive "that
/// creature's power" arm); since that creature is now in the graveyard its P/T is
/// read from last-known information (CR 603.10a / CR 113.7a). The optional
/// " this turn" tolerates the qualified phrasing without changing the (singular)
/// referent.
fn parse_died_creature_property_ref(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, _) = opt(tag("the ")).parse(input)?;
    let (rest, qty) = alt((
        value(
            QuantityRef::Power {
                scope: ObjectScope::CostPaidObject,
                target_slot: crate::types::ability::PowerTargetSlot::Derived,
            },
            tag("power"),
        ),
        value(
            QuantityRef::Toughness {
                scope: ObjectScope::CostPaidObject,
            },
            tag("toughness"),
        ),
    ))
    .parse(rest)?;
    let (rest, _) = tag(" of the creature that died").parse(rest)?;
    let (rest, _) = opt(tag(" this turn")).parse(rest)?;
    Ok((rest, qty))
}

/// The reference callers keep their existing target-phrase boundaries.
/// For example, Sentinel's combat relation must remain unconsumed here.
fn parse_target_power_ref(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, ()) = parse_target_power(
        input,
        value((), tag("target creature")),
        value(
            (),
            (
                tag("target creature"),
                opt(alt((tag(" you control"), tag(" an opponent controls")))),
            ),
        ),
    )?;
    Ok((
        rest,
        QuantityRef::Power {
            scope: ObjectScope::Target,
            target_slot: crate::types::ability::PowerTargetSlot::Derived,
        },
    ))
}

fn parse_named_power_target(input: &str) -> OracleResult<'_, TargetFilter> {
    peek(super::target::parse_declared_target_prefix).parse(input)?;
    let (filter, remainder) = crate::parser::oracle_target::parse_target(input);
    if filter.is_context_ref() || filter.denotes_player_target() || filter == TargetFilter::Any {
        return Err(oracle_err(input));
    }
    Ok((remainder, filter))
}

fn parse_target_power<'a, T>(
    input: &'a str,
    possessive: impl Parser<&'a str, Output = T, Error = OracleError<'a>>,
    of_form: impl Parser<&'a str, Output = T, Error = OracleError<'a>>,
) -> OracleResult<'a, T> {
    alt((
        preceded(tag("the power of "), of_form),
        preceded(
            (
                opt(tag("the ")),
                peek(super::target::parse_declared_target_prefix),
            ),
            terminated(
                nom::combinator::map_parser(take_until("'s power"), all_consuming(possessive)),
                tag("'s power"),
            ),
        ),
    ))
    .parse(input)
}

/// CR 115.1a + CR 115.1d: the object named inside a power quantity is a target.
pub(crate) fn parse_target_power_quantity(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, filter) =
        parse_target_power(input, parse_named_power_target, parse_named_power_target)?;
    Ok((
        rest,
        QuantityRef::Power {
            scope: ObjectScope::Target,
            target_slot: crate::types::ability::PowerTargetSlot::Announces(Box::new(filter)),
        },
    ))
}

/// Parse "target player's life total" / "that player's life total".
fn parse_target_life_ref(input: &str) -> OracleResult<'_, QuantityRef> {
    alt((
        value(
            QuantityRef::LifeTotal {
                player: PlayerScope::Target,
            },
            tag("target player's life total"),
        ),
        value(
            QuantityRef::LifeTotal {
                player: PlayerScope::Target,
            },
            tag("that player's life total"),
        ),
    ))
    .parse(input)
}

/// Parse the bare domain suffix: "basic land type[s] among lands <controller> controls".
///
/// Factored out so both the full "the number of ..." form (Domain quantity) and
/// the "there are N ..." condition form (see `parse_there_are_conditions` in
/// `oracle_nom/condition.rs`) share a single tag authority. The singular form
/// appears after "for each"; the plural form appears after "the number of".
fn parse_basic_land_types_among_lands_controlled_by_ref<'a>(
    input: &'a str,
    antecedents: &PlayerAntecedents,
) -> OracleResult<'a, QuantityRef> {
    let (rest, _) = tag("basic land type").parse(input)?;
    let (rest, _) = opt(tag("s")).parse(rest)?;
    let (rest, _) = tag(" among lands ").parse(rest)?;
    // The caller supplies the anaphoric "they control" binding: the iterating
    // player inside a `for each` clause, or a target player in "the number of …".
    let (rest, controller) = controller_you_or_they(rest, antecedents)?;
    Ok((rest, QuantityRef::BasicLandTypeCount { controller }))
}

/// Parse "the number of basic land types among lands you control" (Domain).
fn parse_basic_land_type_count(input: &str) -> OracleResult<'_, QuantityRef> {
    preceded(
        tag("the number of "),
        // In a quantity reference, anaphoric "they control" binds to a target
        // player rather than a `for each` scoped player.
        |i| {
            parse_basic_land_types_among_lands_controlled_by_ref(
                i,
                &PlayerAntecedents::basic_land_type_count(),
            )
        },
    )
    .parse(input)
}

/// Parse devotion references.
fn parse_devotion_ref(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, _) = tag("your devotion to ").parse(input)?;
    if let Ok((rest, _)) = tag::<_, _, OracleError<'_>>("that color").parse(rest) {
        return Ok((
            rest,
            QuantityRef::Devotion {
                colors: DevotionColors::ChosenColor,
            },
        ));
    }
    if let Ok((rest, colors)) = parse_wedge_clan_colors(rest) {
        return Ok((
            rest,
            QuantityRef::Devotion {
                colors: DevotionColors::Fixed(colors),
            },
        ));
    }
    let (rest, color) = super::primitives::parse_color(rest)?;
    // Check for " and [color]" for multi-color devotion
    if let Ok((rest2, _)) = tag::<_, _, OracleError<'_>>(" and ").parse(rest) {
        if let Ok((rest3, color2)) = super::primitives::parse_color(rest2) {
            return Ok((
                rest3,
                QuantityRef::Devotion {
                    colors: DevotionColors::Fixed(vec![color, color2]),
                },
            ));
        }
    }
    Ok((
        rest,
        QuantityRef::Devotion {
            colors: DevotionColors::Fixed(vec![color]),
        },
    ))
}

/// CR 700.5: A devotion to a Khans-block clan name ("your devotion to Jeskai")
/// is a devotion to that clan's three colors, i.e. the multi-color form of
/// devotion ("devotion to [color 1] and [color 2]", extended to three colors).
/// The clan-to-colors mapping is the printed reminder text on Devoted Abzan /
/// Jeskai / Mardu / Sultai / Temur. Colors are returned in WUBRG order.
fn parse_wedge_clan_colors(input: &str) -> OracleResult<'_, Vec<ManaColor>> {
    alt((
        value(
            vec![ManaColor::White, ManaColor::Black, ManaColor::Green],
            tag("abzan"),
        ),
        value(
            vec![ManaColor::White, ManaColor::Blue, ManaColor::Red],
            tag("jeskai"),
        ),
        value(
            vec![ManaColor::White, ManaColor::Black, ManaColor::Red],
            tag("mardu"),
        ),
        value(
            vec![ManaColor::Blue, ManaColor::Black, ManaColor::Green],
            tag("sultai"),
        ),
        value(
            vec![ManaColor::Blue, ManaColor::Red, ManaColor::Green],
            tag("temur"),
        ),
    ))
    .parse(input)
}

/// CR 700.5: Chroma — "the number of \<color\> mana symbols in the mana costs of
/// permanents you control" counts the same colored mana symbols among permanents
/// you control as devotion, so it maps to the existing `Devotion` quantity
/// (Outrage Shaman, Primalcrux). The graveyard-scope and single-object Chroma
/// forms are a different population and intentionally not matched here.
fn parse_chroma_devotion_ref(input: &str) -> OracleResult<'_, QuantityRef> {
    preceded(tag("the number of "), parse_chroma_permanents_symbols).parse(input)
}

/// CR 700.5: "<color> mana symbol[s] in the mana costs of permanents you control"
/// counts the mana symbols devotion counts, so it is `QuantityRef::Devotion` with a
/// fixed color. Shared tail of the "the number of …" Chroma ref and the
/// "for each …" Chroma rider (Springjack Shepherd).
fn parse_chroma_permanents_symbols(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, color) = parse_color(input)?;
    let (rest, _) = tag(" mana symbol").parse(rest)?;
    let (rest, _) = opt(tag("s")).parse(rest)?;
    let (rest, _) = tag(" in the mana costs of permanents you control").parse(rest)?;
    Ok((
        rest,
        QuantityRef::Devotion {
            colors: DevotionColors::Fixed(vec![color]),
        },
    ))
}

/// CR 202.1 + CR 404.2: Graveyard-scope Chroma — "the number of \<color\> mana symbols in
/// the mana costs of cards in your graveyard" counts colored mana symbols among
/// cards in the owner's graveyard. Distinct from the permanents-scope
/// Chroma (devotion, CR 700.5).
fn parse_graveyard_chroma_ref(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, _) = tag("the number of ").parse(input)?;
    let (rest, color) = super::primitives::parse_color(rest)?;
    let (rest, _) =
        tag(" mana symbols in the mana costs of cards in your graveyard").parse(rest)?;
    // CR 107.4a + CR 202.1: graveyard-scope chroma is the SUM of per-card
    // colored-mana-symbol counts over cards in your graveyard — expressed via the
    // zone-general `Aggregate` / `ObjectProperty::ManaSymbolCount` building block
    // rather than a graveyard-specific `QuantityRef` leaf. The `InZone { Graveyard }`
    // filter makes `Aggregate` scan the graveyard.
    //
    // CR 404.2: a graveyard is a zone owned by a single player; "your graveyard" is
    // the graveyard you own. Scope the population with `Owned { You }` (matches by
    // owner) rather than `.controller(You)`: a card in a graveyard is neither on the
    // stack nor the battlefield, so the controller filter reads the at-departure
    // controller via LKI (CR 109.4), which can diverge from ownership (e.g. a card
    // you owned but an opponent controlled before it died into your graveyard, or
    // one you controlled before it left for theirs). Ownership is the correct,
    // LKI-independent axis here.
    Ok((
        rest,
        QuantityRef::PropertyAggregate(
            crate::types::ability::PropertyAggregate::new(
                AggregateFunction::Sum,
                ObjectProperty::ManaSymbolCount(color),
                crate::types::ability::CardTypeSetSource::Objects {
                    filter: TargetFilter::Typed(TypedFilter::card().properties(vec![
                        FilterProp::Owned {
                            controller: ControllerRef::You,
                        },
                        FilterProp::InZone {
                            zone: Zone::Graveyard,
                        },
                    ])),
                },
            )
            .expect("statically valid property aggregate"),
        ),
    ))
}

/// Parse "equal to [quantity]" from Oracle text.
///
/// Returns the quantity expression following "equal to ".
pub fn parse_equal_to(input: &str) -> OracleResult<'_, QuantityExpr> {
    let (rest, _) = tag("equal to ").parse(input)?;
    // Try to parse sum expressions first: "the number of X and the number of Y"
    if let Ok((rest, sum_expr)) = parse_equal_to_sum(rest) {
        return Ok((rest, sum_expr));
    }
    parse_quantity(rest)
}

/// Parse sum expressions like "the number of X and the number of Y".
/// Each summand is prefixed with "the number of" to avoid greedy type-list
/// consumption by parse_the_number_of.
fn parse_equal_to_sum(input: &str) -> OracleResult<'_, QuantityExpr> {
    let (rest, refs) = separated_list1(tag(" and "), parse_the_number_of).parse(input)?;
    if refs.len() < 2 {
        return Err(nom::Err::Error(OracleError::new(
            input,
            nom::error::ErrorKind::Fail,
        )));
    }
    Ok((
        rest,
        QuantityExpr::Sum {
            exprs: refs
                .into_iter()
                .map(|qty| QuantityExpr::Ref { qty })
                .collect(),
        },
    ))
}

/// Parse "for each [type] you control" from Oracle text.
///
/// Returns a QuantityRef::ObjectCount with the matched filter.
pub fn parse_for_each(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, _) = tag("for each ").parse(input)?;
    parse_for_each_clause_ref(rest)
}

/// Parse a complete self-referential kicker-count clause after `for each`.
/// Only the spell itself can supply `QuantityRef::KickerCount`; accepting an
/// arbitrary subject would silently read the source spell's kick count.
pub fn parse_kicker_count_time_clause(input: &str) -> OracleResult<'_, QuantityRef> {
    preceded(tag("time "), parse_kicker_count_subject_was_kicked).parse(input)
}

/// Parse a self-referential kicker subject and its past-tense verb.
fn parse_kicker_count_subject_was_kicked(input: &str) -> OracleResult<'_, QuantityRef> {
    value(
        QuantityRef::KickerCount,
        all_consuming((
            alt((
                tag("~"),
                tag("this spell"),
                tag("it"),
                tag("he"),
                tag("she"),
                tag("they"),
            )),
            alt((tag(" was kicked"), tag(" were kicked"))),
        )),
    )
    .parse(input)
}

/// Parse a complete `where X is the number of times <self> was kicked` clause.
pub fn parse_kicker_count_where_x_expression(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, _) = tag("the number of times ").parse(input)?;
    let (_, quantity) = parse_kicker_count_subject_was_kicked(rest)?;
    Ok(("", quantity))
}

/// Shared lowercased Oracle marker for "for each" and "for every" count clauses.
/// Consumes the trailing space so the grouped quantity starts at the next word.
pub(crate) fn parse_for_each_marker(input: &str) -> OracleResult<'_, ()> {
    value(
        (),
        preceded(tag("for "), alt((tag("each "), tag("every ")))),
    )
    .parse(input)
}

/// CR 107.1 + CR 608.2c: the group size N of "for each N <counted clause>"
/// (N ≥ 2) — "for each five counters removed this way" counts complete groups
/// of five. The single definition of a group size: the expression-level
/// for-each grammar accepts it (dividing the count), and every reference-level
/// for-each entry declines it, because a `QuantityRef` cannot express the
/// grouping and would silently read the bare count.
pub(crate) fn parse_for_each_group_size(input: &str) -> OracleResult<'_, u32> {
    terminated(verify(parse_number, |n: &u32| *n >= 2), tag(" ")).parse(input)
}

/// Parse the inner content after "for each ".
pub fn parse_for_each_clause_ref(input: &str) -> OracleResult<'_, QuantityRef> {
    parse_for_each_clause_ref_with_they_controller(
        input,
        &PlayerAntecedents::for_each_iteration_unscoped(),
        &PlayerAntecedents::default(),
        // Context-free entry: a default context keeps the legacy source
        // reading for "blocking it" (see `ParseContext::blocking_it_subject`).
        ParseContext::default().blocking_it_subject(),
    )
}

/// "Dilemma you've faced this turn"
/// (after "for each ") — the controller's faced dilemmas this turn, one per
/// spell or ability whose modes were chosen. "This turn" is the count's own
/// window, so it is consumed here.
fn parse_for_each_dilemma_faced_this_turn(input: &str) -> OracleResult<'_, QuantityRef> {
    value(
        QuantityRef::PlayerActionsThisTurn {
            player: PlayerScope::Controller,
            action: crate::types::event_kinds::PlayerActionKind::FaceDilemma,
        },
        (
            tag("dilemma "),
            alt((tag("you've"), tag("you have"))),
            tag(" faced this turn"),
        ),
    )
    .parse(input)
}

/// Parse "for each differently named <type>" patterns.
/// Used for patterns like "for each differently named dungeon you've completed".
/// CR 201.2: Distinct-by-name population count.
fn parse_for_each_differently_named(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, _) = tag("differently named ").parse(input)?;
    let type_text = rest.trim_end_matches('.').trim_end_matches(',');
    let (filter, remainder) = parse_type_phrase_folding(type_text);
    if !remainder.trim().is_empty() || !quantity_filter_has_meaningful_content(&filter) {
        return Err(nom::Err::Error(nom::error::Error::new(
            input,
            nom::error::ErrorKind::Fail,
        )));
    }
    let consumed = remainder.as_ptr() as usize - input.as_ptr() as usize;
    Ok((
        &input[consumed..],
        QuantityRef::ObjectCountDistinct {
            filter,
            qualities: vec![SharedQuality::Name],
        },
    ))
}

/// Parse "different <quality> among <type-phrase>" patterns (distinct-value
/// population count). Used for "for each different power among creatures you
/// control" (Golden Ratio), "different mana value among nonland permanents you
/// control" (Lunar Insight), "different mana value among nonland cards in your
/// graveyard" (Sudden Insight), and the "the number of different powers among
/// creatures you control" form (Celebrate the Harvest). The quality-generalized
/// sibling of `parse_for_each_differently_named` (which is the Name case).
/// CR 201.2 + CR 603.4: Distinct-by-quality population count.
fn parse_distinct_quality_among_objects(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, _) = tag("different ").parse(input)?;
    let (rest, quality) = parse_shared_quality(rest)?;
    let (rest, _) = tag(" among ").parse(rest)?;
    let type_text = rest.trim_end_matches('.').trim_end_matches(',');
    let (filter, remainder) = parse_type_phrase_folding(type_text);
    if !remainder.trim().is_empty() || !quantity_filter_has_meaningful_content(&filter) {
        return Err(nom::Err::Error(nom::error::Error::new(
            input,
            nom::error::ErrorKind::Fail,
        )));
    }
    let consumed = remainder.as_ptr() as usize - input.as_ptr() as usize;
    Ok((
        &input[consumed..],
        QuantityRef::ObjectCountDistinct {
            filter,
            qualities: vec![quality],
        },
    ))
}

// CR 105.1 + CR 105.2: "color among [object filter]" counts distinct colors
// among matching objects, not the number of matching objects.
//
// DELIBERATELY still reads with the LEGACY type-phrase grammar, which is what
// this for-each head has always used (Faeburrow Elder, Chromatic Orrery, Soul of
// Ravnica, Sisay, Conqueror's Flail, …). It is a separate head from
// `parse_distinct_colors_among_tail` and is not migrated onto the shared
// population grammar here: no card spells a union or a journal after "for each
// color among", so widening it would be an untested grammar change.
fn parse_for_each_distinct_colors_among_permanents(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, _) = tag("color among ").parse(input)?;
    let (filter, remainder) = parse_type_phrase_folding(rest);
    if !remainder.trim().is_empty()
        || matches!(filter, TargetFilter::Any)
        || !quantity_filter_has_meaningful_content(&filter)
    {
        return Err(nom::Err::Error(nom::error::Error::new(
            input,
            nom::error::ErrorKind::Fail,
        )));
    }
    Ok((
        "",
        QuantityRef::DistinctColorsAmong {
            source: CardTypeSetSource::Objects { filter },
        },
    ))
}

#[cfg(test)]
pub(crate) fn parse_for_each_clause_ref_with_context<'a>(
    input: &'a str,
    ctx: &ParseContext,
) -> OracleResult<'a, QuantityRef> {
    parse_for_each_clause_ref_with_antecedents(
        input,
        ctx,
        &PlayerAntecedents::for_each_iteration(ctx),
    )
}

pub(crate) fn parse_for_each_clause_ref_with_antecedents<'a>(
    input: &'a str,
    ctx: &ParseContext,
    antecedents: &PlayerAntecedents,
) -> OracleResult<'a, QuantityRef> {
    parse_for_each_clause_ref_with_they_controller(
        input,
        antecedents,
        &ctx.player_antecedents(),
        ctx.blocking_it_subject(),
    )
}

/// CR 608.2c: Read the Runes — "for each card[s] drawn this way". The "this way"
/// anaphor reads the count the preceding draw in the same effect established.
fn parse_for_each_card_drawn_this_way(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, _) = alt((tag("card drawn this way"), tag("cards drawn this way"))).parse(input)?;
    Ok((rest, QuantityRef::EventContextAmount))
}

/// CR 706.4: "for each even result" / "for each odd result" — the instruction
/// that rolled the dice says how to use their results (Luck Bobblehead, Clown
/// Car, Attempted Murder). Counts the individual results of the most recent
/// completed roll in this resolution with that parity. "For each different
/// result" (Circuits Act) counts every result, equal results once. The
/// word-boundary guard rejects "results" and other longer words.
fn parse_for_each_die_result(input: &str) -> OracleResult<'_, QuantityRef> {
    map(
        terminated(
            alt((
                value(
                    (
                        Some(DieResultFilter::Parity(Parity::Even)),
                        DieResultTally::EveryResult,
                    ),
                    tag("even"),
                ),
                value(
                    (
                        Some(DieResultFilter::Parity(Parity::Odd)),
                        DieResultTally::EveryResult,
                    ),
                    tag("odd"),
                ),
                value((None, DieResultTally::DifferentResults), tag("different")),
            )),
            terminated(
                tag(" result"),
                peek(alt((eof, tag(" "), tag(","), tag(".")))),
            ),
        ),
        |(filter, tally)| QuantityRef::DieResultCount { filter, tally },
    )
    .parse(input)
}

/// CR 508.1a + CR 613.4c: "for each time it/they have attacked this turn"
/// counts the recipient creature's own attack declarations. `Not(Another)` is
/// the existing recipient-relative identity primitive: with the affected
/// creature bound as the filter recipient, it admits precisely that creature's
/// declaration record. `All` keeps this quantity composable for statics that
/// affect creatures beyond their controller's battlefield.
fn parse_for_each_recipient_attack_count(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, _) = alt((tag("time "), tag("times "))).parse(input)?;
    let (rest, _) = alt((
        tag("it has attacked this turn"),
        tag("they have attacked this turn"),
    ))
    .parse(rest)?;
    Ok((
        rest,
        QuantityRef::AttackedThisTurn {
            scope: CountScope::All,
            filter: Some(TargetFilter::Typed(TypedFilter::creature().properties(
                vec![FilterProp::Not {
                    prop: Box::new(FilterProp::Another),
                }],
            ))),
        },
    ))
}

/// CR 603.2 + CR 603.3: "for each other <type> spell you've cast before it
/// this turn" retains the trigger event's spell as a history boundary. The
/// printed "other" is already entailed by counting strictly earlier cast
/// records, so it does not use `FilterProp::Another`'s unrelated live-object
/// meaning.
fn parse_for_each_spells_before_triggering_spell(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, _) = tag("other ").parse(input)?;
    let (rest, first_type) = parse_type_filter_word(rest)?;
    let (rest, second_type) = opt(preceded(
        alt((tag(" and "), tag(" or "))),
        parse_type_filter_word,
    ))
    .parse(rest)?;
    let (rest, _) = tag(" spell").parse(rest)?;
    let (rest, _) = opt(tag("s")).parse(rest)?;
    let (rest, _) = tag(" you've cast before it this turn").parse(rest)?;
    let first = TargetFilter::Typed(TypedFilter::new(first_type));
    let filter = match second_type {
        Some(second_type) => TargetFilter::Or {
            filters: vec![first, TargetFilter::Typed(TypedFilter::new(second_type))],
        },
        None => first,
    };
    Ok((
        rest,
        QuantityRef::SpellsCastBeforeTriggeringSpell {
            scope: CountScope::Controller,
            filter: Some(filter),
        },
    ))
}

/// CR 120.1 + CR 603.2c + CR 608.2c: "opponent(s) dealt damage [this way]"
/// inside a trigger effect counts the distinct damaged opponents carried by the
/// current trigger event batch. This is not `EventContextAmount`: the scalar
/// damage amount is a separate quantity axis.
pub(crate) fn parse_event_context_opponent_dealt_damage(
    input: &str,
) -> OracleResult<'_, QuantityRef> {
    let (input, _) = opt(alt((tag("the number of "), tag("number of ")))).parse(input)?;
    let (rest, _) = alt((tag("opponents"), tag("opponent"))).parse(input)?;
    let (rest, _) = tag(" dealt damage").parse(rest)?;
    let (rest, _) = opt(tag(" this way")).parse(rest)?;
    Ok((
        rest,
        QuantityRef::EventContextPlayerCount {
            filter: PlayerFilter::Opponent,
        },
    ))
}

/// CR 107.14 + CR 608.2c: "for each {E} paid this way" reads the energy paid
/// by the earlier instruction of the same resolution.
fn parse_for_each_energy_paid_this_way(input: &str) -> OracleResult<'_, QuantityRef> {
    value(
        QuantityRef::EventContextAmount,
        (tag_no_case("{e}"), tag(" paid this way")),
    )
    .parse(input)
}

/// CR 107.14 + CR 122.1: "{E} you've paid or lost this turn" counts the energy
/// counters the controller removed from themselves this turn (Blaster Hulk).
/// `multispace1` absorbs the double space left where the "(energy counter)"
/// reminder text was stripped; `tag_no_case` accepts the symbol in either the
/// printed (`{E}`) or lowered (`{e}`) form, since callers pass both.
fn parse_for_each_energy_paid_or_lost_this_turn(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, _) = (
        tag_no_case("{e}"),
        multispace1,
        tag("you've paid or lost this turn"),
    )
        .parse(input)?;
    Ok((rest, QuantityRef::EnergyPaidOrLostThisTurn))
}

/// CR 109.5 + CR 102.3 + CR 601.2i: "spell[s] your opponents have cast this
/// turn" counts the spells that became cast by the controller's opponents
/// (Delightful Discovery).
fn parse_for_each_opponent_spells_cast_this_turn(input: &str) -> OracleResult<'_, QuantityRef> {
    value(
        QuantityRef::SpellsCast {
            scope: CountScope::Opponents,
            filter: None,
            window: TurnWindow::ThisTurn,
        },
        (
            tag("spell"),
            opt(tag("s")),
            tag(" your opponents have cast this turn"),
        ),
    )
    .parse(input)
}

/// CR 106.4: "unspent [color] mana you have" counts floating mana in the
/// controller's mana pool.
fn parse_for_each_unspent_mana(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, _) = tag("unspent ").parse(input)?;
    let (rest, color) = opt(terminated(parse_color, tag(" "))).parse(rest)?;
    let (rest, _) = tag("mana you have").parse(rest)?;
    Ok((rest, QuantityRef::UnspentMana { color }))
}

/// CR 109.4 + CR 108.3 + CR 400.1: "<population> and each <population>" —
/// coordinated object populations in one "for each" phrase (Machinist's
/// Dismissal: "for each artifact you control and each artifact card in your
/// hand"), as ONE population: an `ObjectCount` over an `Or` of the legs'
/// population filters. For consumers that hold only a `QuantityRef` (a cost
/// modifier's `dynamic_count`); expression consumers sum the legs instead.
/// Fails unless there are at least two legs and every leg is an object
/// population.
pub(crate) fn parse_for_each_population_union(input: &str) -> OracleResult<'_, QuantityRef> {
    let antecedents = PlayerAntecedents::for_each_iteration_unscoped();
    // Context-free entry: the default context keeps the legacy source reading.
    let blocking = ParseContext::default().blocking_it_subject();
    let zone_antecedents = PlayerAntecedents::default();
    let single = |i| {
        parse_for_each_clause_ref_with_they_controller(i, &antecedents, &zone_antecedents, blocking)
    };
    let (rest, first) = single(input)?;
    let (rest, legs) = many1(preceded(tag(" and each "), single)).parse(rest)?;
    let filters = std::iter::once(&first)
        .chain(legs.iter())
        .map(population_count_filter)
        .collect::<Option<Vec<TargetFilter>>>()
        .ok_or_else(|| oracle_err(input))?;
    // CR 400.1: an object is in one zone at a time, so legs over disjoint zones
    // never share an object and one union count equals the per-leg sum. Legs
    // that share a zone ("each artifact you control and each creature you
    // control") would count a shared object once instead of once per leg, so
    // they decline. A leg with no zone constraint ranges over the battlefield.
    let mut seen_zones: Vec<Zone> = Vec::new();
    for filter in &filters {
        let mut zones = filter.population_zones();
        if zones.is_empty() {
            zones.push(Zone::Battlefield);
        }
        if zones.iter().any(|zone| seen_zones.contains(zone)) {
            return Err(oracle_err(input));
        }
        seen_zones.extend(zones);
    }
    Ok((
        rest,
        QuantityRef::ObjectCount {
            filter: TargetFilter::Or { filters },
        },
    ))
}

/// CR 400.1 + CR 108.3: The object population a single count ranges over, as a
/// filter. A zone count scoped to "your <zone>" ranges over cards you own in
/// that zone (CR 400.3: a card in a hand, library, or graveyard is in its
/// owner's zone). Counts that are not a population of objects return `None`.
pub(crate) fn population_count_filter(qty: &QuantityRef) -> Option<TargetFilter> {
    match qty {
        QuantityRef::ObjectCount { filter } => Some(filter.clone()),
        QuantityRef::ZoneCardCount {
            zone,
            card_types,
            filter,
            scope,
        } => {
            let mut properties = vec![FilterProp::InZone { zone: zone.zone() }];
            match scope {
                CountScope::Controller | CountScope::Owner => {
                    properties.push(FilterProp::Owned {
                        controller: ControllerRef::You,
                    });
                }
                CountScope::All => {}
                CountScope::ScopedPlayer
                | CountScope::SourceChosenPlayer
                | CountScope::Opponents => {
                    return None;
                }
            }
            let type_filter = match card_types.as_slice() {
                [] => TypeFilter::Card,
                [single] => single.clone(),
                many => TypeFilter::AnyOf(many.to_vec()),
            };
            let population =
                TargetFilter::Typed(TypedFilter::new(type_filter).properties(properties));
            Some(match filter {
                Some(qualifier) => TargetFilter::And {
                    filters: vec![population, qualifier.clone()],
                },
                None => population,
            })
        }
        _ => None,
    }
}

/// CR 601.2f + CR 201.2a: "card[s] with the same name as that spell in <zone>"
/// in a spell cost modifier, where "that spell" is the spell whose total cost
/// is being determined (Locket of Yesterdays). The name reference is the
/// `CastingSpell` referent the cost-modifier quantity binds at evaluation.
pub(crate) fn parse_cards_named_like_cost_modified_spell(
    input: &str,
) -> OracleResult<'_, QuantityRef> {
    let (rest, _) = alt((tag("cards"), tag("card"))).parse(input)?;
    let (rest, _) = tag(" with the same name as that spell in ").parse(rest)?;
    let (rest, (zone, scope)) = parse_scoped_zone_ref(rest)?;
    let population = population_count_filter(&QuantityRef::ZoneCardCount {
        zone,
        card_types: Vec::new(),
        filter: None,
        scope,
    })
    .ok_or_else(|| oracle_err(input))?;
    let TargetFilter::Typed(mut typed) = population else {
        return Err(oracle_err(input));
    };
    typed.properties.push(FilterProp::SharesQuality {
        quality: SharedQuality::Name,
        reference: Some(Box::new(TargetFilter::CastingSpell)),
        relation: Default::default(),
    });
    Ok((
        rest,
        QuantityRef::ObjectCount {
            filter: TargetFilter::Typed(typed),
        },
    ))
}

/// "other spell[s] cast this turn": the phrase only. Each caller lowers it for
/// the moment it is read: before the spell's own cast is recorded (CR 601.2f)
/// or after (CR 601.2i).
pub(crate) fn parse_other_spells_cast_this_turn(input: &str) -> OracleResult<'_, ()> {
    value(
        (),
        (tag("other spell"), opt(tag("s")), tag(" cast this turn")),
    )
    .parse(input)
}

/// CR 601.2f + CR 601.2i: in a spell cost modifier the spell being cast has not
/// become cast yet, so every spell cast this turn is an "other" spell (Thrasta,
/// Tempest's Roar). An earlier cast of the same card counts (CR 400.7).
pub(crate) fn parse_other_spells_cast_at_cost_determination(
    input: &str,
) -> OracleResult<'_, QuantityRef> {
    value(
        QuantityRef::SpellsCast {
            scope: CountScope::All,
            filter: None,
            window: TurnWindow::ThisTurn,
        },
        parse_other_spells_cast_this_turn,
    )
    .parse(input)
}

/// CR 108.3 + CR 400.1 + CR 716.2a: "card[s] you own in <zone> [and in
/// <zone>]* [that's <card description list>]" — one population of owned cards
/// spread over coordinated zones, optionally restricted by a disjunctive card
/// description shared by every zone (Sailors' Bane: "card you own in exile and
/// in your graveyard that's an instant card, a sorcery card, or a card that has
/// an Adventure"). Each card is counted once whichever listed zone holds it.
fn parse_for_each_owned_cards_in_zones(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, _) = alt((tag("cards"), tag("card"))).parse(input)?;
    let (rest, _) = tag(" you own ").parse(rest)?;
    let (rest, zones) = separated_list1(tag(" and "), parse_owned_zone_phrase).parse(rest)?;
    let (rest, description) = opt(preceded(
        alt((tag(" that's "), tag(" that is "))),
        separated_list1(
            alt((tag(", or "), tag(", "), tag(" or "))),
            parse_card_description,
        ),
    ))
    .parse(rest)?;
    let zone_prop = match zones.as_slice() {
        [zone] => FilterProp::InZone { zone: *zone },
        _ => FilterProp::InAnyZone { zones },
    };
    let population = TargetFilter::Typed(TypedFilter::card().properties(vec![
        FilterProp::Owned {
            controller: ControllerRef::You,
        },
        zone_prop,
    ]));
    let filter = match description {
        None => population,
        Some(mut descriptions) => {
            let qualifier = if descriptions.len() == 1 {
                descriptions.remove(0)
            } else {
                TargetFilter::Or {
                    filters: descriptions,
                }
            };
            TargetFilter::And {
                filters: vec![population, qualifier],
            }
        }
    };
    Ok((rest, QuantityRef::ObjectCount { filter }))
}

/// CR 400.1: "in exile" / "in your <zone>" — one leg of an owned-cards zone list.
fn parse_owned_zone_phrase(input: &str) -> OracleResult<'_, Zone> {
    preceded(
        tag("in "),
        alt((
            value(Zone::Exile, tag("exile")),
            map(preceded(tag("your "), parse_zone_ref_singular), |zone| {
                zone.zone()
            }),
        )),
    )
    .parse(input)
}

/// CR 205.2a + CR 716.2a: One item of a card description list — "an instant
/// card" or "a card <relative clause>" ("a card that has an Adventure"). The
/// relative clause reads through the shared `parse_that_clause_suffix`
/// property authority.
fn parse_card_description(input: &str) -> OracleResult<'_, TargetFilter> {
    let (rest, _) = parse_article(input)?;
    alt((
        map(terminated(parse_type_filter_word, tag(" card")), |tf| {
            TargetFilter::Typed(TypedFilter::new(tf))
        }),
        parse_card_with_relative_clause,
    ))
    .parse(rest)
}

/// CR 716.2a: "card <relative clause>" ("card that has an Adventure").
fn parse_card_with_relative_clause(input: &str) -> OracleResult<'_, TargetFilter> {
    let (after_card, _) = tag("card").parse(input)?;
    // The shared property authority reads lowercase text; an ASCII fold keeps
    // byte offsets aligned with the original-case remainder.
    let (properties, consumed) = crate::parser::oracle_target::parse_that_clause_suffix(
        &after_card.to_ascii_lowercase(),
        None,
    )
    .ok_or_else(|| oracle_err(after_card))?;
    Ok((
        &after_card[consumed..],
        TargetFilter::Typed(TypedFilter::card().properties(properties)),
    ))
}

/// CR 608.2c: whether `text` names a player through an anaphor ("they",
/// "that player", "its controller", "its owner") in any position the shared
/// population grammar binds to a fixed player regardless of the supplied
/// antecedents. Lets a reader whose population grammar cannot bind an anaphor
/// to its antecedent decline the phrase instead of accepting a context-free
/// default. Direct players ("you control", "you own", "your graveyard") do not
/// count.
fn names_player_anaphor(text: &str) -> bool {
    scan_at_word_boundaries(text, parse_population_player_anaphor).is_some()
}

/// CR 608.2c: one anaphoric player reference inside a population phrase.
///
/// * control — "they control", "that player controls", "its controller
///   controls": the anaphoric subjects of the shared `parse_controller_phrase`;
/// * CR 108.3 ownership — "they own", "that player owns", "owned by that
///   player";
/// * CR 404.1 zone owner — "their graveyard", "that player's graveyard", "its
///   owner's graveyard", "its controller's graveyard".
fn parse_population_player_anaphor(input: &str) -> OracleResult<'_, ()> {
    let anaphoric_subject = || {
        alt((
            tag("that player"),
            tag("they"),
            preceded(alt((tag("its "), tag("their "))), tag("controller")),
        ))
    };
    alt((
        value(
            (),
            verify(parse_controller_phrase, |phrase| {
                matches!(phrase.subject, ControllerSubject::Anaphoric(_))
            }),
        ),
        value(
            (),
            (
                anaphoric_subject(),
                tag(" "),
                alt((tag("owns"), tag("own"))),
                not(satisfy(char::is_alphanumeric)),
            ),
        ),
        value((), (tag("owned by "), anaphoric_subject())),
        value(
            (),
            alt((
                tag("their "),
                tag("that player's "),
                preceded(
                    alt((tag("its "), tag("their "))),
                    alt((tag("owner's "), tag("controller's "))),
                ),
            )),
        ),
    ))
    .parse(input)
}

fn parse_for_each_clause_ref_with_they_controller<'a>(
    input: &'a str,
    antecedents: &PlayerAntecedents,
    zone_antecedents: &PlayerAntecedents,
    blocking_subject: BlockItSubject,
) -> OracleResult<'a, QuantityRef> {
    // CR 107.1: a QuantityRef cannot express "complete groups of N"; a leading
    // group size belongs to the for-each expression grammar, so ref-only
    // consumers decline it.
    let (input, ()) = not(parse_for_each_group_size).parse(input)?;
    alt((
        // CR 123.6d + CR 123.6e: first, so no earlier arm can stop `alt` with a
        // stranded remainder; its "unique vowel"/"<letter>'s" + sticker-set
        // language is disjoint from every other arm's.
        parse_name_sticker_letter_count,
        parse_event_context_opponent_dealt_damage,
        // Nested to keep the outer `alt` within nom's tuple arity.
        alt((
            parse_for_each_card_drawn_this_way,
            parse_for_each_die_result,
        )),
        parse_for_each_recipient_attack_count,
        // Nested to keep the outer `alt` within nom's tuple arity.
        alt((
            parse_for_each_spells_before_triggering_spell,
            parse_for_each_dilemma_faced_this_turn,
        )),
        alt((
            alt((
                parse_for_each_one_life_changed_this_turn,
                parse_for_each_one_life_changed,
            )),
            alt((
                parse_for_each_life_change_players,
                parse_lost_game_player_count,
            )),
            parse_counter_added_this_turn_for_each,
            parse_color_of_object_for_each,
            parse_object_colors_for_each,
            parse_object_name_word_count_for_each,
            parse_object_typeline_component_count_for_each,
            // CR 700.5: the Chroma permanents tail ("… in the mana costs of
            // permanents you control") is devotion; it shares the "<color> mana
            // symbol[s] in " prefix with the per-object arm and goes first as the
            // more specific tail. Nested to keep the outer `alt` within nom's
            // tuple arity (21 items).
            alt((
                parse_chroma_permanents_symbols,
                parse_mana_symbols_in_object_mana_cost_for_each,
            )),
            // CR 205.2a: "for each card type among <population>" and "card type
            // they share with <population>" share the population grammar; nested
            // to keep the outer `alt` within nom's tuple arity (21 items).
            //
            // CR 205.3m: "for every five creature types among non-Borg creatures
            // you control" (Sarek) — the category-restricted distinct-subtype
            // count shares the same population grammar, so the grouped
            // "for each/every N …" reader can divide it. Its "<category> type"
            // head must precede the generic controlled-type arms, whose leading
            // "creature" token would otherwise commit.
            alt((
                parse_distinct_card_types_among,
                parse_shared_card_types_with,
                // This for-each extension is creature-only; other categories
                // retain their existing number-of quantity-reader support.
                //
                // CR 608.2c + CR 109.5: the shared population grammar reads its
                // controller, owner and zone owner without this reader's player
                // antecedents, so an anaphoric "they control" / "they own" /
                // "their graveyard" would bind to a fixed player instead of the
                // iterating or scoped one. No printed card uses that framing
                // here (Sarek names "you control"), so the arm declines it
                // rather than bind the wrong player.
                map(
                    verify(
                        consumed(parse_distinct_category_subtypes_among),
                        |(population, qty): &(&str, QuantityRef)| {
                            matches!(
                                qty,
                                QuantityRef::DistinctSubtypes {
                                    restrict: Some(SubtypeSet::Creature),
                                    ..
                                }
                            ) && !names_player_anaphor(population)
                        },
                    ),
                    |(_, qty)| qty,
                ),
            )),
            // CR 108.3: owned-card populations; nested to keep the outer `alt`
            // within nom's tuple arity (21 items).
            alt((
                parse_foretold_cards_owned_in_exile,
                parse_for_each_owned_cards_in_zones,
            )),
            alt((
                |input| parse_contextual_zone_card_count(input, zone_antecedents),
                parse_zone_card_count,
            )),
            parse_for_each_attached_to_source,
            // CR 201.2: "for each differently named <type>" — distinct-by-name
            // iteration. Must precede generic type-filter arm.
            parse_for_each_differently_named,
            // CR 201.2 + CR 603.4: "for each different <power|mana value> among <type>"
            // — distinct-by-quality count (Golden Ratio, Lunar Insight, Sudden
            // Insight). Must precede the generic type-filter arm so the "different
            // <quality>" adjective prefix is consumed before the bare type word.
            parse_distinct_quality_among_objects,
            // CR 700.8: "creature in your party" must precede the generic
            // "<type> you control" arm — same reason as in
            // `parse_number_of_inner`.
            parse_creature_in_party_for_each,
            parse_player_counter_ref_tail,
            // CR 700.4: "creature that died this turn" / "creature that
            // died under your control this turn" — event-based count of dies-events
            // tracked in `state.zone_changes_this_turn`. Must precede
            // `parse_for_each_controlled_type` since the leading "creature" token
            // would otherwise commit the simple `<type> you control` arm.
            parse_for_each_subtype_died_this_turn,
            parse_for_each_creature_died_this_turn,
            // CR 701.21a: "[type] you['ve] sacrificed this turn" — event-based count
            // of sacrifice events. Must precede `parse_for_each_controlled_type` so the
            // leading type token does not commit to the generic `<type> you control` arm.
            parse_for_each_sacrificed_this_turn,
            // CR 400.7 + CR 603.10a: "creature that left the battlefield under your
            // control this turn" — destination-agnostic zone-change count, distinct
            // from the graveyard-only "died" arm above.
            parse_for_each_creature_left_battlefield_this_turn,
            parse_entered_this_turn_ref,
        )),
    ))
    .or(alt((
        |input| parse_for_each_combat_creature_controlled(input, antecedents),
        parse_for_each_combat_creature_other_than_source,
        parse_for_each_attacking_controller_type,
        |input| parse_for_each_blocking_type(input, blocking_subject),
        parse_for_each_recipient_shared_quality,
        // CR 604.1 + CR 611.3a + CR 613.4c: "<type> on the battlefield with
        // <keyword>" — must precede `parse_for_each_battlefield_type`, whose
        // shorter " on the battlefield" tag would otherwise match first and
        // strand " with <keyword>" as an unconsumed remainder.
        parse_for_each_battlefield_type_with_keyword,
        parse_for_each_battlefield_type,
        parse_for_each_commander_cast_count,
        parse_mana_spent_to_cast_ref,
        alt((
            parse_for_each_unspent_mana,
            parse_for_each_energy_paid_or_lost_this_turn,
            parse_for_each_energy_paid_this_way,
            parse_for_each_opponent_spells_cast_this_turn,
        )),
        parse_for_each_distinct_colors_among_permanents,
        // CR 122.1: "kind of counter on/among <filter>" (Bribe Taker). Placed
        // before the generic `<type> you control` arm so the leading "kind"
        // token does not commit to it.
        parse_for_each_distinct_counter_kinds_among,
        // CR 122.1: "counter(s) on [self-ref]" — any counter type on the source
        // permanent (Gavel of the Righteous: "for each counter on this Equipment").
        // Placed before `parse_for_each_controlled_type` so the bare "counter" token
        // does not commit to a type-phrase fallback.
        //
        // CR 122.1 + CR 109.2: the population sibling — "[kind] counter on/among
        // <population>" sums counters over every object the population names
        // (Deepwood Denizen, Gleam of Authority, Ascendant Acolyte). Nested with
        // the single-object arm, which is tried first so a named object never
        // reads as a population; anaphoric "they control" binds to the
        // iterating player.
        alt((parse_for_each_counters_on_source, |i| {
            parse_counters_on_population(i, antecedents.third_person.clone())
        })),
        // CR 305.6: "for each basic land type among lands you/they control" —
        // domain scaling (Jodah's Codex, Wandering Treefolk, Radha's Firebrand,
        // Scion of Draco). Reuses the shared bare-domain-suffix combinator and
        // must precede the generic `<type> you control` arm so the leading
        // "basic land type" is not mis-consumed as a creature/permanent type.
        // Anaphoric "they control" binds to the iterating/scoped player here.
        |i| parse_basic_land_types_among_lands_controlled_by_ref(i, antecedents),
        // CR 122.1 + CR 109.4: "[other] <type> you control with a <kind> counter on
        // it" — a controller-scoped count gated on a counter predicate. Must
        // precede `parse_for_each_controlled_type`, whose bare " you control"
        // match would otherwise strand the trailing counter clause as an
        // unconsumed remainder (Armorcraft Judge, High Sentinels of Arashin,
        // Inspiring Call).
        parse_for_each_controlled_type_with_counter,
        // CR 208.1 + CR 208.4b + CR 109.4: "[other] <type> you control with
        // power greater than that creature's base power" — a controller-scoped
        // count gated on the candidate's own current/base-power comparison.
        // Delegate the predicate to `parse_with_property`, the same shared
        // property combinator used by target filters and ordinary "with" clauses.
        // This arm must precede the bare controller count, whose shorter
        // "you control" prefix would strand the property suffix.
        parse_for_each_controlled_type_with_property,
        // CR 109.4 + CR 702: "[other] <type> you control with <keyword>" — a
        // controller-scoped count gated on a keyword-presence predicate. Must
        // precede `parse_for_each_controlled_type`, whose bare " you control"
        // match would otherwise strand the trailing " with <keyword>" clause as
        // an unconsumed remainder, dropping the quantity (Skycat Sovereign, Aven
        // Gagglemaster, Aerial Assault, Alert Heedbonder, Overgrown Battlement).
        parse_for_each_controlled_type_with_keyword,
        |i| parse_for_each_object_spell_could_target(i, &PlayerAntecedents::default()),
        parse_for_each_controlled_type,
        // CR 201.2: "for each [other] <type> named <CardName> you control"
        // (Seven Dwarves). The `named X` qualifier sits between the type word
        // and " you control", so the bare-type `parse_for_each_controlled_type`
        // arm above cannot reach the controller suffix. Tried last so it only
        // catches the qualified case the bare-type arm rejects.
        parse_qualified_controlled_type,
    )))
    .parse(input)
}

/// CR 122.1: Parse "[counter-type] counter(s) on [object]" and
/// "counter(s) on [object]" in a "for each" context. Covers both typed
/// costs like Tornado ("for each velocity counter on this enchantment") and
/// untyped pumps like Gavel of the Righteous ("for each counter on this
/// Equipment").
///
/// CR 608.2k: The object is *dispatched*, not assumed. An explicit self-
/// reference (`~`, "this Equipment") records `ObjectScope::Source`; a bare
/// pronoun records the deferred `ObjectScope::Anaphoric`, whose referent the
/// enclosing clause supplies later. Collapsing the two here is what made a
/// per-recipient anthem ("+1/+1 for each +1/+1 counter on it", Clamavus) count
/// the anthem source's own counters instead of each affected creature's.
fn parse_for_each_counters_on_source(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, counter_type) = parse_counter_kind_word(input)?;
    let (rest, _) = tag(" on ").parse(rest)?;
    let (rest, scope) = parse_for_each_counter_object_scope(rest)?;
    Ok((
        rest,
        QuantityRef::CountersOn {
            scope,
            counter_type,
        },
    ))
}

/// CR 608.2k: The object axis of a "for each … counter(s) on <object>" clause.
/// Explicit self-references bind to the source immediately; the bare objective
/// pronouns defer. Ordered so the explicit forms win — `parse_source_self_ref`
/// also accepts "it", so it must be tried only after the pronoun arm.
fn parse_for_each_counter_object_scope(input: &str) -> OracleResult<'_, ObjectScope> {
    alt((
        value(ObjectScope::Source, tag("~")),
        parse_deferred_counter_pronoun,
        // CR 601.2c + CR 601.2f + CR 602.2b: a counter count on the
        // activation's chosen target; priced at target settlement.
        value(ObjectScope::Target, parse_it_targets_object_phrase),
        value(ObjectScope::Source, parse_source_self_ref),
    ))
    .parse(input)
}

/// CR 608.2k: A bare objective pronoun standing alone as the counter-bearing
/// object. The trailing word-boundary guard keeps "it" from swallowing the head
/// of "its" and "her" from matching inside a longer word.
fn parse_deferred_counter_pronoun(input: &str) -> OracleResult<'_, ObjectScope> {
    // Routed through the shared recipient-pronoun combinator (single authority
    // for the it/them/him/her set); the word-boundary guard below is retained.
    let (rest, _) = super::primitives::parse_object_recipient_pronoun(input)?;
    if rest
        .chars()
        .next()
        .is_some_and(|c| c.is_alphanumeric() || c == '\'')
    {
        return Err(nom::Err::Error(OracleError::new(
            input,
            nom::error::ErrorKind::Fail,
        )));
    }
    Ok((rest, ObjectScope::Anaphoric))
}

/// CR 122.1: The counter-kind head of a counter count — "<kind> counter[s]"
/// names one kind (`Some`), bare "counter[s]" names every kind (`None`).
pub(crate) fn parse_counter_kind_word(input: &str) -> OracleResult<'_, Option<CounterType>> {
    // The qualifier and the noun are ONE unit, not an `opt` qualifier followed by
    // a separate noun: `parse_counter_type_typed`'s open fallback also accepts
    // the bare word "counters" as a kind, so an `opt` would succeed on the
    // untyped phrase, consume the noun as if it were the qualifier, and then
    // strand the parse with no branch left to back off to. Requiring the noun
    // after the kind makes bare "counter[s]" back off to the untyped arm.
    alt((
        map(
            pair(parse_counter_type_typed, parse_counter_word),
            |(kind, _)| Some(kind),
        ),
        value(None, parse_generic_counter_match),
    ))
    .parse(input)
}

/// CR 122.1: Match a source self-reference phrase: "~", "it", or any shared
/// self-reference type phrase from Oracle text.
fn parse_source_self_ref(input: &str) -> OracleResult<'_, ()> {
    if let Ok(result) = alt((
        value((), tag::<_, _, OracleError<'_>>("~")),
        value((), tag("it")),
    ))
    .parse(input)
    {
        return Ok(result);
    }

    for phrase in crate::parser::oracle_util::SELF_REF_TYPE_PHRASES {
        if let Ok((rest, _)) = tag::<_, _, OracleError<'_>>(*phrase).parse(input) {
            return Ok((rest, ()));
        }
    }

    Err(nom::Err::Error(OracleError::new(
        input,
        nom::error::ErrorKind::Fail,
    )))
}

/// CR 608.2h / CR 608.2i: which grammatical constituent the controller qualifier
/// of an "…that entered … this turn" relative clause attaches to. This is the
/// single discriminator between the class's two readings, and WotC's own rulings
/// track it:
///
/// - Hobgoblin Bandit Lord — "Goblins that entered the battlefield UNDER YOUR
///   CONTROL this turn": "It doesn't matter if those Goblins are still on the
///   battlefield as it resolves." The qualifier describes the past entry EVENT,
///   so nothing in the phrase requires the object to exist now → CR 608.2i
///   look-back tally over the `battlefield_entries_this_turn` ledger.
/// - Tromell, Seymour's Butler — "nontoken creatures YOU CONTROL that entered
///   this turn": "look at the nontoken creatures you control and count each one
///   that entered this turn." The qualifier is a present-tense predicate on the
///   subject noun, and by CR 109.2 an unqualified permanent noun names a
///   battlefield permanent → CR 608.2h live population read.
///
/// The distinguishing token is NOT the substring "the battlefield": the
/// `" the battlefield this turn"` surface carries it while binding any
/// controller to the noun ("creatures you control that entered the battlefield
/// this turn"), and must stay live.
#[derive(Debug, Clone, PartialEq, Eq)]
enum EnteredControlBinding {
    /// "…entered [the battlefield] under <whose> control this turn".
    EntryEvent(PlayerScope),
    /// "…[<noun> you control] that entered [the battlefield] this turn".
    SubjectNoun,
}

/// CR 608.2h + CR 608.2i: Parse "[type] that entered (the battlefield) [under
/// <whose> control] this turn" or "[type] you had enter … under your control
/// this turn". See [`EnteredControlBinding`] for how the controller binds.
fn parse_entered_this_turn_ref(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, (type_text, binding)) = parse_entered_this_turn_clause(input)?;
    let (filter, remainder) = parse_type_phrase_folding(type_text.trim());
    if matches!(filter, TargetFilter::Any) || !remainder.trim().is_empty() {
        return Err(nom::Err::Error(nom::error::Error::new(
            input,
            nom::error::ErrorKind::Fail,
        )));
    }
    let qty = match binding {
        // CR 608.2i: the controller belongs to the past entry event, so this is a
        // look-back tally over `battlefield_entries_this_turn`. The scope carries
        // "under whose control" (the runtime keys on `record.controller`) and the
        // filter stays bare — mirroring `parse_or_more_entered_count`
        // (oracle_nom/condition.rs), the condition-side sibling BB-FU1 migrated,
        // which likewise omits the controller injection.
        //
        // CR 608.2i: the look-back tally is only honest if the entry-record matcher can evaluate
        // the filter. `battlefield_entry_matches_filter` fails closed on properties the
        // entry snapshot cannot answer, which would resolve to a silent
        // constant 0 while `coverage.rs` reported the card supported. Refusing here is measurably
        // better on this path: a failed quantity clause becomes `Effect::Unimplemented`, so the
        // gap is visible to `cargo parser-gaps` instead of shipping a wrong number.
        //
        // NOT mirrored at the three condition-side emitters (oracle_nom/condition.rs:7688/:7738/
        // :7767): an unparseable intervening-if is SILENTLY DROPPED (`condition: null` -> the
        // trigger fires unconditionally) and an unparseable "Activate only if" clause drops the
        // whole restriction (`activation_restrictions: []` -> always activatable). There, refusing
        // would turn a conservative never-fires into an over-permit. Those sites are covered by the
        // `coverage.rs` classifier instead.
        EnteredControlBinding::EntryEvent(player) => {
            if !crate::types::ability::ledger_filter_is_evaluable(&filter) {
                return Err(nom::Err::Error(nom::error::Error::new(
                    input,
                    nom::error::ErrorKind::Fail,
                )));
            }
            QuantityRef::BattlefieldEntriesThisTurn { player, filter }
        }
        // CR 608.2h: any controller came from the subject noun and is
        // present-tense, so this names the current battlefield population
        // (CR 109.2) narrowed by a historical predicate — Tromell's reading.
        EnteredControlBinding::SubjectNoun => QuantityRef::EnteredThisTurn { filter },
    };
    Ok((rest, qty))
}

fn parse_entered_this_turn_clause(input: &str) -> OracleResult<'_, (&str, EnteredControlBinding)> {
    alt((
        pair(
            take_until(" that entered"),
            preceded(
                pair(tag(" that entered"), opt(tag(" the battlefield"))),
                alt((
                    map(
                        parse_entry_event_controller_this_turn,
                        EnteredControlBinding::EntryEvent,
                    ),
                    value(EnteredControlBinding::SubjectNoun, tag(" this turn")),
                )),
            ),
        ),
        pair(
            take_until(" you had enter"),
            preceded(
                pair(tag(" you had enter"), opt(tag(" the battlefield"))),
                map(
                    parse_entry_event_controller_this_turn,
                    EnteredControlBinding::EntryEvent,
                ),
            ),
        ),
    ))
    .parse(input)
}

/// CR 109.5: the "under <whose> control" qualifier bound to the entry event.
/// Only the controller reading is templated on any printed card today (measured:
/// 0/34 corpus cards print the opponent or any-player surface in a quantity
/// context), so those readings intentionally fall through to an honest
/// `Effect::Unimplemented` rather than to a guessed parse.
// ponytail: adding the opponent reading is one `value(PlayerScope::Opponent { aggregate: Max },
// tag(" under an opponent's control"))` arm here PLUS normalizing any filter-borne controller off
// the filter — measured, `"creatures you control that entered … under your control this turn"`
// keeps `controller: You` on the ledger filter, and game/quantity.rs:3324/:3328 scopes records by
// `scoped_player.id` while passing the ABILITY controller to the matcher, so a surviving `You`
// contradicts a non-`Controller` scope and reads a constant 0.
pub(crate) fn parse_entry_event_controller(input: &str) -> OracleResult<'_, ControllerRef> {
    value(ControllerRef::You, tag(" under your control")).parse(input)
}

fn parse_entry_event_controller_this_turn(input: &str) -> OracleResult<'_, PlayerScope> {
    let (rest, _) = terminated(parse_entry_event_controller, tag(" this turn")).parse(input)?;
    Ok((rest, PlayerScope::Controller))
}

/// CR 111.2: Parse "[type] tokens you created this turn" into the shared
/// token-creation count. The player scope carries "you"; the filter carries
/// token characteristics such as Treasure/Food/creature.
fn parse_tokens_created_this_turn_tail(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, type_text) = take_until(" you created this turn").parse(input)?;
    let (rest, _) = tag(" you created this turn").parse(rest)?;
    let (filter, remainder) = parse_type_phrase_folding(type_text.trim());
    if matches!(filter, TargetFilter::Any) || !remainder.trim().is_empty() {
        return Err(nom::Err::Error(nom::error::Error::new(
            input,
            nom::error::ErrorKind::Fail,
        )));
    }
    Ok((
        rest,
        QuantityRef::TokensCreatedThisTurn {
            player: PlayerScope::Controller,
            filter,
        },
    ))
}

/// CR 601.2h + CR 202.2: Parse a self-scoped mana-spent-to-cast reference in
/// any of three metrics:
///
/// - `DistinctColors` — "color[s] of mana spent to cast <self>" (Converge,
///   Sunburst class).
/// - `FromSource { source_filter }` — "mana from <source-filter> [that was]
///   spent to cast <self>" (Treasure/Cave/artifact-source cousins).
/// - `Total` — bare "mana spent to cast <self>" (Wildgrowth Archaic family,
///   Molten Note).
///
/// Recognized self-subjects come from `parse_mana_spent_self_subject`: `it`,
/// `this spell`, `this creature`, `this permanent`, `them`, `~`.
///
/// The same combinator is used both after "for each" (where the input has
/// already had the "for each " prefix stripped) and after "the number of"
/// (where the input has had "the number of " stripped) — the trailing surface
/// form is identical in both contexts, so a single combinator suffices.
fn parse_mana_spent_to_cast_ref(input: &str) -> OracleResult<'_, QuantityRef> {
    if let Ok((rest, _)) = pair(tag::<_, _, OracleError<'_>>("color"), opt(tag("s"))).parse(input) {
        let (rest, _) = tag(" of mana spent to cast ").parse(rest)?;
        // SelfObject literal retained: this ref form never accepts "that" subjects.
        let (rest, _scope) = parse_mana_spent_self_subject(rest)?;
        return Ok((
            rest,
            QuantityRef::ManaSpentToCast {
                scope: CastManaObjectScope::SelfObject,
                metric: CastManaSpentMetric::DistinctColors,
            },
        ));
    }

    if let Ok((rest, (source_filter, scope))) = parse_mana_from_source_spent_to_pay(input) {
        return Ok((
            rest,
            QuantityRef::ManaSpentToCast {
                scope,
                metric: CastManaSpentMetric::FromSource { source_filter },
            },
        ));
    }

    // CR 107.4h: "{S} spent to cast <self>" — the snow mana symbol "can also be
    // used to refer to mana of any type produced by a snow source spent to pay a
    // cost". That is exactly `FromSource`, whose filter selects the PRODUCING
    // source (game/quantity.rs counts each spent-mana snapshot whose source
    // matches), so a Snow-supertype filter is the precise model. Graven Lore,
    // Blessing of Frost, Blood on the Snow. The symbol is matched case-insensitively
    // because this combinator runs on both original and lowercased text.
    if let Ok((rest, _)) = parse_snow_mana_symbol(input) {
        let (rest, _) = tag(" spent to cast ").parse(rest)?;
        let (rest, _scope) = parse_mana_spent_self_subject(rest)?;
        return Ok((
            rest,
            QuantityRef::ManaSpentToCast {
                scope: CastManaObjectScope::SelfObject,
                metric: CastManaSpentMetric::FromSource {
                    source_filter: snow_source_filter(),
                },
            },
        ));
    }

    let (rest, _) = tag("mana spent to cast ").parse(input)?;
    // SelfObject literal retained: this ref form never accepts "that" subjects.
    let (rest, _scope) = parse_mana_spent_self_subject(rest)?;
    Ok((
        rest,
        QuantityRef::ManaSpentToCast {
            scope: CastManaObjectScope::SelfObject,
            metric: CastManaSpentMetric::Total,
        },
    ))
}

/// CR 106.3 + CR 601.2h + CR 602.2b: Parse
/// "mana from [a/an] <source-filter> [source] spent to cast <self>" (and the
/// "that was spent" variant) or "... spent to activate this ability", with the
/// payment it reads.
fn parse_mana_from_source_spent_to_pay(
    input: &str,
) -> OracleResult<'_, (TargetFilter, CastManaObjectScope)> {
    let (rest, _) = tag("mana from ").parse(input)?;
    let (rest, source_filter) = parse_mana_source_filter(rest)?;
    let (rest, _) = opt(tag(" that was")).parse(rest)?;
    let (rest, scope) = alt((
        |i| {
            let (rest, _) = tag(" spent to cast ").parse(i)?;
            // SelfObject literal retained: this ref form never accepts "that" subjects.
            let (rest, _scope) = parse_mana_spent_self_subject(rest)?;
            Ok((rest, CastManaObjectScope::SelfObject))
        },
        preceded(tag(" "), parse_spent_to_activate_this_ability),
    ))
    .parse(rest)?;
    Ok((rest, (source_filter, scope)))
}

/// CR 602.2b + CR 601.2h: "spent to activate this ability" — the resolving
/// activation's own payment, the activation counterpart of "spent to cast <self>".
pub(crate) fn parse_spent_to_activate_this_ability(
    input: &str,
) -> OracleResult<'_, CastManaObjectScope> {
    value(
        CastManaObjectScope::ResolvingActivation,
        tag("spent to activate this ability"),
    )
    .parse(input)
}

/// CR 601.2h + CR 602.2b: the payment a "... was spent to <pay>" condition reads:
/// "spent to cast <subject>" (the subject anaphora selects the cast object) or
/// "spent to activate this ability".
pub(crate) fn parse_mana_spent_payment_subject(
    input: &str,
) -> OracleResult<'_, CastManaObjectScope> {
    alt((
        preceded(tag("spent to cast "), parse_mana_spent_self_subject),
        parse_spent_to_activate_this_ability,
    ))
    .parse(input)
}

/// CR 106.3 + CR 601.2h: the name-independent head of "using mana produced by
/// <source>", the clause that says which source's mana paid for a spell.
pub(crate) fn parse_using_mana_produced_by_head(input: &str) -> OracleResult<'_, &str> {
    tag("using mana produced by ").parse(input)
}

/// CR 106.3 + CR 201.5: "using mana produced by ~", naming the trigger's own source.
pub(crate) fn parse_using_mana_produced_by_self(input: &str) -> OracleResult<'_, ()> {
    preceded(
        parse_using_mana_produced_by_head,
        super::duration::parse_self_reference_subject,
    )
    .parse(input)
}

/// CR 106.4 + CR 608.2i: Read the amount this source produced from the
/// mana ability resolution that triggered the effect.
pub(crate) fn parse_event_context_mana_produced_by_self(
    input: &str,
) -> OracleResult<'_, QuantityRef> {
    value(
        QuantityRef::EventContextAmount,
        all_consuming((
            tag("the amount of mana "),
            super::duration::parse_self_reference_subject,
            tag(" produced"),
        )),
    )
    .parse(input)
}

pub(crate) fn parse_mana_source_filter(input: &str) -> OracleResult<'_, TargetFilter> {
    let (source_filter, rest) = parse_type_phrase_folding(input);
    if rest.len() == input.len() {
        return Err(nom::Err::Error(nom::error::Error::new(
            input,
            nom::error::ErrorKind::Fail,
        )));
    }
    let (rest, _) = opt(alt((tag(" sources"), tag(" source")))).parse(rest)?;
    Ok((rest, source_filter))
}

/// CR 107.4h: The snow mana symbol `{S}`. Matched case-insensitively because
/// this combinator runs on both original-case and lowercased text.
pub(crate) fn parse_snow_mana_symbol(input: &str) -> OracleResult<'_, ()> {
    value((), alt((tag::<_, _, OracleError<'_>>("{s}"), tag("{S}")))).parse(input)
}

/// CR 106.3 + CR 107.4h: The filter that selects a SNOW SOURCE — any object with
/// the Snow supertype. Single authority for the `{S}` model, shared by every
/// "mana produced by a snow source" reading so the two entry points
/// (`parse_mana_spent_to_cast_ref` here and `parse_mana_spent_to_cast_amount` in
/// `oracle_quantity`) cannot drift apart.
pub(crate) fn snow_source_filter() -> TargetFilter {
    TargetFilter::Typed(TypedFilter {
        properties: vec![FilterProp::HasSupertype {
            value: crate::types::card_type::Supertype::Snow,
        }],
        ..Default::default()
    })
}

/// CR 400.7d: Parse the subject anaphora of a "mana spent to cast <subject>"
/// clause and report which `CastManaObjectScope` it selects.
///
/// The grammatical anaphora *is* the scope signal in MTG templating:
/// - "it" / "this spell" / "this creature" / "this permanent" / "them" / "~"
///   → the object the spell/ability *is* → `CastManaObjectScope::SelfObject`
/// - "that spell" / "that creature"
///   → an object referenced by a triggering event → `CastManaObjectScope::TriggeringSpell`
///
/// A resolving sorcery referring to "this spell" must select `SelfObject` (CR
/// 400.7d): the resolving spell references its own payment-time mana. A
/// triggered ability referring to "that spell" selects `TriggeringSpell`.
pub(crate) fn parse_mana_spent_self_subject(input: &str) -> OracleResult<'_, CastManaObjectScope> {
    alt((
        value(CastManaObjectScope::TriggeringSpell, tag("that spell")),
        value(CastManaObjectScope::TriggeringSpell, tag("that creature")),
        value(CastManaObjectScope::SelfObject, tag("this spell")),
        value(CastManaObjectScope::SelfObject, tag("this creature")),
        value(CastManaObjectScope::SelfObject, tag("this permanent")),
        // CR 400.7d: bare self-anaphora — the spell refers to itself as
        // "it"/"them"/"her"/"him"/"~" (Toph, Greatest Earthbender: "where X is
        // the amount of mana spent to cast her"). Same self-object axis
        // regardless of pronoun, so the it/them/him/her set is routed through
        // the single-authority `parse_object_recipient_pronoun` combinator
        // (composed with `~`) rather than redefined here.
        value(
            CastManaObjectScope::SelfObject,
            alt((tag("~"), super::primitives::parse_object_recipient_pronoun)),
        ),
    ))
    .parse(input)
}

/// CR 122.1 + CR 122.6: Parse post-"for each" counter-placement history,
/// e.g. "+1/+1 counter you've put on creatures under your control this turn".
pub fn parse_counter_added_this_turn_for_each(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, counters) = parse_typed_counter_match(input)?;
    let (rest, _) = alt((tag(" you've put on "), tag(" you put on "))).parse(rest)?;
    let (rest, target) = parse_counter_added_target(rest)?;
    let (rest, _) = tag(" this turn").parse(rest)?;
    Ok((
        rest,
        QuantityRef::CounterAddedThisTurn {
            actor: CountScope::Controller,
            counters,
            target,
        },
    ))
}

/// CR 122.1 + CR 603.4: Parse "you've put one or more +1/+1 counters on a
/// creature this turn" and the generic-counter sibling "you put a counter on a
/// permanent this turn" into the shared counter-history quantity.
pub fn parse_counter_added_this_turn_condition(input: &str) -> OracleResult<'_, QuantityRef> {
    alt((
        parse_counter_added_this_turn_condition_active,
        parse_counter_added_this_turn_condition_passive,
    ))
    .parse(input)
}

fn parse_counter_added_this_turn_condition_active(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, _) = alt((tag("you put "), tag("you've put "))).parse(input)?;
    let (rest, _) = alt((tag("one or more "), tag("a "))).parse(rest)?;
    let (rest, counters) =
        alt((parse_typed_counter_match, parse_generic_counter_match)).parse(rest)?;
    let (rest, _) = tag(" on ").parse(rest)?;
    let (rest, target) = parse_counter_added_target(rest)?;
    let (rest, _) = tag(" this turn").parse(rest)?;
    Ok((
        rest,
        QuantityRef::CounterAddedThisTurn {
            actor: CountScope::Controller,
            counters,
            target,
        },
    ))
}

fn parse_counter_added_this_turn_condition_passive(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, _) = parse_article(input)?;
    // CR 122.1: "a counter was put on ~ this turn" (Wakka, Devoted Guardian)
    // reads any counter kind, like the active form's generic arm.
    let (rest, counters) =
        alt((parse_typed_counter_match, parse_generic_counter_match)).parse(rest)?;
    let (rest, _) = tag(" was put on ").parse(rest)?;
    let (rest, target) = parse_counter_added_target(rest)?;
    let (rest, _) = tag(" this turn").parse(rest)?;
    Ok((
        rest,
        QuantityRef::CounterAddedThisTurn {
            actor: CountScope::All,
            counters,
            target,
        },
    ))
}

fn parse_typed_counter_match(input: &str) -> OracleResult<'_, CounterMatch> {
    let (rest, counter_type) = parse_counter_type_typed(input)?;
    let (rest, _) = parse_counter_word(rest)?;
    Ok((rest, CounterMatch::OfType(counter_type)))
}

fn parse_generic_counter_match(input: &str) -> OracleResult<'_, CounterMatch> {
    value(CounterMatch::Any, alt((tag("counters"), tag("counter")))).parse(input)
}

fn parse_counter_word(input: &str) -> OracleResult<'_, ()> {
    let (rest, _) = tag(" counter").parse(input)?;
    let (rest, _) = opt(tag("s")).parse(rest)?;
    Ok((rest, ()))
}

fn parse_counter_added_target(input: &str) -> OracleResult<'_, TargetFilter> {
    let (rest, _) = opt(alt((tag("a "), tag("an ")))).parse(input)?;
    alt((
        // CR 201.5: self-reference ("on ~" ← "on Beast") binds the counter-added
        // filter to the source object (Beast, Erudite Aerialist).
        value(TargetFilter::SelfRef, tag("~")),
        value(
            TargetFilter::Typed(TypedFilter::creature().controller(ControllerRef::You)),
            // number axis × controller-phrase axis (PATTERNS.md §8b) — "creatures"
            // before "creature" since alt() is short-circuit.
            (
                alt((tag("creatures"), tag("creature"))),
                alt((tag(" under your control"), tag(" you control"))),
            ),
        ),
        value(
            TargetFilter::Typed(TypedFilter::creature()),
            alt((tag("creatures"), tag("creature"))),
        ),
        value(
            TargetFilter::Typed(TypedFilter::permanent().controller(ControllerRef::You)),
            (
                alt((tag("permanents"), tag("permanent"))),
                alt((tag(" under your control"), tag(" you control"))),
            ),
        ),
        value(
            TargetFilter::Typed(TypedFilter::permanent()),
            alt((tag("permanents"), tag("permanent"))),
        ),
    ))
    .parse(rest)
}

/// CR 205.4a + CR 205.2a + CR 205.3: Parse "supertype, card type, and subtype
/// <object> has" (Embiggen) into a scoped typeline-component count.
fn parse_object_typeline_component_count_for_each(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, _) =
        tag::<_, _, OracleError<'_>>("supertype, card type, and subtype ").parse(input)?;
    let (rest, scope) = parse_object_typeline_scope(rest)?;
    let (rest, _) = tag(" has").parse(rest)?;
    Ok((rest, QuantityRef::ObjectTypelineComponentCount { scope }))
}

fn parse_object_typeline_scope(input: &str) -> OracleResult<'_, ObjectScope> {
    alt((
        parse_object_prepositional_scope,
        parse_object_possessive_scope,
    ))
    .parse(input)
}

/// CR 201.1 + CR 201.2: Parse
/// "word[s] in <object>'s name" into a scoped object-name word count. The
/// `"its"` form is recipient-relative so Aura/Equipment statics bind to the
/// enchanted/equipped object rather than the source permanent.
fn parse_object_name_word_count_for_each(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, _) = alt((tag("words"), tag("word"))).parse(input)?;
    let (rest, _) = tag(" in ").parse(rest)?;
    let (rest, scope) = parse_object_possessive_scope(rest)?;
    let (rest, _) = tag(" name").parse(rest)?;
    Ok((rest, QuantityRef::ObjectNameWordCount { scope }))
}

/// CR 123.6d + CR 123.6e: "<letter statistic> <name-sticker set>" —
/// "unique vowel[s] on that sticker", "o's in name stickers on ~".
fn parse_name_sticker_letter_count(input: &str) -> OracleResult<'_, QuantityRef> {
    map(
        (parse_sticker_letter_query, parse_name_sticker_set),
        |(letters, stickers)| QuantityRef::NameStickerLetterCount { stickers, letters },
    )
    .parse(input)
}

/// CR 123.6e "unique vowel[s]" / CR 123.6d "<letter>'s".
fn parse_sticker_letter_query(input: &str) -> OracleResult<'_, LetterQuery> {
    alt((
        value(
            LetterQuery::UniqueVowels,
            (tag("unique vowel"), opt(tag("s"))),
        ),
        map(
            terminated(satisfy(|c: char| c.is_ascii_lowercase()), tag("'s")),
            |letter| LetterQuery::Letter { letter },
        ),
    ))
    .parse(input)
}

/// CR 608.2c "on that sticker" / CR 123.6d "in name stickers on <object>".
fn parse_name_sticker_set(input: &str) -> OracleResult<'_, NameStickerSet> {
    alt((
        value(NameStickerSet::ThatSticker, tag(" on that sticker")),
        map(
            preceded(
                tag(" in name stickers on "),
                parse_object_prepositional_scope,
            ),
            |scope| NameStickerSet::OnObject { scope },
        ),
    ))
    .parse(input)
}

/// CR 107.4 + CR 202.1: Parse
/// "<color> mana symbol[s] in <object>'s mana cost" into a scoped per-object
/// mana-cost symbol count. The `"its"` form is recipient-relative so static
/// layer boosts bind to each affected object.
fn parse_mana_symbols_in_object_mana_cost_for_each(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, color) = super::primitives::parse_color(input)?;
    let (rest, _) = tag(" mana symbol").parse(rest)?;
    let (rest, _) = opt(tag("s")).parse(rest)?;
    let (rest, _) = tag(" in ").parse(rest)?;
    let (rest, scope) = parse_object_possessive_scope(rest)?;
    let (rest, _) = tag(" mana cost").parse(rest)?;
    Ok((
        rest,
        QuantityRef::ManaSymbolsInManaCost {
            scope,
            color: Some(color),
        },
    ))
}

/// CR 105.1 + CR 601.2f: "for each color[s] of <object>" — scoped object-color
/// count for cost reductions and similar per-color riders. Delegates object
/// binding to `parse_object_prepositional_scope` (target/enchanted/equipped/it-
/// targets anaphors).
fn parse_color_of_object_for_each(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, _) = alt((tag("color of "), tag("colors of "))).parse(input)?;
    let (rest, scope) = parse_object_prepositional_scope(rest)?;
    Ok((rest, QuantityRef::ObjectColorCount { scope }))
}

/// CR 105.1 + CR 105.2: Parse "for each [of] <object>'s colors" into a
/// scoped object-color count. The `"its"` form is recipient-relative: in
/// continuous effects it binds to the affected object; in targeted effects it
/// falls back to the selected object target.
fn parse_object_colors_for_each(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, _) = opt(tag("of ")).parse(input)?;
    parse_object_colors_ref_tail(rest)
}

fn parse_object_colors_ref_tail(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, scope) = parse_object_possessive_scope(input)?;
    let (rest, _) = tag(" color").parse(rest)?;
    let (rest, _) = opt(tag("s")).parse(rest)?;
    Ok((rest, QuantityRef::ObjectColorCount { scope }))
}

fn parse_number_of_object_name_words_tail(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, _) = alt((tag("words in "), tag("word in "))).parse(input)?;
    let (rest, scope) = parse_object_possessive_scope(rest)?;
    let (rest, _) = tag(" name").parse(rest)?;
    Ok((rest, QuantityRef::ObjectNameWordCount { scope }))
}

/// CR 105.2 + CR 608.2c: "the number of colors of <object>" / "the number of
/// colors <object> is" (Mana Cannons "that spell is", Jared Carthalion "it is").
/// Present tense only: Bound's "that creature was" names a sacrificed object,
/// which the color resolver does not read yet.
fn parse_number_of_object_colors_tail(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, scope) = alt((
        preceded(tag("colors of "), parse_object_prepositional_scope),
        delimited(tag("colors "), parse_object_prepositional_scope, tag(" is")),
    ))
    .parse(input)?;
    Ok((rest, QuantityRef::ObjectColorCount { scope }))
}

/// Parse controller-relative combat-class counts:
/// "for each attacking/blocking creature they/you control".
fn parse_for_each_combat_creature_controlled<'a>(
    input: &'a str,
    antecedents: &PlayerAntecedents,
) -> OracleResult<'a, QuantityRef> {
    let (rest, attachment_property) = opt(alt((
        value(FilterProp::EquippedBy, tag("equipped ")),
        value(FilterProp::EnchantedBy, tag("enchanted ")),
    )))
    .parse(input)?;
    let (rest, combat_property) = alt((
        value(
            FilterProp::Attacking {
                scope: Default::default(),
                defender: None,
            },
            tag("attacking "),
        ),
        value(FilterProp::Blocking, tag("blocking ")),
    ))
    .parse(rest)?;
    let (rest, tf) = parse_type_filter_word(rest)?;
    let (rest, controller) =
        preceded(tag(" "), |i| controller_you_or_they(i, antecedents)).parse(rest)?;
    let mut properties = Vec::new();
    if let Some(prop) = attachment_property {
        properties.push(prop);
    }
    properties.push(combat_property);

    Ok((
        rest,
        QuantityRef::ObjectCount {
            filter: TargetFilter::Typed(TypedFilter {
                type_filters: vec![tf],
                controller: Some(controller),
                properties,
            }),
        },
    ))
}

/// Parse source-excluding combat-class counts:
/// "for each attacking/blocking creature other than ~".
fn parse_for_each_combat_creature_other_than_source(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, combat_property) = alt((
        value(
            FilterProp::Attacking {
                scope: Default::default(),
                defender: None,
            },
            tag("attacking "),
        ),
        value(FilterProp::Blocking, tag("blocking ")),
    ))
    .parse(input)?;
    let (rest, _) = tag("creature").parse(rest)?;
    let (rest, _) = opt(tag("s")).parse(rest)?;
    let (rest, _) = tag(" other than ").parse(rest)?;
    let (rest, _) = alt((tag("~"), tag("this creature"))).parse(rest)?;

    Ok((
        rest,
        QuantityRef::ObjectCount {
            filter: TargetFilter::Typed(TypedFilter {
                type_filters: vec![TypeFilter::Creature],
                controller: None,
                properties: vec![combat_property, FilterProp::Another],
            }),
        },
    ))
}

/// CR 202.3 + CR 400.7: The type word between "that " and "card('s)"
/// (e.g. "that nonland card's mana value" — Lady Loki, Agent of Chaos) is purely
/// grammatical: the referent is already fixed to the exile-until hit and the
/// nonland constraint is enforced upstream by the producer
/// (`ExileFromTopUntil { until: NextMatches { nonland } }`). So the qualifier is
/// consumed and DISCARDED (`value((), ...)`), never folded into a `TargetFilter`.
///
/// The qualifier is REQUIRED by its callers — a bare, unqualified "that card" is
/// deliberately NOT bound to the `Target` scope (see the caller comments in
/// `parse_object_possessive_scope` / `parse_object_prepositional_scope`). The type
/// word is the grammatical marker that the anaphor names the type-constrained
/// produced object the engine threads into `ability.targets`; without it the
/// anaphor is ambiguous (O-Kagachi Made Manifest's "that card" is a card the
/// defending player CHOSE from a graveyard, not a threaded target).
///
/// The `non` prefix is an independent grammatical axis composed over the type word
/// via `opt(tag("non"))`, so every "non<type>" qualifier (`nonland`, `noncreature`,
/// `nonartifact`, `nonenchantment`, …) is covered by the same node set rather than
/// enumerated as separate literals. The card-type words (CR 300.1) are delegated to
/// the canonical `parse_core_type` building block so this stays in sync with the
/// supported `CoreType` vocabulary with no local drift; `permanent` is the one
/// non-core grammatical qualifier added alongside it. Coverage is exactly what
/// `parse_core_type` accepts — CR 300.1's `vanguard` is intentionally NOT covered
/// here because `CoreType` models no Vanguard variant (see `parse_core_type`), and
/// this PR does not add it. A trailing `tag(" ")` supplies the word boundary
/// `parse_core_type` intentionally omits.
fn parse_card_type_qualifier(input: &str) -> OracleResult<'_, ()> {
    terminated(
        value(
            (),
            (
                opt(tag("non")),
                alt((value((), tag("permanent")), value((), parse_core_type))),
            ),
        ),
        tag(" "),
    )
    .parse(input)
}

fn parse_object_possessive_scope(input: &str) -> OracleResult<'_, ObjectScope> {
    alt((
        value(ObjectScope::Recipient, tag("its")),
        value(ObjectScope::Recipient, tag("their")),
        value(ObjectScope::Recipient, tag("enchanted creature's")),
        value(ObjectScope::Recipient, tag("equipped creature's")),
        value(ObjectScope::Target, tag("target creature's")),
        value(ObjectScope::Target, tag("target permanent's")),
        value(ObjectScope::EventSource, tag("that spell's")),
        // CR 608.2k + CR 715.2e: "that Saga's mana value" (Narci, Fable Singer).
        // Same shape as the "that spell's" arm above and bound the same way: an
        // untargeted back-reference to the object the TRIGGER CONDITION named,
        // not a threaded target. The "that <core type>'s" arms below bind to
        // `Target` because their referent is a target this ability announced;
        // a Saga-chapter meta-trigger announces none, so `EventSource` — the
        // Saga carried by `GameEvent::SagaChapterAbilityResolved` — is the only
        // referent that exists.
        value(ObjectScope::EventSource, tag("that saga's")),
        // CR 202.3 + CR 608.2c: "that <type> card's" — the type-qualified anaphor
        // for the exile-until hit ("that nonland card's mana value", Lady Loki).
        // The type qualifier is REQUIRED, not optional: a bare "that card's" is
        // deliberately NOT bound here. O-Kagachi Made Manifest's "the mana value of
        // that card" names a card the DEFENDING PLAYER chose from a graveyard — not
        // a threaded target — so binding bare "that card" to `Target` would mint a
        // dishonest `Pump (+target's mana value)` for a referent the engine never
        // wired as a target. Requiring the qualifier keeps the anaphor tied to the
        // type-constrained producer the target-threading actually supports. Placed
        // AFTER the "that spell's" → EventSource arm so it cannot shadow it: for
        // "that spell's", `tag("that ")` matches, `parse_card_type_qualifier` fails
        // on "spell's" (not a card type), so `alt` falls through to the earlier
        // EventSource arm.
        value(
            ObjectScope::Target,
            (tag("that "), parse_card_type_qualifier, tag("card's")),
        ),
        value(ObjectScope::Target, tag("that creature's")),
        value(ObjectScope::Target, tag("that permanent's")),
        value(ObjectScope::Target, tag("that planeswalker's")),
        value(ObjectScope::Source, tag("~'s")),
        value(ObjectScope::Source, tag("this creature's")),
        value(ObjectScope::Source, tag("this permanent's")),
        value(ObjectScope::Source, tag("this spell's")),
        value(ObjectScope::Source, tag("this card's")),
    ))
    .parse(input)
}

/// CR 202.3 + CR 608.2c: the shared prepositional ("of <object>") object-scope
/// grammar — the "of"-form sibling of [`parse_object_possessive_scope`]. It is
/// property-agnostic: colors (`parse_color_of_object_for_each`), typeline
/// components (`parse_object_typeline_scope`) and mana value
/// (`parse_object_mana_value_ref`) all bind their object through this one table
/// so the anaphor coverage cannot drift per property. Callers that support a
/// `target ...` phrase run their own `parse_target` path first; the
/// `target creature` / `target permanent` arms here are the bare fallback.
fn parse_object_prepositional_scope(input: &str) -> OracleResult<'_, ObjectScope> {
    alt((
        value(ObjectScope::Recipient, tag("it")),
        value(ObjectScope::Recipient, tag("the enchanted creature")),
        value(ObjectScope::Recipient, tag("the equipped creature")),
        value(ObjectScope::Target, tag("target creature")),
        value(ObjectScope::Target, tag("target permanent")),
        value(ObjectScope::EventSource, tag("the triggering spell")),
        value(ObjectScope::EventSource, tag("that spell")),
        // CR 202.3 + CR 608.2c: prepositional "of that <type> card" — the "of"-form
        // sibling of the possessive "that <type> card's" arm. The type qualifier is
        // REQUIRED here too: bare "of that card" is left unbound so O-Kagachi Made
        // Manifest's defending-player-chosen graveyard card is not mis-bound to a
        // `Target` referent (see the possessive arm above). Placed AFTER "that
        // spell" so it cannot shadow the EventSource referent.
        value(
            ObjectScope::Target,
            (tag("that "), parse_card_type_qualifier, tag("card")),
        ),
        value(ObjectScope::Target, tag("that creature")),
        value(ObjectScope::Target, tag("that permanent")),
        value(ObjectScope::Target, tag("that planeswalker")),
        value(ObjectScope::Target, parse_it_targets_object_phrase),
        value(ObjectScope::Source, tag("~")),
        value(ObjectScope::Source, tag("this creature")),
        value(ObjectScope::Source, tag("this permanent")),
        value(ObjectScope::Source, tag("this spell")),
        value(ObjectScope::Source, tag("this card")),
    ))
    .parse(input)
}

/// CR 601.2c + CR 115.1: "the creature it targets" / "a permanent it
/// targets" — the object the ability itself targets, named from inside the
/// ability's own text.
fn parse_it_targets_object_phrase(input: &str) -> OracleResult<'_, ()> {
    value(
        (),
        (
            alt((tag("the "), tag("a "))),
            alt((tag("creature"), tag("permanent"))),
            tag(" it targets"),
        ),
    )
    .parse(input)
}

/// CR 702.143c-d: "foretold card you own in exile" counts cards carrying the
/// foretold designation in exile. The designation is distinct from the
/// Foretell keyword; a foretold card may be made foretold by an effect.
fn parse_foretold_cards_owned_in_exile(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, _) = tag("foretold ").parse(input)?;
    let (rest, _) = alt((tag("card"), tag("cards"))).parse(rest)?;
    let (rest, _) = tag(" you own in exile").parse(rest)?;
    Ok((
        rest,
        QuantityRef::ObjectCount {
            filter: TargetFilter::Typed(TypedFilter::card().properties(vec![
                FilterProp::Foretold,
                FilterProp::Owned {
                    controller: ControllerRef::You,
                },
                FilterProp::InZone {
                    zone: crate::types::zones::Zone::Exile,
                },
            ])),
        },
    ))
}

fn parse_for_each_commander_cast_count(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, _) = tag("time").parse(input)?;
    let (rest, _) = opt(tag("s")).parse(rest)?;
    let (rest, _) = tag(" ").parse(rest)?;
    let (rest, _) = alt((tag("you've"), tag("youve"))).parse(rest)?;
    // CR 903.8: "a commander" / "your commander" both count the controller's
    // command-zone casts; the resolver sums over every commander the player owns.
    let (rest, _) = tag(" cast ").parse(rest)?;
    let (rest, _) = alt((tag("your"), tag("a"))).parse(rest)?;
    let (rest, _) = tag(" commander from the command zone this game").parse(rest)?;
    Ok((rest, QuantityRef::CommanderCastFromCommandZoneCount))
}

/// CR 400.7 + CR 700.4: Parse a trailing "that died [under your control] this
/// turn" qualifier, returning the controller scope. "died" = battlefield→
/// graveyard (CR 700.4), applied as a constant zone pair at the construction site
/// exactly as `creatures_died_this_turn_ref` does. CR 109.5: "under your control"
/// scopes to the source's controller (`ControllerRef::You`); unqualified forms
/// return `None` (every player's deaths). Longer tags precede shorter so the
/// qualified suffix isn't shadowed by `alt`. Building block shared by the
/// aggregate this-turn-death quantity form.
pub(crate) fn parse_died_this_turn_suffix(input: &str) -> OracleResult<'_, Option<ControllerRef>> {
    alt((
        value(
            Some(ControllerRef::You),
            tag("that died under your control this turn"),
        ),
        value(
            Some(ControllerRef::You),
            tag("that died under your control"),
        ),
        value(None, tag("that died this turn")),
        value(None, tag("that died")),
    ))
    .parse(input)
}

/// CR 700.4: Shared tail for "creature(s) that died" / graveyard-from-battlefield
/// phrasing. Engine tracking is per-turn-only, so the trailing "this turn"
/// qualifier is semantically redundant when present.
///
/// Returns `(controller scope, nontoken-only)` where controller is
/// `Some(ControllerRef::You)` for forms qualified by "under your control" /
/// "your graveyard" (CR 109.5: "your" graveyard = the source's controller),
/// and `None` for unqualified forms that count every player's deaths. The
/// longer qualified tags MUST precede the bare "that died" /
/// "a graveyard" tags so the qualified suffix isn't shadowed by `alt`.
fn parse_creatures_died_this_turn_tail(
    input: &str,
) -> OracleResult<'_, (Option<ControllerRef>, bool)> {
    let (rest, nontoken) = opt(tag("nontoken ")).parse(input)?;
    let (rest, controller) = alt((
        value(
            Some(ControllerRef::You),
            tag("creatures that died under your control this turn"),
        ),
        value(
            Some(ControllerRef::You),
            tag("creatures that died under your control"),
        ),
        value(None, tag("creatures that died this turn")),
        value(None, tag("creatures that died")),
        value(
            Some(ControllerRef::You),
            tag("creature that died under your control this turn"),
        ),
        value(
            Some(ControllerRef::You),
            tag("creature that died under your control"),
        ),
        value(None, tag("creature that died this turn")),
        value(None, tag("creature that died")),
        // CR 700.4: "creature put into [a/your] graveyard from the battlefield"
        // is the long form of "died" — both reference the same battlefield→
        // graveyard transition tracked in `zone_changes_this_turn`. CR 109.5:
        // "your" graveyard scopes the count to the source's controller.
        value(
            Some(ControllerRef::You),
            tag("creatures put into your graveyard from the battlefield this turn"),
        ),
        value(
            Some(ControllerRef::You),
            tag("creatures put into your graveyard from the battlefield"),
        ),
        value(
            None,
            tag("creatures put into a graveyard from the battlefield this turn"),
        ),
        value(
            None,
            tag("creatures put into a graveyard from the battlefield"),
        ),
        value(
            Some(ControllerRef::You),
            tag("creature put into your graveyard from the battlefield this turn"),
        ),
        value(
            Some(ControllerRef::You),
            tag("creature put into your graveyard from the battlefield"),
        ),
        value(
            None,
            tag("creature put into a graveyard from the battlefield this turn"),
        ),
        value(
            None,
            tag("creature put into a graveyard from the battlefield"),
        ),
    ))
    .parse(rest)?;
    Ok((rest, (controller, nontoken.is_some())))
}

/// CR 700.4: Parse "creature(s) that died" → filtered zone-change count for
/// "for each creature that died this turn" iteration sources.
fn parse_for_each_creature_died_this_turn(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, (controller, nontoken)) = parse_creatures_died_this_turn_tail(input)?;
    Ok((rest, creatures_died_this_turn_ref(controller, nontoken)))
}

/// CR 700.4: Parse "the number of creature(s) that died this turn" → the same
/// `ZoneChangeCountThisTurn` quantity ref used by for-each iteration.
fn parse_number_of_creatures_died_this_turn(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, (controller, nontoken)) = parse_creatures_died_this_turn_tail(input)?;
    Ok((rest, creatures_died_this_turn_ref(controller, nontoken)))
}

/// CR 400.7 + CR 109.5: Count typed permanents exiled from the battlefield
/// this turn under a specified controller's control, using each zone-change
/// record's last-known characteristics.
fn parse_number_of_objects_exiled_under_controller_this_turn(
    input: &str,
) -> OracleResult<'_, QuantityRef> {
    let (filter, rest) = parse_type_phrase_folding(input);
    if !quantity_filter_has_meaningful_content(&filter) {
        return Err(oracle_err(input));
    }
    let (rest, _) = alt((
        tag(" that were exiled under "),
        tag(" that was exiled under "),
    ))
    .parse(rest)?;
    // CR 109.4 + CR 109.5: the possessor is a typed controller reference.
    // `parse_opponent_possessive` is the shared opponent-possessive combinator
    // (straight and curly apostrophes), also used by the "died under ... control"
    // condition grammar.
    let (rest, controller) = alt((
        value(ControllerRef::You, tag("your control")),
        value(
            ControllerRef::Opponent,
            preceded(
                (
                    opt(tag("your ")),
                    super::condition::parse_opponent_possessive,
                ),
                tag("control"),
            ),
        ),
    ))
    .parse(rest)?;
    let (rest, _) = tag(" this turn").parse(rest)?;
    // CR 109.4: shared controller injection (also adds the battlefield-presence
    // property, matching `from_zone` on the zone-change record), as used by the
    // sibling `parse_died_under_control_this_turn`.
    Ok((
        rest,
        QuantityRef::ZoneChangeCountThisTurn {
            from: Some(Zone::Battlefield),
            to: Some(Zone::Exile),
            filter: super::condition::inject_controller(filter, controller),
        },
    ))
}

/// CR 700.4 + CR 400.7 + CR 608.2h: objects put into a graveyard from the
/// battlefield, matched on last-known information; CR 111.7 + CR 704.5d: a
/// token reaches the graveyard before it ceases to exist, so tokens count.
///
/// Shared typed tail for "<type phrase> {was|were|that was|that were} put into
/// {a graveyard|graveyards} from the battlefield" (Anzrag's Rampage and
/// Structural Assault's quantity, Ichor Shade's condition). Returns the
/// departing object's filter; callers own the "this turn" suffix. The verb
/// cluster is found by the shared word-boundary scanner, and each verb tag
/// carries its trailing space, so a type word that begins with "were"/"was"
/// (Werewolf, Wasp) is never read as the verb. The owner-scoped "your
/// graveyard" / "an opponent's graveyard" forms are deliberately unmatched:
/// they live in the creature-specific tails.
pub(super) fn parse_put_into_graveyard_from_battlefield_population(
    input: &str,
) -> OracleResult<'_, TargetFilter> {
    let (type_text, _, rest) = scan_preceded(input, |i| {
        (
            opt(tag("that ")),
            alt((tag("were "), tag("was "))),
            tag("put into "),
        )
            .parse(i)
    })
    .ok_or_else(|| oracle_err(input))?;
    let (filter, leftover) = parse_type_phrase_folding(type_text.trim());
    if !leftover.trim().is_empty() || filter == TargetFilter::Any {
        return Err(oracle_err(input));
    }
    let (rest, _) = (
        alt((tag("graveyards"), tag("a graveyard"))),
        tag(" from the battlefield"),
    )
        .parse(rest)?;
    Ok((rest, filter))
}

/// CR 700.4 + CR 400.7 + CR 608.2h: "<type phrase> that were put into
/// graveyards from the battlefield this turn" (Anzrag's Rampage, Structural
/// Assault) counts every battlefield→graveyard move this turn of an object that
/// matched the type phrase as it last existed, whatever the cause and whoever
/// controlled or owned it. The "this turn" window is the card's own clause, so
/// it is required: a phrase without it is not a this-turn count.
fn parse_number_of_objects_put_into_graveyards_from_battlefield(
    input: &str,
) -> OracleResult<'_, QuantityRef> {
    let (rest, filter) = parse_put_into_graveyard_from_battlefield_population(input)?;
    let (rest, _) = tag(" this turn").parse(rest)?;
    Ok((
        rest,
        QuantityRef::ZoneChangeCountThisTurn {
            from: Some(Zone::Battlefield),
            to: Some(Zone::Graveyard),
            filter,
        },
    ))
}

/// CR 701.21a: Parse "[type] you['ve] sacrificed this turn" -> `TargetFilter`.
/// Shared inner combinator for both `parse_number_of_sacrificed_this_turn` and
/// `parse_for_each_sacrificed_this_turn`.
fn parse_sacrificed_this_turn_filter(input: &str) -> OracleResult<'_, TargetFilter> {
    // CR 701.21a: sacrifice moves the permanent directly to its owner's graveyard
    // (not destroyed — bypasses indestructible and regeneration).
    let (filter, rest) = parse_type_phrase_folding(input);
    if !quantity_filter_has_meaningful_content(&filter) {
        return Err(nom::Err::Error(nom::error::Error::new(
            input,
            nom::error::ErrorKind::Fail,
        )));
    }

    let (rest, _) = (tag(" you"), opt(tag("'ve")), tag(" sacrificed this turn")).parse(rest)?;
    Ok((rest, filter))
}

/// CR 701.21a: "the number of [type] you['ve] sacrificed this turn" →
/// `QuantityRef::SacrificedThisTurn`. Wired into the nested inner alt of
/// `parse_number_of_inner` alongside `parse_entered_this_turn_ref` and
/// `parse_number_of_creatures_died_this_turn`.
///
/// Structurally identical to `parse_for_each_sacrificed_this_turn` by convention
/// (mirrors the `parse_number_of_/parse_for_each_creature_died_this_turn` pair).
/// If opponent/any-player sacrifice forms are ever added, diverge the logic here.
fn parse_number_of_sacrificed_this_turn(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, filter) = parse_sacrificed_this_turn_filter(input)?;
    Ok((
        rest,
        QuantityRef::SacrificedThisTurn {
            player: PlayerScope::Controller,
            filter,
        },
    ))
}

fn parse_number_of_descended_this_turn(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, _) = tag("times you descended this turn").parse(input)?;
    Ok((
        rest,
        QuantityRef::ZoneChangeCountThisTurn {
            from: None,
            to: Some(Zone::Graveyard),
            filter: TargetFilter::Typed(TypedFilter::permanent().properties(vec![
                FilterProp::NonToken,
                FilterProp::Owned {
                    controller: ControllerRef::You,
                },
            ])),
        },
    ))
}

/// CR 404.1 + CR 111.7 + CR 400.7: the "[type] cards [that were/was] put into "
/// head shared by every "put into a graveyard this turn" count. Returns the type
/// filter folded from the optional leading type phrase ("creature cards" / bare
/// "cards"); any unrecognised leftover in that phrase declines the whole head so
/// no word is silently dropped.
///
/// Consume up to the fixed "put into " tail so a typed prefix is optional
/// without enumerating every type x possessive permutation. The optional
/// "that were" / "that was" relative clause is an independent axis, expressed as
/// sibling terminators (each arm matches only its own literal phrase).
fn parse_cards_put_into_head(input: &str) -> OracleResult<'_, TargetFilter> {
    let (rest, type_text) = alt((
        terminated(take_until("cards put into "), tag("cards put into ")),
        terminated(
            take_until("cards that were put into "),
            tag("cards that were put into "),
        ),
        terminated(take_until("card put into "), tag("card put into ")),
        terminated(
            take_until("card that was put into "),
            tag("card that was put into "),
        ),
    ))
    .parse(input)?;
    let (filter, leftover) = parse_type_phrase_folding(type_text.trim());
    if !leftover.trim().is_empty() {
        return Err(nom::Err::Error(nom::error::Error::new(
            leftover,
            nom::error::ErrorKind::Fail,
        )));
    }
    Ok((rest, filter))
}

/// CR 404.1 + CR 111.7 + CR 303.4b (issue #5947): "cards [that were] put into
/// [possessive] graveyard from anywhere this turn" — the Fraying Sanity where-X
/// class.
///
/// A card is put into *its owner's* graveyard (CR 404.1), so the possessive
/// scopes by ownership (`FilterProp::Owned`), not control. "From anywhere"
/// means `from: None` (any origin zone). Bare "cards" carries no type, so the
/// filter starts as `Any` narrowed by Owned + NonToken — tokens cease to exist
/// instead of being put into a graveyard (CR 111.7), matching Ravenous Trap's
/// condition population (`oracle_nom::condition`).
///
/// Possessive axis (compose, don't enumerate):
///   - `"your "` -> `ControllerRef::You`
///   - `"their "` / `"his or her "` / `"enchanted player's "` ->
///     `ControllerRef::EnchantedPlayer` (curse anaphor: "enchanted player mills
///     X ... cards put into their graveyard")
///
/// Origin-zone lists ("from your hand or library") are owned by
/// `parse_cards_put_into_your_graveyard_from_zones`, not by this function.
fn parse_number_of_cards_put_into_graveyard_from_anywhere_this_turn(
    input: &str,
) -> OracleResult<'_, QuantityRef> {
    let (rest, filter) = parse_cards_put_into_head(input)?;
    // Possessive owner of the graveyard.
    let (rest, owner) = alt((
        value(ControllerRef::You, tag("your ")),
        value(ControllerRef::EnchantedPlayer, tag("their ")),
        value(ControllerRef::EnchantedPlayer, tag("his or her ")),
        value(ControllerRef::EnchantedPlayer, tag("enchanted player's ")),
    ))
    .parse(rest)?;
    let (rest, _) = tag("graveyard from anywhere this turn").parse(rest)?;
    Ok((
        rest,
        QuantityRef::ZoneChangeCountThisTurn {
            from: None,
            to: Some(Zone::Graveyard),
            filter: super::condition::add_owned_with_props(filter, owner, &[FilterProp::NonToken]),
        },
    ))
}

/// CR 107.3c + CR 701.9a (discard = hand to graveyard) + CR 701.17a (mill =
/// library to graveyard) + CR 404.1 + CR 111.7 + CR 400.7: "[type] cards [that
/// were] put into your graveyard from your <zone>[ or <zone>] this turn" ->
/// one `ZoneChangeCountThisTurn` per origin zone (hand / library only).
///
/// Each zone-change record has exactly one `from_zone`, so the per-zone counts
/// are disjoint and their sum is exact; a duplicated origin ("your hand or
/// your hand") declines so it cannot double count. Origins other than your hand
/// or library, other possessives, "and" joiners, and any missing/extra
/// "this turn" decline the whole phrase. The owner is always "your" here: the
/// "target player's graveyard from their ..." sibling lives in
/// `parse_cards_put_into_target_player_graveyard_from_zones`.
pub(crate) fn parse_cards_put_into_your_graveyard_from_zones(
    input: &str,
) -> OracleResult<'_, Vec<QuantityRef>> {
    let (rest, filter) = parse_cards_put_into_head(input)?;
    let (rest, _) = tag("your graveyard from ").parse(rest)?;
    let (rest, zones) = parse_put_into_graveyard_origin_zones_for_owner(rest, ControllerRef::You)?;
    let (rest, _) = tag(" this turn").parse(rest)?;
    let filter =
        super::condition::add_owned_with_props(filter, ControllerRef::You, &[FilterProp::NonToken]);
    Ok((
        rest,
        zones
            .into_iter()
            .map(|zone| QuantityRef::ZoneChangeCountThisTurn {
                from: Some(zone),
                to: Some(Zone::Graveyard),
                filter: filter.clone(),
            })
            .collect(),
    ))
}

/// CR 107.3c (X defined by the spell's text is evaluated at resolution) +
/// CR 701.17a (mill = library to graveyard) + CR 400.7 (per-turn zone-change
/// records) + CR 404.1 (the "their" possessive is anaphoric to the announced
/// target player's cards; a player's graveyard holds their cards) +
/// CR 115.1a ("target player's" announces the spell's target): "[type] cards
/// [that were] put into target player's graveyard from their <zone>[ or
/// <zone>] this turn" (Cruel Calculations) -> one `ZoneChangeCountThisTurn`
/// per origin zone (hand / library only), owned by the targeted player.
///
/// Mirrors `parse_cards_put_into_your_graveyard_from_zones`: the "their"
/// possessive binds to `ControllerRef::TargetPlayer` (the announced target,
/// read at resolution from the first `TargetRef::Player`), never to the
/// `EnchantedPlayer` curse anaphor of the "from anywhere" form. Each
/// zone-change record has exactly one `from_zone`, so the per-zone counts are
/// disjoint and their sum is exact; a duplicated origin declines so it cannot
/// double count. Mixed possessives ("their hand or your library"), "his or
/// her", "and" joiners, non-hand/library origins, a bare "their graveyard"
/// without the "target player's" head, and any missing/extra "this turn"
/// decline the whole phrase.
pub(crate) fn parse_cards_put_into_target_player_graveyard_from_zones(
    input: &str,
) -> OracleResult<'_, Vec<QuantityRef>> {
    let (rest, filter) = parse_cards_put_into_head(input)?;
    let (rest, _) = tag("target player's graveyard from ").parse(rest)?;
    let (rest, zones) =
        parse_put_into_graveyard_origin_zones_for_owner(rest, ControllerRef::TargetPlayer)?;
    let (rest, _) = tag(" this turn").parse(rest)?;
    let filter = super::condition::add_owned_with_props(
        filter,
        ControllerRef::TargetPlayer,
        &[FilterProp::NonToken],
    );
    Ok((
        rest,
        zones
            .into_iter()
            .map(|zone| QuantityRef::ZoneChangeCountThisTurn {
                from: Some(zone),
                to: Some(Zone::Graveyard),
                filter: filter.clone(),
            })
            .collect(),
    ))
}

/// CR 701.9a (discard = hand to graveyard) + CR 701.17a (mill = library to
/// graveyard): origin list for "put into [possessive] graveyard from ...",
/// parameterized by owner so the your-form ("your hand", "your library") and
/// the target-player form ("their hand", "their library") share one grammar.
/// The first possessive is required and owner-bound ("your " for You, "their "
/// for TargetPlayer); the second is optional ("your hand or library" / "their
/// hand or library"). Distinct zones only.
fn parse_put_into_graveyard_origin_zones_for_owner(
    input: &str,
    owner: ControllerRef,
) -> OracleResult<'_, Vec<Zone>> {
    fn origin_zone(input: &str) -> OracleResult<'_, Zone> {
        alt((
            value(Zone::Hand, tag("hand")),
            value(Zone::Library, tag("library")),
        ))
        .parse(input)
    }
    let possessive = match owner {
        ControllerRef::You => "your ",
        ControllerRef::TargetPlayer => "their ",
        ControllerRef::Opponent
        | ControllerRef::ScopedPlayer
        | ControllerRef::TargetOpponent
        | ControllerRef::ParentTargetController
        | ControllerRef::EventTargetController
        | ControllerRef::ParentTargetOwner
        | ControllerRef::DefendingPlayer { .. }
        | ControllerRef::ChosenPlayer { .. }
        | ControllerRef::SourceChosenPlayer
        | ControllerRef::TriggeringPlayer
        | ControllerRef::EnchantedPlayer
        | ControllerRef::ActivePlayer
        | ControllerRef::SpecificPlayer { .. }
        | ControllerRef::DeclaredPlayer { .. } => return Err(oracle_err(input)),
    };
    verify(
        map(
            pair(
                preceded(tag(possessive), origin_zone),
                many0(preceded(
                    alt((tag(", or "), tag(" or "))),
                    preceded(opt(tag(possessive)), origin_zone),
                )),
            ),
            |(first, mut more)| {
                more.insert(0, first);
                more
            },
        ),
        |zones: &Vec<Zone>| {
            zones
                .iter()
                .enumerate()
                .all(|(i, z)| !zones[..i].contains(z))
        },
    )
    .parse(input)
}

/// CR 700.2 + CR 700.2a + CR 700.2d + CR 601.2b: "[the number of] times you chose
/// a mode for that spell" — the count of modes chosen for the triggering modal
/// spell (Riku of Many Paths). Resolves to `EventContextSourceModesChosen`, which
/// reads `GameObject::chosen_modes.len()` off the `current_trigger_event` spell
/// object (CR 700.2d counts a repeated mode "that many times in sequence"). The
/// axes are factored: the fixed "times you chose a mode" phrase plus an optional
/// " for that spell" tail that tolerates the bare form without changing the
/// (triggering-spell) referent.
fn parse_number_of_times_you_chose_a_mode(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, _) = tag("times you chose a mode").parse(input)?;
    let (rest, _) = opt(tag(" for that spell")).parse(rest)?;
    Ok((rest, QuantityRef::EventContextSourceModesChosen))
}

/// CR 701.21a: "[type] you['ve] sacrificed this turn" in a "for each" context →
/// `QuantityRef::SacrificedThisTurn`. Separate named fn per the
/// `parse_number_of_/parse_for_each_creature_died_this_turn` convention.
///
/// Structurally identical to `parse_number_of_sacrificed_this_turn` by convention.
/// If opponent/any-player sacrifice forms are ever added, diverge the logic here.
fn parse_for_each_sacrificed_this_turn(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, filter) = parse_sacrificed_this_turn_filter(input)?;
    Ok((
        rest,
        QuantityRef::SacrificedThisTurn {
            player: PlayerScope::Controller,
            filter,
        },
    ))
}

/// CR 400.7 + CR 603.10a: Parse "creature that left the battlefield under your
/// control [this turn]" -> filtered zone-change count where the destination is
/// unconstrained ("left the battlefield" = battlefield -> *any* zone, unlike
/// "died" which is battlefield -> graveyard). CR 603.10a classes
/// leaves-the-battlefield as a look-back zone-change event, so the count is
/// taken over `zone_changes_this_turn` records using each object's last-known
/// characteristics.
///
/// "under your control" scopes the count to creatures controlled by the
/// source's controller at the time they left (`ControllerRef::You`). The
/// trailing "this turn" qualifier is engine-redundant (tracking is per-turn)
/// and is stripped upstream by `strip_trailing_duration`, mirroring
/// `parse_for_each_creature_died_this_turn`.
fn parse_for_each_creature_left_battlefield_this_turn(
    input: &str,
) -> OracleResult<'_, QuantityRef> {
    let (rest, _) = alt((
        tag("creature that left the battlefield under your control this turn"),
        tag("creature that left the battlefield under your control"),
    ))
    .parse(input)?;
    Ok((
        rest,
        QuantityRef::ZoneChangeCountThisTurn {
            from: Some(Zone::Battlefield),
            to: None,
            filter: TargetFilter::Typed(TypedFilter::creature().controller(ControllerRef::You)),
        },
    ))
}

fn parse_for_each_subtype_died_this_turn(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, subtype_text) = take_until(" that died").parse(input)?;
    let (rest, _) = alt((tag(" that died this turn"), tag(" that died"))).parse(rest)?;
    let Some((subtype, consumed)) = parse_subtype(subtype_text) else {
        return Err(nom::Err::Error(nom::error::Error::new(
            input,
            nom::error::ErrorKind::Fail,
        )));
    };
    if consumed != subtype_text.len() {
        return Err(nom::Err::Error(nom::error::Error::new(
            input,
            nom::error::ErrorKind::Fail,
        )));
    }
    Ok((
        rest,
        QuantityRef::ZoneChangeCountThisTurn {
            from: Some(Zone::Battlefield),
            to: Some(Zone::Graveyard),
            filter: TargetFilter::Typed(TypedFilter::creature().subtype(subtype)),
        },
    ))
}

/// CR 700.4: "died" = put into a graveyard from the battlefield, so the count
/// is taken over `zone_changes_this_turn` records from battlefield to graveyard.
/// CR 109.5: when the phrasing is qualified by "under your control" / "your
/// graveyard", `controller` is `Some(ControllerRef::You)` and the count is
/// scoped to creatures controlled by the source's controller when they died;
/// otherwise it is `None` and every player's deaths are counted.
fn creatures_died_this_turn_ref(controller: Option<ControllerRef>, nontoken: bool) -> QuantityRef {
    let mut tf = TypedFilter::creature();
    if let Some(c) = controller {
        tf = tf.controller(c);
    }
    if nontoken {
        tf = tf.properties(vec![FilterProp::NonToken]);
    }
    QuantityRef::ZoneChangeCountThisTurn {
        from: Some(Zone::Battlefield),
        to: Some(Zone::Graveyard),
        filter: TargetFilter::Typed(tf),
    }
}

/// CR 301.5 + CR 303.4: the type-list head of an attachment noun phrase —
/// `"<type> [and <type>]*"`. Lifted VERBATIM out of
/// `parse_for_each_attached_to_source` so the threshold-condition grammar
/// (`oracle_nom::condition::parse_attached_to_referent_count_ge`) parses the
/// SAME type list instead of re-deriving one.
///
/// Returns the RAW list. The single-vs-`AnyOf` collapse is a filter
/// REPRESENTATION decision, not part of this grammar, and lives in
/// [`attachment_object_count`]. Keeping them apart is what stops this function
/// from sometimes returning a parsed list and sometimes a wrapper.
pub(crate) fn parse_attachment_type_list(input: &str) -> OracleResult<'_, Vec<TypeFilter>> {
    let (mut rest, first) = parse_type_filter_word(input)?;
    let mut types = vec![first];
    while let Ok((after_and, _)) = tag::<_, _, OracleError<'_>>(" and ").parse(rest) {
        let (after_type, next) = parse_type_filter_word(after_and)?;
        types.push(next);
        rest = after_type;
    }
    Ok((rest, types))
}

/// CR 301.5 + CR 303.4 + CR 613.4c + CR 613.1f: SINGLE AUTHORITY for the
/// `" attached to <referent>"` tail and its referent -> [`FilterProp`] map.
/// Relocated here out of `parse_for_each_attached_to_source` so the
/// noun-phrase form and the threshold-condition form share one map rather than
/// two that can drift.
///
/// Two layers are named because this combinator's CONSUMERS land in two of
/// them: layer 7c (CR 613.4c) for the `"for each ... attached to <referent>"` /
/// `"the number of ... attached to <referent>"` power/toughness boosts that
/// have always used it, and layer 6 (CR 613.1f) for
/// `condition::parse_attached_to_referent_count_ge`, whose consumers are
/// keyword GRANTS gated on an attachment threshold (Brass Knuckles; Balan,
/// Wandering Knight). This function itself applies no effect in any layer — it
/// only names WHICH OBJECT the count is taken against; the two citations record
/// where its callers' effects land, not where it acts.
///
/// CR 301.5 + CR 303.4: Three referents share the `"<type> [and <type>]*
/// attached to <referent>"` shape. The static parser already normalizes the
/// source's printed name to `~`, so a literal `~` referent means "attached to
/// the static's source object" (Kellan, the Fae-Blooded — `AttachedToSource`).
/// The pronoun/noun phrase `it` / `that creature` is anaphoric on the affected
/// subject of the surrounding effect — for "Enchanted creature gets +N/+M for
/// each Aura and Equipment attached to it", "it" refers to the enchanted
/// creature, the per-recipient host of the layer-evaluated boost
/// (`AttachedToRecipient`). Baki's Curse uses the same recipient-relative
/// grammar for damage: "each creature for each Aura attached to that
/// creature." These literals are single-token leaves of the same combinator,
/// so we dispatch with `alt` and select the matching `FilterProp` from a typed
/// pair.
pub(crate) fn parse_attachment_referent_prop(input: &str) -> OracleResult<'_, FilterProp> {
    alt((
        value(
            FilterProp::AttachedTo {
                to: AttachmentReferent::Source,
            },
            tag(" attached to ~"),
        ),
        // CR 301.5a + CR 303.4: source-anaphoric gendered pronoun denotes the
        // ability source (same id as `~`) — Winter Soldier, Captain America
        // (MSH templates). Maps to AttachedToSource, identical to the `~` arm.
        // Distinct from the recipient pronoun "it"/"that creature" arm below.
        // Only the unambiguously source-anaphoric "him"/"her" are accepted; the
        // singular-they "them" is excluded because it is recipient-anaphoric for
        // player-enchanting Auras (Curse of Thirst: "Curses attached to them" =
        // the enchanted player, not the Aura source), which would bind the wrong
        // object set.
        value(
            FilterProp::AttachedTo {
                to: AttachmentReferent::Source,
            },
            alt((tag(" attached to him"), tag(" attached to her"))),
        ),
        value(
            FilterProp::AttachedTo {
                to: AttachmentReferent::Recipient,
            },
            alt((tag(" attached to it"), tag(" attached to that creature"))),
        ),
        // CR 303.4 + CR 301.5: player-referent pronoun/noun phrase — the
        // singular-they "them" and the demonstrative "that player" both
        // anaphor the ENCHANTED PLAYER already established by the surrounding
        // trigger ("at the beginning of enchanted player's upkeep, ... equal
        // to the number of Curses attached to them/that player"). The Curse
        // itself is the counting ability's source and is attached to that
        // same player, so `ControllerRef::EnchantedPlayer` resolved against
        // the source is the correct referent (Curse of Thirst, Curse of
        // Surveillance).
        value(
            FilterProp::AttachedTo {
                to: AttachmentReferent::Player {
                    player: ControllerRef::EnchantedPlayer,
                },
            },
            alt((tag(" attached to them"), tag(" attached to that player"))),
        ),
        // CR 303.4b + CR 303.4m: the LITERAL "enchanted player" noun phrase is
        // the same referent as the anaphoric "them"/"that player" arms above —
        // the player this source Aura is attached to. Kept as one shared tail
        // combinator ([`parse_enchanted_player_attachment_tail`]) because the
        // type-phrase suffix cascade also calls it, with its own leading-space
        // handling, so the phrase string has exactly one home.
        preceded(tag(" "), parse_enchanted_player_attachment_tail),
    ))
    .parse(input)
}

/// CR 303.4b + CR 303.4m: source-relative attachment tail with the LITERAL
/// player referent — `"attached to enchanted player"` (Curse of Misfortunes'
/// "a Curse attached to enchanted player" reference population).
///
/// Two entry points, one phrase: [`parse_attachment_referent_prop`] consumes
/// the `" attached to <referent>"` tail (leading space included) for the
/// quantity/condition count sites, while the type-phrase suffix cascade
/// (`oracle_target::parse_type_phrase_folding_with_ctx`) calls this trimmed
/// form directly as a postnominal noun-phrase modifier. `enchanted player` is
/// SELF-referential (CR 303.4b/303.4m): the referent is the player the ability's
/// source is attached to, resolved live through `ControllerRef::EnchantedPlayer`,
/// so it is safe in a filter — unlike the OBJECT referents (`it`,
/// `that creature`), which need per-clause recipient/declared-slot binding.
pub(crate) fn parse_enchanted_player_attachment_tail(input: &str) -> OracleResult<'_, FilterProp> {
    value(
        FilterProp::AttachedTo {
            to: AttachmentReferent::Player {
                player: ControllerRef::EnchantedPlayer,
            },
        },
        tag("attached to enchanted player"),
    )
    .parse(input)
}

/// Builds the attachment count from a parsed type list and a referent property.
/// SINGLE CONSTRUCTOR shared by [`parse_for_each_attached_to_source`] and
/// `condition::parse_attached_to_referent_count_ge`.
///
/// GUARANTEE: the two surface phrasings CANNOT produce divergent `TypedFilter`s
/// — the single-type vs [`TypeFilter::AnyOf`] collapse, `controller: None`, and
/// the one-element `properties` vec are decided here once, enforced by
/// construction rather than by convention. No CR annotation: this is a
/// representation constructor, not a rule implementation. The rule-bearing
/// sites are [`parse_attachment_referent_prop`] (which object the count is
/// taken against) and `game::quantity`'s `QuantityRef::ObjectCount` arm (which
/// zone, and the count itself).
pub(crate) fn attachment_object_count(types: Vec<TypeFilter>, prop: FilterProp) -> QuantityRef {
    let type_filters = if types.len() == 1 {
        types
    } else {
        vec![TypeFilter::AnyOf(types)]
    };
    QuantityRef::ObjectCount {
        filter: TargetFilter::Typed(TypedFilter {
            type_filters,
            controller: None,
            properties: vec![prop],
        }),
    }
}

/// CR 301.5 + CR 303.4: Parse "<type> [and <type>]* attached to <referent>" —
/// counts objects whose `attached_to` field references the referent. Used by
/// "for each Aura and Equipment attached to ~" (Kellan, the Fae-Blooded) and
/// any analogous boost that scales with attachments on the source. Also
/// handles the PLAYER-referent pronouns "them"/"that player" (Curse of
/// Thirst, Curse of Surveillance), reached both from the "for each" prefix
/// and — via the same function — from the "the number of" prefix in
/// `parse_number_of_inner`, so the two surface phrasings of an identical
/// count share one authority instead of drifting apart.
///
/// Composed from [`parse_attachment_type_list`] +
/// [`parse_attachment_referent_prop`] + [`attachment_object_count`]. Those three
/// are `pub(crate)` because the count-threshold STATIC CONDITION form —
/// "two or more Equipment are attached to it" — must interleave a required
/// copula between the type list and the referent tail, which a single combined
/// combinator could not express. Splitting them keeps ONE referent -> filter
/// map for both surface forms; this function's accepted language is unchanged.
fn parse_for_each_attached_to_source(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, types) = parse_attachment_type_list(input)?;
    let (rest, prop) = parse_attachment_referent_prop(rest)?;
    Ok((rest, attachment_object_count(types, prop)))
}

fn parse_for_each_attacking_controller_type(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, tf) = parse_type_filter_word(input)?;
    let (rest, _) = tag(" attacking you").parse(rest)?;
    Ok((
        rest,
        QuantityRef::ObjectCount {
            filter: TargetFilter::Typed(TypedFilter {
                type_filters: vec![tf],
                controller: None,
                properties: vec![FilterProp::Attacking {
                    scope: Default::default(),
                    defender: Some(ControllerRef::You),
                }],
            }),
        },
    ))
}

fn parse_for_each_blocking_type(
    input: &str,
    subject: BlockItSubject,
) -> OracleResult<'_, QuantityRef> {
    let (rest, tf) = parse_type_filter_word(input)?;
    let (rest, word) = parse_blocking_referent_word(rest)?;
    let prop = blocking_subject_prop(match word {
        // Source-explicit surfaces bind the source whatever the context says.
        BlockingReferentWord::SourceName => BlockItSubject::Source,
        BlockingReferentWord::It => subject,
    });
    Ok((
        rest,
        QuantityRef::ObjectCount {
            filter: TargetFilter::Typed(TypedFilter {
                type_filters: vec![tf],
                controller: None,
                properties: vec![prop],
            }),
        },
    ))
}

/// CR 509.1g: the property "blocking <subject>" gives a candidate, shared by the
/// "for each creature blocking it" quantity and the type-phrase suffix.
pub(crate) fn blocking_subject_prop(subject: BlockItSubject) -> FilterProp {
    match subject {
        BlockItSubject::Source => FilterProp::BlockingSource,
        // CR 608.2k + CR 509.1g: "it" names the trigger event's subject: the
        // candidates blocking THAT object, not the source.
        BlockItSubject::EventSubject => FilterProp::CombatRelation {
            relation: CombatRelation::BlockPairing {
                direction: BlockPairDirection::CandidateIsBlocker,
                scope: None,
            },
            subject: CombatRelationSubject::EventParentTarget,
        },
    }
}

/// Which surface form named the referent of " blocking <it|~|this creature>".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BlockingReferentWord {
    /// Bare "it" — bound by context (`ParseContext::blocking_it_subject`).
    It,
    /// "~" / "this creature" — source-explicit, always the source.
    SourceName,
}

/// CR 509.1g: word-level parse of the " blocking <it|~|this creature>"
/// referent. The single authority for the TEXT, shared by the "for each
/// creature blocking it" quantity (which binds "it" by context) and the
/// "<count> creature(s) is/are blocking it" condition (which binds the source).
pub(crate) fn parse_blocking_referent_word(input: &str) -> OracleResult<'_, BlockingReferentWord> {
    alt((
        value(BlockingReferentWord::It, tag(" blocking it")),
        value(
            BlockingReferentWord::SourceName,
            alt((tag(" blocking ~"), tag(" blocking this creature"))),
        ),
    ))
    .parse(input)
}

/// CR 509.1g: the " blocking <source>" referent for the combat-state
/// condition ("<count> creature(s) is/are blocking it" — Rampaging Cyclops).
/// Source-bound unconditionally; the quantity path binds "it" by context
/// through [`parse_blocking_referent_word`] instead. "it" binds the source
/// here; a host-relative "it" (an Aura's enchanted creature) is not modeled.
pub(crate) fn parse_blocking_source_referent(input: &str) -> OracleResult<'_, FilterProp> {
    value(FilterProp::BlockingSource, parse_blocking_referent_word).parse(input)
}

fn parse_for_each_recipient_shared_quality(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, has_other) =
        opt(alt((value((), tag("other ")), value((), tag("another "))))).parse(input)?;
    let (rest, type_filter) = parse_type_filter_word(rest)?;
    let (rest, _) = tag(" on the battlefield ").parse(rest)?;
    let (rest, shared_quality) = parse_shared_quality_clause(rest, &ParseContext::default())?;

    let mut properties = Vec::new();
    if has_other.is_some() {
        properties.push(FilterProp::Another);
    }
    properties.push(shared_quality);

    Ok((
        rest,
        QuantityRef::ObjectCount {
            filter: TargetFilter::Typed(TypedFilter {
                type_filters: vec![type_filter],
                controller: None,
                properties,
            }),
        },
    ))
}

fn parse_for_each_battlefield_type(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, tf) = parse_type_filter_word(input)?;
    let (rest, _) = tag(" on the battlefield").parse(rest)?;
    Ok((
        rest,
        QuantityRef::ObjectCount {
            filter: TargetFilter::Typed(TypedFilter {
                type_filters: vec![tf],
                controller: None,
                properties: Vec::new(),
            }),
        },
    ))
}

/// CR 604.1 + CR 611.3a + CR 613.4c: Parse "[other] <type> on the
/// battlefield with <keyword>" in a "for each" clause -> a battlefield-wide
/// (any-controller) population count of permanents of the given type that
/// have the named keyword, with an optional "other"/"another" exclusion of
/// the source object. This is a static ability (CR 604.1) whose continuous
/// effect isn't locked in — it applies at any given moment to whatever the
/// count currently is (CR 611.3a) — as a layer 7c power/toughness
/// modification (CR 613.4c), not a characteristic-defining ability.
///
/// "for each" sibling of `parse_number_of_type_on_battlefield_with_keyword`
/// (the "the number of" CR 604.3 CDA form of the same "on the battlefield
/// with <keyword>" grammar) and of `parse_for_each_battlefield_type` (the
/// keyword-less bare form, which this arm must precede — its shorter
/// `tag(" on the battlefield")` would otherwise match first and strand
/// " with <keyword>" as an unconsumed remainder).
/// Backs dynamic P/T anthems such as Radiant, Archangel and Pride of the
/// Clouds ("~ gets +1/+1 for each other creature on the battlefield with
/// flying"). Generalized over every evergreen keyword via `parse_keyword_name`
/// + `FilterProp::WithKeyword`, so it covers the whole class, not one card.
fn parse_for_each_battlefield_type_with_keyword(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, has_other) =
        opt(alt((value((), tag("other ")), value((), tag("another "))))).parse(input)?;
    let (rest, tf) = parse_type_filter_word(rest)?;
    let (rest, _) = tag(" on the battlefield with ").parse(rest)?;
    let (rest, keyword_name) = parse_keyword_name(rest)?;
    let keyword: Keyword = keyword_name.parse().unwrap();

    let mut properties = Vec::new();
    if has_other.is_some() {
        properties.push(FilterProp::Another);
    }
    properties.push(FilterProp::WithKeyword { value: keyword });

    Ok((
        rest,
        QuantityRef::ObjectCount {
            filter: TargetFilter::Typed(TypedFilter {
                type_filters: vec![tf],
                controller: None,
                properties,
            }),
        },
    ))
}

/// CR 122.1 + CR 109.4: Parse "[other] <type> you [already] control with a
/// <kind> counter on it" in a "for each" clause -> a controller-scoped
/// (`ControllerRef::You`) population count of permanents of the given type that
/// carry the named counter, with an optional "other"/"another" exclusion of the
/// source object.
///
/// The trailing counter predicate is delegated to the shared
/// `oracle_target::parse_counter_suffix` building block (the same authority that
/// backs "target creature with a +1/+1 counter on it"), so the whole
/// with/without/with-no and typed/any counter grammar is covered — this arm only
/// adds the controller scoping. Must precede `parse_for_each_controlled_type`,
/// whose bare " you control" arm would otherwise match first and strand the
/// " with a … counter on it" clause as an unconsumed remainder, dropping the
/// quantity. Backs dynamic P/T anthems and per-count effects such as High
/// Sentinels of Arashin ("~ gets +1/+1 for each other creature you control with
/// a +1/+1 counter on it"), Armorcraft Judge, Inspiring Call, and Hamza.
fn parse_for_each_controlled_type_with_counter(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, has_other) =
        opt(alt((value((), tag("other ")), value((), tag("another "))))).parse(input)?;
    let (rest, tf) = parse_type_filter_word(rest)?;
    // Mirror the bare `parse_for_each_controlled_type` controller phrase,
    // tolerating the "already" adverb ("<type> you already control with …").
    let (rest, _) = tag(" you").parse(rest)?;
    let (rest, _) = opt(tag(" already")).parse(rest)?;
    let (rest, _) = tag(" control").parse(rest)?;
    // Delegate " with a <kind> counter on it" to the shared counter-suffix
    // combinator, which returns the typed `FilterProp::Counters` and the number
    // of bytes it consumed from `rest`.
    let Some((counter_prop, consumed)) = parse_counter_suffix(rest) else {
        return Err(nom::Err::Error(nom::error::Error::new(
            rest,
            nom::error::ErrorKind::Fail,
        )));
    };
    let rest = &rest[consumed..];

    let mut properties = Vec::new();
    if has_other.is_some() {
        properties.push(FilterProp::Another);
    }
    properties.push(counter_prop);

    Ok((
        rest,
        QuantityRef::ObjectCount {
            filter: TargetFilter::Typed(TypedFilter {
                type_filters: vec![tf],
                controller: Some(ControllerRef::You),
                properties,
            }),
        },
    ))
}

/// CR 109.4 + CR 702: Parse "[other] <type> you [already] control with
/// <keyword>" in a "for each" clause -> a controller-scoped
/// (`ControllerRef::You`) population count of the source controller's
/// permanents of the given type that have the named keyword ability (CR 702),
/// with an optional "other"/"another" exclusion of the source object.
///
/// The controller-scoped ("you control") sibling of
/// `parse_for_each_battlefield_type_with_keyword` (the any-controller "on the
/// battlefield with <keyword>" form): both compose `parse_type_filter_word`
/// with `parse_keyword_name` + `FilterProp::WithKeyword` over the whole
/// evergreen keyword table, but this arm binds the count to the source's
/// controller (CR 109.4 — only battlefield/stack objects have a controller).
/// The controller phrase mirrors `parse_for_each_controlled_type_with_counter`
/// (the counter-predicate cousin), tolerating the "already" adverb.
///
/// Must precede the bare `parse_for_each_controlled_type` arm: that arm matches
/// "<type> you control" and strands " with <keyword>" as an unconsumed
/// remainder, which fails the "for each" full-consumption requirement and
/// silently drops the whole quantity (and its dependent P/T pump, life-gain, or
/// mana amount). Backs the class: Skycat Sovereign ("for each other creature
/// you control with flying"), Aven Gagglemaster, Aerial Assault, Alert
/// Heedbonder, and Overgrown Battlement.
fn parse_for_each_controlled_type_with_keyword(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, has_other) =
        opt(alt((value((), tag("other ")), value((), tag("another "))))).parse(input)?;
    let (rest, tf) = parse_type_filter_word(rest)?;
    // Mirror the bare `parse_for_each_controlled_type` controller phrase,
    // tolerating the "already" adverb ("<type> you already control with …").
    let (rest, _) = tag(" you").parse(rest)?;
    let (rest, _) = opt(tag(" already")).parse(rest)?;
    let (rest, _) = tag(" control with ").parse(rest)?;
    let (rest, keyword) =
        map_res(parse_keyword_name, |s: &str| s.parse::<Keyword>()).parse(rest)?;

    let mut properties = Vec::new();
    if has_other.is_some() {
        properties.push(FilterProp::Another);
    }
    properties.push(FilterProp::WithKeyword { value: keyword });

    Ok((
        rest,
        QuantityRef::ObjectCount {
            filter: TargetFilter::Typed(TypedFilter {
                type_filters: vec![tf],
                controller: Some(ControllerRef::You),
                properties,
            }),
        },
    ))
}

/// CR 208.1 + CR 208.4b + CR 109.4: Parse a controller-scoped count with any
/// shared property predicate after "with". This is intentionally broader than
/// the card that first needs it: extending the existing property axis keeps P/T
/// comparisons and future typed properties in the same for-each building block
/// as keyword and counter predicates. A base-P/T designation ("with base power
/// and toughness 2/2", CR 208.4b — Duskana) contributes two conjoined props.
fn parse_for_each_controlled_type_with_property(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, has_other) =
        opt(alt((value((), tag("other ")), value((), tag("another "))))).parse(input)?;
    let (rest, tf) = parse_type_filter_word(rest)?;
    let (rest, _) = tag(" you").parse(rest)?;
    let (rest, _) = opt(tag(" already")).parse(rest)?;
    // Keep the separator after "control" so the shared property parser sees
    // its own `with` dispatch token. Returning after the bare controller phrase
    // would otherwise leave the comparison suffix unconsumed.
    let (rest, _) = tag(" control ").parse(rest)?;
    let (rest, with_props) = super::filter::parse_with_properties(rest)?;

    let mut properties = Vec::new();
    if has_other.is_some() {
        properties.push(FilterProp::Another);
    }
    properties.extend(with_props);

    Ok((
        rest,
        QuantityRef::ObjectCount {
            filter: TargetFilter::Typed(TypedFilter {
                type_filters: vec![tf],
                controller: Some(ControllerRef::You),
                properties,
            }),
        },
    ))
}

/// CR 208.4b + CR 608.2c: Parse the one for-each comparison whose Oracle
/// operands establish the recipient-relative "the difference" binding.
///
/// This is deliberately a parser product, not a later walk over `TargetFilter`:
/// compound filters such as `Not` and `Or` may contain the same property without
/// establishing that the comparison selected the repeated recipient.
pub(crate) fn parse_for_each_clause_ref_with_difference(
    input: &str,
) -> OracleResult<'_, (QuantityRef, QuantityExpr)> {
    // CR 107.1: a QuantityRef cannot express "complete groups of N"; a leading
    // group size belongs to the for-each expression grammar, so ref-only
    // consumers decline it.
    let (input, ()) = not(parse_for_each_group_size).parse(input)?;
    let (rest, quantity) = parse_for_each_controlled_type_with_property(input)?;
    let difference = match &quantity {
        QuantityRef::ObjectCount {
            filter: TargetFilter::Typed(TypedFilter { properties, .. }),
        } => properties
            .iter()
            .find_map(difference_expr_for_direct_property),
        _ => None,
    }
    .ok_or_else(|| oracle_err(input))?;
    Ok((rest, (quantity, difference)))
}

/// CR 208.4b + CR 608.2c: Only the direct comparison property emitted by the
/// dedicated parser arm establishes the recipient-relative difference. A
/// negated property or a disjunctive property is not equivalent provenance.
fn difference_expr_for_direct_property(property: &FilterProp) -> Option<QuantityExpr> {
    matches!(property, FilterProp::PowerExceedsBase).then(|| QuantityExpr::Difference {
        left: Box::new(QuantityExpr::Ref {
            qty: QuantityRef::Power {
                scope: ObjectScope::Recipient,
                target_slot: crate::types::ability::PowerTargetSlot::Derived,
            },
        }),
        right: Box::new(QuantityExpr::Ref {
            qty: QuantityRef::BasePower {
                scope: ObjectScope::Recipient,
            },
        }),
    })
}

/// CR 115.1 + CR 707.10d: "[other] <type> [you/they control] [on the battlefield] that
/// [the] spell could target" — Zada ("other creature you control that the spell
/// could target"), Ink-Treader Nephilim ("other creature that spell could target"),
/// Precursor Golem ("other Golem on the battlefield that the spell could target").
/// Optional "other"/"another" excludes the trigger source;
/// `CouldBeTargetedByTriggeringSpell` gates on spell legality at runtime.
pub(crate) fn parse_for_each_object_spell_could_target<'a>(
    input: &'a str,
    antecedents: &PlayerAntecedents,
) -> OracleResult<'a, QuantityRef> {
    let (rest, has_other) = opt(alt((
        value((), tag::<_, _, OracleError<'_>>("other ")),
        value((), tag("another ")),
    )))
    .parse(input)?;
    let (rest, tf) = parse_type_filter_word(rest)?;
    let (rest, controller) = opt(alt((
        value(ControllerRef::You, tag(" you already control")),
        preceded(tag(" "), |i| controller_you_or_they(i, antecedents)),
    )))
    .parse(rest)?;
    let (rest, _) = opt(tag(" on the battlefield")).parse(rest)?;
    let (rest, _) = alt((
        tag(" that the spell could target"),
        tag(" that spell could target"),
    ))
    .parse(rest)?;
    let mut properties = vec![FilterProp::CouldBeTargetedByTriggeringSpell];
    if has_other.is_some() {
        properties.push(FilterProp::Another);
    }
    Ok((
        rest,
        QuantityRef::ObjectCount {
            filter: TargetFilter::Typed(TypedFilter {
                type_filters: vec![tf],
                controller,
                properties,
            }),
        },
    ))
}

fn parse_for_each_controlled_type(input: &str) -> OracleResult<'_, QuantityRef> {
    // CR 109.4: Only objects on the stack or on the battlefield have a
    // controller, so a "you control" count is over battlefield permanents
    // under the source's controller. An optional leading "other " / "another "
    // prefix is lowered to `FilterProp::Another`, which excludes the source
    // object at runtime via filter evaluation against its identity.
    let (rest, has_other) = nom::combinator::opt(alt((
        nom::combinator::value((), tag::<_, _, OracleError<'_>>("other ")),
        nom::combinator::value((), tag("another ")),
    )))
    .parse(input)?;
    let (rest, tf) = parse_type_filter_word(rest)?;
    // Tolerate the "already" adverb in "<type> you already control" so the
    // count matches tribal payoffs like Giada ("for each Angel you already
    // control"). The adverb sits between "you" and "control", so the literal
    // " you control" tag is split around an optional " already".
    let (rest, _) = tag(" you").parse(rest)?;
    let (rest, _) = opt(tag(" already")).parse(rest)?;
    let (rest, _) = tag(" control").parse(rest)?;
    let (rest, chosen_type_prop) = opt(parse_chosen_creature_type_suffix).parse(rest)?;
    let mut properties = Vec::new();
    if has_other.is_some() {
        properties.push(FilterProp::Another);
    }
    if let Some(prop) = chosen_type_prop {
        properties.push(prop);
    }
    if !properties.is_empty() {
        return Ok((
            rest,
            QuantityRef::ObjectCount {
                filter: TargetFilter::Typed(TypedFilter {
                    type_filters: vec![tf],
                    controller: Some(ControllerRef::You),
                    properties,
                }),
            },
        ));
    }
    Ok((
        rest,
        QuantityRef::ObjectCount {
            filter: TargetFilter::Typed(TypedFilter {
                type_filters: vec![tf],
                controller: Some(ControllerRef::You),
                properties: Vec::new(),
            }),
        },
    ))
}

#[cfg(test)]
fn assert_for_each_controlled_chosen_type(
    clause: &str,
    expected_type: TypeFilter,
    expected_properties: Vec<FilterProp>,
) {
    let (rest, q) = parse_for_each_clause_ref(clause).unwrap();
    assert_eq!(rest, "");
    match q {
        QuantityRef::ObjectCount { filter } => match filter {
            TargetFilter::Typed(tf) => {
                assert_eq!(tf.type_filters, vec![expected_type]);
                assert_eq!(tf.controller, Some(ControllerRef::You));
                assert_eq!(tf.properties, expected_properties);
            }
            other => panic!("expected Typed filter, got {other:?}"),
        },
        other => panic!("expected ObjectCount, got {other:?}"),
    }
}

/// Parse "your speed" → the controller's speed (CR 702.179f).
fn parse_speed_ref(input: &str) -> OracleResult<'_, QuantityRef> {
    value(
        QuantityRef::Speed {
            player: PlayerScope::Controller,
        },
        tag("your speed"),
    )
    .parse(input)
}

/// CR 122.1: Parse "[kind] counter[s] <possessor>" into a player-counter read.
///
/// Reached from three entries: `parse_quantity_ref` after its "the number of "
/// prefix, the for-each dispatcher (`parse_for_each_clause_ref_with_they_controller`),
/// and the public `parse_the_number_of_player_counters`. Composes a typed kind
/// alt and a typed possessor alt — no string matching downstream and no
/// permutation-enumerated tag lists. Emits `QuantityRef::PlayerCounter` for a
/// controller-relative possessor ("you have", "each opponent has", …) and
/// `QuantityRef::SinglePlayerCounter { player: RecipientController }` for a
/// recipient-controller subject ("its controller has", …).
fn parse_player_counter_ref_tail(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, kind) = parse_player_counter_kind(input)?;
    let (rest, _) = (tag(" counter"), opt(tag("s")), tag(" ")).parse(rest)?;
    alt((
        map(parse_player_counter_possessor, move |scope| {
            QuantityRef::PlayerCounter { kind, scope }
        }),
        // CR 122.1 + CR 109.4: "<kind> counter[s] <recipient-controller subject> has"
        // reads the player counters of the controller of the object the quantity is
        // evaluated against (the pumped creature for a per-recipient PumpAll).
        value(
            QuantityRef::SinglePlayerCounter {
                kind,
                player: PlayerScope::RecipientController,
            },
            terminated(parse_recipient_controller_subject, tag(" has")),
        ),
    ))
    .parse(rest)
}

/// CR 122.1: Parse the full "the number of [kind] counters <possessor>" phrase.
///
/// Public entry point used by trailing "where X is …" plumbing in the
/// imperative parser (see `parse_earthbend_counter_count`). Mirrors the arm
/// composed inside `parse_quantity_ref` so static and imperative parsing
/// share a single grammar authority.
pub fn parse_the_number_of_player_counters(input: &str) -> OracleResult<'_, QuantityRef> {
    preceded(tag("the number of "), parse_player_counter_ref_tail).parse(input)
}

/// CR 122.1: Typed alt over named player-counter kinds. Each arm emits the
/// `PlayerCounterKind` variant directly (no intermediate string). `pub(crate)`
/// so the `PlayerCounter` player-attribute predicate parser
/// (`oracle_quantity::parse_player_attribute_predicate`) shares this single
/// kind grammar rather than re-enumerating counter tags.
pub(crate) fn parse_player_counter_kind(input: &str) -> OracleResult<'_, PlayerCounterKind> {
    alt((
        value(PlayerCounterKind::Experience, tag("experience")),
        value(PlayerCounterKind::Poison, tag("poison")),
        value(PlayerCounterKind::Rad, tag("rad")),
        value(PlayerCounterKind::Ticket, tag("ticket")),
    ))
    .parse(input)
}

/// CR 122.1 + CR 109.5: Typed possessor alt mapping to `CountScope`. Each arm
/// emits the scope variant directly. New possessor phrases extend this typed
/// alt rather than adding full phrase permutations.
fn parse_player_counter_possessor(input: &str) -> OracleResult<'_, CountScope> {
    alt((
        value(CountScope::Controller, tag("you have")),
        value(CountScope::ScopedPlayer, tag("that player has")),
        value(CountScope::Opponents, tag("each opponent has")),
        value(CountScope::Opponents, tag("your opponents have")),
        value(CountScope::All, tag("each player has")),
    ))
    .parse(input)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::oracle_quantity::parse_for_each_clause;
    use crate::types::ability::{
        AggregateFunction, AttachmentReferent, ControllerRef, FilterProp, ObjectProperty,
        PlayerFilter, QuantityRef, SharedQuality, SharedQualityRelation, TargetFilter, TypeFilter,
        TypedFilter,
    };
    use crate::types::mana::ManaColor;

    #[test]
    fn event_context_mana_produced_by_self_requires_self_and_full_consumption() {
        for phrase in [
            "the amount of mana ~ produced",
            "the amount of mana this creature produced",
        ] {
            assert_eq!(
                parse_event_context_mana_produced_by_self(phrase).unwrap(),
                ("", QuantityRef::EventContextAmount)
            );
        }
        for phrase in [
            "the amount of mana another creature produced",
            "the amount of mana this creature produced last turn",
        ] {
            assert!(parse_event_context_mana_produced_by_self(phrase).is_err());
        }
    }

    #[test]
    fn selection_floor_quantifier_reads_each_floor() {
        assert_eq!(
            parse_selection_floor_quantifier("one or more land cards").unwrap(),
            ("land cards", 1)
        );
        assert_eq!(
            parse_selection_floor_quantifier("any number of cards").unwrap(),
            ("cards", 0)
        );
        // "up to N" carries its own cap and is not a floor quantifier.
        assert!(parse_selection_floor_quantifier("up to two cards").is_err());
        // The trailing space is part of the quantifier.
        assert!(parse_selection_floor_quantifier("one or more").is_err());
        assert!(parse_selection_floor_quantifier("any number of").is_err());
    }

    fn fixed_legs(values: &[i32]) -> Vec<QuantityExpr> {
        values
            .iter()
            .map(|&value| QuantityExpr::Fixed { value })
            .collect()
    }

    // ── `parse_number_disjunction`: the exact-value number list of a stat
    // qualifier ("power 4, 5, or 6"), which must stop before the clause comma.

    #[test]
    fn number_disjunction_serial_stops_at_clause_comma() {
        // Sarkhan's Unsealing (the text after "with power ").
        assert_eq!(
            parse_number_disjunction("4, 5, or 6, this enchantment deals 4 damage to any target."),
            Ok((
                ", this enchantment deals 4 damage to any target.",
                fixed_legs(&[4, 5, 6])
            ))
        );
        // Kozilek's Unsealing (the text after "with mana value ").
        assert_eq!(
            parse_number_disjunction(
                "4, 5, or 6, create two 0/1 colorless eldrazi spawn creature tokens"
            ),
            Ok((
                ", create two 0/1 colorless eldrazi spawn creature tokens",
                fixed_legs(&[4, 5, 6])
            ))
        );
        // A single number before a clause comma is not a list (Firemind's
        // Foresight: "an instant card with mana value 3, reveal it, ...").
        assert!(parse_number_disjunction("3, reveal it, and put it into your hand.").is_err());
        // An "or" comparator closes no number leg (Bitter Work; As Foretold).
        assert!(parse_number_disjunction("4 or greater, draw a card").is_err());
        assert!(
            parse_number_disjunction("x or less, where x is the number of time counters on ~")
                .is_err()
        );
        // "base" is not a number leg (Vhati il-Dal).
        assert!(parse_number_disjunction("1 or base toughness 1").is_err());
        // The article guard: "a" never reads as the leg 1, before a space or
        // before punctuation (the closing "or a," would otherwise make the
        // clause commas list-internal, reading [4, 5, 1]).
        assert!(parse_number_disjunction("a creature spell with power 4, 5, or 6").is_err());
        assert!(parse_number_disjunction("4, 5, or a, draw a card").is_err());
    }

    #[test]
    fn number_disjunction_two_legs() {
        // Transit Mage.
        assert_eq!(
            parse_number_disjunction("4 or 5, reveal it, put it into your hand, then shuffle."),
            Ok((
                ", reveal it, put it into your hand, then shuffle.",
                fixed_legs(&[4, 5])
            ))
        );
        // Frodo, Determined Hero.
        assert_eq!(
            parse_number_disjunction("2 or 3 to ~."),
            Ok((" to ~.", fixed_legs(&[2, 3])))
        );
    }

    // ── `PopulationAnaphor` / `parse_population_anaphor` (CR 608.2c): the
    // demonstrative population of a leading for-each clause, across the
    // pronoun form, the "those"/"these" determiners, type words and subtypes.

    #[test]
    fn population_anaphor_accepts_pronoun_and_restated_type_words() {
        let whole = |input| all_consuming(parse_population_anaphor).parse(input);
        assert_eq!(whole("of them"), Ok(("", PopulationAnaphor::Pronoun)));
        assert_eq!(
            whole("of those permanents"),
            Ok(("", PopulationAnaphor::Restated(TypeFilter::Permanent)))
        );
        assert_eq!(
            whole("of those cards"),
            Ok(("", PopulationAnaphor::Restated(TypeFilter::Card)))
        );
        assert_eq!(
            whole("of these creatures"),
            Ok(("", PopulationAnaphor::Restated(TypeFilter::Creature)))
        );
        assert_eq!(
            whole("of those goblins"),
            Ok((
                "",
                PopulationAnaphor::Restated(TypeFilter::Subtype("Goblin".to_string()))
            ))
        );
        // CR 111.1: the object-status noun "tokens" under either determiner.
        assert_eq!(
            whole("of those tokens"),
            Ok(("", PopulationAnaphor::Tokens))
        );
        assert_eq!(
            whole("of these tokens"),
            Ok(("", PopulationAnaphor::Tokens))
        );
    }

    #[test]
    fn population_anaphor_declines_non_type_nouns_and_qualified_populations() {
        for input in [
            "of those colors",
            "of those opponents",
            "of those players",
            "creature you control",
        ] {
            assert!(
                parse_population_anaphor(input).is_err(),
                "{input:?} names no restated object population"
            );
        }
        // A qualified population is not the published set itself: the
        // combinator stops at the type word, so whole-clause callers decline.
        for input in [
            "of those cards that have the same name",
            "of those creature cards",
            "of those tokens you control",
            "of them that share a type",
        ] {
            assert!(
                all_consuming(parse_population_anaphor)
                    .parse(input)
                    .is_err(),
                "{input:?} must not be consumed whole"
            );
        }
    }

    // ── U1.1 building-block tests: `PlayerProperty` / `parse_player_property_keyword`
    // / `player_property_quantity` / `player_property_leader_filter`. Test the
    // block across its input range, not one card (CLAUDE.md).

    #[test]
    fn parse_player_property_keyword_accepts_all_three_and_rejects_subfamily_b_nouns() {
        assert_eq!(
            parse_player_property_keyword("speed"),
            Ok(("", PlayerProperty::Speed))
        );
        assert_eq!(
            parse_player_property_keyword("life"),
            Ok(("", PlayerProperty::Life))
        );
        assert_eq!(
            parse_player_property_keyword("cards in hand"),
            Ok(("", PlayerProperty::HandSize))
        );
        // Subfamily B (object-count) nouns must keep declining at the property
        // axis so those 8 cards stay honestly red.
        for rejected in ["lands", "creatures", "permanents", "Wizards"] {
            assert!(
                parse_player_property_keyword(rejected).is_err(),
                "{rejected:?} must NOT parse as a PlayerProperty"
            );
        }
    }

    #[test]
    fn player_property_leader_filter_life_opponent_matches_incumbent_shape() {
        // U2.1's behavior-preservation proof: this must be `assert_eq!`-identical
        // to the `PlayerFilter` `parse_opponent_most_life_restriction` built
        // BEFORE this diff (the literal pre-existing shape, reproduced here).
        let expected = PlayerFilter::PlayerAttribute {
            relation: PlayerRelation::Opponent,
            attr: Box::new(QuantityRef::LifeTotal {
                player: PlayerScope::ScopedPlayer,
            }),
            comparator: crate::types::ability::Comparator::GE,
            value: Box::new(QuantityExpr::Ref {
                qty: QuantityRef::LifeTotal {
                    player: PlayerScope::Opponent {
                        aggregate: AggregateFunction::Max,
                    },
                },
            }),
        };
        assert_eq!(
            player_property_leader_filter(PlayerProperty::Life, PlayerRelation::Opponent),
            Some(expected)
        );
    }

    #[test]
    fn player_property_leader_filter_speed_fails_closed() {
        // Pins the fail-closed contract: `candidate_player_scalar{,_with_state}`
        // has no `QuantityRef::Speed` arm, so a `Speed` leader filter would
        // silently match nobody. A future `Speed` arm there must flip this
        // test deliberately.
        assert_eq!(
            player_property_leader_filter(PlayerProperty::Speed, PlayerRelation::All),
            None
        );
        assert_eq!(
            player_property_leader_filter(PlayerProperty::Speed, PlayerRelation::Opponent),
            None
        );
    }

    #[test]
    fn player_property_leader_filter_controller_relation_declines() {
        // Exhaustive-match follow-through: a leader-comparison grammar never
        // printed the `Controller` relation (always `All` or `Opponent`), so
        // it is refused rather than emitting a vacuously-true filter.
        assert_eq!(
            player_property_leader_filter(PlayerProperty::Life, PlayerRelation::Controller),
            None
        );
    }

    #[test]
    fn player_property_quantity_speed_unchanged_from_pre_move_helper() {
        // Spikeshell Harrier preservation: the pre-move helper's Speed arm is
        // byte-identical after the U1.1 relocation + widening.
        assert_eq!(
            player_property_quantity(
                PlayerProperty::Speed,
                PlayerScope::ParentObjectTarget {
                    possession: crate::types::ability::PossessionAxis::Controller
                }
            ),
            QuantityRef::Speed {
                player: PlayerScope::ParentObjectTarget {
                    possession: crate::types::ability::PossessionAxis::Controller
                }
            }
        );
    }

    fn assert_pt_difference(parsed: QuantityExpr, scope: ObjectScope, left: PtStat, right: PtStat) {
        assert_eq!(
            parsed,
            QuantityExpr::Difference {
                left: Box::new(pt_stat_quantity(left, scope)),
                right: Box::new(pt_stat_quantity(right, scope)),
            }
        );
    }

    #[test]
    fn property_aggregate_spell_history_suffix_and_punctuation_are_exact() {
        let call_forth = "the total mana value of other spells you've cast this turn";
        let (rest, qty) = parse_quantity_ref(call_forth).expect("Call Forth quantity must parse");
        assert_eq!(rest, "");
        let QuantityRef::PropertyAggregate(aggregate) = qty else {
            panic!("expected property aggregate");
        };
        assert_eq!(aggregate.function(), AggregateFunction::Sum);
        assert_eq!(aggregate.property(), ObjectProperty::ManaValue);
        assert!(matches!(
            aggregate.source(),
            CardTypeSetSource::TurnJournal {
                journal: TurnJournalKind::SpellsCast,
                scope: CountScope::Controller,
                filter: Some(filter),
            } if filter.contains_other_than_trigger_object()
        ));

        let rootha =
            "the greatest mana value among instant and sorcery spells you've cast this turn";
        let (rest, qty) = parse_quantity_ref(rootha).expect("Rootha quantity must parse");
        assert_eq!(rest, "");
        assert!(matches!(
            qty,
            QuantityRef::PropertyAggregate(ref aggregate)
                if aggregate.function() == AggregateFunction::Max
                    && aggregate.property() == ObjectProperty::ManaValue
                    && matches!(
                        aggregate.source(),
                        CardTypeSetSource::TurnJournal {
                            journal: TurnJournalKind::SpellsCast,
                            scope: CountScope::Controller,
                            filter: Some(filter),
                        } if !filter.contains_other_than_trigger_object()
                    )
        ));

        assert!(parse_quantity_ref_complete(&format!("{call_forth}.")).is_ok());
        let comma_form = format!("{rootha},");
        let (rest, comma_qty) =
            parse_quantity_ref(&comma_form).expect("comma-delimited quantity must parse");
        assert_eq!(rest, ",");
        assert!(matches!(comma_qty, QuantityRef::PropertyAggregate(_)));

        for near_miss in [
            "the total mana value of other spells you cast this turn",
            "the total mana value of other spells you've cast this game",
            "the greatest mana value among creature spells you've cast this turn",
            "the total mana value of other spells you've cast this turn except copies",
        ] {
            assert!(
                parse_quantity_ref_complete(near_miss).is_err(),
                "near-miss or semantic tail must remain unsupported: {near_miss}"
            );
        }
    }

    /// CR 301.5f + CR 303.4m + CR 208.1: the attached-creature characteristic
    /// grammar is a 2x2 product — attachment kind (Equipment "equipped
    /// creature's" / Aura "enchanted creature's") x characteristic (power /
    /// toughness). `parse_attached_creature_pt_ref` accepts all four, so all
    /// four are pinned here: a swapped attachment `FilterProp` or a
    /// power/toughness branch regression must fail a row rather than hide
    /// behind the single Glamdring card-level assertion.
    #[test]
    fn attached_creature_characteristic_grammar_covers_equipment_and_aura_pt() {
        for (phrase, expected_property, expected_prop) in [
            (
                "equipped creature's power",
                ObjectProperty::Power,
                FilterProp::EquippedBy,
            ),
            (
                "equipped creature's toughness",
                ObjectProperty::Toughness,
                FilterProp::EquippedBy,
            ),
            (
                "enchanted creature's power",
                ObjectProperty::Power,
                FilterProp::EnchantedBy,
            ),
            (
                "enchanted creature's toughness",
                ObjectProperty::Toughness,
                FilterProp::EnchantedBy,
            ),
        ] {
            let (rest, qty) =
                parse_quantity_ref(phrase).unwrap_or_else(|e| panic!("{phrase} must parse: {e:?}"));
            assert_eq!(rest, "", "{phrase} must be fully consumed");
            let QuantityRef::PropertyAggregate(aggregate) = qty else {
                panic!("{phrase}: expected PropertyAggregate, got {qty:?}");
            };
            // CR 301.5f / CR 303.4m: an unattached source has no such creature,
            // so the population is empty and `Sum` is 0 — the "no reduction"
            // outcome. Pin the aggregate function alongside the 2x2 axes.
            assert_eq!(aggregate.function(), AggregateFunction::Sum, "{phrase}");
            assert_eq!(aggregate.property(), expected_property, "{phrase}");
            let CardTypeSetSource::Objects {
                filter: TargetFilter::Typed(tf),
            } = aggregate.source()
            else {
                panic!(
                    "{phrase}: expected Objects(Typed(..)) population, got {:?}",
                    aggregate.source()
                );
            };
            assert_eq!(tf.type_filters, vec![TypeFilter::Creature], "{phrase}");
            assert_eq!(tf.properties, vec![expected_prop], "{phrase}");
        }

        // Near misses: the grammar is attachment-possessive-anchored, so a
        // non-creature attachment noun or a characteristic outside the
        // power/toughness pair must not silently reach this combinator.
        for near_miss in [
            "equipped creature's loyalty",
            "equipped permanent's power",
            "enchanted player's power",
            "equipped creature power",
        ] {
            assert!(
                parse_quantity_ref_complete(near_miss).is_err(),
                "near miss must remain unsupported: {near_miss}"
            );
        }
    }

    // -----------------------------------------------------------------------
    // CR 109.2 population grammar — union tier, per-head grammar pinning, and
    // the guards that keep each hazard from becoming a silent misparse.
    // -----------------------------------------------------------------------

    /// Row 1/6 (parse shape). First Family: "the number of colors among
    /// permanents you control and spells you've cast this turn" must be a set
    /// UNION over a live census and the cast journal — the exact misparse this
    /// change fixes (both slots used to bind `SpellsCast`, a count of
    /// SPELLS, dropping the colour aggregation and the permanent population).
    #[test]
    fn first_family_colors_among_permanents_and_cast_journal_is_a_union() {
        let (rest, qty) = parse_quantity_ref(
            "the number of colors among permanents you control and spells you've cast this turn",
        )
        .expect("First Family's where-X clause must parse");
        assert_eq!(rest, "");
        let QuantityRef::DistinctColorsAmong {
            source: CardTypeSetSource::AnyOf { sources },
        } = qty
        else {
            panic!("expected DistinctColorsAmong{{AnyOf}}, got {qty:?}");
        };
        assert_eq!(sources.len(), 2, "exactly two populations: {sources:?}");
        match &sources[0] {
            CardTypeSetSource::Objects {
                filter: TargetFilter::Typed(tf),
            } => {
                assert_eq!(tf.type_filters, vec![TypeFilter::Permanent]);
                assert_eq!(tf.controller, Some(ControllerRef::You));
            }
            other => panic!("member 0 must be permanents you control, got {other:?}"),
        }
        assert_eq!(
            sources[1],
            CardTypeSetSource::TurnJournal {
                journal: TurnJournalKind::SpellsCast,
                scope: CountScope::Controller,
                filter: None,
            },
            "member 1 must be the unfiltered controller cast journal"
        );
    }

    /// Row 6. Happily Ever After's conjunct-2 FRAGMENT (the card itself stays
    /// `Unimplemented` — its serial-comma intervening-if is a separate, deferred
    /// gap). Exercises the `and/or` separator and a battlefield-object ∪
    /// graveyard-card member mix, neither of which First Family covers.
    #[test]
    fn card_types_among_permanents_and_or_graveyard_cards_forms_a_union() {
        for phrase in [
            "card types among permanents you control and/or cards in your graveyard",
            "card types among permanents you control and cards in your graveyard",
        ] {
            let (rest, qty) =
                parse_distinct_card_types_among(phrase).unwrap_or_else(|e| panic!("{phrase}: {e}"));
            assert_eq!(rest, "", "{phrase}");
            let QuantityRef::DistinctCardTypes {
                source: CardTypeSetSource::AnyOf { sources },
            } = qty
            else {
                panic!("{phrase}: expected AnyOf, got {qty:?}");
            };
            assert_eq!(sources.len(), 2, "{phrase}: {sources:?}");
            assert!(
                matches!(
                    &sources[0],
                    CardTypeSetSource::Objects {
                        filter: TargetFilter::Typed(tf)
                    } if tf.controller == Some(ControllerRef::You)
                ),
                "{phrase}: member 0 must be permanents you control, got {:?}",
                sources[0]
            );
            assert_eq!(
                sources[1],
                CardTypeSetSource::Zone {
                    zone: ZoneRef::Graveyard,
                    scope: CountScope::Controller,
                },
                "{phrase}: member 1 must be your graveyard"
            );
        }
    }

    /// Row 15. The intra-type-phrase `" and "` must never be mis-split — and the
    /// guard that declines it is DIFFERENT under each grammar, so both halves are
    /// asserted and each fails only if ITS OWN guard is removed.
    ///
    /// Legacy: `TYPE_SEPARATORS` FOLDS the phrase into one `Or[..]` and consumes
    /// it whole, so arity is 1 and `verify(len >= 2)` declines — population
    /// anchoring never runs. Strict: `parse_type_list` joins on `" or "` only, so
    /// member 0 would be a bare unanchored `Creature` and
    /// `filter_is_population_anchored` is what declines.
    #[test]
    fn union_tier_never_splits_an_intra_type_phrase_and() {
        const PHRASE: &str = "creatures and planeswalkers they control";

        let legacy = parse_characteristic_set_source_list(PHRASE, TypePhraseGrammar::Legacy);
        assert!(
            !matches!(legacy, Ok((_, CardTypeSetSource::AnyOf { .. }))),
            "Legacy folds the conjunction into one type union (arity 1), got {legacy:?}"
        );

        let strict = parse_characteristic_set_source_list(PHRASE, TypePhraseGrammar::Strict);
        assert!(
            !matches!(strict, Ok((_, CardTypeSetSource::AnyOf { .. }))),
            "Strict must refuse an unanchored bare-type-word member, got {strict:?}"
        );
    }

    /// Row 15, mechanism pin for the Strict half: a bare type word is NOT a
    /// population, an anchored one is. Removing `filter_is_population_anchored`
    /// flips the first assertion.
    #[test]
    fn population_anchoring_distinguishes_a_type_from_a_population() {
        let bare = super::super::target::parse_type_phrase("creatures")
            .expect("strict grammar parses a bare type word")
            .1;
        assert!(
            !filter_is_population_anchored(&bare),
            "a bare type word names a TYPE, not a population: {bare:?}"
        );
        let anchored = super::super::target::parse_type_phrase("creatures you control")
            .expect("strict grammar parses a controller-anchored phrase")
            .1;
        assert!(
            filter_is_population_anchored(&anchored),
            "a controller suffix anchors the population: {anchored:?}"
        );
    }

    /// Row 17. An anaphoric population ("colors among those creatures" — General
    /// Tazri) must stay an HONEST GAP, never a confident count over an
    /// unrebindable sentinel.
    ///
    /// MEASURED CORRECTION to the plan: neither `parse_type_phrase_folding` carries the
    /// anaphor grammar — that lives in `parse_target`, not in either type-phrase
    /// reader. Strict `Err`s on "those creatures"; Legacy returns an EMPTY
    /// `TypedFilter` plus the whole input. So both refuse, but by different
    /// mechanisms, and Legacy's refusal is the weaker one (a silent empty filter
    /// that only a downstream remainder or emptiness check catches). The second
    /// half pins that measured asymmetry so a future "let's unify the grammars"
    /// change has to confront it rather than assume equivalence.
    #[test]
    fn an_anaphoric_population_is_refused_by_every_characteristic_head() {
        assert!(
            parse_distinct_colors_among_tail("colors among those creatures").is_err(),
            "the colours head must decline an anaphoric population (General Tazri)"
        );
        assert!(
            parse_distinct_card_types_among("card types among those cards").is_err(),
            "the card-type head must decline an anaphoric population too"
        );

        // Measured grammar asymmetry: Strict fails; Legacy silently yields an
        // empty filter and consumes nothing.
        assert!(
            super::super::target::parse_type_phrase("those creatures").is_err(),
            "Strict rejects an anaphor outright"
        );
        let (legacy_filter, legacy_rest) = parse_type_phrase_folding("those creatures");
        assert_eq!(
            legacy_rest, "those creatures",
            "Legacy's infallible failure consumes nothing"
        );
        assert!(
            !quantity_filter_has_meaningful_content(&legacy_filter),
            "Legacy's failure shape is an EMPTY TypedFilter, not TargetFilter::Any: {legacy_filter:?}"
        );
        assert!(
            !matches!(legacy_filter, TargetFilter::Any),
            "the historical `Any` guard does NOT catch Legacy's failure shape: {legacy_filter:?}"
        );
    }

    /// Row 18. A folded CROSS-ZONE type union is refused rather than silently
    /// single-zoned: `TargetFilter::extract_in_zone` returns the FIRST member's
    /// zone for an `Or`, so the other leg would be scanned in the wrong zone and
    /// dropped with no diagnostic.
    ///
    /// The sibling assertion is what keeps this from being over-broad: a
    /// same-zone (here, zone-free) fold is unambiguous and still accepted, so
    /// every current card is unaffected.
    #[test]
    fn objects_source_refuses_an_ambiguous_cross_zone_fold() {
        let cross_zone = TargetFilter::Or {
            filters: vec![
                TargetFilter::Typed(TypedFilter::new(TypeFilter::Creature)),
                TargetFilter::Typed(TypedFilter::new(TypeFilter::Card).properties(vec![
                    FilterProp::InZone {
                        zone: Zone::Graveyard,
                    },
                ])),
            ],
        };
        assert!(
            !objects_filter_zone_is_unambiguous(&cross_zone),
            "a battlefield ∪ graveyard fold has no single zone: {cross_zone:?}"
        );

        let same_zone = TargetFilter::Or {
            filters: vec![
                TargetFilter::Typed(
                    TypedFilter::new(TypeFilter::Creature).controller(ControllerRef::TargetPlayer),
                ),
                TargetFilter::Typed(
                    TypedFilter::new(TypeFilter::Planeswalker)
                        .controller(ControllerRef::TargetPlayer),
                ),
            ],
        };
        assert!(
            objects_filter_zone_is_unambiguous(&same_zone),
            "the Blot Out family's fold is zone-unambiguous and must stay accepted"
        );
    }

    /// Row 16. A trailing `" and "` that continues the SENTENCE is not a
    /// population conjunction: the goyf family's toughness rider and the
    /// delirium activation restriction must both still be returned to the caller.
    #[test]
    fn sentence_continuation_and_is_returned_to_the_caller() {
        for (phrase, expected_rest) in [
            (
                "card types among cards in all graveyards and its toughness is equal to that number plus 1",
                " and its toughness is equal to that number plus 1",
            ),
            (
                "card types among cards in your graveyard and only as a sorcery",
                " and only as a sorcery",
            ),
        ] {
            let (rest, qty) =
                parse_distinct_card_types_among(phrase).unwrap_or_else(|e| panic!("{phrase}: {e}"));
            assert_eq!(rest, expected_rest, "{phrase}");
            assert!(
                matches!(
                    qty,
                    QuantityRef::DistinctCardTypes {
                        source: CardTypeSetSource::Zone { .. }
                    }
                ),
                "{phrase}: expected a single zone source, got {qty:?}"
            );
        }
    }

    /// Row 16, second half. An object population that does not consume its whole
    /// clause is an ERROR, never a truncated source.
    #[test]
    fn card_type_head_refuses_a_truncated_object_population() {
        assert!(
            parse_distinct_card_types_among("card types among creatures you control blah").is_err(),
            "an unconsumed tail must fail the head, not truncate the population"
        );
    }

    /// Rows 4/5 (parse shape). The cast journal as a population, unfiltered
    /// (April O'Neil) and narrowed (Hurkyl).
    #[test]
    fn card_types_among_the_cast_journal_parses_filtered_and_unfiltered() {
        let (rest, qty) =
            parse_distinct_card_types_among("card type among spells you've cast this turn")
                .expect("April O'Neil's for-each source must parse");
        assert_eq!(rest, "");
        assert_eq!(
            qty,
            QuantityRef::DistinctCardTypes {
                source: CardTypeSetSource::TurnJournal {
                    journal: TurnJournalKind::SpellsCast,
                    scope: CountScope::Controller,
                    filter: None,
                },
            }
        );

        let (rest, qty) = parse_distinct_card_types_among(
            "card type among noncreature spells you've cast this turn",
        )
        .expect("Hurkyl's narrowed journal source must parse");
        assert_eq!(rest, "");
        let QuantityRef::DistinctCardTypes {
            source:
                CardTypeSetSource::TurnJournal {
                    journal: TurnJournalKind::SpellsCast,
                    scope: CountScope::Controller,
                    filter: Some(filter),
                },
        } = qty
        else {
            panic!("expected a FILTERED cast journal, got {qty:?}");
        };
        assert!(
            !matches!(filter, TargetFilter::Any),
            "the noncreature qualifier must survive as a real filter: {filter:?}"
        );
    }

    /// The journal arm must DECLINE a noun its qualifier grammar does not
    /// recognize, rather than swallowing the aggregation head that precedes it.
    /// This is what stops the union tier's member-1 attempt from consuming
    /// "permanents you control and spells" as a journal noun.
    #[test]
    fn turn_journal_arm_declines_an_unrecognized_qualifier() {
        assert!(
            parse_turn_journal_source("permanents you control and spells you've cast this turn")
                .is_err(),
            "an aggregation head is not a spell-history qualifier"
        );
    }

    #[test]
    fn type_count_on_battlefield_accepts_eof_tail() {
        let (rest, parsed) = parse_type_count_on_battlefield("other creatures on the battlefield")
            .expect("EOF terminates the noun clause");
        assert_eq!(rest, "");
        assert!(matches!(parsed, QuantityRef::ObjectCount { .. }));
    }

    #[test]
    fn type_count_on_battlefield_rejects_comma_tail() {
        assert!(parse_type_count_on_battlefield(
            "other creatures on the battlefield, then draw a card"
        )
        .is_err());
    }

    #[test]
    fn type_count_on_battlefield_clause_preserves_comma_tail() {
        let (rest, parsed) = parse_type_count_on_battlefield_clause(
            "other creatures on the battlefield, then draw a card",
        )
        .expect("the caller owns the clause boundary");
        assert_eq!(rest, ", then draw a card");
        assert!(matches!(parsed, QuantityRef::ObjectCount { .. }));
    }

    #[test]
    fn type_count_on_battlefield_rejects_command_zone_disjunction() {
        assert!(parse_type_count_on_battlefield(
            "creatures on the battlefield or in the command zone"
        )
        .is_err());
    }

    #[test]
    fn type_count_on_battlefield_rejects_non_comma_textual_tail() {
        assert!(
            parse_type_count_on_battlefield("creatures on the battlefield then draw a card")
                .is_err()
        );
    }

    #[test]
    fn for_each_opponent_dealt_damage_is_event_context_player_count() {
        for phrase in [
            "opponent dealt damage",
            "opponents dealt damage",
            "opponent dealt damage this way",
            "opponents dealt damage this way",
            "the number of opponent dealt damage this way",
            "the number of opponents dealt damage this way",
            "number of opponents dealt damage this way",
        ] {
            let (rest, qty) = parse_for_each_clause_ref_complete(phrase)
                .unwrap_or_else(|error| panic!("phrase {phrase:?}: {error:?}"));
            assert_eq!(rest, "");
            assert_eq!(
                qty,
                QuantityRef::EventContextPlayerCount {
                    filter: PlayerFilter::Opponent,
                },
                "phrase {phrase:?} must count trigger-event players"
            );
        }
    }

    #[test]
    fn same_object_pt_difference_recipient_surfaces_preserve_operand_order() {
        for phrase in [
            "the difference between its power and toughness",
            "the difference between ~'s power and its toughness",
            "the difference between this creature's power and toughness",
        ] {
            let (rest, parsed) = all_consuming(parse_recipient_pt_difference)
                .parse(phrase)
                .unwrap_or_else(|error| panic!("recipient phrase {phrase:?}: {error:?}"));
            assert_eq!(rest, "");
            assert_pt_difference(
                parsed,
                ObjectScope::Recipient,
                PtStat::Power,
                PtStat::Toughness,
            );
        }

        let (rest, reversed) = all_consuming(parse_recipient_pt_difference)
            .parse("the difference between its toughness and its power")
            .expect("reversed recipient P/T difference");
        assert_eq!(rest, "");
        assert_pt_difference(
            reversed,
            ObjectScope::Recipient,
            PtStat::Toughness,
            PtStat::Power,
        );
    }

    #[test]
    fn same_object_pt_difference_demonstrative_covers_trigger_referent() {
        let (rest, parsed) = all_consuming(parse_demonstrative_pt_difference)
            .parse("the difference between that creature's power and its toughness")
            .expect("Jaws of Defeat event-object P/T difference");
        assert_eq!(rest, "");
        assert_pt_difference(
            parsed,
            ObjectScope::Demonstrative,
            PtStat::Power,
            PtStat::Toughness,
        );
    }

    #[test]
    fn same_object_pt_difference_rejects_equal_stats_and_distinct_referents() {
        for phrase in [
            "the difference between its power and power",
            "the difference between its toughness and its toughness",
            "the difference between its power and that creature's toughness",
            "the difference between target creature's power and another target creature's toughness",
        ] {
            assert!(
                all_consuming(parse_recipient_pt_difference)
                    .parse(phrase)
                    .is_err(),
                "unsupported or multi-object phrase must fail closed: {phrase:?}"
            );
        }
    }

    const THEY_POPULATION: &str = "other creature they control that the spell could target";

    #[test]
    fn copy_population_requires_a_bound_player() {
        assert!(parse_for_each_object_spell_could_target(
            THEY_POPULATION,
            &PlayerAntecedents::default()
        )
        .is_err());
        assert!(all_consuming(parse_for_each_clause_ref)
            .parse(THEY_POPULATION)
            .is_err());
    }

    fn copier_antecedents() -> PlayerAntecedents {
        PlayerAntecedents {
            third_person: Some(ControllerRef::TriggeringPlayer),
            ..Default::default()
        }
    }

    #[test]
    fn copy_population_preserves_controller_readings() {
        for (phrase, controller) in [
            (
                "other creature you already control that the spell could target",
                Some(ControllerRef::You),
            ),
            (
                "other creature you control that the spell could target",
                Some(ControllerRef::You),
            ),
            ("other creature that spell could target", None),
        ] {
            for ctx in [PlayerAntecedents::default(), copier_antecedents()] {
                assert!(
                    matches!(parse_for_each_object_spell_could_target(phrase, &ctx),
                Ok(("", QuantityRef::ObjectCount { filter: TargetFilter::Typed(tf) })) if tf.controller == controller)
                );
            }
        }
    }

    #[test]
    fn copy_population_binds_the_copier() {
        let (_, qty) =
            parse_for_each_object_spell_could_target(THEY_POPULATION, &copier_antecedents())
                .expect("bound copy population");
        assert_eq!(
            qty,
            QuantityRef::ObjectCount {
                filter: TargetFilter::Typed(TypedFilter {
                    type_filters: vec![TypeFilter::Creature],
                    controller: Some(ControllerRef::TriggeringPlayer),
                    properties: vec![
                        FilterProp::CouldBeTargetedByTriggeringSpell,
                        FilterProp::Another
                    ],
                })
            }
        );
    }

    #[test]
    fn parse_for_each_object_spell_could_target_covers_zada_and_ink_treader() {
        let zada = parse_for_each_object_spell_could_target(
            "other creature you control that the spell could target",
            &PlayerAntecedents::default(),
        )
        .expect("zada for-each count");
        assert!(matches!(
            zada.1,
            QuantityRef::ObjectCount {
                filter: TargetFilter::Typed(TypedFilter {
                    type_filters,
                    controller: Some(ControllerRef::You),
                    properties,
                }),
            } if type_filters == vec![TypeFilter::Creature]
                && properties.contains(&FilterProp::Another)
                && properties.contains(&FilterProp::CouldBeTargetedByTriggeringSpell)
        ));

        let ink_treader = parse_for_each_object_spell_could_target(
            "other creature that spell could target",
            &PlayerAntecedents::default(),
        )
        .expect("ink-treader for-each count");
        assert!(matches!(
            ink_treader.1,
            QuantityRef::ObjectCount {
                filter: TargetFilter::Typed(TypedFilter {
                    type_filters,
                    controller: None,
                    properties,
                }),
            } if type_filters == vec![TypeFilter::Creature]
                && properties.contains(&FilterProp::Another)
                && properties.contains(&FilterProp::CouldBeTargetedByTriggeringSpell)
        ));
    }

    /// CR 400.7 + CR 700.4 + CR 109.5: the shared death-suffix combinator returns
    /// the controller scope for all four "that died" tag forms and rejects
    /// unrelated text.
    #[test]
    fn test_parse_died_this_turn_suffix_controller_scopes() {
        assert_eq!(
            parse_died_this_turn_suffix("that died under your control this turn").unwrap(),
            ("", Some(ControllerRef::You))
        );
        assert_eq!(
            parse_died_this_turn_suffix("that died under your control").unwrap(),
            ("", Some(ControllerRef::You))
        );
        assert_eq!(
            parse_died_this_turn_suffix("that died this turn").unwrap(),
            ("", None)
        );
        assert_eq!(
            parse_died_this_turn_suffix("that died").unwrap(),
            ("", None)
        );
        assert!(parse_died_this_turn_suffix("you control").is_err());
    }

    #[test]
    fn zone_change_count_exiled_under_controller_supports_type_and_number_forms() {
        // Only Vren, the Relentless prints this shape ("...the number of creatures that were exiled under your opponents' control this turn"); the singular, "your" and artifact rows exercise the combinator's axes, not printed cards.
        for (phrase, filter, controller) in [
            (
                "creatures that were exiled under your opponents' control this turn",
                TypedFilter::creature(),
                ControllerRef::Opponent,
            ),
            (
                "creature that was exiled under your opponent's control this turn",
                TypedFilter::creature(),
                ControllerRef::Opponent,
            ),
            (
                "artifacts that were exiled under your control this turn",
                TypedFilter::new(TypeFilter::Artifact),
                ControllerRef::You,
            ),
            (
                "creatures that were exiled under your opponents\u{2019} control this turn",
                TypedFilter::creature(),
                ControllerRef::Opponent,
            ),
        ] {
            // CR 109.4: expectation built through the shared injector, which also
            // adds `InZone { Battlefield }` (== the record's `from_zone`).
            let expected_filter =
                super::super::condition::inject_controller(TargetFilter::Typed(filter), controller);
            assert!(
                matches!(&expected_filter, TargetFilter::Typed(t) if t.properties.contains(&FilterProp::InZone { zone: Zone::Battlefield })),
                "phrase {phrase:?}"
            );
            let expected = QuantityRef::ZoneChangeCountThisTurn {
                from: Some(Zone::Battlefield),
                to: Some(Zone::Exile),
                filter: expected_filter,
            };
            let (rest, quantity) = parse_number_of_inner(phrase).expect("exiled object count");
            assert_eq!(rest, "", "phrase {phrase:?}");
            assert_eq!(quantity, expected, "phrase {phrase:?}");
        }
        assert!(parse_number_of_inner(
            "creatures that were exiled under your opponents' control last turn"
        )
        .is_err());
    }

    /// CR 400.7d: each subject anaphora maps to the correct
    /// `CastManaObjectScope` — "this …"/"it"/"them"/"~" → `SelfObject`;
    /// "that …" → `TriggeringSpell`.
    #[test]
    fn test_parse_mana_spent_self_subject_scope() {
        for subj in [
            "it",
            "this spell",
            "this creature",
            "this permanent",
            "them",
            "~",
        ] {
            let (rest, scope) = parse_mana_spent_self_subject(subj).unwrap();
            assert_eq!(rest, "", "subject {subj:?} should fully consume");
            assert_eq!(scope, CastManaObjectScope::SelfObject, "subject {subj:?}");
        }
        for subj in ["that spell", "that creature"] {
            let (rest, scope) = parse_mana_spent_self_subject(subj).unwrap();
            assert_eq!(rest, "", "subject {subj:?} should fully consume");
            assert_eq!(
                scope,
                CastManaObjectScope::TriggeringSpell,
                "subject {subj:?}"
            );
        }
    }

    #[test]
    fn test_parse_quantity_fixed() {
        let (rest, q) = parse_quantity("3 damage").unwrap();
        assert_eq!(q, QuantityExpr::Fixed { value: 3 });
        assert_eq!(rest, " damage");
    }

    fn assert_lost_game_player_count(qty: QuantityRef) {
        assert_eq!(
            qty,
            QuantityRef::PlayerCount {
                filter: PlayerFilter::HasLostTheGame,
            }
        );
    }

    #[test]
    fn parse_for_each_clause_ref_handles_lost_game_player_count_surfaces() {
        for phrase in [
            "player who has lost the game",
            "players who have lost the game",
            "player that has lost the game",
            "players that have lost the game",
            "player who have lost the game",
            "players who has lost the game",
            "player that have lost the game",
            "players that has lost the game",
        ] {
            let (rest, qty) = parse_for_each_clause_ref(phrase)
                .unwrap_or_else(|_| panic!("lost-game for-each phrase should parse: {phrase}"));
            assert_eq!(rest, "", "lost-game for-each phrase should fully consume");
            assert_lost_game_player_count(qty);
        }
    }

    #[test]
    fn parse_quantity_ref_handles_lost_game_player_count_number_surfaces() {
        for phrase in [
            "the number of player who has lost the game",
            "the number of players who have lost the game",
            "the number of player that has lost the game",
            "the number of players that have lost the game",
            "the number of player who have lost the game",
            "the number of players who has lost the game",
            "the number of player that have lost the game",
            "the number of players that has lost the game",
        ] {
            let (rest, qty) = parse_quantity_ref(phrase)
                .unwrap_or_else(|_| panic!("lost-game number phrase should parse: {phrase}"));
            assert_eq!(rest, "", "lost-game number phrase should fully consume");
            assert_lost_game_player_count(qty);
        }
    }

    #[test]
    fn parse_lost_game_player_count_rejects_lost_match_phrases() {
        let (rest, qty) = parse_for_each_clause_ref("player who has lost the game")
            .expect("positive lost-game phrase should reach parser");
        assert_eq!(rest, "");
        assert_lost_game_player_count(qty);

        assert!(parse_for_each_clause_ref("player who has lost the match").is_err());
        assert!(parse_for_each_clause_ref("players who have lost the match").is_err());
    }

    fn assert_opponent_life_change_count(qty: QuantityRef, expected: PlayerFilter) {
        assert_eq!(qty, QuantityRef::PlayerCount { filter: expected });
    }

    /// CR 119.3: the all-players population composes the general per-candidate
    /// attribute predicate: `PlayerAttribute { relation: All, attr:
    /// LifeLost/GainedThisTurn, GE 1 }`.
    fn assert_all_players_life_change_count(qty: QuantityRef, attr: QuantityRef) {
        assert_eq!(
            qty,
            QuantityRef::PlayerCount {
                filter: PlayerFilter::PlayerAttribute {
                    relation: PlayerRelation::All,
                    attr: Box::new(attr),
                    comparator: Comparator::GE,
                    value: Box::new(QuantityExpr::Fixed { value: 1 }),
                },
            }
        );
    }

    fn life_lost_this_turn_attr() -> QuantityRef {
        QuantityRef::LifeLost {
            player: PlayerScope::ScopedPlayer,
            window: TurnWindow::ThisTurn,
        }
    }

    fn life_gained_this_turn_attr() -> QuantityRef {
        QuantityRef::LifeGained {
            basis: crate::types::ability::LifeGainBasis::ThisTurn(PlayerScope::ScopedPlayer),
        }
    }

    /// CR 119.3 + CR 608.2c: both populations and both life-change directions
    /// parse through one combinator. The opponent spellings keep their
    /// dedicated `PlayerFilter` wire forms; the all-players spellings compose
    /// `PlayerAttribute` over the per-candidate life-change scalar (Reaper's
    /// Scythe / Strefan, Maurer Progenitor).
    #[test]
    fn parse_for_each_life_change_players_full_surfaces() {
        for (phrase, expected) in [
            (
                "opponents who lost life this turn",
                PlayerFilter::OpponentLostLife,
            ),
            (
                "opponent who lost life this turn",
                PlayerFilter::OpponentLostLife,
            ),
            (
                "of your opponents who lost life this turn",
                PlayerFilter::OpponentLostLife,
            ),
            (
                "of opponents who gained life this turn",
                PlayerFilter::OpponentGainedLife,
            ),
            (
                "of your opponent who gained life this turn",
                PlayerFilter::OpponentGainedLife,
            ),
            (
                "opponents who gained life this turn",
                PlayerFilter::OpponentGainedLife,
            ),
        ] {
            let (rest, qty) = parse_for_each_clause_ref_complete(phrase)
                .unwrap_or_else(|_| panic!("life-change phrase should parse: {phrase}"));
            assert_eq!(rest, "", "life-change phrase should fully consume");
            assert_opponent_life_change_count(qty, expected);
        }

        for (phrase, attr) in [
            ("player who lost life this turn", life_lost_this_turn_attr()),
            (
                "players who lost life this turn",
                life_lost_this_turn_attr(),
            ),
            (
                "player who gained life this turn",
                life_gained_this_turn_attr(),
            ),
            (
                "players who gained life this turn",
                life_gained_this_turn_attr(),
            ),
        ] {
            let (rest, qty) = parse_for_each_clause_ref_complete(phrase)
                .unwrap_or_else(|_| panic!("life-change phrase should parse: {phrase}"));
            assert_eq!(rest, "", "life-change phrase should fully consume");
            assert_all_players_life_change_count(qty, attr);
        }
    }

    #[test]
    fn parse_for_each_life_change_players_rejects_suffix_and_wrong_duration() {
        // Positive reach guard: the opponent spelling (whose possessive prefix
        // the all-players spelling must NOT inherit) parses in this same test.
        let (rest, qty) = parse_for_each_clause_ref_complete("opponent who lost life this turn")
            .expect("positive life-change phrase should reach parser");
        assert_eq!(rest, "");
        assert_opponent_life_change_count(qty, PlayerFilter::OpponentLostLife);

        assert!(parse_for_each_clause_ref_complete(
            "opponent who lost life this turn and controls a creature"
        )
        .is_err());
        assert!(parse_for_each_clause_ref_complete("opponent who lost life this game").is_err());
        assert!(parse_for_each_clause_ref_complete("opponents who gained life this game").is_err());
        // The all-players spelling rejects the same non-this-turn durations and
        // unmodeled qualifiers, so it cannot smuggle an unrelated clause in.
        assert!(parse_for_each_clause_ref_complete("player who lost life this game").is_err());
        assert!(parse_for_each_clause_ref_complete("players who gained life last turn").is_err());
        assert!(parse_for_each_clause_ref_complete(
            "player who lost life this turn and controls a creature"
        )
        .is_err());
        // CR 119.3: the "of your "/"of " possessive is opponent-only grammar
        // ("for each of your opponents who …"); the all-players spelling is
        // bare, so the possessive forms must NOT parse (no card prints them).
        assert!(
            parse_for_each_clause_ref_complete("of your players who lost life this turn").is_err()
        );
        assert!(
            parse_for_each_clause_ref_complete("of your player who gained life this turn").is_err()
        );
        assert!(
            parse_for_each_clause_ref_complete("of players who gained life this turn").is_err()
        );
    }

    #[test]
    fn parse_object_property_aggregate_greatest_power() {
        let (rest, q) =
            parse_quantity_ref("the greatest power among dinosaurs you control").unwrap();
        assert_eq!(rest, "");
        assert!(matches!(
            q,
            QuantityRef::PropertyAggregate(ref aggregate)
                if aggregate.function() == AggregateFunction::Max
                    && aggregate.property() == ObjectProperty::Power
        ));
    }

    /// CR 702.167c: the craft-material noun phrase recognizes every self-anaphor
    /// variant ("it" / "~" / "this <noun>") and rejects unrelated exile phrases.
    #[test]
    fn parse_craft_materials_filter_anaphors() {
        for phrase in [
            "the exiled card used to craft it",
            "the exiled cards used to craft it",
            "the exiled cards used to craft ~",
            "the exiled cards used to craft this creature",
            "the exiled cards used to craft this permanent",
            "the exiled cards used to craft this artifact",
        ] {
            let (rest, filter) = parse_craft_materials_filter(phrase)
                .unwrap_or_else(|e| panic!("craft phrase {phrase:?} should parse: {e:?}"));
            assert_eq!(rest, "", "craft phrase {phrase:?} must fully consume");
            assert_eq!(filter, linked_exile_owned_filter(), "phrase {phrase:?}");
        }
        // Bare exile anaphors (no "used to craft") must NOT match the craft form.
        assert!(parse_craft_materials_filter("the exiled cards").is_err());
        assert!(parse_craft_materials_filter("those exiled cards").is_err());
    }

    /// CR 702.167c + CR 208.1: "the total power of the exiled cards used to craft
    /// it" routes to the linked-exile aggregate, NOT the tracked-set anaphor
    /// (Mastercraft Raptor). The shared "the exiled cards" prefix must resolve to
    /// the craft pool when the craft suffix follows.
    #[test]
    fn parse_total_power_of_craft_materials_is_aggregate() {
        let (rest, q) =
            parse_quantity_ref("the total power of the exiled cards used to craft it").unwrap();
        assert_eq!(rest, "");
        match q {
            QuantityRef::PropertyAggregate(aggregate)
                if aggregate.function() == AggregateFunction::Sum
                    && aggregate.property() == ObjectProperty::Power =>
            {
                assert_eq!(
                    aggregate.source(),
                    &CardTypeSetSource::Objects {
                        filter: linked_exile_owned_filter()
                    }
                )
            }
            other => panic!("expected craft-material power aggregate, got {other:?}"),
        }
    }

    /// CR 608.2c + CR 208.1: the "this way" anaphor in "the total power of the
    /// cards exiled this way" reads the most recent chain tracked set (Stitcher
    /// Geralf) — the set the earlier text published — not the linked-exile craft
    /// pool.
    #[test]
    fn parse_total_power_of_cards_exiled_this_way_is_tracked_set_aggregate() {
        use crate::types::ability::TrackedAnaphorSource;

        for phrase in [
            "the total power of the cards exiled this way",
            "the total power of cards exiled this way",
            "the total power of the card exiled this way",
            "the total power of card exiled this way",
        ] {
            let (rest, q) = parse_quantity_ref(phrase)
                .unwrap_or_else(|e| panic!("tracked-set phrase {phrase:?} should parse: {e:?}"));
            assert_eq!(rest, "", "tracked-set phrase {phrase:?} must fully consume");
            assert_eq!(
                q,
                QuantityRef::PropertyAggregate(
                    crate::types::ability::PropertyAggregate::new(
                        AggregateFunction::Sum,
                        ObjectProperty::Power,
                        crate::types::ability::CardTypeSetSource::TrackedSet {
                            set: TrackedAnaphorSource::ChainSet,
                            caused_by: None,
                            filter: None
                        }
                    )
                    .expect("statically valid property aggregate")
                ),
                "phrase {phrase:?}"
            );
        }
    }

    /// CR 608.2c + CR 701.21a: the agent an interposed pronoun names between
    /// the noun and the participle — "the creature YOU sacrificed this way"
    /// (Danse Macabre) — is threaded into the tracked-set aggregate as a
    /// member filter, so the resolver counts only that agent's members. The
    /// unnamed shape keeps `filter: None`.
    #[test]
    fn agent_interposed_anaphor_threads_member_filter() {
        use crate::types::ability::{
            CardTypeSetSource, ControllerRef, TargetFilter, TrackedAnaphorSource, TypedFilter,
        };

        for (phrase, expected) in [
            (
                "the total power of the creature you sacrificed this way",
                ControllerRef::You,
            ),
            (
                "the total power of the creatures they exiled this way",
                ControllerRef::ScopedPlayer,
            ),
        ] {
            let (rest, q) = parse_quantity_ref(phrase)
                .unwrap_or_else(|e| panic!("agent phrase {phrase:?} should parse: {e:?}"));
            assert_eq!(rest, "", "agent phrase {phrase:?} must fully consume");
            match q {
                QuantityRef::PropertyAggregate(aggregate) => {
                    assert_eq!(aggregate.function(), AggregateFunction::Sum);
                    assert_eq!(aggregate.property(), ObjectProperty::Power);
                    assert_eq!(
                        aggregate.source(),
                        &CardTypeSetSource::TrackedSet {
                            set: TrackedAnaphorSource::ChainSet,
                            caused_by: None,
                            filter: Some(TargetFilter::Typed(
                                TypedFilter::card().controller(expected)
                            )),
                        },
                        "phrase {phrase:?}"
                    );
                }
                other => panic!("expected filtered TrackedSet aggregate, got {other:?}"),
            }
        }

        // Negative: the same anaphor with NO interposed agent keeps
        // `filter: None` — the restriction appears only when named.
        let (rest, q) = parse_quantity_ref("the total power of the cards sacrificed this way")
            .expect("agentless anaphor parses");
        assert_eq!(rest, "");
        match q {
            QuantityRef::PropertyAggregate(aggregate) => {
                assert!(matches!(
                    aggregate.source(),
                    CardTypeSetSource::TrackedSet {
                        set: TrackedAnaphorSource::ChainSet,
                        caused_by: None,
                        filter: None
                    }
                ));
            }
            other => panic!("expected unfiltered TrackedSet aggregate, got {other:?}"),
        }

        // Rejections: "the cards sacrificed" names no "this way" set, so it
        // is refused by both the quantity head and the event-context path;
        // the pre-nominal "the total power of the sacrificed cards" has no
        // agent position and binds no tracked set through this head either.
        assert!(parse_quantity_ref("the cards sacrificed").is_err());
        assert!(
            crate::parser::oracle_quantity::parse_event_context_quantity("the cards sacrificed")
                .is_none()
        );
        assert!(parse_quantity_ref("the total power of the sacrificed cards").is_err());

        // Hostile: "an opponent" is not a leaf in the agent grammar — only
        // the closed you/they set composes — so the interposed agent
        // position must refuse rather than minting an honorary leaf.
        assert!(
            parse_quantity_ref("the total power of the creature an opponent sacrificed this way")
                .is_err(),
            "an opponent in the agent position must refuse (NON-CLAIM, M3)"
        );
    }

    /// CR 702.167c + CR 105.1: "the number of colors among the exiled cards used
    /// to craft it" routes to the distinct-colors ref over the craft pool
    /// (Sunbird Effigy P/T).
    #[test]
    fn parse_colors_among_craft_materials_is_distinct_colors() {
        let (rest, q) =
            parse_quantity_ref("the number of colors among the exiled cards used to craft it")
                .unwrap();
        assert_eq!(rest, "");
        match q {
            QuantityRef::DistinctColorsAmong {
                source: CardTypeSetSource::Objects { filter },
            } => {
                assert_eq!(filter, linked_exile_owned_filter())
            }
            other => panic!("expected DistinctColorsAmong(Objects), got {other:?}"),
        }
    }

    /// CR 702.167c + CR 202.3: "the mana value of the exiled card used to craft
    /// it" still resolves to the linked-exile mana-value aggregate even with the
    /// craft suffix appended (Jadeheart Attendant).
    #[test]
    fn parse_mana_value_of_craft_material_is_aggregate() {
        let (rest, q) =
            parse_quantity_ref("the mana value of the exiled card used to craft it").unwrap();
        assert_eq!(rest, "");
        assert!(matches!(
            q,
            QuantityRef::PropertyAggregate(ref aggregate)
                if aggregate.function() == AggregateFunction::Sum
                    && aggregate.property() == ObjectProperty::ManaValue
        ));
    }

    #[test]
    fn parse_max_quantity_whichever_greater() {
        let (rest, qty) = parse_max_quantity(
            "2 or the greatest power among dinosaurs you control, whichever is greater",
        )
        .expect("max-of-two quantity should parse");
        assert_eq!(rest, "");
        let QuantityExpr::Max { exprs } = qty else {
            panic!("expected QuantityExpr::Max, got {qty:?}");
        };
        assert_eq!(exprs.len(), 2);
        assert!(matches!(exprs[0], QuantityExpr::Fixed { value: 2 }));
        assert!(matches!(
            &exprs[1],
            QuantityExpr::Ref {
                qty: QuantityRef::PropertyAggregate(aggregate),
            } if aggregate.function() == AggregateFunction::Max
                && aggregate.property() == ObjectProperty::Power
        ));
    }

    #[test]
    fn parse_max_quantity_rejects_bare_or() {
        assert!(parse_max_quantity("2 or the greatest power among dinosaurs you control").is_err());
    }

    #[test]
    fn parse_number_of_chosen_type_on_battlefield_global_count() {
        // CR 604.3: Caller of the Hunt — "the number of creatures of the chosen
        // type on the battlefield" is a battlefield-wide CDA count (any
        // controller), distinct from the " you control" controlled-type form.
        for text in [
            "the number of creatures of the chosen type on the battlefield",
            "the number of creatures of the chosen type",
        ] {
            let (rest, q) = parse_quantity_ref(text).unwrap();
            assert_eq!(rest, "", "{text:?} should fully consume");
            match q {
                QuantityRef::ObjectCount {
                    filter: TargetFilter::Typed(tf),
                } => {
                    assert_eq!(tf.controller, None, "{text:?}: counts every controller");
                    assert!(
                        tf.properties.contains(&FilterProp::CHOSEN_CREATURE_TYPE),
                        "{text:?}: must gate on the source's chosen creature type"
                    );
                }
                other => panic!("{text:?}: expected ObjectCount, got {other:?}"),
            }
        }
    }

    #[test]
    fn parse_number_of_type_on_battlefield_with_keyword_global_count() {
        // CR 604.3: Dauthi Warlord — "the number of creatures on the
        // battlefield with shadow" is a battlefield-wide CDA count (any
        // controller) gated on a keyword, generalized over the KEYWORDS table.
        for (text, kw) in [
            (
                "the number of creatures on the battlefield with shadow",
                Keyword::Shadow,
            ),
            (
                "the number of creatures on the battlefield with flying",
                Keyword::Flying,
            ),
        ] {
            let (rest, q) = parse_quantity_ref(text).unwrap();
            assert_eq!(rest, "", "{text:?} should fully consume");
            match q {
                QuantityRef::ObjectCount {
                    filter: TargetFilter::Typed(tf),
                } => {
                    assert_eq!(tf.controller, None, "{text:?}: counts every controller");
                    assert!(
                        tf.properties
                            .contains(&FilterProp::WithKeyword { value: kw }),
                        "{text:?}: must gate on the named keyword"
                    );
                }
                other => panic!("{text:?}: expected ObjectCount, got {other:?}"),
            }
        }
    }

    /// CR 604.1 + CR 611.3a + CR 613.4c: "for each" sibling of
    /// `parse_number_of_type_on_battlefield_with_keyword_global_count` — the
    /// dynamic-pump grammar backing Radiant, Archangel / Pride of the Clouds
    /// ("~ gets +1/+1 for each other creature on the battlefield with
    /// flying"), generalized over the KEYWORDS table and the optional
    /// "other"/"another" exclusion.
    #[test]
    fn parse_for_each_battlefield_type_with_keyword_global_count() {
        for (clause, other, kw) in [
            (
                "other creature on the battlefield with flying",
                true,
                Keyword::Flying,
            ),
            (
                "another creature on the battlefield with shadow",
                true,
                Keyword::Shadow,
            ),
            (
                "creature on the battlefield with flying",
                false,
                Keyword::Flying,
            ),
        ] {
            let (rest, q) = parse_for_each_clause_ref(clause).unwrap();
            assert_eq!(rest, "", "{clause:?} should fully consume");
            match q {
                QuantityRef::ObjectCount {
                    filter: TargetFilter::Typed(tf),
                } => {
                    assert_eq!(tf.controller, None, "{clause:?}: counts every controller");
                    assert_eq!(
                        tf.properties.contains(&FilterProp::Another),
                        other,
                        "{clause:?}: Another presence must match the other/another prefix"
                    );
                    assert!(
                        tf.properties
                            .contains(&FilterProp::WithKeyword { value: kw }),
                        "{clause:?}: must gate on the named keyword"
                    );
                }
                other => panic!("{clause:?}: expected ObjectCount, got {other:?}"),
            }
        }
    }

    /// CR 109.4 + CR 702: controller-scoped ("you control") sibling of
    /// `parse_for_each_battlefield_type_with_keyword_global_count`. Backs the
    /// class dropped before this arm existed (issue #5018): Skycat Sovereign
    /// ("for each other creature you control with flying"), Aven Gagglemaster /
    /// Aerial Assault (flying life-gain), Alert Heedbonder (vigilance), and
    /// Overgrown Battlement (defender mana). The controller must be `Some(You)`
    /// — the discriminator from the any-controller battlefield form.
    #[test]
    fn parse_for_each_controlled_type_with_keyword_scoped_count() {
        for (clause, other, kw) in [
            (
                "other creature you control with flying",
                true,
                Keyword::Flying,
            ),
            ("creature you control with flying", false, Keyword::Flying),
            (
                "creature you control with vigilance",
                false,
                Keyword::Vigilance,
            ),
            (
                "another creature you already control with defender",
                true,
                Keyword::Defender,
            ),
        ] {
            let (rest, q) = parse_for_each_clause_ref(clause).unwrap();
            assert_eq!(rest, "", "{clause:?} should fully consume");
            match q {
                QuantityRef::ObjectCount {
                    filter: TargetFilter::Typed(tf),
                } => {
                    assert_eq!(
                        tf.controller,
                        Some(ControllerRef::You),
                        "{clause:?}: 'you control' binds the count to the source controller"
                    );
                    assert_eq!(
                        tf.properties.contains(&FilterProp::Another),
                        other,
                        "{clause:?}: Another presence must match the other/another prefix"
                    );
                    assert!(
                        tf.properties
                            .contains(&FilterProp::WithKeyword { value: kw }),
                        "{clause:?}: must gate on the named keyword"
                    );
                }
                other => panic!("{clause:?}: expected ObjectCount, got {other:?}"),
            }
        }
    }

    /// CR 208.1 + CR 208.4b + CR 109.4: the shared property arm retains the
    /// candidate-relative power/base-power predicate in a controller-scoped
    /// for-each population.
    #[test]
    fn parse_for_each_controlled_type_with_base_power_property() {
        let (rest, q) = parse_for_each_clause_ref(
            "other creature you control with power greater than that creature's base power",
        )
        .unwrap();
        assert_eq!(rest, "");
        match q {
            QuantityRef::ObjectCount {
                filter: TargetFilter::Typed(tf),
            } => {
                assert_eq!(tf.controller, Some(ControllerRef::You));
                assert!(tf.properties.contains(&FilterProp::Another));
                assert!(tf.properties.contains(&FilterProp::PowerExceedsBase));
            }
            other => panic!("expected ObjectCount(Typed), got {other:?}"),
        }
    }

    /// CR 208.4b + CR 109.4 + CR 109.5: a base-P/T designation in the controller-scoped
    /// for-each population contributes both exact base-scope props (Duskana,
    /// the Rage Mother: "for each creature you control with base power and
    /// toughness 2/2").
    #[test]
    fn parse_for_each_controlled_type_with_base_pt_designation() {
        let (rest, q) =
            parse_for_each_clause_ref("creature you control with base power and toughness 2/2")
                .unwrap();
        assert_eq!(rest, "");
        let base_eq = |stat| FilterProp::PtComparison {
            stat,
            scope: crate::types::ability::PtValueScope::Base,
            comparator: Comparator::EQ,
            value: QuantityExpr::Fixed { value: 2 },
        };
        match q {
            QuantityRef::ObjectCount {
                filter: TargetFilter::Typed(tf),
            } => {
                assert_eq!(tf.controller, Some(ControllerRef::You));
                assert_eq!(
                    tf.properties,
                    vec![base_eq(PtStat::Power), base_eq(PtStat::Toughness)]
                );
            }
            other => panic!("expected ObjectCount(Typed), got {other:?}"),
        }
    }

    /// CR 208.4b + CR 608.2c: nested negation and unrelated disjunction do not
    /// establish the direct comparison provenance used by "the difference".
    #[test]
    fn nested_filter_properties_do_not_bind_difference() {
        let negated = FilterProp::Not {
            prop: Box::new(FilterProp::PowerExceedsBase),
        };
        let unrelated_or = FilterProp::AnyOf {
            props: vec![FilterProp::PowerExceedsBase, FilterProp::Token],
        };
        assert!(difference_expr_for_direct_property(&negated).is_none());
        assert!(difference_expr_for_direct_property(&unrelated_or).is_none());
        assert!(difference_expr_for_direct_property(&FilterProp::PowerExceedsBase).is_some());
    }

    /// CR 604.3 + CR 109.4: opponent-controlled and chosen-player CDA counts.
    #[test]
    fn parse_number_of_controlled_type_opponent_and_chosen_player_cda() {
        let (rest, q) = parse_quantity_ref("the number of Swamps your opponents control").unwrap();
        assert_eq!(rest, "");
        match q {
            QuantityRef::ObjectCount {
                filter: TargetFilter::Typed(tf),
            } => {
                assert_eq!(tf.controller, Some(ControllerRef::Opponent));
                assert!(tf
                    .type_filters
                    .contains(&TypeFilter::Subtype("Swamp".into())));
            }
            other => panic!("expected ObjectCount, got {other:?}"),
        }

        let (rest, q) =
            parse_quantity_ref("the number of tapped lands the chosen player controls").unwrap();
        assert_eq!(rest, "");
        match q {
            QuantityRef::ObjectCount {
                filter: TargetFilter::Typed(tf),
            } => {
                assert_eq!(tf.controller, Some(ControllerRef::SourceChosenPlayer));
                assert!(tf.type_filters.contains(&TypeFilter::Land));
                assert!(tf.properties.contains(&FilterProp::Tapped));
            }
            other => panic!("expected ObjectCount, got {other:?}"),
        }
    }

    /// CR 109.4: controller-scoped "the number of <type> <controller> with
    /// <keyword>" count — the keyword-qualified sibling of
    /// `parse_number_of_controlled_type`, generalized over the controller axis
    /// (you control / your opponents control) and the KEYWORDS table. Backs
    /// Axebane Guardian, Doorkeeper, Coral Colony, and Vent Sentinel.
    #[test]
    fn parse_number_of_controlled_type_with_keyword_scoped_count() {
        for (clause, ctrl, kw) in [
            (
                "the number of creatures you control with defender",
                ControllerRef::You,
                Keyword::Defender,
            ),
            (
                "the number of creatures your opponents control with flying",
                ControllerRef::Opponent,
                Keyword::Flying,
            ),
        ] {
            let (rest, q) = parse_quantity_ref(clause).unwrap();
            assert_eq!(rest, "", "{clause:?} should fully consume");
            match q {
                QuantityRef::ObjectCount {
                    filter: TargetFilter::Typed(tf),
                } => {
                    assert_eq!(tf.controller, Some(ctrl), "{clause:?}: controller scope");
                    assert!(
                        tf.properties
                            .contains(&FilterProp::WithKeyword { value: kw }),
                        "{clause:?}: must gate on the named keyword"
                    );
                }
                other => panic!("{clause:?}: expected ObjectCount, got {other:?}"),
            }
        }
    }

    /// CR 121.1 + CR 102.2/102.3: extrema select one player's draw tally,
    /// while the existing opponents' sum and controller forms stay distinct.
    #[test]
    fn issue_9887_extremum_cards_drawn_axes_and_neighbors() {
        for adjective in ["greatest", "highest", "largest"] {
            for (subject, player) in [
                (
                    "an opponent",
                    PlayerScope::Opponent {
                        aggregate: AggregateFunction::Max,
                    },
                ),
                (
                    "a player",
                    PlayerScope::AllPlayers {
                        aggregate: AggregateFunction::Max,
                        exclude: None,
                    },
                ),
            ] {
                for verb in ["has drawn", "drew"] {
                    let text =
                        format!("the {adjective} number of cards {subject} {verb} this turn");
                    assert_eq!(
                        parse_quantity_ref(&text),
                        Ok((
                            "",
                            QuantityRef::CardsDrawnThisTurn {
                                player: player.clone(),
                            },
                        )),
                        "{text}"
                    );
                }
            }
        }
        for (text, player) in [
            (
                "the number of cards your opponents have drawn this turn",
                PlayerScope::Opponent {
                    aggregate: AggregateFunction::Sum,
                },
            ),
            (
                "the number of cards you've drawn this turn",
                PlayerScope::Controller,
            ),
        ] {
            assert_eq!(
                parse_quantity_ref(text),
                Ok(("", QuantityRef::CardsDrawnThisTurn { player })),
                "{text}"
            );
        }
    }

    #[test]
    fn issue_9887_extremum_cards_drawn_rejects_near_misses() {
        for text in [
            "the greatest number of cards an opponent has discarded this turn",
            "the greatest number of cards an opponent has drawn last turn",
            "the least number of cards an opponent has drawn this turn",
            "the greatest number of cards an opponent has drawn this turn ever",
            "the greatest number of cards an opponent has drawn this turn among your opponents",
        ] {
            let positive = "the greatest number of cards an opponent has drawn this turn";
            let expected = QuantityRef::CardsDrawnThisTurn {
                player: PlayerScope::Opponent {
                    aggregate: AggregateFunction::Max,
                },
            };
            assert_eq!(parse_quantity_ref(positive), Ok(("", expected.clone())));
            assert_eq!(
                crate::parser::oracle_quantity::parse_quantity_ref_with_context(
                    positive,
                    &mut ParseContext::default(),
                ),
                Some(expected),
                "positive bridge reach guard for {text}"
            );
            assert!(parse_quantity_ref_complete(text).is_err(), "{text}");
            assert_eq!(
                crate::parser::oracle_quantity::parse_quantity_ref_with_context(
                    text,
                    &mut ParseContext::default(),
                ),
                None,
                "{text}"
            );
        }
    }

    #[test]
    fn issue_9887_extremum_cards_drawn_retains_dangling_tail() {
        let positive = "the greatest number of cards an opponent has drawn this turn";
        let expected = QuantityRef::CardsDrawnThisTurn {
            player: PlayerScope::Opponent {
                aggregate: AggregateFunction::Max,
            },
        };
        assert_eq!(parse_quantity_ref(positive), Ok(("", expected.clone())));
        assert_eq!(
            crate::parser::oracle_quantity::parse_quantity_ref_with_context(
                positive,
                &mut ParseContext::default(),
            ),
            Some(expected.clone())
        );
        let dangling = format!("{positive} plus one");
        assert_eq!(
            parse_quantity_ref(&dangling),
            Ok((" plus one", expected)),
            "nom must preserve the unread suffix for its caller"
        );
        assert_eq!(
            crate::parser::oracle_quantity::parse_quantity_ref_with_context(
                &dangling,
                &mut ParseContext::default(),
            ),
            None,
            "the production bridge must not publish the supported prefix alone"
        );
        assert_eq!(
            crate::parser::oracle_quantity::parse_cda_quantity(&dangling),
            Some(QuantityExpr::Offset {
                inner: Box::new(QuantityExpr::Ref {
                    qty: QuantityRef::CardsDrawnThisTurn {
                        player: PlayerScope::Opponent {
                            aggregate: AggregateFunction::Max,
                        },
                    },
                }),
                offset: 1,
            }),
            "the expression layer must compose the entire supported addition"
        );
    }

    #[test]
    fn issue_9887_extremum_cards_drawn_capitalized_replacement() {
        let line = "This creature enters with a number of +1/+1 counters on it equal to the greatest number of cards an opponent has drawn this turn.";
        for text in [line.to_string(), line.to_uppercase()] {
            let definition =
                crate::parser::oracle_replacement::parse_replacement_line(&text, "Thought Sponge")
                    .expect("the replacement entry point normalizes capitalization");
            let execute = definition.execute.expect("entry execute ability");
            assert_eq!(
                &*execute.effect,
                &crate::types::ability::Effect::PutCounter {
                    target: TargetFilter::SelfRef,
                    counter_type: CounterType::Plus1Plus1,
                    count: QuantityExpr::Ref {
                        qty: QuantityRef::CardsDrawnThisTurn {
                            player: PlayerScope::Opponent {
                                aggregate: AggregateFunction::Max,
                            },
                        },
                    },
                }
            );
        }
    }

    /// CR 121.1 + CR 604.3: cards drawn this turn as a CDA quantity (Duelist of the Mind).
    #[test]
    fn parse_number_of_cards_drawn_this_turn_cda() {
        for text in [
            "the number of cards you've drawn this turn",
            "the number of cards you have drawn this turn",
        ] {
            let (rest, q) = parse_quantity_ref(text).unwrap();
            assert_eq!(rest, "", "{text:?} should fully consume");
            assert_eq!(
                q,
                QuantityRef::CardsDrawnThisTurn {
                    player: PlayerScope::Controller,
                },
                "{text:?}"
            );
        }
    }

    /// CR 121.1 + CR 102.2/102.3: the opponents'-draw form must parse to a
    /// SUM-across-opponents scope, both bare (for-each cost-mod path, Heliod,
    /// the Warped Eclipse) and behind "the number of". The controller forms must
    /// still resolve to `Controller` (regression lock against the opponents arm
    /// shadowing them).
    #[test]
    fn parse_cards_drawn_this_turn_opponents_sum_and_controller_regression() {
        // Bare opponents form — reachable only via the new top-level arm.
        for text in [
            "cards your opponents have drawn this turn",
            "the number of cards your opponents have drawn this turn",
        ] {
            let (rest, q) = parse_quantity_ref(text).unwrap();
            assert_eq!(rest, "", "{text:?} should fully consume");
            assert_eq!(
                q,
                QuantityRef::CardsDrawnThisTurn {
                    player: PlayerScope::Opponent {
                        aggregate: AggregateFunction::Sum,
                    },
                },
                "{text:?} must be opponents' SUM, not ObjectCount or Controller"
            );
        }

        // Controller forms (bare + the-number-of) still resolve to Controller.
        for text in [
            "cards drawn this turn",
            "cards you've drawn this turn",
            "cards you have drawn this turn",
            "the number of cards you've drawn this turn",
            "the number of cards you have drawn this turn",
        ] {
            let (rest, q) = parse_quantity_ref(text).unwrap();
            assert_eq!(rest, "", "{text:?} should fully consume");
            assert_eq!(
                q,
                QuantityRef::CardsDrawnThisTurn {
                    player: PlayerScope::Controller,
                },
                "{text:?} must remain Controller-scoped"
            );
        }
    }

    /// CR 508.1a + CR 613.4c: the distributive attack-history phrase must
    /// retain its recipient identity instead of counting every attack made by
    /// the ability controller (Moraug's static clause).
    #[test]
    fn parse_for_each_recipient_attack_count_is_recipient_relative() {
        for text in [
            "time it has attacked this turn",
            "times they have attacked this turn",
        ] {
            let (rest, quantity) = parse_for_each_clause_ref_complete(text)
                .unwrap_or_else(|_| panic!("{text:?} should parse"));
            assert_eq!(rest, "", "{text:?} should fully consume");
            assert_eq!(
                quantity,
                QuantityRef::AttackedThisTurn {
                    scope: CountScope::All,
                    filter: Some(TargetFilter::Typed(TypedFilter::creature().properties(
                        vec![FilterProp::Not {
                            prop: Box::new(FilterProp::Another),
                        }]
                    ),)),
                },
                "{text:?} must retain recipient-relative identity"
            );
        }
    }

    /// CR 603.2 + CR 603.3: the repeat count is bounded by the triggering
    /// spell, not by whatever was cast later while its trigger waited on the
    /// stack (Thousand-Year Storm).
    #[test]
    fn parse_for_each_spells_before_triggering_spell_keeps_history_boundary() {
        let (rest, quantity) = parse_for_each_clause_ref_complete(
            "other instant and sorcery spells you've cast before it this turn",
        )
        .expect("trigger-bound spell history should parse");
        assert_eq!(rest, "");
        assert_eq!(
            quantity,
            QuantityRef::SpellsCastBeforeTriggeringSpell {
                scope: CountScope::Controller,
                filter: Some(TargetFilter::Or {
                    filters: vec![
                        TargetFilter::Typed(TypedFilter::new(TypeFilter::Instant)),
                        TargetFilter::Typed(TypedFilter::new(TypeFilter::Sorcery)),
                    ],
                }),
            }
        );
    }

    /// CR 109.5 + CR 121.1: "that player" in a per-player effect is a
    /// recipient-scoped draw count. The this-turn boundary must remain exact.
    #[test]
    fn parse_cards_drawn_this_turn_scoped_player() {
        for text in [
            "cards that player has drawn this turn",
            "the number of cards that player has drawn this turn",
        ] {
            let (rest, q) = parse_quantity_ref_complete(text).unwrap();
            assert_eq!(rest, "", "{text:?} should fully consume");
            assert_eq!(
                q,
                QuantityRef::CardsDrawnThisTurn {
                    player: PlayerScope::ScopedPlayer,
                },
                "{text:?} must bind to the live scoped player"
            );
        }

        assert!(
            parse_quantity_ref_complete("the number of cards that player has drawn last turn")
                .is_err(),
            "the this-turn arm must not accept a different time window"
        );

        let (rest, q) =
            parse_quantity_ref_complete("the number of cards that player has drawn this turn")
                .unwrap();
        assert_eq!(rest, "", "this-turn reach guard should fully consume");
        assert_eq!(
            q,
            QuantityRef::CardsDrawnThisTurn {
                player: PlayerScope::ScopedPlayer,
            },
            "the guarded this-turn form must remain reachable"
        );
    }

    /// CR 601.2f: the for-each cost-mod path (Heliod) routes "card your opponents
    /// have drawn this turn" through `parse_for_each_clause`. Previously this fell
    /// to `None`/`ObjectCount{Card}`; it must now yield the opponents' SUM ref.
    #[test]
    fn parse_for_each_clause_opponents_cards_drawn() {
        use crate::parser::oracle_quantity::parse_for_each_clause;

        let qty = parse_for_each_clause("card your opponents have drawn this turn");
        assert_eq!(
            qty,
            Some(QuantityRef::CardsDrawnThisTurn {
                player: PlayerScope::Opponent {
                    aggregate: AggregateFunction::Sum,
                },
            }),
            "for-each over opponents' draws must yield the SUM-scoped ref, not None/ObjectCount"
        );
    }

    /// End-to-end: CDA static lines must lower once the quantity arms parse.
    #[test]
    fn parse_cda_static_lines_opponent_drawn_and_chosen_player() {
        use crate::parser::oracle_static::parse_static_line;

        for line in [
            "~'s power is equal to the number of cards you've drawn this turn.",
            "~'s power is equal to the number of tapped lands the chosen player controls.",
            "~'s power and toughness are each equal to 2 plus the number of Swamps your opponents control.",
        ] {
            let def = parse_static_line(line).unwrap_or_else(|| panic!("{line:?} should parse"));
            assert!(
                def.characteristic_defining,
                "{line:?} should be a CDA"
            );
            assert!(
                !def.modifications.is_empty(),
                "{line:?} should emit dynamic P/T mods"
            );
        }
    }

    #[test]
    fn parse_for_each_attached_to_source_two_kinds() {
        // CR 301.5 + CR 303.4: Kellan, the Fae-Blooded — "for each Aura and
        // Equipment attached to ~". Composes a typed AnyOf over Aura/Equipment
        // subtypes with the new `AttachedToSource` filter prop.
        let (rest, q) = parse_for_each_clause_ref("aura and equipment attached to ~").unwrap();
        assert_eq!(rest, "");
        match q {
            QuantityRef::ObjectCount { filter } => match filter {
                TargetFilter::Typed(TypedFilter {
                    type_filters,
                    controller,
                    properties,
                }) => {
                    assert_eq!(controller, None);
                    assert_eq!(
                        properties,
                        vec![FilterProp::AttachedTo {
                            to: AttachmentReferent::Source
                        }]
                    );
                    assert_eq!(
                        type_filters,
                        vec![TypeFilter::AnyOf(vec![
                            TypeFilter::Subtype("Aura".into()),
                            TypeFilter::Subtype("Equipment".into())
                        ])]
                    );
                }
                other => panic!("expected Typed filter, got {other:?}"),
            },
            other => panic!("expected ObjectCount, got {other:?}"),
        }
    }

    #[test]
    fn parse_for_each_attached_to_source_single_kind() {
        // Single-subtype variant: "for each Aura attached to ~" — proves the
        // combinator handles singular type lists without an outer `AnyOf`.
        let (rest, q) = parse_for_each_clause_ref("aura attached to ~").unwrap();
        assert_eq!(rest, "");
        match q {
            QuantityRef::ObjectCount { filter } => match filter {
                TargetFilter::Typed(TypedFilter {
                    type_filters,
                    controller,
                    properties,
                }) => {
                    assert_eq!(controller, None);
                    assert_eq!(
                        properties,
                        vec![FilterProp::AttachedTo {
                            to: AttachmentReferent::Source
                        }]
                    );
                    assert_eq!(type_filters, vec![TypeFilter::Subtype("Aura".into())]);
                }
                other => panic!("expected Typed filter, got {other:?}"),
            },
            other => panic!("expected ObjectCount, got {other:?}"),
        }
    }

    #[test]
    fn parse_for_each_attached_to_recipient_two_kinds_strong_back() {
        // CR 301.5 + CR 303.4 + CR 613.4c: Strong Back's "Enchanted creature
        // gets +2/+2 for each Aura and Equipment attached to it." The pronoun
        // "it" refers to the *enchanted creature* (the per-recipient host of
        // the Aura's continuous boost), not to the static's source. The
        // combinator must emit `AttachedToRecipient`, distinct from Kellan's
        // self-relative `AttachedToSource`.
        let (rest, q) = parse_for_each_clause_ref("aura and equipment attached to it").unwrap();
        assert_eq!(rest, "");
        match q {
            QuantityRef::ObjectCount { filter } => match filter {
                TargetFilter::Typed(TypedFilter {
                    type_filters,
                    controller,
                    properties,
                }) => {
                    assert_eq!(controller, None);
                    assert_eq!(
                        properties,
                        vec![FilterProp::AttachedTo {
                            to: AttachmentReferent::Recipient
                        }]
                    );
                    assert_eq!(
                        type_filters,
                        vec![TypeFilter::AnyOf(vec![
                            TypeFilter::Subtype("Aura".into()),
                            TypeFilter::Subtype("Equipment".into())
                        ])]
                    );
                }
                other => panic!("expected Typed filter, got {other:?}"),
            },
            other => panic!("expected ObjectCount, got {other:?}"),
        }
    }

    #[test]
    fn parse_attachment_referent_prop_enchanted_player() {
        // CR 303.4b + CR 303.4m: "the object or player an Aura is attached to is
        // called enchanted", and "enchanted [object or player]" in a permanent's
        // ability names whatever that permanent is attached to. The shared
        // referent map already carries this value for the anaphoric "them" /
        // "that player" arms; the literal "enchanted player" phrase is the same
        // referent and must map to the same typed value (Curse of Misfortunes'
        // "a Curse attached to enchanted player" reference population).
        let (rest, prop) = parse_attachment_referent_prop(" attached to enchanted player").unwrap();
        assert_eq!(rest, "");
        assert_eq!(
            prop,
            FilterProp::AttachedTo {
                to: AttachmentReferent::Player {
                    player: ControllerRef::EnchantedPlayer
                }
            }
        );
    }

    #[test]
    fn parse_enchanted_player_attachment_tail_stops_at_clause_boundary() {
        // The tail combinator is also called directly by the type-phrase suffix
        // cascade, where it is handed trimmed text and must leave the following
        // clause for the enclosing parser.
        let (rest, prop) = parse_enchanted_player_attachment_tail(
            "attached to enchanted player, put it onto the battlefield",
        )
        .unwrap();
        assert_eq!(rest, ", put it onto the battlefield");
        assert_eq!(
            prop,
            FilterProp::AttachedTo {
                to: AttachmentReferent::Player {
                    player: ControllerRef::EnchantedPlayer
                }
            }
        );
        // Sibling: an OBJECT referent ("enchanted creature") is a different
        // population and stays out of this phrase.
        assert!(
            parse_enchanted_player_attachment_tail("attached to enchanted creature").is_err(),
            "\"enchanted creature\" must not bind the player referent"
        );
    }

    #[test]
    fn parse_for_each_attached_to_recipient_single_kind() {
        // CR 303.4 + CR 613.4c: Single-subtype variant ("for each Aura
        // attached to it" — Auramancer's Guise / Gatherer of Graces /
        // Graceblade Artisan family). Confirms the singular path also emits
        // `AttachedToRecipient`.
        let (rest, q) = parse_for_each_clause_ref("aura attached to it").unwrap();
        assert_eq!(rest, "");
        match q {
            QuantityRef::ObjectCount { filter } => match filter {
                TargetFilter::Typed(TypedFilter {
                    type_filters,
                    controller,
                    properties,
                }) => {
                    assert_eq!(controller, None);
                    assert_eq!(
                        properties,
                        vec![FilterProp::AttachedTo {
                            to: AttachmentReferent::Recipient
                        }]
                    );
                    assert_eq!(type_filters, vec![TypeFilter::Subtype("Aura".into())]);
                }
                other => panic!("expected Typed filter, got {other:?}"),
            },
            other => panic!("expected ObjectCount, got {other:?}"),
        }
    }

    #[test]
    fn parse_for_each_attached_to_source_gendered_animate_pronoun() {
        // CR 301.5a + CR 303.4: MSH/Marvel templates phrase the attachment count
        // with the source-anaphoric gendered pronoun "him"/"her"
        // (Winter Soldier "for each Equipment attached to him"). These denote the
        // SAME object id as `~`, so the combinator must emit `AttachedToSource`.
        // Fail-before: no "attached to him/her" arm → Err.
        for pronoun in ["him", "her"] {
            let clause = format!("equipment attached to {pronoun}");
            let (rest, q) = parse_for_each_clause_ref(&clause)
                .unwrap_or_else(|e| panic!("expected Ok for {clause:?}, got {e:?}"));
            assert_eq!(rest, "", "remainder for {clause:?}");
            match q {
                QuantityRef::ObjectCount { filter } => match filter {
                    TargetFilter::Typed(TypedFilter {
                        type_filters,
                        controller,
                        properties,
                    }) => {
                        assert_eq!(controller, None, "controller for {clause:?}");
                        assert_eq!(
                            properties,
                            vec![FilterProp::AttachedTo {
                                to: AttachmentReferent::Source
                            }],
                            "properties for {clause:?}"
                        );
                        assert_eq!(
                            type_filters,
                            vec![TypeFilter::Subtype("Equipment".into())],
                            "type_filters for {clause:?}"
                        );
                    }
                    other => panic!("expected Typed filter for {clause:?}, got {other:?}"),
                },
                other => panic!("expected ObjectCount for {clause:?}, got {other:?}"),
            }
        }
    }

    #[test]
    fn parse_for_each_attached_to_them_not_source_bound() {
        // Positive control: the same combinator on the same type, with the
        // source referent, does bind to the source — so the negative below is
        // a real discrimination, not an unreachable parser.
        let (rest, source_bound) = parse_for_each_attached_to_source("curse attached to ~")
            .expect("\"attached to ~\" binds to the source");
        assert_eq!(rest, "");
        assert!(
            matches!(
                &source_bound,
                QuantityRef::ObjectCount {
                    filter: TargetFilter::Typed(TypedFilter { properties, .. }),
                } if properties.contains(&FilterProp::AttachedTo { to: AttachmentReferent::Source })
            ),
            "got {source_bound:?}"
        );
        // CR 301.5a + CR 303.4: the singular-they "them" is recipient-anaphoric for
        // player-enchanting Auras (Curse of Thirst: "Curses attached to them" = the
        // enchanted player), so it must NOT bind to the source. The gendered arm
        // deliberately omits "them"; this combinator therefore does not produce an
        // AttachedToSource count for it (the clause is left unconsumed). Guards
        // against a future re-add that would silently count the wrong object set.
        let result = parse_for_each_attached_to_source("curse attached to them");
        match result {
            Err(_) => {}
            Ok((rest, q)) => {
                // If some other arm consumes it, it must not be AttachedToSource.
                if let QuantityRef::ObjectCount {
                    filter: TargetFilter::Typed(TypedFilter { properties, .. }),
                } = &q
                {
                    assert!(
                        !properties.contains(&FilterProp::AttachedTo { to: AttachmentReferent::Source }),
                        "\"attached to them\" must not bind to the source, got {q:?} (rest {rest:?})"
                    );
                }
            }
        }
    }

    #[test]
    fn parse_for_each_attached_to_recipient_it_preserved_after_gendered_arm() {
        // Discrimination/regression: the recipient authority ("it") must stay
        // AttachedToRecipient even with the new source-pronoun arm above it.
        let (rest, q) = parse_for_each_clause_ref("aura attached to it").unwrap();
        assert_eq!(rest, "");
        match q {
            QuantityRef::ObjectCount {
                filter: TargetFilter::Typed(TypedFilter { properties, .. }),
            } => {
                assert_eq!(
                    properties,
                    vec![FilterProp::AttachedTo {
                        to: AttachmentReferent::Recipient
                    }]
                );
            }
            other => panic!("expected recipient ObjectCount, got {other:?}"),
        }
    }

    #[test]
    fn parse_for_each_attached_to_that_creature_recipient() {
        let (rest, q) = parse_for_each_clause_ref("aura attached to that creature").unwrap();
        assert_eq!(rest, "");
        match q {
            QuantityRef::ObjectCount { filter } => match filter {
                TargetFilter::Typed(TypedFilter {
                    type_filters,
                    controller,
                    properties,
                }) => {
                    assert_eq!(controller, None);
                    assert_eq!(
                        properties,
                        vec![FilterProp::AttachedTo {
                            to: AttachmentReferent::Recipient
                        }]
                    );
                    assert_eq!(type_filters, vec![TypeFilter::Subtype("Aura".into())]);
                }
                other => panic!("expected Typed filter, got {other:?}"),
            },
            other => panic!("expected ObjectCount, got {other:?}"),
        }
    }

    #[test]
    fn parse_for_each_clause_expr_other_attacking_creature_sharing_type() {
        let expr = crate::parser::oracle_quantity::parse_for_each_clause_expr(
            "other attacking creature that shares a creature type with it",
        )
        .expect("for-each expr");
        assert!(matches!(
            expr,
            QuantityExpr::Ref {
                qty: QuantityRef::ObjectCount { .. }
            }
        ));
    }

    #[test]
    fn parse_for_each_other_attacking_creature_sharing_via_oracle_quantity_fallback() {
        let qty = crate::parser::oracle_quantity::parse_for_each_clause(
            "other attacking creature that shares a creature type with it",
        )
        .expect("oracle_quantity type-phrase fallback should parse Shared Animosity for-each");
        let QuantityRef::ObjectCount { filter } = qty else {
            panic!("expected object count");
        };
        let TargetFilter::Typed(tf) = filter else {
            panic!("expected typed");
        };
        assert!(tf.properties.iter().any(|p| matches!(
            p,
            FilterProp::SharesQuality {
                quality: SharedQuality::CreatureType,
                ..
            }
        )));
    }

    /// CR 119.3 + CR 603.2c: "for each 1 life you gained/lost" — the per-1
    /// multiplier on a `Whenever you gain/lose life` trigger resolves to the
    /// triggering event's amount via `EventContextAmount` (Cradle of Vitality,
    /// Transcendence, Lich's Tomb). Without the dedicated arm the for-each parse
    /// fails and the count silently stays `Fixed{1}`.
    #[test]
    fn parse_for_each_one_life_changed_yields_event_amount() {
        use crate::parser::oracle_quantity::{parse_for_each_clause, parse_for_each_clause_expr};

        for clause in ["1 life you gained", "1 life you lost"] {
            assert_eq!(
                parse_for_each_clause(clause),
                Some(QuantityRef::EventContextAmount),
                "{clause:?} must resolve to the triggering life-change amount",
            );
        }
        // "one life you ..." spelled-out variant.
        assert_eq!(
            parse_for_each_clause("one life you lost"),
            Some(QuantityRef::EventContextAmount),
        );
        // Expr wrapper used by the for-each effect path.
        assert_eq!(
            parse_for_each_clause_expr("1 life you lost"),
            Some(QuantityExpr::Ref {
                qty: QuantityRef::EventContextAmount,
            }),
        );
    }

    /// No-regression: "life you gained/lost this turn" (no leading "1 ") must
    /// keep its duration-class lower, NOT the per-1 event-amount arm.
    #[test]
    fn parse_for_each_one_life_changed_requires_one_prefix() {
        let (rest, q) = parse_quantity_ref("life you gained this turn").unwrap();
        assert_eq!(
            q,
            QuantityRef::LifeGained {
                basis: crate::types::ability::LifeGainBasis::ThisTurn(PlayerScope::Controller)
            }
        );
        assert_eq!(rest, "");
        let (rest, q) = parse_quantity_ref("life you lost this turn").unwrap();
        assert_eq!(
            q,
            QuantityRef::LifeLost {
                player: PlayerScope::Controller,
                window: TurnWindow::ThisTurn,
            }
        );
        assert_eq!(rest, "");
    }

    /// CR 119.3: "for each 1 life … this turn" (and its spelled-out "one life"
    /// form) is the per-player life history, not the triggering event's amount.
    #[test]
    fn parse_for_each_one_life_changed_this_turn_reads_life_history() {
        let opponents = PlayerScope::Opponent {
            aggregate: AggregateFunction::Sum,
        };
        for prefix in ["1", "one"] {
            for (tail, expected) in [
                (
                    "life your opponents have lost this turn",
                    QuantityRef::LifeLost {
                        player: opponents.clone(),
                        window: TurnWindow::ThisTurn,
                    },
                ),
                (
                    "life your opponents have gained this turn",
                    QuantityRef::LifeGained {
                        basis: crate::types::ability::LifeGainBasis::ThisTurn(opponents.clone()),
                    },
                ),
                (
                    "life you lost this turn",
                    QuantityRef::LifeLost {
                        player: PlayerScope::Controller,
                        window: TurnWindow::ThisTurn,
                    },
                ),
                (
                    "life you gained this turn",
                    QuantityRef::LifeGained {
                        basis: crate::types::ability::LifeGainBasis::ThisTurn(
                            PlayerScope::Controller,
                        ),
                    },
                ),
            ] {
                let clause = format!("{prefix} {tail}");
                assert_eq!(
                    parse_for_each_clause(&clause),
                    Some(expected),
                    "{clause:?} must read this turn's life history",
                );
            }
        }
    }

    #[test]
    fn parse_for_each_other_attacking_goblin_via_type_phrase_fallback() {
        let qty = crate::parser::oracle_quantity::parse_for_each_clause("other attacking Goblin")
            .expect("oracle_quantity fallback should parse other attacking Goblin");
        assert!(matches!(
            qty,
            QuantityRef::ObjectCount {
                filter: TargetFilter::Typed(_)
            }
        ));
    }

    #[test]
    fn parse_for_each_other_attacking_creature_sharing_type_with_it() {
        use crate::types::ability::{
            ControllerRef, FilterProp, SharedQuality, SharedQualityRelation, TargetFilter,
            TypeFilter, TypedFilter,
        };
        let ctx = ParseContext {
            subject: Some(TargetFilter::Typed(
                TypedFilter::creature().controller(ControllerRef::You),
            )),
            ..Default::default()
        };
        let qty = crate::parser::oracle_quantity::parse_for_each_clause_with_context(
            "other attacking creature that shares a creature type with it",
            &ctx,
        )
        .expect("for-each clause with trigger subject");
        let QuantityRef::ObjectCount { filter } = qty else {
            panic!("expected object count");
        };
        let TargetFilter::Typed(TypedFilter {
            type_filters,
            properties,
            ..
        }) = filter
        else {
            panic!("expected typed filter");
        };
        assert_eq!(type_filters, vec![TypeFilter::Creature]);
        assert!(properties.contains(&FilterProp::Another));
        assert!(properties.contains(&FilterProp::Attacking {
            scope: Default::default(),
            defender: None
        }));
        assert!(properties.iter().any(|p| matches!(
            p,
            FilterProp::SharesQuality {
                quality: SharedQuality::CreatureType,
                reference: Some(reference),
                relation: SharedQualityRelation::Shares,
            } if matches!(reference.as_ref(), TargetFilter::TriggeringSource)
        )));
    }

    #[test]
    fn parse_for_each_other_battlefield_creature_sharing_type_with_recipient() {
        for clause in [
            "other creature on the battlefield that shares a creature type with it",
            "other creature on the battlefield that shares at least one creature type with it",
        ] {
            let (rest, q) = parse_for_each_clause_ref(clause).unwrap();
            assert_eq!(rest, "");
            match q {
                QuantityRef::ObjectCount { filter } => match filter {
                    TargetFilter::Typed(TypedFilter {
                        type_filters,
                        controller,
                        properties,
                    }) => {
                        assert_eq!(type_filters, vec![TypeFilter::Creature]);
                        assert_eq!(controller, None);
                        assert!(properties.iter().any(|prop| prop == &FilterProp::Another));
                        assert!(properties.iter().any(|prop| matches!(
                            prop,
                            FilterProp::SharesQuality {
                                quality: SharedQuality::CreatureType,
                                reference: Some(reference),
                                relation: SharedQualityRelation::Shares,
                            } if matches!(reference.as_ref(), TargetFilter::ParentTarget)
                        )));
                    }
                    other => panic!("expected Typed filter, got {other:?}"),
                },
                other => panic!("expected ObjectCount, got {other:?}"),
            }
        }
    }

    /// CR 201.2 + CR 109.4: "for each [other] <type> named <CardName> you
    /// control" must keep the `named X` qualifier AND the controller scope —
    /// not drop the whole DynamicQty. Seven Dwarves ("gets +1/+1 for each other
    /// creature named Seven Dwarves you control") regressed to a swallowed
    /// clause once the named-X terminator correctly stopped the card name at
    /// " you control": the bare-type `parse_for_each_controlled_type` arm could
    /// not reach the controller suffix past the qualifier. Tests the class:
    /// the `named X`/`other`/controller triple survives for any card name.
    #[test]
    fn parse_for_each_other_named_creature_you_control_keeps_dynamic_quantity() {
        let (rest, q) =
            parse_for_each_clause_ref("other creature named seven dwarves you control").unwrap();
        assert_eq!(rest, "");
        let QuantityRef::ObjectCount {
            filter:
                TargetFilter::Typed(TypedFilter {
                    type_filters,
                    controller,
                    properties,
                }),
        } = q
        else {
            panic!("expected ObjectCount(Typed), got {q:?}");
        };
        assert_eq!(type_filters, vec![TypeFilter::Creature]);
        assert_eq!(controller, Some(ControllerRef::You));
        assert!(properties.contains(&FilterProp::Another));
        assert!(properties.iter().any(|p| matches!(
            p,
            FilterProp::Named { name } if name == "seven dwarves"
        )));
    }

    #[test]
    fn parse_for_each_counter_added_this_turn_counts_typed_recipient() {
        let (rest, q) = parse_for_each_clause_ref(
            "+1/+1 counter you've put on creatures under your control this turn",
        )
        .unwrap();
        assert_eq!(rest, "");
        assert_eq!(
            q,
            QuantityRef::CounterAddedThisTurn {
                actor: CountScope::Controller,
                counters: crate::types::counter::CounterMatch::OfType(
                    crate::types::counter::CounterType::Plus1Plus1,
                ),
                target: TargetFilter::Typed(TypedFilter::creature().controller(ControllerRef::You)),
            }
        );
    }

    /// CR 122.1 + CR 109.4: controller-scoped "for each [other] <type> you
    /// control with a <kind> counter on it" count — delegates the counter
    /// predicate to the shared `parse_counter_suffix`, so it inherits the full
    /// typed counter grammar. Backs High Sentinels of Arashin, Armorcraft Judge,
    /// Inspiring Call.
    #[test]
    fn parse_for_each_controlled_type_with_counter_scoped_count() {
        for (clause, other) in [
            (
                "other creature you control with a +1/+1 counter on it",
                true,
            ),
            ("creature you control with a +1/+1 counter on it", false),
        ] {
            let (rest, q) = parse_for_each_clause_ref(clause).unwrap();
            assert_eq!(rest, "", "{clause:?} should fully consume");
            match q {
                QuantityRef::ObjectCount {
                    filter: TargetFilter::Typed(tf),
                } => {
                    assert_eq!(
                        tf.controller,
                        Some(ControllerRef::You),
                        "{clause:?}: scoped to the source's controller"
                    );
                    assert_eq!(
                        tf.properties
                            .iter()
                            .any(|p| matches!(p, FilterProp::Another)),
                        other,
                        "{clause:?}: Another presence must match the other/another prefix"
                    );
                    assert!(
                        tf.properties.iter().any(|p| matches!(
                            p,
                            FilterProp::Counters {
                                counters: CounterMatch::OfType(CounterType::Plus1Plus1),
                                ..
                            }
                        )),
                        "{clause:?}: must gate on the +1/+1 counter predicate"
                    );
                }
                other => panic!("{clause:?}: expected ObjectCount, got {other:?}"),
            }
        }
    }

    /// CR 109.4: the bare "for each <type> you control" arm still parses without
    /// a counter predicate — the new counter arm must not shadow it.
    #[test]
    fn parse_for_each_controlled_type_bare_still_parses_without_counter() {
        let (rest, q) = parse_for_each_clause_ref("creature you control").unwrap();
        assert_eq!(rest, "");
        match q {
            QuantityRef::ObjectCount {
                filter: TargetFilter::Typed(tf),
            } => {
                assert_eq!(tf.controller, Some(ControllerRef::You));
                assert!(
                    !tf.properties
                        .iter()
                        .any(|p| matches!(p, FilterProp::Counters { .. })),
                    "bare arm must not gate on a counter predicate"
                );
            }
            other => panic!("expected ObjectCount, got {other:?}"),
        }
    }

    #[test]
    fn parse_for_each_color_of_mana_spent_to_cast_this_spell() {
        let (rest, q) =
            parse_for_each_clause_ref("color of mana spent to cast this spell").unwrap();
        assert_eq!(rest, "");
        assert_eq!(
            q,
            QuantityRef::ManaSpentToCast {
                scope: crate::types::ability::CastManaObjectScope::SelfObject,
                metric: crate::types::ability::CastManaSpentMetric::DistinctColors
            }
        );

        let (rest, q) = parse_for_each_clause_ref("colors of mana spent to cast it").unwrap();
        assert_eq!(rest, "");
        assert_eq!(
            q,
            QuantityRef::ManaSpentToCast {
                scope: crate::types::ability::CastManaObjectScope::SelfObject,
                metric: crate::types::ability::CastManaSpentMetric::DistinctColors
            }
        );
    }

    #[test]
    fn parse_for_each_mana_spent_to_cast_it() {
        let (rest, q) = parse_for_each_clause_ref("mana spent to cast it").unwrap();
        assert_eq!(rest, "");
        assert_eq!(
            q,
            QuantityRef::ManaSpentToCast {
                scope: crate::types::ability::CastManaObjectScope::SelfObject,
                metric: crate::types::ability::CastManaSpentMetric::Total
            }
        );
    }

    #[test]
    fn parse_for_each_unspent_mana() {
        let (rest, q) = parse_for_each_clause_ref("unspent green mana you have").unwrap();
        assert_eq!(rest, "");
        assert_eq!(
            q,
            QuantityRef::UnspentMana {
                color: Some(ManaColor::Green),
            }
        );

        let (rest, q) = parse_for_each_clause_ref("unspent mana you have").unwrap();
        assert_eq!(rest, "");
        assert_eq!(q, QuantityRef::UnspentMana { color: None });

        for (word, color) in [
            ("white", ManaColor::White),
            ("blue", ManaColor::Blue),
            ("black", ManaColor::Black),
            ("red", ManaColor::Red),
            ("green", ManaColor::Green),
        ] {
            let input = format!("unspent {word} mana you have");
            let (rest, q) = parse_for_each_clause_ref(&input)
                .unwrap_or_else(|_| panic!("failed to parse {input:?}"));
            assert_eq!(rest, "", "{input:?} left remainder {rest:?}");
            assert_eq!(
                q,
                QuantityRef::UnspentMana { color: Some(color) },
                "wrong ref for {input:?}"
            );
        }
    }

    /// CR 106.3 + CR 201.5: the clause reads the trigger's own source, whichever
    /// self-reference token the text uses; the head alone is name-independent.
    #[test]
    fn parse_using_mana_produced_by_reads_only_a_self_reference_tail() {
        for source in ["~", "this permanent", "this land"] {
            let clause = format!("using mana produced by {source}");
            assert_eq!(
                parse_using_mana_produced_by_self(&clause),
                Ok(("", ())),
                "{clause:?}"
            );
        }
        assert!(parse_using_mana_produced_by_self("using teamwork").is_err());
        assert!(parse_using_mana_produced_by_self("using mana produced by a treasure").is_err());
        assert_eq!(
            parse_using_mana_produced_by_head("using mana produced by a treasure"),
            Ok(("a treasure", "using mana produced by "))
        );
        assert!(parse_using_mana_produced_by_head("using teamwork").is_err());
    }

    #[test]
    fn parse_for_each_unspent_mana_rejects_invalid_color_and_spent_to_cast() {
        assert!(parse_for_each_clause_ref("unspent purple mana you have").is_err());
        assert!(parse_for_each_clause_ref("unspent green mana spent to cast it").is_err());
        // The paired positive case lives in `parse_for_each_mana_spent_to_cast_it`.
    }

    #[test]
    fn parse_for_each_mana_from_source_spent_to_cast_it() {
        let (rest, q) = parse_for_each_clause_ref("mana from a cave spent to cast it").unwrap();
        assert_eq!(rest, "");
        match q {
            QuantityRef::ManaSpentToCast {
                scope: crate::types::ability::CastManaObjectScope::SelfObject,
                metric: crate::types::ability::CastManaSpentMetric::FromSource { source_filter },
            } => match source_filter {
                TargetFilter::Typed(TypedFilter { type_filters, .. }) => {
                    assert_eq!(type_filters, vec![TypeFilter::Subtype("Cave".into())]);
                }
                other => panic!("expected typed source filter, got {other:?}"),
            },
            other => panic!("expected source-qualified mana spent ref, got {other:?}"),
        }

        let (rest, q) =
            parse_for_each_clause_ref("mana from an artifact source spent to cast it").unwrap();
        assert_eq!(rest, "");
        match q {
            QuantityRef::ManaSpentToCast {
                scope: crate::types::ability::CastManaObjectScope::SelfObject,
                metric: crate::types::ability::CastManaSpentMetric::FromSource { source_filter },
            } => match source_filter {
                TargetFilter::Typed(TypedFilter { type_filters, .. }) => {
                    assert_eq!(type_filters, vec![TypeFilter::Artifact]);
                }
                other => panic!("expected typed source filter, got {other:?}"),
            },
            other => panic!("expected source-qualified mana spent ref, got {other:?}"),
        }

        let (rest, q) =
            parse_for_each_clause_ref("mana from a treasure that was spent to cast this spell")
                .unwrap();
        assert_eq!(rest, "");
        assert!(matches!(
            q,
            QuantityRef::ManaSpentToCast {
                scope: crate::types::ability::CastManaObjectScope::SelfObject,
                metric: crate::types::ability::CastManaSpentMetric::FromSource { .. },
            }
        ));

        let (rest, q) =
            parse_for_each_clause_ref("mana from a treasure spent to cast them").unwrap();
        assert_eq!(rest, "");
        assert!(matches!(
            q,
            QuantityRef::ManaSpentToCast {
                scope: crate::types::ability::CastManaObjectScope::SelfObject,
                metric: crate::types::ability::CastManaSpentMetric::FromSource { .. },
            }
        ));

        let (rest, q) =
            parse_for_each_clause_ref("mana from an artifact or creature source spent to cast it")
                .unwrap();
        assert_eq!(rest, "");
        match q {
            QuantityRef::ManaSpentToCast {
                metric: crate::types::ability::CastManaSpentMetric::FromSource { source_filter },
                ..
            } => assert!(matches!(source_filter, TargetFilter::Or { .. })),
            other => panic!("expected source-qualified mana spent ref, got {other:?}"),
        }
    }

    /// CR 202.2 + CR 601.2h + CR 207.2c: GitHub #307 — Painful Truths bug.
    /// "the number of colors of mana spent to cast this spell" is the canonical
    /// Converge ability-word phrase. It must produce
    /// `ManaSpentToCast { metric: DistinctColors }` so that the where-X rewriter
    /// rebinds the bare `Variable("X")` count in `Draw`/`LoseLife`/etc. to the
    /// actual distinct-color count of the cast. Before the fix, the dispatcher
    /// only matched the `it` subject and fell back to an empty `ObjectCount`
    /// when the spell text used `this spell`, causing X to resolve to the
    /// battlefield permanent count (~30 in the late game).
    ///
    /// The `it` row also serves Wildgrowth Archaic and its cousin-card family, which
    /// use this phrase for ETB-counter quantity expressions.
    #[test]
    fn parse_quantity_ref_the_number_of_colors_of_mana_spent_to_cast_this_spell() {
        for input in [
            "the number of colors of mana spent to cast this spell",
            "the number of colors of mana spent to cast it",
            "the number of colors of mana spent to cast this creature",
            "the number of colors of mana spent to cast this permanent",
            "the number of colors of mana spent to cast them",
            "the number of color of mana spent to cast this spell",
            "the number of colors of mana spent to cast ~",
        ] {
            let (rest, q) =
                parse_quantity_ref(input).unwrap_or_else(|_| panic!("failed to parse {input:?}"));
            assert_eq!(rest, "", "leftover input for {input:?}");
            assert_eq!(
                q,
                QuantityRef::ManaSpentToCast {
                    scope: CastManaObjectScope::SelfObject,
                    metric: CastManaSpentMetric::DistinctColors,
                },
                "wrong ref for {input:?}"
            );
        }
    }

    /// CR 601.2h: Bare "the number of mana spent to cast …" → `Total` metric.
    /// Less common than the colors form but covered by the same combinator —
    /// the `parse_mana_spent_to_cast_ref` shared between the for-each and
    /// number-of dispatch paths handles all three metrics uniformly.
    #[test]
    fn parse_quantity_ref_the_number_of_mana_spent_to_cast_self_subjects() {
        for input in [
            "the number of mana spent to cast this spell",
            "the number of mana spent to cast it",
        ] {
            let (rest, q) =
                parse_quantity_ref(input).unwrap_or_else(|_| panic!("failed to parse {input:?}"));
            assert_eq!(rest, "", "leftover input for {input:?}");
            assert_eq!(
                q,
                QuantityRef::ManaSpentToCast {
                    scope: CastManaObjectScope::SelfObject,
                    metric: CastManaSpentMetric::Total,
                },
                "wrong ref for {input:?}"
            );
        }
    }

    #[test]
    fn parse_counter_added_condition_accepts_typed_creature_target() {
        let (rest, q) = parse_counter_added_this_turn_condition(
            "you've put one or more +1/+1 counters on a creature this turn",
        )
        .unwrap();
        assert_eq!(rest, "");
        assert_eq!(
            q,
            QuantityRef::CounterAddedThisTurn {
                actor: CountScope::Controller,
                counters: crate::types::counter::CounterMatch::OfType(
                    crate::types::counter::CounterType::Plus1Plus1,
                ),
                target: TargetFilter::Typed(TypedFilter::creature()),
            }
        );
    }

    #[test]
    fn parse_counter_added_condition_accepts_passive_owned_permanent_target() {
        let (rest, q) = parse_counter_added_this_turn_condition(
            "a +1/+1 counter was put on a permanent under your control this turn",
        )
        .unwrap();
        assert_eq!(rest, "");
        assert_eq!(
            q,
            QuantityRef::CounterAddedThisTurn {
                actor: CountScope::All,
                counters: crate::types::counter::CounterMatch::OfType(
                    crate::types::counter::CounterType::Plus1Plus1,
                ),
                target: TargetFilter::Typed(
                    TypedFilter::permanent().controller(ControllerRef::You)
                ),
            }
        );
    }

    /// CR 122.1: Wakka, Devoted Guardian's "a counter was put on ~ this turn"
    /// is the passive form with a GENERIC counter: any kind, any actor, on the
    /// source object.
    #[test]
    fn parse_counter_added_condition_accepts_passive_generic_counter() {
        let (rest, q) =
            parse_counter_added_this_turn_condition("a counter was put on ~ this turn").unwrap();
        assert_eq!(rest, "");
        assert_eq!(
            q,
            QuantityRef::CounterAddedThisTurn {
                actor: CountScope::All,
                counters: crate::types::counter::CounterMatch::Any,
                target: TargetFilter::SelfRef,
            }
        );
    }

    /// MSH Wave 2 (Beast, Erudite Aerialist): "you've put one or more +1/+1
    /// counters on ~ this turn" (self-ref normalized from "on Beast") must parse
    /// the counter-added target as `TargetFilter::SelfRef`, so the runtime quantity
    /// resolver counts only counters placed on the source object (CR 201.5). Without
    /// the `~` arm the target is unmatched and the whole condition fails to parse.
    #[test]
    fn parse_counter_added_condition_accepts_self_ref_target() {
        let (rest, q) = parse_counter_added_this_turn_condition(
            "you've put one or more +1/+1 counters on ~ this turn",
        )
        .unwrap();
        assert_eq!(rest, "");
        assert_eq!(
            q,
            QuantityRef::CounterAddedThisTurn {
                actor: CountScope::Controller,
                counters: crate::types::counter::CounterMatch::OfType(
                    crate::types::counter::CounterType::Plus1Plus1,
                ),
                target: TargetFilter::SelfRef,
            }
        );
    }

    #[test]
    fn parse_for_each_foretold_card_owned_in_exile() {
        let (rest, q) = parse_for_each_clause_ref("foretold card you own in exile").unwrap();
        assert_eq!(rest, "");
        assert_eq!(
            q,
            QuantityRef::ObjectCount {
                filter: TargetFilter::Typed(TypedFilter::card().properties(vec![
                    FilterProp::Foretold,
                    FilterProp::Owned {
                        controller: ControllerRef::You,
                    },
                    FilterProp::InZone {
                        zone: crate::types::zones::Zone::Exile,
                    },
                ])),
            }
        );
    }

    #[test]
    fn parse_for_each_permanent_you_control_of_that_type() {
        assert_for_each_controlled_chosen_type(
            "permanent you control of that type",
            TypeFilter::Permanent,
            vec![FilterProp::CHOSEN_CREATURE_TYPE],
        );
    }

    #[test]
    fn parse_for_each_permanent_you_control_of_the_chosen_type() {
        assert_for_each_controlled_chosen_type(
            "permanent you control of the chosen type",
            TypeFilter::Permanent,
            vec![FilterProp::CHOSEN_CREATURE_TYPE],
        );
    }

    #[test]
    fn parse_for_each_other_creature_you_control_of_that_type() {
        assert_for_each_controlled_chosen_type(
            "other creature you control of that type",
            TypeFilter::Creature,
            vec![FilterProp::Another, FilterProp::CHOSEN_CREATURE_TYPE],
        );
    }

    /// Issue #204 — Giada, Font of Hope: "for each Angel you already control".
    /// The `already` adverb between the subtype word and " you control" must be
    /// tolerated so the count resolves to a dynamic `ObjectCount`.
    #[test]
    fn parse_for_each_subtype_you_already_control() {
        let (rest, q) = parse_for_each_clause_ref("Angel you already control").unwrap();
        assert_eq!(rest, "");
        assert_eq!(
            q,
            QuantityRef::ObjectCount {
                filter: TargetFilter::Typed(TypedFilter {
                    type_filters: vec![TypeFilter::Subtype("Angel".to_string())],
                    controller: Some(ControllerRef::You),
                    properties: Vec::new(),
                }),
            }
        );
    }

    /// Negative control: the same phrase without the `already` adverb parses
    /// identically — the `opt(tag(" already"))` is non-consuming when absent.
    #[test]
    fn parse_for_each_subtype_you_control_no_adverb() {
        let (rest, q) = parse_for_each_clause_ref("Angel you control").unwrap();
        assert_eq!(rest, "");
        assert_eq!(
            q,
            QuantityRef::ObjectCount {
                filter: TargetFilter::Typed(TypedFilter {
                    type_filters: vec![TypeFilter::Subtype("Angel".to_string())],
                    controller: Some(ControllerRef::You),
                    properties: Vec::new(),
                }),
            }
        );
    }

    #[test]
    fn test_parse_quantity_ref_life_total() {
        let (rest, q) = parse_quantity("your life total").unwrap();
        assert_eq!(
            q,
            QuantityExpr::Ref {
                qty: QuantityRef::LifeTotal {
                    player: PlayerScope::Controller
                }
            }
        );
        assert_eq!(rest, "");
    }

    #[test]
    fn test_parse_their_starting_life_total() {
        let (rest, q) = parse_quantity_ref("their starting life total").unwrap();
        assert_eq!(
            q,
            QuantityRef::StartingLifeTotal {
                player: PlayerScope::ScopedPlayer,
            }
        );
        assert_eq!(rest, "");
    }

    #[test]
    fn test_parse_quantity_ref_party_size_phrasings() {
        // CR 700.8: standalone party-size phrasings.
        for phrase in [
            "your party's size",
            "the size of your party",
            "the number of creatures in your party",
            "the number of creature in your party",
        ] {
            let (rest, q) = parse_quantity(phrase).unwrap();
            assert_eq!(
                q,
                QuantityExpr::Ref {
                    qty: QuantityRef::PartySize {
                        player: PlayerScope::Controller
                    }
                },
                "phrase: {phrase}"
            );
            assert_eq!(rest, "", "phrase: {phrase}");
        }
    }

    #[test]
    fn test_parse_for_each_creature_in_your_party() {
        // CR 700.8: post-"for each" form.
        let (rest, q) = parse_for_each("for each creature in your party").unwrap();
        assert_eq!(
            q,
            QuantityRef::PartySize {
                player: PlayerScope::Controller
            }
        );
        assert_eq!(rest, "");
    }

    #[test]
    fn test_parse_for_each_typeline_components_it_has() {
        let (rest, q) =
            parse_for_each("for each supertype, card type, and subtype it has").unwrap();
        assert_eq!(
            q,
            QuantityRef::ObjectTypelineComponentCount {
                scope: crate::types::ability::ObjectScope::Recipient,
            }
        );
        assert_eq!(rest, "");
    }

    #[test]
    fn test_parse_for_each_object_colors_recipient_and_target() {
        for phrase in [
            "for each of its colors",
            "for each of enchanted creature's colors",
        ] {
            let (rest, q) = parse_for_each(phrase).unwrap();
            assert_eq!(
                q,
                QuantityRef::ObjectColorCount {
                    scope: crate::types::ability::ObjectScope::Recipient
                },
                "phrase: {phrase}"
            );
            assert_eq!(rest, "", "phrase: {phrase}");
        }

        let (rest, q) = parse_for_each("for each of that creature's colors").unwrap();
        assert_eq!(
            q,
            QuantityRef::ObjectColorCount {
                scope: crate::types::ability::ObjectScope::Target
            }
        );
        assert_eq!(rest, "");
    }

    /// CR 105.1 + CR 601.2f + CR 115.1: generalized "color of <object>" for-each.
    #[test]
    fn test_parse_for_each_color_of_object() {
        let (rest, q) = parse_for_each_clause_ref("color of the creature it targets").unwrap();
        assert_eq!(
            q,
            QuantityRef::ObjectColorCount {
                scope: crate::types::ability::ObjectScope::Target
            }
        );
        assert_eq!(rest, "");

        let (rest, q) = parse_for_each_clause_ref("color of target creature").unwrap();
        assert_eq!(
            q,
            QuantityRef::ObjectColorCount {
                scope: crate::types::ability::ObjectScope::Target
            }
        );
        assert_eq!(rest, "");

        let (rest, q) = parse_for_each_clause_ref("colors of the enchanted creature").unwrap();
        assert_eq!(
            q,
            QuantityRef::ObjectColorCount {
                scope: crate::types::ability::ObjectScope::Recipient
            }
        );
        assert_eq!(rest, "");
    }

    #[test]
    fn test_parse_for_each_object_name_word_count_recipient_and_target() {
        let (rest, q) = parse_for_each("for each word in its name").unwrap();
        assert_eq!(
            q,
            QuantityRef::ObjectNameWordCount {
                scope: crate::types::ability::ObjectScope::Recipient
            }
        );
        assert_eq!(rest, "");

        let (rest, q) = parse_for_each_clause_ref("words in that creature's name").unwrap();
        assert_eq!(
            q,
            QuantityRef::ObjectNameWordCount {
                scope: crate::types::ability::ObjectScope::Target
            }
        );
        assert_eq!(rest, "");
    }

    #[test]
    fn test_parse_for_each_mana_symbols_in_recipient_mana_cost() {
        let (rest, q) = parse_for_each("for each white mana symbol in its mana cost").unwrap();
        assert_eq!(
            q,
            QuantityRef::ManaSymbolsInManaCost {
                scope: crate::types::ability::ObjectScope::Recipient,
                color: Some(ManaColor::White),
            }
        );
        assert_eq!(rest, "");
    }

    #[test]
    fn test_parse_number_of_object_colors() {
        let (rest, q) = parse_quantity_ref("the number of colors of target creature").unwrap();
        assert_eq!(
            q,
            QuantityRef::ObjectColorCount {
                scope: crate::types::ability::ObjectScope::Target
            }
        );
        assert_eq!(rest, "");

        let (rest, q) = parse_quantity_ref("the number of colors that spell is").unwrap();
        assert_eq!(
            q,
            QuantityRef::ObjectColorCount {
                scope: crate::types::ability::ObjectScope::EventSource
            }
        );
        assert_eq!(rest, "");

        let (rest, q) = parse_quantity_ref("the number of colors it is").unwrap();
        assert_eq!(
            q,
            QuantityRef::ObjectColorCount {
                scope: crate::types::ability::ObjectScope::Recipient
            }
        );
        assert_eq!(rest, "");

        // Past tense (Bound) is not read.
        assert!(parse_number_of_object_colors_tail("colors that creature was").is_err());
    }

    #[test]
    fn test_parse_number_of_distinct_colors_among_permanents() {
        let (rest, q) =
            parse_quantity_ref("the number of colors among permanents you control").unwrap();
        assert_eq!(rest, "");
        match q {
            QuantityRef::DistinctColorsAmong {
                source: CardTypeSetSource::Objects { filter },
            } => match filter {
                TargetFilter::Typed(tf) => {
                    assert_eq!(tf.type_filters, vec![TypeFilter::Permanent]);
                    assert_eq!(tf.controller, Some(ControllerRef::You));
                }
                other => panic!("expected typed permanent filter, got {other:?}"),
            },
            other => panic!("expected DistinctColorsAmong(Objects), got {other:?}"),
        }
    }

    #[test]
    fn parse_for_each_color_among_permanents_is_distinct_colors() {
        let (rest, q) = parse_for_each_clause_ref("color among permanents you control").unwrap();
        assert_eq!(rest, "");
        match q {
            QuantityRef::DistinctColorsAmong {
                source: CardTypeSetSource::Objects { filter },
            } => match filter {
                TargetFilter::Typed(tf) => {
                    assert_eq!(tf.type_filters, vec![TypeFilter::Permanent]);
                    assert_eq!(tf.controller, Some(ControllerRef::You));
                }
                other => panic!("expected typed permanent filter, got {other:?}"),
            },
            other => panic!("expected DistinctColorsAmong(Objects), got {other:?}"),
        }

        assert!(
            parse_for_each_clause_ref("color among the exiled cards used to craft this creature")
                .is_err(),
            "craft-linked color iteration stays out of the generic for-each quantity path"
        );
    }

    #[test]
    fn test_parse_for_each_distinct_counter_kinds_among() {
        // CR 122.1: "kind of counter on permanents you control" iteration source.
        let (rest, q) =
            parse_for_each_clause_ref("kind of counter on permanents you control").unwrap();
        assert_eq!(rest, "");
        match q {
            QuantityRef::DistinctCounterKindsAmong { filter } => match filter {
                TargetFilter::Typed(tf) => {
                    assert_eq!(tf.type_filters, vec![TypeFilter::Permanent]);
                    assert_eq!(tf.controller, Some(ControllerRef::You));
                }
                other => panic!("expected typed permanent filter, got {other:?}"),
            },
            other => panic!("expected DistinctCounterKindsAmong, got {other:?}"),
        }
    }

    #[test]
    fn test_parse_for_each_distinct_counter_kinds_among_creatures() {
        // "among" surface form + a non-permanent type phrase.
        let (rest, q) =
            parse_for_each_clause_ref("kind of counter among creatures you control").unwrap();
        assert_eq!(rest, "");
        assert!(matches!(q, QuantityRef::DistinctCounterKindsAmong { .. }));
    }

    #[test]
    fn test_parse_the_number_of_different_kinds_of_counters_among() {
        // CR 122.1: Perrie, the Pulverizer — "the number of different kinds of
        // counters among permanents you control" (dynamic-quantity reading, not
        // a repeat_for iteration source).
        let (rest, q) = parse_quantity_ref(
            "the number of different kinds of counters among permanents you control",
        )
        .unwrap();
        assert_eq!(rest, "");
        match q {
            QuantityRef::DistinctCounterKindsAmong { filter } => match filter {
                TargetFilter::Typed(tf) => {
                    assert_eq!(tf.type_filters, vec![TypeFilter::Permanent]);
                    assert_eq!(tf.controller, Some(ControllerRef::You));
                }
                other => panic!("expected typed permanent filter, got {other:?}"),
            },
            other => panic!("expected DistinctCounterKindsAmong, got {other:?}"),
        }
    }

    #[test]
    fn test_parse_the_number_of_different_kind_of_counter_on_singular() {
        // Singular "kind of counter on" surface form.
        let (rest, q) =
            parse_quantity_ref("the number of different kind of counter on creatures you control")
                .unwrap();
        assert_eq!(rest, "");
        assert!(matches!(q, QuantityRef::DistinctCounterKindsAmong { .. }));
    }

    #[test]
    fn for_each_category_subtypes_accepts_creatures_without_extending_planeswalkers() {
        // SHAPE: the for-each extension is limited to the creature-type class.
        let (_, qty) = parse_for_each_clause_ref_complete(
            "creature types among non-borg creatures you control",
        )
        .expect("the complete creature-type for-each clause parses");
        assert!(matches!(
            qty,
            QuantityRef::DistinctSubtypes {
                restrict: Some(SubtypeSet::Creature),
                ..
            }
        ));
        assert!(parse_for_each_clause_ref_complete(
            "planeswalker types among planeswalkers you control"
        )
        .is_err());
    }

    #[test]
    fn test_parse_the_number_of_planeswalker_types_among() {
        // CR 205.3j: Tam, the Possibility — "the number of planeswalker types
        // among planeswalkers you control" (category-restricted
        // distinct-subtype count, not the "different subtypes" peer).
        let (rest, q) =
            parse_quantity_ref("the number of planeswalker types among planeswalkers you control")
                .unwrap();
        assert_eq!(rest, "");
        match q {
            QuantityRef::DistinctSubtypes {
                source,
                exclude,
                restrict,
            } => {
                assert_eq!(exclude, SubtypeExclusion::None);
                assert_eq!(
                    restrict,
                    Some(crate::types::card_type::SubtypeSet::Planeswalker)
                );
                match source {
                    CardTypeSetSource::Objects { filter } => match filter {
                        TargetFilter::Typed(tf) => {
                            assert_eq!(tf.type_filters, vec![TypeFilter::Planeswalker]);
                            assert_eq!(tf.controller, Some(ControllerRef::You));
                        }
                        other => panic!("expected typed planeswalker filter, got {other:?}"),
                    },
                    other => panic!("expected Objects source, got {other:?}"),
                }
            }
            other => panic!("expected DistinctSubtypes, got {other:?}"),
        }
        // Neg (same fn): the bare head without among+population must not
        // wholly bind — proves the positive above reached the new arm rather
        // than a prefix-tolerant fallback.
        if let Ok((rest, _)) = parse_quantity_ref("the number of planeswalker types") {
            assert!(
                !rest.is_empty(),
                "bare head without among+population must not wholly bind"
            );
        }
        // Cousin untouched (same fn): Niv-Mizzet's pair counting still
        // declines the nest — all four arms decline, no whole bind.
        if let Ok((rest, _)) =
            parse_quantity_ref("the number of different color pairs among permanents you control")
        {
            assert!(!rest.is_empty(), "color-pair cousin must not wholly bind");
        }
    }

    #[test]
    fn test_parse_the_number_of_creature_types_among_non_borg() {
        // CR 205.3m: Hoshi Sato / Saavik — "the number of creature types among
        // non-Borg creatures you control".
        let (rest, q) =
            parse_quantity_ref("the number of creature types among non-Borg creatures you control")
                .unwrap();
        // NOTE (plan-tree delta): the space-separated "non Borg" form does NOT
        // fold — the shared Legacy negation loop breaks when the negated word
        // is empty (`end == 0`, oracle_target.rs), so only "non-X"/"nonX"
        // attach. Pre-existing behavior, out of scope to change (no card
        // prints the space form; the verbatim Hoshi/Saavik text is hyphenated).
        assert_eq!(rest, "");
        match q {
            QuantityRef::DistinctSubtypes {
                source,
                exclude,
                restrict,
            } => {
                assert_eq!(exclude, SubtypeExclusion::None);
                assert_eq!(
                    restrict,
                    Some(crate::types::card_type::SubtypeSet::Creature)
                );
                match source {
                    CardTypeSetSource::Objects { filter } => match filter {
                        TargetFilter::Typed(tf) => {
                            assert_eq!(tf.controller, Some(ControllerRef::You));
                            assert_eq!(tf.type_filters.len(), 2);
                            assert!(tf.type_filters.contains(&TypeFilter::Creature));
                            assert!(tf.type_filters.contains(&TypeFilter::Non(Box::new(
                                TypeFilter::Subtype("Borg".to_string())
                            ))));
                        }
                        other => panic!("expected typed creature filter, got {other:?}"),
                    },
                    other => panic!("expected Objects source, got {other:?}"),
                }
            }
            other => panic!("expected DistinctSubtypes, got {other:?}"),
        }
    }

    #[test]
    fn parse_for_each_typed_counter_on_source() {
        let (rest, q) = parse_for_each_clause_ref("velocity counter on this enchantment").unwrap();
        assert_eq!(rest, "");
        assert!(matches!(
            q,
            QuantityRef::CountersOn {
                scope: ObjectScope::Source,
                counter_type: Some(_),
            }
        ));
    }

    /// CR 123.6e: "for each unique vowel on that sticker" (_____ Goblin,
    /// _____-o-saurus) → the sticker this resolution put.
    #[test]
    fn test_parse_for_each_unique_vowels_on_that_sticker() {
        let that_sticker_vowels = QuantityRef::NameStickerLetterCount {
            stickers: NameStickerSet::ThatSticker,
            letters: LetterQuery::UniqueVowels,
        };
        let (rest, q) = parse_for_each_clause_ref("unique vowel on that sticker").unwrap();
        assert_eq!(q, that_sticker_vowels);
        assert_eq!(rest, "");
        let (rest, q) = parse_for_each_clause_ref_complete("unique vowel on that sticker").unwrap();
        assert_eq!(q, that_sticker_vowels);
        assert_eq!(rest, "");

        // Negatives (after the positive above): an object's name (CR 201) and a
        // card are not name stickers.
        let is_sticker_count = |result: OracleResult<'_, QuantityRef>| {
            matches!(result, Ok(("", QuantityRef::NameStickerLetterCount { .. })))
        };
        assert!(!is_sticker_count(parse_for_each_clause_ref(
            "unique vowel in the creature's name"
        )));
        assert!(!is_sticker_count(parse_for_each_clause_ref(
            "unique vowel on that card"
        )));
        assert!(!is_sticker_count(parse_quantity_ref(
            "the number of vowels on that sticker"
        )));
    }

    /// CR 123.6e / CR 123.6d: the "the number of" forms — unique vowels on
    /// that sticker (_____ Bird Gets the Worm, Wizards of the _____, Wolf in
    /// _____ Clothing) and a letter in the name stickers on an object (_____
    /// Balls of Fire, Make a _____ Splash).
    #[test]
    fn test_parse_number_of_name_sticker_letters() {
        let cases = [
            (
                "the number of unique vowels on that sticker",
                NameStickerSet::ThatSticker,
                LetterQuery::UniqueVowels,
            ),
            (
                "the number of o's in name stickers on ~",
                NameStickerSet::OnObject {
                    scope: ObjectScope::Source,
                },
                LetterQuery::Letter { letter: 'o' },
            ),
            (
                "the number of u's in name stickers on ~",
                NameStickerSet::OnObject {
                    scope: ObjectScope::Source,
                },
                LetterQuery::Letter { letter: 'u' },
            ),
            (
                "the number of o's in name stickers on it",
                NameStickerSet::OnObject {
                    scope: ObjectScope::Recipient,
                },
                LetterQuery::Letter { letter: 'o' },
            ),
        ];
        for (text, stickers, letters) in cases {
            let (rest, q) = parse_quantity_ref(text).unwrap();
            assert_eq!(
                q,
                QuantityRef::NameStickerLetterCount { stickers, letters },
                "{text}"
            );
            assert_eq!(rest, "", "{text}");
        }
    }

    #[test]
    fn test_parse_number_of_object_name_words() {
        let (rest, q) =
            parse_quantity_ref("the number of words in target creature's name").unwrap();
        assert_eq!(
            q,
            QuantityRef::ObjectNameWordCount {
                scope: crate::types::ability::ObjectScope::Target
            }
        );
        assert_eq!(rest, "");
    }

    #[test]
    fn test_parse_object_mana_value_recipient_and_target() {
        let (rest, q) = parse_quantity_ref("its mana value").unwrap();
        assert_eq!(
            q,
            QuantityRef::ObjectManaValue {
                scope: crate::types::ability::ObjectScope::Recipient,
            }
        );
        assert_eq!(rest, "");

        let (rest, q) = parse_quantity_ref("that creature's converted mana cost").unwrap();
        assert_eq!(
            q,
            QuantityRef::ObjectManaValue {
                scope: crate::types::ability::ObjectScope::Target,
            }
        );
        assert_eq!(rest, "");
    }

    #[test]
    fn test_parse_quantity_ref_hand_size() {
        let (rest, q) = parse_quantity_ref("cards in your hand").unwrap();
        assert_eq!(
            q,
            QuantityRef::ZoneCardCount {
                zone: ZoneRef::Hand,
                card_types: Vec::new(),
                scope: CountScope::Controller,
                filter: None,
            }
        );
        assert_eq!(rest, "");
    }

    /// CR 202.3 + CR 608.2k: prepositional cost-paid mana-value form
    /// (Morbid Curiosity) resolves the same `CostPaidObject` referent as the
    /// possessive "the sacrificed permanent's mana value".
    ///
    /// The "sacrificed permanent" row doubles as the negative control for
    /// `tracked_set_anaphor_singular_property_of_binds`: the "this way" anaphor arm
    /// must not steal this pre-nominal participle form.
    #[test]
    fn parse_quantity_ref_cost_paid_object_prepositional_mana_value() {
        for phrase in [
            "the mana value of the sacrificed permanent",
            "mana value of the sacrificed permanent",
            "the mana value of the exiled creature",
            "the converted mana cost of the sacrificed artifact",
            "the mana value of the returned creature",
        ] {
            let (rest, q) = parse_quantity_ref(phrase).unwrap();
            assert_eq!(
                q,
                QuantityRef::ObjectManaValue {
                    scope: crate::types::ability::ObjectScope::CostPaidObject,
                },
                "phrase: {phrase}"
            );
            assert_eq!(rest, "", "phrase: {phrase}");
        }
    }

    /// CR 208.1 + CR 608.2k + CR 400.7j: "the power/toughness of the
    /// chosen/revealed (beheld) object" resolves the same `CostPaidObject`
    /// referent as the sacrifice/exile possessives — the additional-cost-chosen
    /// object's power read at resolution (Close Encounter, Monstrous Emergence).
    #[test]
    fn parse_quantity_ref_cost_paid_object_chosen_revealed_power() {
        for phrase in [
            "the power of the chosen creature or card",
            "power of the chosen creature or card",
            "the power of the creature you chose or the card you revealed",
            "the power of that card or creature",
        ] {
            let (rest, q) = parse_quantity_ref(phrase).unwrap();
            assert_eq!(
                q,
                QuantityRef::Power {
                    scope: crate::types::ability::ObjectScope::CostPaidObject,
                    target_slot: crate::types::ability::PowerTargetSlot::Derived,
                },
                "phrase: {phrase}"
            );
            assert_eq!(rest, "", "phrase: {phrase}");
        }
        // Toughness axis composes through the same combinator.
        let (rest, q) = parse_quantity_ref("the toughness of the chosen creature or card").unwrap();
        assert_eq!(
            q,
            QuantityRef::Toughness {
                scope: crate::types::ability::ObjectScope::CostPaidObject,
            }
        );
        assert_eq!(rest, "");
    }

    /// CR 506.2 + CR 402: "cards in defending player's hand" → defending-player
    /// hand size (Mr. Foxglove), reachable both bare and after "the number of".
    #[test]
    fn parse_quantity_ref_defending_player_hand() {
        for phrase in [
            "cards in defending player's hand",
            "the number of cards in defending player's hand",
        ] {
            let (rest, q) = parse_quantity_ref(phrase).unwrap();
            assert_eq!(
                q,
                QuantityRef::HandSize {
                    player: PlayerScope::DefendingPlayer {
                        reading: AttackRelationReading::Current
                    },
                },
                "phrase: {phrase}"
            );
            assert_eq!(rest, "", "phrase: {phrase}");
        }
    }

    #[test]
    fn parse_quantity_ref_total_life_lost_by_players() {
        for (players, player) in [
            (
                "your opponents",
                PlayerScope::Opponent {
                    aggregate: AggregateFunction::Sum,
                },
            ),
            (
                "all players",
                PlayerScope::AllPlayers {
                    aggregate: AggregateFunction::Sum,
                    exclude: None,
                },
            ),
        ] {
            let expected = QuantityRef::LifeLost {
                player,
                window: TurnWindow::ThisTurn,
            };
            for article in ["", "the "] {
                let text = format!("{article}total life lost by {players} this turn");
                assert_eq!(parse_quantity_ref(&text).unwrap(), ("", expected.clone()));
            }
        }
    }

    #[test]
    fn parse_recipient_controller_hand_count() {
        for phrase in [
            "card in its controller's hand",
            "cards in enchanted creature's controller's hand",
        ] {
            let (rest, q) = parse_for_each_clause_ref(phrase).unwrap();
            assert_eq!(
                q,
                QuantityRef::HandSize {
                    player: PlayerScope::RecipientController,
                },
                "phrase: {phrase}"
            );
            assert_eq!(rest, "", "phrase: {phrase}");
        }

        let (rest, q) = parse_quantity_ref("the number of cards in its controller's hand").unwrap();
        assert_eq!(
            q,
            QuantityRef::HandSize {
                player: PlayerScope::RecipientController,
            }
        );
        assert_eq!(rest, "");
    }

    /// CR 613.1: the en-Kor… no — the CDA "chosen player" cycle. "the chosen
    /// player" is the player persisted on the source via `ChosenAttribute::Player`
    /// (Skyshroud War Beast, Lost Order of Jarkeld, Entropic Specter, Sewer
    /// Nemesis). Controls-counts route through `ControllerRef::SourceChosenPlayer`;
    /// zone-counts through `CountScope::SourceChosenPlayer`.
    #[test]
    fn parse_quantity_ref_chosen_player_cda_forms() {
        let (rest, q) =
            parse_quantity_ref("the number of creatures the chosen player controls").unwrap();
        assert_eq!(rest, "");
        match q {
            QuantityRef::ObjectCount {
                filter: TargetFilter::Typed(tf),
            } => {
                assert_eq!(tf.controller, Some(ControllerRef::SourceChosenPlayer));
                assert_eq!(tf.type_filters, vec![TypeFilter::Creature]);
            }
            other => panic!("expected ObjectCount, got {other:?}"),
        }

        for (text, zone) in [
            (
                "the number of cards in the chosen player's hand",
                ZoneRef::Hand,
            ),
            (
                "the number of cards in the chosen player's graveyard",
                ZoneRef::Graveyard,
            ),
            (
                "the number of cards in the chosen player's library",
                ZoneRef::Library,
            ),
            (
                "the number of cards in the chosen player's exile",
                ZoneRef::Exile,
            ),
        ] {
            let (rest, q) = parse_quantity_ref(text).unwrap();
            assert_eq!(rest, "");
            assert_eq!(
                q,
                QuantityRef::ZoneCardCount {
                    zone,
                    card_types: Vec::new(),
                    scope: CountScope::SourceChosenPlayer,
                    filter: None,
                }
            );
        }
    }

    #[test]
    fn parse_quantity_ref_total_cards_in_all_players_hands() {
        let (rest, q) =
            parse_quantity_ref("the total number of cards in all players' hands").unwrap();
        assert_eq!(
            q,
            QuantityRef::HandSize {
                player: PlayerScope::AllPlayers {
                    aggregate: AggregateFunction::Sum,
                    exclude: None,
                },
            }
        );
        assert_eq!(rest, "");
    }

    #[test]
    fn parse_quantity_ref_controlled_by_fewest_player() {
        // CR 107.1: Balance's equalization minimum.
        let (rest, q) = parse_quantity_ref(
            "the number of lands controlled by the player who controls the fewest",
        )
        .unwrap();
        assert_eq!(
            q,
            QuantityRef::ControlledByEachPlayer {
                filter: TargetFilter::Typed(TypedFilter::new(TypeFilter::Land)),
                aggregate: AggregateFunction::Min,
                relation: PlayerRelation::All,
            }
        );
        assert_eq!(rest, "");
    }

    #[test]
    fn parse_quantity_ref_controlled_by_most_player() {
        // The `Max` direction — "the player who controls the most".
        let (rest, q) = parse_quantity_ref(
            "the number of creatures controlled by the player who controls the most",
        )
        .unwrap();
        assert_eq!(
            q,
            QuantityRef::ControlledByEachPlayer {
                filter: TargetFilter::Typed(TypedFilter::new(TypeFilter::Creature)),
                aggregate: AggregateFunction::Max,
                relation: PlayerRelation::All,
            }
        );
        assert_eq!(rest, "");
    }

    #[test]
    fn parse_quantity_ref_controlled_by_fewest_permanents() {
        // Balancing Act's "permanents" filter routes through the same arm.
        let (rest, q) = parse_quantity_ref(
            "the number of permanents controlled by the player who controls the fewest",
        )
        .unwrap();
        assert_eq!(
            q,
            QuantityRef::ControlledByEachPlayer {
                filter: TargetFilter::Typed(TypedFilter::new(TypeFilter::Permanent)),
                aggregate: AggregateFunction::Min,
                relation: PlayerRelation::All,
            }
        );
        assert_eq!(rest, "");
    }

    #[test]
    fn parse_controlled_count_extremum_preserves_player_population() {
        for (text, expected_type, expected_relation) in [
            (
                "the greatest number of artifacts an opponent controls",
                TypeFilter::Artifact,
                PlayerRelation::Opponent,
            ),
            (
                "the greatest number of creatures a player controls",
                TypeFilter::Creature,
                PlayerRelation::All,
            ),
        ] {
            let (rest, qty) = parse_quantity_ref_complete(text).expect("extremum must parse");
            assert_eq!(rest, "");
            let QuantityRef::ControlledByEachPlayer {
                filter: TargetFilter::Typed(filter),
                aggregate: AggregateFunction::Max,
                relation,
            } = qty
            else {
                panic!("expected per-player controlled count for {text:?}, got {qty:?}");
            };
            assert_eq!(filter.type_filters, vec![expected_type]);
            assert_eq!(filter.controller, None, "resolver owns controller binding");
            assert_eq!(relation, expected_relation);
        }
    }

    #[test]
    fn parse_controlled_count_extremum_is_full_consuming() {
        assert!(parse_quantity_ref_complete(
            "the greatest number of artifacts an opponent controls and draws"
        )
        .is_err());
        assert!(
            parse_quantity_ref_complete("the greatest number of artifacts you control").is_err()
        );
    }

    #[test]
    fn parse_player_with_most_cards_in_hand() {
        // CR 402.1: the cross-player hand-size MAX extremum.
        let (rest, q) =
            parse_player_with_extremum_cards_in_hand("the player with the most cards in hand")
                .unwrap();
        assert_eq!(
            q,
            QuantityRef::HandSize {
                player: PlayerScope::AllPlayers {
                    aggregate: AggregateFunction::Max,
                    exclude: None,
                },
            }
        );
        assert_eq!(rest, "");
    }

    #[test]
    fn parse_player_with_fewest_cards_in_hand() {
        // CR 402.1: the MIN direction — proves the aggregate parameterization,
        // not just Tales' Max direction.
        let (rest, q) =
            parse_player_with_extremum_cards_in_hand("the player with the fewest cards in hand")
                .unwrap();
        assert_eq!(
            q,
            QuantityRef::HandSize {
                player: PlayerScope::AllPlayers {
                    aggregate: AggregateFunction::Min,
                    exclude: None,
                },
            }
        );
        assert_eq!(rest, "");
    }

    #[test]
    fn parse_opponent_with_most_cards_in_hand() {
        // CR 402.1 + CR 102.2/102.3: opponent-scoped MAX extremum.
        let (rest, q) =
            parse_player_with_extremum_cards_in_hand("the opponent with the most cards in hand")
                .unwrap();
        assert_eq!(
            q,
            QuantityRef::HandSize {
                player: PlayerScope::Opponent {
                    aggregate: AggregateFunction::Max,
                },
            }
        );
        assert_eq!(rest, "");
    }

    #[test]
    fn parse_opponent_with_fewest_cards_in_hand() {
        // CR 402.1 + CR 102.2/102.3: opponent-scoped MIN extremum.
        let (rest, q) =
            parse_player_with_extremum_cards_in_hand("the opponent with the fewest cards in hand")
                .unwrap();
        assert_eq!(
            q,
            QuantityRef::HandSize {
                player: PlayerScope::Opponent {
                    aggregate: AggregateFunction::Min,
                },
            }
        );
        assert_eq!(rest, "");
    }

    #[test]
    fn parse_verbose_all_players_max_extremum_hand_size() {
        let (rest, q) = parse_quantity_ref(
            "the number of cards in the hand of the player with the most cards in hand",
        )
        .unwrap();
        assert_eq!(
            q,
            QuantityRef::HandSize {
                player: PlayerScope::AllPlayers {
                    aggregate: AggregateFunction::Max,
                    exclude: None,
                },
            }
        );
        assert_eq!(rest, "");
    }

    #[test]
    fn parse_verbose_all_players_min_extremum_hand_size() {
        let (rest, q) = parse_quantity_ref(
            "the number of cards in the hand of the player with the fewest cards in hand",
        )
        .unwrap();
        assert_eq!(
            q,
            QuantityRef::HandSize {
                player: PlayerScope::AllPlayers {
                    aggregate: AggregateFunction::Min,
                    exclude: None,
                },
            }
        );
        assert_eq!(rest, "");
    }

    #[test]
    fn parse_verbose_opponent_max_extremum_hand_size() {
        let (rest, q) = parse_quantity_ref(
            "the number of cards in the hand of the opponent with the most cards in hand",
        )
        .unwrap();
        assert_eq!(
            q,
            QuantityRef::HandSize {
                player: PlayerScope::Opponent {
                    aggregate: AggregateFunction::Max,
                },
            }
        );
        assert_eq!(rest, "");
    }

    #[test]
    fn parse_verbose_opponent_min_extremum_hand_size() {
        let (rest, q) = parse_quantity_ref(
            "the number of cards in the hand of the opponent with the fewest cards in hand",
        )
        .unwrap();
        assert_eq!(
            q,
            QuantityRef::HandSize {
                player: PlayerScope::Opponent {
                    aggregate: AggregateFunction::Min,
                },
            }
        );
        assert_eq!(rest, "");
    }

    #[test]
    fn player_with_extremum_cards_in_hand_reachable_via_quantity_ref() {
        // Confirms the new combinator is registered in the shared
        // `parse_quantity_ref` `alt`, so any quantity context gains the phrase.
        let (rest, q) = parse_quantity_ref("the player with the most cards in hand").unwrap();
        assert_eq!(
            q,
            QuantityRef::HandSize {
                player: PlayerScope::AllPlayers {
                    aggregate: AggregateFunction::Max,
                    exclude: None,
                },
            }
        );
        assert_eq!(rest, "");
    }

    #[test]
    fn parse_quantity_ref_cards_in_their_hand_is_target_zone_count() {
        // CR 109.4 + CR 115.7: "the number of cards in their hand" must resolve
        // against the effect's player target, not count every hand in the game.
        // Sword of War and Peace exemplar.
        let (rest, q) = parse_quantity_ref("the number of cards in their hand").unwrap();
        assert_eq!(
            q,
            QuantityRef::TargetZoneCardCount {
                zone: ZoneRef::Hand,
                scope: crate::types::ability::ControllerRef::TargetPlayer,
                binding: CountBinding::Anaphoric,
            }
        );
        assert_eq!(rest, "");
    }

    #[test]
    fn parse_quantity_ref_cards_in_that_players_hand_is_target_zone_count() {
        let (rest, q) = parse_quantity_ref("the number of cards in that player's hand").unwrap();
        assert_eq!(
            q,
            QuantityRef::TargetZoneCardCount {
                zone: ZoneRef::Hand,
                scope: crate::types::ability::ControllerRef::TargetPlayer,
                binding: CountBinding::Anaphoric,
            }
        );
        assert_eq!(rest, "");
    }

    #[test]
    fn test_parse_quantity_ref_self_power() {
        let (rest, q) = parse_quantity_ref("its power").unwrap();
        assert_eq!(
            q,
            QuantityRef::Power {
                scope: crate::types::ability::ObjectScope::Source,
                target_slot: crate::types::ability::PowerTargetSlot::Derived,
            }
        );
        assert_eq!(rest, "");
    }

    /// CR 400.7: Scavenge activates from the graveyard, so the source is a
    /// card. All four self-power phrasings must collapse to `SelfPower`.
    #[test]
    fn test_parse_quantity_ref_self_power_phrasings() {
        for phrase in [
            "its power",
            "~'s power",
            "this creature's power",
            "this card's power",
            // CR 208.3 + CR 608.2k: gendered/plural possessive pronouns are
            // interchangeable with "its" for the source's own power (Iron Fist,
            // Living Weapon — "deals damage equal to his power").
            "his power",
            "her power",
            "their power",
        ] {
            let (rest, q) = parse_quantity_ref(phrase).unwrap();
            assert_eq!(
                q,
                QuantityRef::Power {
                    scope: crate::types::ability::ObjectScope::Source,
                    target_slot: crate::types::ability::PowerTargetSlot::Derived,
                },
                "phrase: {phrase}"
            );
            assert_eq!(rest, "", "phrase: {phrase}");
        }
    }

    /// CR 208.3 + CR 608.2k: gendered/plural possessive pronouns reference the
    /// source's own toughness, mirroring the power phrasings.
    #[test]
    fn test_parse_quantity_ref_self_toughness_gendered_pronouns() {
        for phrase in ["his toughness", "her toughness", "their toughness"] {
            let (rest, q) = parse_quantity_ref(phrase).unwrap();
            assert_eq!(
                q,
                QuantityRef::Toughness {
                    scope: crate::types::ability::ObjectScope::Source
                },
                "phrase: {phrase}"
            );
            assert_eq!(rest, "", "phrase: {phrase}");
        }
    }

    /// CR 122.1 + CR 608.2k: "the number of +1/+1 counters on him/her/them"
    /// counts counters on the ability's own source — the gendered/plural
    /// objective pronouns are interchangeable with "it" (Red Hulk's Enrage
    /// reflex: "damage equal to the number of +1/+1 counters on him").
    #[test]
    fn test_parse_quantity_ref_counters_on_source_gendered_pronouns() {
        for phrase in [
            "the number of +1/+1 counters on him",
            "the number of +1/+1 counters on her",
            "the number of +1/+1 counters on them",
        ] {
            let (rest, q) = parse_quantity_ref(phrase).unwrap();
            assert_eq!(
                q,
                QuantityRef::CountersOn {
                    scope: crate::types::ability::ObjectScope::Source,
                    counter_type: Some(crate::types::counter::CounterType::Plus1Plus1),
                },
                "phrase: {phrase}"
            );
            assert_eq!(rest, "", "phrase: {phrase}");
        }
    }

    #[test]
    fn test_parse_quantity_ref_graveyard() {
        let (rest, q) = parse_quantity_ref("cards in your graveyard and").unwrap();
        assert_eq!(
            q,
            QuantityRef::ZoneCardCount {
                zone: ZoneRef::Graveyard,
                card_types: Vec::new(),
                scope: CountScope::Controller,
                filter: None,
            }
        );
        assert_eq!(rest, " and");
    }

    /// CR 105.2 + CR 109.2a: a card in a zone can be described by its number of
    /// colors. A battlefield status ("tapped") stays rejected.
    #[test]
    fn zone_card_count_reads_color_count_qualifiers() {
        for (phrase, comparator, count) in [
            (
                "colorless creature card in your graveyard",
                Comparator::EQ,
                0,
            ),
            (
                "multicolored creature cards in your graveyard",
                Comparator::GE,
                2,
            ),
        ] {
            let (rest, quantity) = parse_zone_card_count(phrase).unwrap();
            assert_eq!(rest, "", "{phrase}");
            assert_eq!(
                quantity,
                QuantityRef::ZoneCardCount {
                    zone: ZoneRef::Graveyard,
                    card_types: Vec::new(),
                    scope: CountScope::Controller,
                    filter: Some(TargetFilter::Typed(
                        TypedFilter::creature()
                            .properties(vec![FilterProp::ColorCount { comparator, count }]),
                    )),
                },
                "{phrase}"
            );
        }
        assert!(parse_zone_card_count("tapped creature cards in your graveyard").is_err());
    }

    #[test]
    fn relative_zone_card_count_cannot_declare_a_player_target() {
        for phrase in [
            "cards in their graveyard",
            "cards in that player's graveyard",
        ] {
            assert!(parse_zone_card_count(phrase).is_err(), "{phrase}");
            assert!(
                parse_contextual_zone_card_count(phrase, &PlayerAntecedents::default()).is_err(),
                "{phrase}"
            );
        }
    }

    #[test]
    fn contextual_zone_card_count_requires_a_player_antecedent() {
        let phrase = "land cards in that player's graveyard";
        assert!(parse_contextual_zone_card_count(phrase, &PlayerAntecedents::default()).is_err());
        let scope = ControllerRef::ParentTargetController;
        let antecedents = PlayerAntecedents {
            third_person: Some(scope.clone()),
            ..Default::default()
        };
        let (rest, count) = parse_contextual_zone_card_count(phrase, &antecedents).unwrap();
        assert!(rest.is_empty());
        assert_eq!(
            count,
            QuantityRef::ObjectCount {
                filter: TargetFilter::Typed(TypedFilter::new(TypeFilter::Land).properties(vec![
                    FilterProp::Owned { controller: scope },
                    FilterProp::InZone {
                        zone: Zone::Graveyard
                    },
                ])),
            }
        );
    }

    /// CR 202.3 + CR 608.2h: a hand census keeps its dynamic count while
    /// carrying the literal mana-value predicate on the counted cards.
    #[test]
    fn parse_zone_card_count_mana_value_filter() {
        let (rest, q) =
            parse_quantity_ref("cards in your hand with mana value 4 or greater").unwrap();
        assert_eq!(rest, "");
        assert_eq!(
            q,
            QuantityRef::ZoneCardCount {
                zone: ZoneRef::Hand,
                card_types: vec![],
                scope: CountScope::Controller,
                filter: Some(TargetFilter::Typed(TypedFilter::default().properties(
                    vec![FilterProp::Cmc {
                        comparator: Comparator::GE,
                        value: QuantityExpr::Fixed { value: 4 },
                    }]
                ),)),
            }
        );

        let (rest, q) =
            parse_quantity_ref("creature cards in your graveyard with mana value 4, 5, or 6")
                .unwrap();
        assert_eq!(rest, "");
        let QuantityRef::ZoneCardCount { filter, .. } = q else {
            panic!("typed zone count must remain a ZoneCardCount");
        };
        assert_eq!(
            filter,
            Some(TargetFilter::Typed(TypedFilter::default().properties(
                vec![FilterProp::AnyOf {
                    props: vec![
                        FilterProp::Cmc {
                            comparator: Comparator::EQ,
                            value: QuantityExpr::Fixed { value: 4 },
                        },
                        FilterProp::Cmc {
                            comparator: Comparator::EQ,
                            value: QuantityExpr::Fixed { value: 5 },
                        },
                        FilterProp::Cmc {
                            comparator: Comparator::EQ,
                            value: QuantityExpr::Fixed { value: 6 },
                        },
                    ],
                }]
            ),))
        );

        assert!(
            parse_quantity_ref("cards in your hand with mana value 4 or blue").is_err(),
            "a present but malformed mana-value head must not fall back to an unfiltered count"
        );
    }

    /// CR 201.2a + CR 608.2k: the Shrine cycle's (Aven Shrine, Cephalid Shrine)
    /// same-name qualifier filters the counted cards by the triggering spell.
    #[test]
    fn parse_zone_card_count_same_name_filter() {
        let same_name = || {
            Some(TargetFilter::Typed(TypedFilter::default().properties(
                vec![FilterProp::SharesQuality {
                    quality: SharedQuality::Name,
                    reference: Some(Box::new(TargetFilter::TriggeringSource)),
                    relation: SharedQualityRelation::Shares,
                }],
            )))
        };
        for (phrase, card_types, scope, filter) in [
            (
                "cards in all graveyards with the same name as that spell",
                vec![],
                CountScope::All,
                same_name(),
            ),
            (
                "cards in all graveyards with the same name as the spell",
                vec![],
                CountScope::All,
                same_name(),
            ),
            // Synthetic: no printed card counts cards of one card type, or cards in
            // one player's zone, with the qualifier after the zone. The nearest
            // printed cards are Aven Shrine (this count over all graveyards), Locket
            // of Yesterdays (a count of one graveyard, qualifier first: "card with
            // the same name as that spell in your graveyard") and Teferi's
            // Contingency (one player's zones, qualifier last, but not a count).
            (
                "creature cards in your graveyard with the same name as that spell",
                vec![TypeFilter::Creature],
                CountScope::Controller,
                same_name(),
            ),
            ("cards in all graveyards", vec![], CountScope::All, None),
        ] {
            let (rest, qty) = parse_quantity_ref(phrase).unwrap();
            assert_eq!(rest, "", "{phrase}");
            assert_eq!(
                qty,
                QuantityRef::ZoneCardCount {
                    zone: ZoneRef::Graveyard,
                    card_types,
                    scope,
                    filter,
                },
                "{phrase}"
            );
        }

        // Synthetic: no printed card names these referents on a zone-card count; the
        // nearest printed card is Cephalid Shrine ("as the spell").
        for unread in [
            "cards in all graveyards with the same name as that blue",
            "cards in all graveyards with the same name as that spell's target",
            "cards in all graveyards with the same name as that spell\u{2019}s target",
            "cards in all graveyards with the same name as the spells",
        ] {
            assert!(
                parse_quantity_ref(unread).is_err(),
                "an unread name referent must not fall back to an unfiltered count: {unread}"
            );
        }
    }

    #[test]
    fn parse_zone_card_count_keeps_unfiltered_and_object_boundaries() {
        let (rest, unfiltered) = parse_quantity_ref("cards in your hand").unwrap();
        assert_eq!(rest, "");
        assert_eq!(
            unfiltered,
            QuantityRef::ZoneCardCount {
                zone: ZoneRef::Hand,
                card_types: vec![],
                scope: CountScope::Controller,
                filter: None,
            }
        );

        let (rest, object_count) =
            parse_type_count_on_battlefield("creatures on the battlefield").unwrap();
        assert_eq!(rest, "");
        assert!(
            matches!(object_count, QuantityRef::ObjectCount { .. }),
            "a battlefield object phrase must not be captured as a zone-card count: {object_count:?}"
        );
    }

    /// CR 404.1 + CR 102.2: the whole phrase reading of an opponents'-graveyard
    /// count — both possessives, the bare "cards in …" head, and an optional
    /// card-type list — is one shared grammar authority (`parse_zone_card_count`
    /// + `parse_scoped_zone_ref`). Locks the combinator the deletion relies on.
    #[test]
    fn parse_quantity_ref_cards_in_opponents_graveyards_scope() {
        for (phrase, card_types) in [
            ("the number of cards in your opponents' graveyards", vec![]),
            ("the number of cards in opponents' graveyards", vec![]),
            ("cards in your opponents' graveyards", vec![]),
            (
                "creature cards in your opponents' graveyards",
                vec![TypeFilter::Creature],
            ),
        ] {
            let (rest, q) = parse_quantity_ref(phrase).unwrap();
            assert_eq!(rest, "", "{phrase}");
            assert_eq!(
                q,
                QuantityRef::ZoneCardCount {
                    zone: ZoneRef::Graveyard,
                    card_types,
                    scope: CountScope::Opponents,
                    filter: None,
                },
                "{phrase}"
            );
        }
    }

    /// CR 604.3: `" and/or "` joins multiple type filters as a disjunction,
    /// matching cards with any of the listed types. Used by the Ghitu
    /// Lavarunner / Magmatic Channeler / Curious Homunculus class ("instant
    /// and/or sorcery cards in your graveyard").
    #[test]
    fn test_parse_quantity_ref_and_or_type_list_in_graveyard() {
        let (rest, q) =
            parse_quantity_ref("instant and/or sorcery cards in your graveyard").unwrap();
        assert_eq!(
            q,
            QuantityRef::ZoneCardCount {
                zone: ZoneRef::Graveyard,
                card_types: vec![TypeFilter::Instant, TypeFilter::Sorcery],
                scope: CountScope::Controller,
                filter: None,
            }
        );
        assert_eq!(rest, "");
    }

    /// CR 716.2: Hearth Elemental includes Adventure cards whose front face is
    /// a permanent, in addition to instant and sorcery cards.
    #[test]
    fn test_parse_quantity_ref_instant_sorcery_or_adventure_in_graveyard() {
        let (rest, q) = parse_quantity_ref(
            "cards in your graveyard that are instant cards, sorcery cards, and/or have an adventure",
        )
        .unwrap();
        assert_eq!(rest, "");
        assert_eq!(
            q,
            QuantityRef::ZoneCardCount {
                zone: ZoneRef::Graveyard,
                card_types: vec![],
                scope: CountScope::Controller,
                filter: Some(TargetFilter::Or {
                    filters: vec![
                        TargetFilter::Typed(TypedFilter::new(TypeFilter::AnyOf(vec![
                            TypeFilter::Instant,
                            TypeFilter::Sorcery,
                        ]))),
                        TargetFilter::Typed(
                            TypedFilter::card().properties(vec![FilterProp::HasAdventure]),
                        ),
                    ],
                }),
            }
        );
    }

    /// CR 604.3: Plain `" or "` joining is also valid in Oracle text — both
    /// forms appear historically depending on era ("instant or sorcery
    /// cards"). Resolves identically to the `and/or` form.
    #[test]
    fn test_parse_quantity_ref_or_type_list_in_graveyard() {
        let (rest, q) = parse_quantity_ref("instant or sorcery cards in your graveyard").unwrap();
        assert_eq!(
            q,
            QuantityRef::ZoneCardCount {
                zone: ZoneRef::Graveyard,
                card_types: vec![TypeFilter::Instant, TypeFilter::Sorcery],
                scope: CountScope::Controller,
                filter: None,
            }
        );
        assert_eq!(rest, "");
    }

    /// CR 604.3: `" and "` joining for compound type lists in zone-count
    /// phrases ("artifact and creature cards in your graveyard"). Disjunction
    /// at the count level (`matches_zone_card_filter` uses `.iter().any(...)`).
    #[test]
    fn test_parse_quantity_ref_and_type_list_in_graveyard() {
        let (rest, q) =
            parse_quantity_ref("artifact and creature cards in your graveyard").unwrap();
        assert_eq!(
            q,
            QuantityRef::ZoneCardCount {
                zone: ZoneRef::Graveyard,
                card_types: vec![TypeFilter::Artifact, TypeFilter::Creature],
                scope: CountScope::Controller,
                filter: None,
            }
        );
        assert_eq!(rest, "");
    }

    /// CR 604.3: End-to-end through `parse_inner_condition`, the path used by
    /// `parse_static_condition` for "as long as ..." gates. Pins the Ghitu
    /// Lavarunner regression at the static-condition layer.
    #[test]
    fn test_parse_inner_condition_there_are_and_or() {
        use crate::parser::oracle_nom::condition::parse_inner_condition;
        use crate::types::ability::{Comparator, StaticCondition};

        let (rest, cond) = parse_inner_condition(
            "there are two or more instant and/or sorcery cards in your graveyard",
        )
        .unwrap();
        assert_eq!(rest, "");
        match cond {
            StaticCondition::QuantityComparison {
                lhs,
                comparator,
                rhs,
            } => {
                assert_eq!(comparator, Comparator::GE);
                assert_eq!(rhs, QuantityExpr::Fixed { value: 2 });
                match lhs {
                    QuantityExpr::Ref {
                        qty:
                            QuantityRef::ZoneCardCount {
                                zone,
                                card_types,
                                scope,
                                filter: None,
                            },
                    } => {
                        assert_eq!(zone, ZoneRef::Graveyard);
                        assert_eq!(card_types, vec![TypeFilter::Instant, TypeFilter::Sorcery]);
                        assert_eq!(scope, CountScope::Controller);
                    }
                    other => panic!("expected ZoneCardCount lhs, got {other:?}"),
                }
            }
            other => panic!("expected QuantityComparison, got {other:?}"),
        }
    }

    #[test]
    fn test_parse_quantity_ref_subtype_cards_in_graveyard() {
        let (rest, q) = parse_quantity_ref("Lesson cards in your graveyard").unwrap();
        assert_eq!(
            q,
            QuantityRef::ZoneCardCount {
                zone: ZoneRef::Graveyard,
                card_types: vec![TypeFilter::Subtype("Lesson".to_string())],
                scope: CountScope::Controller,
                filter: None,
            }
        );
        assert_eq!(rest, "");
    }

    #[test]
    fn parse_paid_energy_this_way_uses_resolution_payment_amount() {
        for phrase in [
            "the amount of {e} paid this way",
            "amount of {e} paid this way",
        ] {
            let (rest, qty) = parse_quantity_ref(phrase).unwrap();
            assert_eq!(rest, "", "{phrase:?} must fully consume");
            assert_eq!(qty, QuantityRef::EventContextAmount, "{phrase:?}");
        }
    }

    #[test]
    fn test_parse_opponents_total_life_lost_this_turn() {
        let (rest, q) =
            parse_quantity_ref("the total amount of life your opponents have lost this turn")
                .unwrap();
        assert_eq!(
            q,
            QuantityRef::LifeLost {
                player: PlayerScope::Opponent {
                    aggregate: AggregateFunction::Sum,
                },
                window: TurnWindow::ThisTurn,
            }
        );
        assert_eq!(rest, "");
    }

    #[test]
    fn test_parse_distinct_card_types_in_exile() {
        let (rest, q) =
            parse_quantity_ref("the number of card types among cards in exile").unwrap();
        assert_eq!(
            q,
            QuantityRef::DistinctCardTypes {
                source: CardTypeSetSource::Zone {
                    zone: ZoneRef::Exile,
                    scope: CountScope::All,
                },
            }
        );
        assert_eq!(rest, "");
    }

    #[test]
    fn test_parse_distinct_permanent_types_in_your_graveyard() {
        let (rest, q) =
            parse_quantity_ref("the number of permanent types among cards in your graveyard")
                .unwrap();
        let QuantityRef::ObjectCountDistinct {
            filter: TargetFilter::Typed(filter),
            qualities,
        } = q
        else {
            panic!("expected permanent-type ObjectCountDistinct, got {q:?}");
        };
        assert_eq!(rest, "");
        assert_eq!(qualities, vec![SharedQuality::PermanentType]);
        assert_eq!(filter.type_filters, vec![TypeFilter::Card]);
        assert_eq!(filter.controller, Some(ControllerRef::You));
        assert!(filter.properties.contains(&FilterProp::InZone {
            zone: Zone::Graveyard
        }));
    }

    #[test]
    fn test_parse_distinct_card_types_exiled_with_source() {
        let (rest, q) =
            parse_quantity_ref("the number of card types among cards exiled with ~").unwrap();
        assert_eq!(
            q,
            QuantityRef::DistinctCardTypes {
                source: CardTypeSetSource::ExiledBySource,
            }
        );
        assert_eq!(rest, "");
    }

    #[test]
    fn test_parse_distinct_card_types_exiled_with_this_creature() {
        let (rest, q) =
            parse_quantity_ref("the number of card types among cards exiled with this creature")
                .unwrap();
        assert_eq!(
            q,
            QuantityRef::DistinctCardTypes {
                source: CardTypeSetSource::ExiledBySource,
            }
        );
        assert_eq!(rest, "");
    }

    #[test]
    fn test_parse_shared_card_types_they_share_with_exiled_with_source() {
        // Cemetery Prowler #6898: "they share with" lowers to the intersection
        // variant, not the population-only `DistinctCardTypes`.
        let (rest, q) =
            parse_quantity_ref("the number of card types they share with cards exiled with ~")
                .unwrap();
        assert_eq!(
            q,
            QuantityRef::SharedCardTypes {
                source: CardTypeSetSource::ExiledBySource,
            }
        );
        assert_eq!(rest, "");
    }

    #[test]
    fn test_parse_for_each_card_type_they_share_with_exiled_with_source() {
        // Cemetery Prowler #6898: "for each card type they share with …" routes
        // to `SharedCardTypes`, distinct from the "among" head.
        let (rest, q) =
            parse_for_each_clause_ref("card type they share with cards exiled with ~").unwrap();
        assert_eq!(
            q,
            QuantityRef::SharedCardTypes {
                source: CardTypeSetSource::ExiledBySource,
            }
        );
        assert_eq!(rest, "");
    }

    #[test]
    fn test_parse_distinct_card_types_among_other_nonland_permanents() {
        let (rest, q) = parse_quantity_ref(
            "the number of card types among other nonland permanents you control",
        )
        .unwrap();
        let QuantityRef::DistinctCardTypes {
            source:
                CardTypeSetSource::Objects {
                    filter: TargetFilter::Typed(filter),
                },
        } = q
        else {
            panic!("expected object-scoped DistinctCardTypes, got {q:?}");
        };
        assert_eq!(rest, "");
        assert_eq!(filter.controller, Some(ControllerRef::You));
        assert!(filter
            .type_filters
            .iter()
            .any(|type_filter| matches!(type_filter, TypeFilter::Permanent)));
        assert!(filter
            .type_filters
            .iter()
            .any(|type_filter| matches!(type_filter, TypeFilter::Non(inner) if **inner == TypeFilter::Land)));
        assert!(filter
            .properties
            .iter()
            .any(|property| matches!(property, FilterProp::Another)));
    }

    #[test]
    fn test_parse_distinct_card_types_among_cards_discarded_this_way() {
        // Occult Epiphany #3307: singular "card type" + Discarded cause.
        let (rest, q) =
            parse_distinct_card_types_among_tracked_set("card type among cards discarded this way")
                .unwrap();
        assert_eq!(rest, "");
        assert_eq!(
            q,
            QuantityRef::DistinctCardTypes {
                source: CardTypeSetSource::TrackedSet {
                    set: TrackedAnaphorSource::ChainSet,
                    caused_by: Some(ThisWayCause::Discarded),
                    filter: None,
                },
            }
        );
    }

    #[test]
    fn test_parse_distinct_card_types_among_cards_exiled_this_way() {
        // Plural "card types" + Exiled cause.
        let (rest, q) =
            parse_distinct_card_types_among_tracked_set("card types among cards exiled this way")
                .unwrap();
        assert_eq!(rest, "");
        assert_eq!(
            q,
            QuantityRef::DistinctCardTypes {
                source: CardTypeSetSource::TrackedSet {
                    set: TrackedAnaphorSource::ChainSet,
                    caused_by: Some(ThisWayCause::Exiled),
                    filter: None,
                },
            }
        );
    }

    #[test]
    fn test_distinct_card_types_among_tracked_set_via_parse_quantity_ref() {
        // The combinator must win over `parse_distinct_card_types_among_objects`
        // when reached through the top-level `parse_quantity_ref` alt chain.
        let (rest, q) = parse_quantity_ref("card types among cards discarded this way").unwrap();
        assert_eq!(rest, "");
        assert_eq!(
            q,
            QuantityRef::DistinctCardTypes {
                source: CardTypeSetSource::TrackedSet {
                    set: TrackedAnaphorSource::ChainSet,
                    caused_by: Some(ThisWayCause::Discarded),
                    filter: None,
                },
            }
        );
    }

    #[test]
    fn test_parse_number_of_cards_exiled_with_it() {
        let (rest, q) = parse_quantity_ref("the number of cards exiled with it").unwrap();
        assert_eq!(q, QuantityRef::CardsExiledBySource { card_types: vec![] });
        assert_eq!(rest, "");
    }

    #[test]
    fn test_parse_number_of_creature_cards_exiled_with_source() {
        // CR 406.6 + CR 607.2a + CR 205.2a: Negative Zone Portal — a type
        // infix narrows the linked-exile count ("creature cards exiled
        // with ~" counts only creatures).
        let (rest, q) = parse_quantity_ref("the number of creature cards exiled with ~").unwrap();
        assert_eq!(
            q,
            QuantityRef::CardsExiledBySource {
                card_types: vec![TypeFilter::Creature]
            }
        );
        assert_eq!(rest, "");
    }

    #[test]
    fn test_parse_type_infix_with_no_types_declines() {
        // Fail-closed: an infix that yields no card types must decline
        // rather than silently count every linked card — and neighboring
        // heads ("all cards exiled with ~", the share-quality arm's) must
        // keep routing past this production.
        assert!(parse_quantity_ref("the number of all cards exiled with ~").is_err());
    }

    #[test]
    fn test_parse_quantity_ref_life_lost() {
        let (rest, q) = parse_quantity_ref("the life you've lost this turn").unwrap();
        assert_eq!(
            q,
            QuantityRef::LifeLost {
                player: PlayerScope::Controller,
                window: TurnWindow::ThisTurn,
            }
        );
        assert_eq!(rest, "");
    }

    #[test]
    fn test_parse_quantity_ref_amount_of_life_gained() {
        // CR 119.3: Hope Estheim class — "the amount of life you gained this turn".
        let (rest, q) = parse_quantity_ref("the amount of life you gained this turn").unwrap();
        assert_eq!(
            q,
            QuantityRef::LifeGained {
                basis: crate::types::ability::LifeGainBasis::ThisTurn(PlayerScope::Controller)
            }
        );
        assert_eq!(rest, "");
    }

    #[test]
    fn test_parse_quantity_ref_amount_of_life_lost() {
        let (rest, q) = parse_quantity_ref("the amount of life you lost this turn").unwrap();
        assert_eq!(
            q,
            QuantityRef::LifeLost {
                player: PlayerScope::Controller,
                window: TurnWindow::ThisTurn,
            }
        );
        assert_eq!(rest, "");
    }

    /// CR 115.1 + CR 119.3 + CR 608.2c: the third-person "they" / "that player"
    /// life-lost anaphor must emit `PlayerScope::Target` at the leaf — the player
    /// the surrounding LoseLife affects — so a targeted clause (Blitzwing) reads
    /// the target's own loss and a per-opponent loop (Wound Reflection) can be
    /// rebound to `ScopedPlayer` by `rewrite_player_scope_refs`. Guards against
    /// the prior `Controller` mapping that drained the source's controller.
    #[test]
    fn parse_quantity_ref_third_person_life_lost_is_target_scoped() {
        // The article-only forms are the exact Wound Reflection / Archfiend /
        // Warlock / Blitzwing phrasings. The "amount of life they lost" gloss
        // (Astarion Feed) is consumed by `parse_life_lost_ref`'s leading
        // `opt("the amount of ")` strip and read by
        // `parse_third_person_life_change`, which also yields `Target`
        // (`parse_quantity_ref_third_person_life_change_amount_of_gloss`).
        for phrase in [
            "the life they lost this turn",
            "the life that player lost this turn",
        ] {
            let (rest, q) = parse_quantity_ref(phrase).unwrap();
            assert_eq!(
                q,
                QuantityRef::LifeLost {
                    player: PlayerScope::Target,
                    window: TurnWindow::ThisTurn,
                },
                "{phrase:?} must be Target-scoped, got {q:?}"
            );
            assert_eq!(rest, "", "{phrase:?} left remainder {rest:?}");
        }
    }

    /// Over-broadening guard: the first-person "you"/"you've" arms must stay
    /// `Controller`-scoped (CR 109.5 — "you" is the controller, never a target).
    #[test]
    fn parse_quantity_ref_first_person_life_lost_stays_controller() {
        for phrase in [
            "the life you lost this turn",
            "the life you've lost this turn",
            "total life you lost this turn",
        ] {
            let (rest, q) = parse_quantity_ref(phrase).unwrap();
            assert_eq!(
                q,
                QuantityRef::LifeLost {
                    player: PlayerScope::Controller,
                    window: TurnWindow::ThisTurn,
                },
                "{phrase:?} must stay Controller-scoped, got {q:?}"
            );
            assert_eq!(rest, "", "{phrase:?} left remainder {rest:?}");
        }
    }

    /// CR 119.3 + CR 608.2c: the "(the) amount of life they|that player
    /// lost|gained [this turn]" forms (Astarion's Feed / Friends glosses) map the
    /// third-person anaphor to the clause's target player; the first-person
    /// "you" form stays `Controller`.
    #[test]
    fn parse_quantity_ref_third_person_life_change_amount_of_gloss() {
        for (phrase, expected) in [
            (
                "the amount of life they lost this turn",
                QuantityRef::LifeLost {
                    player: PlayerScope::Target,
                    window: TurnWindow::ThisTurn,
                },
            ),
            (
                "the amount of life that player lost this turn",
                QuantityRef::LifeLost {
                    player: PlayerScope::Target,
                    window: TurnWindow::ThisTurn,
                },
            ),
            (
                "the amount of life they lost",
                QuantityRef::LifeLost {
                    player: PlayerScope::Target,
                    window: TurnWindow::ThisTurn,
                },
            ),
            (
                "the amount of life that player lost",
                QuantityRef::LifeLost {
                    player: PlayerScope::Target,
                    window: TurnWindow::ThisTurn,
                },
            ),
            (
                "the amount of life they gained this turn",
                QuantityRef::LifeGained {
                    basis: crate::types::ability::LifeGainBasis::ThisTurn(PlayerScope::Target),
                },
            ),
            (
                "the amount of life that player gained this turn",
                QuantityRef::LifeGained {
                    basis: crate::types::ability::LifeGainBasis::ThisTurn(PlayerScope::Target),
                },
            ),
            (
                "the amount of life they gained",
                QuantityRef::LifeGained {
                    basis: crate::types::ability::LifeGainBasis::ThisTurn(PlayerScope::Target),
                },
            ),
            (
                "the amount of life that player gained",
                QuantityRef::LifeGained {
                    basis: crate::types::ability::LifeGainBasis::ThisTurn(PlayerScope::Target),
                },
            ),
            (
                "the amount of life you lost this turn",
                QuantityRef::LifeLost {
                    player: PlayerScope::Controller,
                    window: TurnWindow::ThisTurn,
                },
            ),
        ] {
            let (rest, q) = parse_quantity_ref(phrase).unwrap();
            assert_eq!(q, expected, "{phrase:?}");
            assert_eq!(rest, "", "{phrase:?} left remainder {rest:?}");
        }
    }

    #[test]
    fn test_parse_quantity_failure() {
        assert!(parse_quantity("xyz").is_err());
    }

    #[test]
    fn test_parse_for_each_die_result_parity() {
        // CR 706.4: "for each even/odd result" counts matching die results.
        let (rest, q) = parse_for_each_clause_ref("even result").unwrap();
        assert_eq!(
            q,
            QuantityRef::DieResultCount {
                filter: Some(DieResultFilter::Parity(Parity::Even)),
                tally: DieResultTally::EveryResult,
            }
        );
        assert_eq!(rest, "");
        let (rest, q) = parse_for_each_clause_ref("odd result, create a token").unwrap();
        assert_eq!(
            q,
            QuantityRef::DieResultCount {
                filter: Some(DieResultFilter::Parity(Parity::Odd)),
                tally: DieResultTally::EveryResult,
            }
        );
        assert_eq!(rest, ", create a token");
        // "for each different result" counts every result, equal results once.
        let different = QuantityRef::DieResultCount {
            filter: None,
            tally: DieResultTally::DifferentResults,
        };
        let (rest, q) = parse_for_each_clause_ref("different result").unwrap();
        assert_eq!((rest, &q), ("", &different));
        let (rest, q) = parse_for_each_clause_ref("different result, create a token").unwrap();
        assert_eq!((rest, &q), (", create a token", &different));
        // Negatives: no qualifier, plural, and a longer word never bind.
        assert!(parse_for_each_die_result("result").is_err());
        assert!(parse_for_each_die_result("even results").is_err());
        assert!(parse_for_each_die_result("even resultx").is_err());
        assert!(parse_for_each_die_result("different results").is_err());
        assert!(parse_for_each_die_result("different resultx").is_err());
        // Golden Ratio's "for each different power among creatures you control"
        // still reaches its own arm.
        let (rest, q) =
            parse_for_each_clause_ref("different power among creatures you control").unwrap();
        assert_eq!(rest, "");
        assert_eq!(distinct_qualities(&q), vec![SharedQuality::Power]);
    }

    #[test]
    fn test_parse_for_each_card_drawn_this_way() {
        let (rest, q) = parse_for_each_clause_ref("card drawn this way").unwrap();
        assert_eq!(q, QuantityRef::EventContextAmount);
        assert_eq!(rest, "");
    }

    #[test]
    fn test_parse_event_context_refs() {
        let (rest, q) = parse_quantity_ref("that much life").unwrap();
        assert_eq!(q, QuantityRef::EventContextAmount);
        assert_eq!(rest, " life");

        let (rest, q) = parse_quantity_ref("that damage").unwrap();
        assert_eq!(q, QuantityRef::EventContextAmount);
        assert_eq!(rest, "");

        // CR 608.2h: bare "the damage dealt" form maps to EventContextAmount.
        let (rest, q) = parse_quantity_ref("the damage dealt").unwrap();
        assert_eq!(q, QuantityRef::EventContextAmount);
        assert_eq!(rest, "");

        let (rest2, q2) = parse_quantity_ref("that creature's power").unwrap();
        assert_eq!(
            q2,
            QuantityRef::Power {
                scope: ObjectScope::CostPaidObject,
                target_slot: crate::types::ability::PowerTargetSlot::Derived,
            }
        );
        assert_eq!(rest2, "");

        // CR 608.2k + CR 700.4 (issue #5333): of-genitive form of the dies-trigger
        // referent's P/T — Death's Presence's "the power of the creature that
        // died" must bind the same CostPaidObject scope as the possessive form,
        // not fall through to an unbound Variable (which resolved to 0 counters).
        for (phrase, expected) in [
            (
                "the power of the creature that died",
                QuantityRef::Power {
                    scope: ObjectScope::CostPaidObject,
                    target_slot: crate::types::ability::PowerTargetSlot::Derived,
                },
            ),
            (
                "the toughness of the creature that died",
                QuantityRef::Toughness {
                    scope: ObjectScope::CostPaidObject,
                },
            ),
            // The optional " this turn" qualifier keeps the same singular referent.
            (
                "the power of the creature that died this turn",
                QuantityRef::Power {
                    scope: ObjectScope::CostPaidObject,
                    target_slot: crate::types::ability::PowerTargetSlot::Derived,
                },
            ),
        ] {
            let (rest, q) = parse_quantity_ref(phrase).unwrap();
            assert_eq!(q, expected, "phrase {phrase:?}");
            assert_eq!(rest, "", "phrase {phrase:?} must fully consume");
        }

        let (rest3, q3) = parse_quantity_ref("the amassed Army's power").unwrap();
        assert_eq!(
            q3,
            QuantityRef::Power {
                scope: ObjectScope::AmassedArmy,
                target_slot: crate::types::ability::PowerTargetSlot::Derived,
            }
        );
        assert_eq!(rest3, "");

        let (rest4, q4) = parse_quantity_ref("the Army you amassed's toughness").unwrap();
        assert_eq!(
            q4,
            QuantityRef::Toughness {
                scope: ObjectScope::AmassedArmy,
            }
        );
        assert_eq!(rest4, "");
    }

    #[test]
    fn test_parse_anaphoric_target_card_property_refs() {
        let cases = [
            (
                "that creature card's power",
                QuantityRef::Power {
                    scope: ObjectScope::Target,
                    target_slot: crate::types::ability::PowerTargetSlot::Derived,
                },
            ),
            (
                "that creature card's toughness",
                QuantityRef::Toughness {
                    scope: ObjectScope::Target,
                },
            ),
            (
                "that artifact card's mana value",
                QuantityRef::ObjectManaValue {
                    scope: ObjectScope::Target,
                },
            ),
        ];

        for (input, expected) in cases {
            let (rest, qty) = parse_quantity_ref(input).unwrap();
            assert_eq!(qty, expected);
            assert_eq!(rest, "");
        }
    }

    /// CR 117.1 + CR 202.3: Food Chain — "the exiled creature's mana value"
    /// resolves to the cost-paid object snapshot (NOT the trigger-event
    /// source), so the parser must emit a cost-paid-object-scoped mana value.
    #[test]
    fn test_parse_exiled_creatures_mana_value() {
        let (rest, q) = parse_quantity_ref("the exiled creature's mana value").unwrap();
        assert_eq!(
            q,
            QuantityRef::ObjectManaValue {
                scope: ObjectScope::CostPaidObject
            }
        );
        assert_eq!(rest, "");
    }

    /// CR 117.1 + CR 202.3: Burnt Offering / Metamorphosis — additional
    /// sacrifice cost referenced as "the sacrificed creature's mana value".
    #[test]
    fn test_parse_sacrificed_creatures_mana_value() {
        let (rest, q) = parse_quantity_ref("the sacrificed creature's mana value").unwrap();
        assert_eq!(
            q,
            QuantityRef::ObjectManaValue {
                scope: ObjectScope::CostPaidObject
            }
        );
        assert_eq!(rest, "");
    }

    /// Parser must accept the legacy "converted mana cost" phrasing.
    #[test]
    fn test_parse_sacrificed_creatures_converted_mana_cost() {
        let (rest, q) =
            parse_quantity_ref("the sacrificed creature's converted mana cost").unwrap();
        assert_eq!(
            q,
            QuantityRef::ObjectManaValue {
                scope: ObjectScope::CostPaidObject
            }
        );
        assert_eq!(rest, "");
    }

    #[test]
    fn test_parse_equal_to() {
        let (rest, q) = parse_equal_to("equal to its power").unwrap();
        assert_eq!(
            q,
            QuantityExpr::Ref {
                qty: QuantityRef::Power {
                    scope: crate::types::ability::ObjectScope::Source,
                    target_slot: crate::types::ability::PowerTargetSlot::Derived,
                }
            }
        );
        assert_eq!(rest, "");
    }

    #[test]
    fn test_parse_for_each() {
        let (rest, q) = parse_for_each("for each creature you control").unwrap();
        match q {
            QuantityRef::ObjectCount { filter } => match filter {
                TargetFilter::Typed(tf) => {
                    assert!(matches!(tf.type_filters[0], TypeFilter::Creature));
                    assert_eq!(tf.controller, Some(ControllerRef::You));
                }
                _ => panic!("expected Typed filter"),
            },
            _ => panic!("expected ObjectCount"),
        }
        assert_eq!(rest, "");
    }

    /// CR 608.2h: destructure the LIVE-population reading
    /// (`QuantityRef::EnteredThisTurn`), whose controller lives on the filter.
    fn assert_entered_this_turn_typed(
        q: QuantityRef,
    ) -> (Vec<TypeFilter>, Option<ControllerRef>, Vec<FilterProp>) {
        match q {
            QuantityRef::EnteredThisTurn {
                filter:
                    TargetFilter::Typed(TypedFilter {
                        type_filters,
                        controller,
                        properties,
                    }),
            } => (type_filters, controller, properties),
            other => panic!("expected typed EnteredThisTurn ref, got {other:?}"),
        }
    }

    /// CR 608.2i: destructure the LOOK-BACK reading
    /// (`QuantityRef::BattlefieldEntriesThisTurn`), whose "under whose control"
    /// lives on the `PlayerScope` and whose filter is therefore BARE.
    fn assert_ledger_entries_this_turn_typed(
        q: QuantityRef,
    ) -> (
        PlayerScope,
        Vec<TypeFilter>,
        Option<ControllerRef>,
        Vec<FilterProp>,
    ) {
        match q {
            QuantityRef::BattlefieldEntriesThisTurn {
                player,
                filter:
                    TargetFilter::Typed(TypedFilter {
                        type_filters,
                        controller,
                        properties,
                    }),
            } => (player, type_filters, controller, properties),
            other => panic!("expected typed BattlefieldEntriesThisTurn ref, got {other:?}"),
        }
    }

    #[test]
    fn parse_for_each_entered_this_turn_under_your_control() {
        let (rest, q) = parse_for_each_clause_ref(
            "land that entered the battlefield under your control this turn",
        )
        .unwrap();
        assert_eq!(rest, "");
        let (player, type_filters, controller, properties) =
            assert_ledger_entries_this_turn_typed(q);
        assert_eq!(player, PlayerScope::Controller);
        assert_eq!(type_filters, vec![TypeFilter::Land]);
        // CR 608.2i: the tally keys on `record.controller` via the scope, so the
        // filter must NOT carry a controller of its own.
        assert_eq!(controller, None);
        assert!(properties.is_empty());
    }

    #[test]
    fn issue_634_causative_battlefield_entry_quantities() {
        let (rest, quantity) = parse_quantity_ref(
            "the number of nontoken creatures you had enter the battlefield under your control this turn",
        )
        .unwrap();
        assert_eq!(rest, "");
        assert_eq!(
            assert_ledger_entries_this_turn_typed(quantity),
            (
                PlayerScope::Controller,
                vec![TypeFilter::Creature],
                None,
                vec![FilterProp::NonToken]
            )
        );

        for text in [
            "land you had enter the battlefield under your control this turn",
            "land you had enter under your control this turn",
        ] {
            let (rest, quantity) = parse_for_each_clause_ref(text).unwrap();
            assert_eq!(rest, "");
            assert_eq!(
                assert_ledger_entries_this_turn_typed(quantity),
                (
                    PlayerScope::Controller,
                    vec![TypeFilter::Land],
                    None,
                    vec![]
                )
            );
        }

        for text in [
            "land you had enter this turn",
            "land you had enter under your control",
            "land you had enter under an opponent's control this turn",
        ] {
            assert!(parse_entered_this_turn_ref(text).is_err(), "{text}");
        }
    }

    #[test]
    fn issue_634_entry_quantity_refuses_tapped_snapshot_filter() {
        let (filter, rest) = parse_type_phrase_folding("tapped creatures");
        assert_eq!(rest, "");
        assert_eq!(
            filter,
            TargetFilter::Typed(TypedFilter::creature().properties(vec![FilterProp::Tapped]))
        );
        assert!(parse_entered_this_turn_ref(
            "tapped creatures that entered the battlefield under your control this turn"
        )
        .is_err());
    }

    #[test]
    fn parse_for_each_other_subtype_entered_this_turn() {
        let (rest, q) = parse_for_each_clause_ref(
            "other zombie that entered the battlefield under your control this turn",
        )
        .unwrap();
        assert_eq!(rest, "");
        let (player, type_filters, controller, properties) =
            assert_ledger_entries_this_turn_typed(q);
        assert_eq!(player, PlayerScope::Controller);
        assert_eq!(
            type_filters,
            vec![TypeFilter::Subtype("Zombie".to_string())]
        );
        assert_eq!(controller, None);
        assert!(properties.iter().any(|prop| prop == &FilterProp::Another));
    }

    /// IN-CRATE BOUNDARY LOCK (BB-FU10): Tromell, Seymour's Butler binds the
    /// controller to the SUBJECT NOUN ("nontoken creatures you control that
    /// entered this turn"), which is CR 608.2h live-population, NOT the CR 608.2i
    /// look-back ledger. If this ever asserts `BattlefieldEntriesThisTurn` the
    /// discriminator has been widened to the wrong constituent.
    #[test]
    fn parse_number_of_controlled_entered_this_turn() {
        let (rest, q) = parse_quantity_ref(
            "the number of nontoken creatures you control that entered this turn",
        )
        .unwrap();
        assert_eq!(rest, "");
        let (type_filters, controller, properties) = assert_entered_this_turn_typed(q);
        assert!(type_filters.contains(&TypeFilter::Creature));
        assert!(properties.contains(&FilterProp::NonToken));
        assert_eq!(controller, Some(ControllerRef::You));
    }

    /// CR 101.4 + CR 608.2d: "the highest number" / "the lowest number" reads as
    /// the cross-player extremum of the secretly-chosen numbers — and NOT any of
    /// the look-alike phrases that share its opening words.
    #[test]
    fn parse_extreme_chosen_number_ref_shape() {
        for (text, aggregate) in [
            ("the highest number", AggregateFunction::Max),
            ("the lowest number", AggregateFunction::Min),
        ] {
            let (rest, q) = parse_extreme_chosen_number_ref(text).unwrap();
            assert_eq!(rest, "");
            assert_eq!(
                q,
                QuantityRef::PlayerChosenNumber {
                    player: PlayerScope::AllPlayers {
                        aggregate,
                        exclude: None,
                    },
                },
                "{text}"
            );
        }

        // The clause continues past the noun — still the same reference, with
        // the remainder handed back (Wheel of Misfortune's "… to each player").
        let (rest, q) =
            parse_extreme_chosen_number_ref("the highest number to each player").unwrap();
        assert_eq!(rest, " to each player");
        assert!(matches!(q, QuantityRef::PlayerChosenNumber { .. }));

        // A COUNTING phrase ("the highest number OF cards …") belongs to the
        // object-count grammar; a PLURAL bookkeeping noun ("the highest and
        // lowest numberS revealed this way") is not a value reference at all.
        for unrelated in [
            "the highest number of cards in hand among players",
            "the highest numbers revealed this way",
            "the lowest numbers revealed this way",
        ] {
            assert!(
                parse_extreme_chosen_number_ref(unrelated).is_err(),
                "{unrelated} must not read as a chosen-number extremum"
            );
        }
    }

    /// CR 614.12a + CR 400.7: the Phyrexian Processor class back-references —
    /// "the life paid as \<subject\> entered" — read the pre-entry latch via
    /// `ChosenNumber`. One row per subject shape (artifact, creature, `~`,
    /// `it`), all fully consumed.
    #[test]
    fn life_paid_as_entered_ref_reads_chosen_number() {
        for text in [
            "the life paid as this artifact entered",
            "the life paid as this creature entered",
            "the life paid as ~ entered",
            "the life paid as it entered",
        ] {
            let (rest, qty) = parse_life_paid_as_entered_ref(text).unwrap();
            assert_eq!(rest, "", "{text}");
            assert_eq!(qty, QuantityRef::ChosenNumber, "{text}");
        }
        // Reachable from the context-free grammar (the token where-X and CDA
        // consumers both delegate here).
        let (rest, qty) = parse_quantity_ref("the life paid as this artifact entered").unwrap();
        assert_eq!(rest, "");
        assert_eq!(qty, QuantityRef::ChosenNumber);
    }

    /// HOSTILE: the `it` alternative's word-boundary guard blocks "item", and
    /// the sibling "the life lost this way" shape (PreviousEffectAmount) is
    /// not stolen by the paid-as-entered leaf.
    #[test]
    fn life_paid_as_entered_ref_rejects_near_misses() {
        assert!(
            parse_life_paid_as_entered_ref("the life paid as item entered").is_err(),
            "item must not false-match the it alternative"
        );
        assert!(
            parse_life_paid_as_entered_ref("the life lost this way").is_err(),
            "the lost-this-way shape is not a paid-as-entered ref"
        );
        assert_ne!(
            crate::parser::oracle_quantity::parse_cda_quantity("the life lost this way"),
            Some(crate::types::ability::QuantityExpr::Ref {
                qty: QuantityRef::ChosenNumber,
            }),
            "the CDA interpreter must not route lost-this-way to the latch"
        );
    }

    /// CR 614.12a, Nameless-Race-local: "their \<zone-plural\>" binds the
    /// opponents' zones. The arm is deliberately NOT in any global alt: the
    /// full cap sentence still declines the context-free grammar (the cap
    /// composer is the sole caller).
    #[test]
    fn their_opponents_zone_ref_binds_opponents_zones() {
        for (text, zone) in [
            ("their graveyards", ZoneRef::Graveyard),
            ("their hands", ZoneRef::Hand),
            ("their libraries", ZoneRef::Library),
        ] {
            let (rest, (parsed_zone, scope)) = parse_their_opponents_zone_ref(text).unwrap();
            assert_eq!(rest, "", "{text}");
            assert_eq!(parsed_zone, zone, "{text}");
            assert_eq!(scope, CountScope::Opponents, "{text}");
        }
        assert!(
            parse_quantity_ref_complete("the total number of white cards in their graveyards")
                .is_err(),
            "the their-arm must not leak into the global grammar"
        );
    }

    /// The extremum reference is NOT reachable from the context-free
    /// `parse_quantity_ref` grammar. Wording alone does not identify the concept —
    /// Custodi Peacekeeper's "the highest number you noted for cards named …" is a
    /// draft-time noted value with no choice behind it — so the only route in is
    /// the provenance-gated arm in `parse_cda_quantity_with_context`, which
    /// requires a preceding `NumberRange` choice in the same ability.
    ///
    /// Fail-on-revert: re-registering the combinator in the context-free alt makes
    /// every one of these read as a secretly-chosen number.
    #[test]
    fn context_free_quantity_grammar_never_yields_a_chosen_number_extremum() {
        for text in [
            "the highest number",
            "the lowest number",
            "the highest number you noted for cards named Custodi Peacekeeper",
        ] {
            let parsed = parse_quantity_ref(text).ok().map(|(_, q)| q);
            assert!(
                !matches!(parsed, Some(QuantityRef::PlayerChosenNumber { .. })),
                "{text} must not resolve to a chosen number without proven provenance, got {parsed:?}"
            );
        }
    }

    #[test]
    fn parse_quantity_ref_tokens_created_this_turn() {
        let (rest, q) = parse_quantity_ref("the number of tokens you created this turn").unwrap();
        assert_eq!(rest, "");
        match q {
            QuantityRef::TokensCreatedThisTurn {
                player: PlayerScope::Controller,
                filter: TargetFilter::Typed(TypedFilter { properties, .. }),
            } => assert!(properties.contains(&FilterProp::Token)),
            other => panic!("expected controller TokensCreatedThisTurn, got {other:?}"),
        }
    }

    #[test]
    fn parse_quantity_ref_treasure_tokens_created_this_turn() {
        let (rest, q) =
            parse_quantity_ref("the number of Treasure tokens you created this turn").unwrap();
        assert_eq!(rest, "");
        match q {
            QuantityRef::TokensCreatedThisTurn {
                player: PlayerScope::Controller,
                filter:
                    TargetFilter::Typed(TypedFilter {
                        type_filters,
                        properties,
                        ..
                    }),
            } => {
                assert!(type_filters.contains(&TypeFilter::Subtype("Treasure".to_string())));
                assert!(properties.contains(&FilterProp::Token));
            }
            other => panic!("expected Treasure TokensCreatedThisTurn, got {other:?}"),
        }
    }

    fn assert_shared_quality_count_typed(
        q: QuantityRef,
    ) -> (
        Vec<TypeFilter>,
        Option<ControllerRef>,
        Vec<FilterProp>,
        SharedQuality,
        AggregateFunction,
    ) {
        match q {
            QuantityRef::ObjectCountBySharedQuality {
                filter:
                    TargetFilter::Typed(TypedFilter {
                        type_filters,
                        controller,
                        properties,
                    }),
                quality,
                aggregate,
            } => (type_filters, controller, properties, quality, aggregate),
            other => panic!("expected ObjectCountBySharedQuality over Typed, got {other:?}"),
        }
    }

    #[test]
    fn parse_greatest_creature_type_count_in_common() {
        let (rest, q) = parse_quantity_ref(
            "the greatest number of creatures you control that have a creature type in common",
        )
        .unwrap();
        assert_eq!(rest, "");
        let (type_filters, controller, properties, quality, aggregate) =
            assert_shared_quality_count_typed(q);
        assert_eq!(type_filters, vec![TypeFilter::Creature]);
        assert_eq!(controller, Some(ControllerRef::You));
        assert!(!properties
            .iter()
            .any(|p| matches!(p, FilterProp::SharesQuality { .. })));
        assert_eq!(quality, SharedQuality::CreatureType);
        assert_eq!(aggregate, AggregateFunction::Max);
    }

    #[test]
    fn parse_fewest_noncreature_shared_quality_count_in_common() {
        let (rest, q) = parse_quantity_ref(
            "the fewest number of artifacts you control that share a color in common",
        )
        .unwrap();
        assert_eq!(rest, "");
        let (type_filters, controller, _properties, quality, aggregate) =
            assert_shared_quality_count_typed(q);
        assert_eq!(type_filters, vec![TypeFilter::Artifact]);
        assert_eq!(controller, Some(ControllerRef::You));
        assert_eq!(quality, SharedQuality::Color);
        assert_eq!(aggregate, AggregateFunction::Min);
    }

    #[test]
    fn parse_singular_at_least_one_shared_quality_count_in_common() {
        let (rest, q) = parse_quantity_ref(
            "the greatest number of permanent you control that has at least one color in common",
        )
        .unwrap();
        assert_eq!(rest, "");
        let (type_filters, controller, _properties, quality, aggregate) =
            assert_shared_quality_count_typed(q);
        assert_eq!(type_filters, vec![TypeFilter::Permanent]);
        assert_eq!(controller, Some(ControllerRef::You));
        assert_eq!(quality, SharedQuality::Color);
        assert_eq!(aggregate, AggregateFunction::Max);
    }

    #[test]
    fn parse_total_shared_quality_count_in_common() {
        let (rest, q) = parse_quantity_ref(
            "the total number of permanents you control that have a card type in common",
        )
        .unwrap();
        assert_eq!(rest, "");
        let (type_filters, controller, _properties, quality, aggregate) =
            assert_shared_quality_count_typed(q);
        assert_eq!(type_filters, vec![TypeFilter::Permanent]);
        assert_eq!(controller, Some(ControllerRef::You));
        assert_eq!(quality, SharedQuality::CardType);
        assert_eq!(aggregate, AggregateFunction::Sum);
    }

    #[test]
    fn parse_shared_quality_count_rejects_partial_population() {
        assert!(parse_quantity_ref(
            "the greatest number of creatures you control banana that have a creature type in common",
        )
        .is_err());
    }

    #[test]
    fn parse_shared_quality_count_rejects_empty_population() {
        assert!(parse_quantity_ref(
            "the greatest number of you control that have a creature type in common",
        )
        .is_err());
    }

    /// Helper: pull the `(type_filters, controller, properties, qualities)` tuple
    /// out of a `QuantityRef::ObjectCountDistinct` over a `TargetFilter::Typed`.
    /// Panics on any other shape so tests fail loudly on misroutes.
    fn assert_distinct_named_typed(
        q: QuantityRef,
    ) -> (
        Vec<TypeFilter>,
        Option<ControllerRef>,
        Vec<FilterProp>,
        Vec<SharedQuality>,
    ) {
        match q {
            QuantityRef::ObjectCountDistinct {
                filter:
                    TargetFilter::Typed(TypedFilter {
                        type_filters,
                        controller,
                        properties,
                    }),
                qualities,
            } => (type_filters, controller, properties, qualities),
            other => panic!("expected ObjectCountDistinct over Typed, got {other:?}"),
        }
    }

    #[test]
    fn parse_quantity_ref_differently_named_artifact_tokens_you_control() {
        // Gimbal, Gremlin Prodigy / Sandsteppe War Riders shape.
        let (rest, q) =
            parse_quantity_ref("the number of differently named artifact tokens you control")
                .unwrap();
        assert_eq!(rest, "");
        let (type_filters, controller, properties, qualities) = assert_distinct_named_typed(q);
        assert!(type_filters.contains(&TypeFilter::Artifact));
        assert_eq!(controller, Some(ControllerRef::You));
        assert!(properties.contains(&FilterProp::Token));
        assert_eq!(qualities, vec![SharedQuality::Name]);
    }

    #[test]
    fn parse_quantity_ref_differently_named_lands_you_control() {
        // Awakened Amalgam / All-Fates Scroll / Fungal Colossus shape.
        let (rest, q) =
            parse_quantity_ref("the number of differently named lands you control").unwrap();
        assert_eq!(rest, "");
        let (type_filters, controller, properties, qualities) = assert_distinct_named_typed(q);
        assert!(type_filters.contains(&TypeFilter::Land));
        assert_eq!(controller, Some(ControllerRef::You));
        assert!(!properties.contains(&FilterProp::Token));
        assert_eq!(qualities, vec![SharedQuality::Name]);
    }

    #[test]
    fn parse_quantity_ref_differently_named_creature_tokens_you_control() {
        // Audience with Trostani shape.
        let (rest, q) =
            parse_quantity_ref("the number of differently named creature tokens you control")
                .unwrap();
        assert_eq!(rest, "");
        let (type_filters, controller, properties, qualities) = assert_distinct_named_typed(q);
        assert!(type_filters.contains(&TypeFilter::Creature));
        assert_eq!(controller, Some(ControllerRef::You));
        assert!(properties.contains(&FilterProp::Token));
        assert_eq!(qualities, vec![SharedQuality::Name]);
    }

    /// Helper: pull `qualities` out of an `ObjectCountDistinct`, panicking (so
    /// the test fails loudly) on `Fixed`/`Variable`/any other shape — the exact
    /// misparse this fix corrects.
    fn distinct_qualities(q: &QuantityRef) -> Vec<SharedQuality> {
        match q {
            QuantityRef::ObjectCountDistinct { qualities, .. } => qualities.clone(),
            other => panic!("expected ObjectCountDistinct, got {other:?}"),
        }
    }

    #[test]
    fn for_each_different_power_among_creatures_you_control() {
        // Golden Ratio: "Draw a card for each different power among creatures
        // you control." Must be a distinct-power count, not Fixed(1).
        let (rest, q) =
            parse_for_each_clause_ref("different power among creatures you control").unwrap();
        assert_eq!(rest, "");
        let (type_filters, controller, _properties, qualities) = assert_distinct_named_typed(q);
        assert!(type_filters.contains(&TypeFilter::Creature));
        assert_eq!(controller, Some(ControllerRef::You));
        assert_eq!(qualities, vec![SharedQuality::Power]);
    }

    #[test]
    fn for_each_different_powers_plural_among_creatures() {
        // Plural "powers" must parse identically (Celebrate the Harvest uses it).
        let (rest, q) =
            parse_for_each_clause_ref("different powers among creatures you control").unwrap();
        assert_eq!(rest, "");
        assert_eq!(distinct_qualities(&q), vec![SharedQuality::Power]);
    }

    #[test]
    fn for_each_different_mana_value_among_nonland_permanents() {
        // Lunar Insight: "for each different mana value among nonland permanents
        // you control."
        let (rest, q) =
            parse_for_each_clause_ref("different mana value among nonland permanents you control")
                .unwrap();
        assert_eq!(rest, "");
        assert_eq!(distinct_qualities(&q), vec![SharedQuality::ManaValue]);
    }

    #[test]
    fn for_each_different_mana_value_among_graveyard_nonland_cards() {
        // Sudden Insight: "for each different mana value among nonland cards in
        // your graveyard." The graveyard zone must survive into the filter so
        // the runtime counts graveyard cards (not the default battlefield).
        let (rest, q) =
            parse_for_each_clause_ref("different mana value among nonland cards in your graveyard")
                .unwrap();
        assert_eq!(rest, "");
        match q {
            QuantityRef::ObjectCountDistinct { filter, qualities } => {
                assert_eq!(qualities, vec![SharedQuality::ManaValue]);
                assert_eq!(
                    filter.extract_in_zone(),
                    Some(crate::types::zones::Zone::Graveyard),
                    "graveyard zone must survive into the filter: {filter:?}"
                );
                let TargetFilter::Typed(filter) = filter else {
                    panic!("expected Typed graveyard filter");
                };
                assert_eq!(filter.controller, Some(ControllerRef::You));
            }
            other => panic!("expected ObjectCountDistinct, got {other:?}"),
        }
    }

    #[test]
    fn bare_mana_values_among_graveyard_cards() {
        // Aven Heartstabber / Syndicate Infiltrator / Snooping Newsie /
        // Graveyard Shift (SNC): "there are five or more mana values among
        // cards in your graveyard" — reached in the bare-suffix context after
        // a parent has already stripped "there are five or more ". No
        // "different" qualifier precedes the plural noun.
        let (rest, q) = parse_quantity_ref("mana values among cards in your graveyard").unwrap();
        assert_eq!(rest, "");
        match q {
            QuantityRef::ObjectCountDistinct { filter, qualities } => {
                assert_eq!(qualities, vec![SharedQuality::ManaValue]);
                assert_eq!(
                    filter.extract_in_zone(),
                    Some(crate::types::zones::Zone::Graveyard),
                    "graveyard zone must survive into the filter: {filter:?}"
                );
            }
            other => panic!("expected ObjectCountDistinct, got {other:?}"),
        }
    }

    #[test]
    fn bare_mana_value_singular_among_graveyard_cards() {
        // Singular "mana value" must also parse (grammatically only correct at
        // N=1, but the combinator does not gate on the outer threshold).
        let (rest, q) = parse_quantity_ref("mana value among cards in your graveyard").unwrap();
        assert_eq!(rest, "");
        assert_eq!(distinct_qualities(&q), vec![SharedQuality::ManaValue]);
    }

    #[test]
    fn number_of_different_powers_among_creatures_celebrate_the_harvest() {
        // Celebrate the Harvest: "...where X is the number of different powers
        // among creatures you control." Routes through the "the number of" path.
        let (rest, q) =
            parse_quantity_ref("the number of different powers among creatures you control")
                .unwrap();
        assert_eq!(rest, "");
        let (type_filters, controller, _properties, qualities) = assert_distinct_named_typed(q);
        assert!(type_filters.contains(&TypeFilter::Creature));
        assert_eq!(controller, Some(ControllerRef::You));
        assert_eq!(qualities, vec![SharedQuality::Power]);
    }

    #[test]
    fn parse_quantity_ref_differently_named_tokens_you_control() {
        // Neriv, Crackling Vanguard shape — bare "tokens" (any card type).
        let (rest, q) =
            parse_quantity_ref("the number of differently named tokens you control").unwrap();
        assert_eq!(rest, "");
        let (_type_filters, controller, properties, qualities) = assert_distinct_named_typed(q);
        assert_eq!(controller, Some(ControllerRef::You));
        assert!(properties.contains(&FilterProp::Token));
        assert_eq!(qualities, vec![SharedQuality::Name]);
    }

    #[test]
    fn parse_for_each_subtype_that_died_this_turn() {
        let (rest, q) = parse_for_each_clause_ref("zubera that died this turn").unwrap();
        assert_eq!(rest, "");
        assert!(matches!(
            q,
            QuantityRef::ZoneChangeCountThisTurn {
                from: Some(Zone::Battlefield),
                to: Some(Zone::Graveyard),
                filter: TargetFilter::Typed(TypedFilter {
                    ref type_filters,
                    ..
                }),
            } if type_filters.contains(&TypeFilter::Creature)
                && type_filters.contains(&TypeFilter::Subtype("Zubera".to_string()))
        ));
    }

    /// CR 400.7 + CR 603.10a: "creature that left the battlefield under your
    /// control this turn" must parse to a destination-agnostic zone-change
    /// count (to: None) scoped to creatures you control — distinct from the
    /// graveyard-only "died" arm. Kutzil's Flanker mode 1.
    #[test]
    fn parse_for_each_creature_left_battlefield_under_your_control() {
        for phrase in [
            "creature that left the battlefield under your control this turn",
            "creature that left the battlefield under your control",
        ] {
            let (rest, q) = parse_for_each_clause_ref(phrase)
                .unwrap_or_else(|_| panic!("expected {phrase:?} to parse"));
            assert_eq!(rest, "", "{phrase:?} left unconsumed");
            let QuantityRef::ZoneChangeCountThisTurn { from, to, filter } = q else {
                panic!("expected ZoneChangeCountThisTurn for {phrase:?}, got {q:?}");
            };
            assert_eq!(from, Some(Zone::Battlefield));
            // "left the battlefield" is destination-agnostic (NOT graveyard-only).
            assert_eq!(to, None, "destination must be unconstrained");
            let TargetFilter::Typed(tf) = filter else {
                panic!("expected Typed creature filter, got {filter:?}");
            };
            assert!(tf.type_filters.contains(&TypeFilter::Creature));
            assert_eq!(tf.controller, Some(ControllerRef::You));
        }
        // The graveyard-only "died" phrasing must NOT be captured by this arm.
        let (_, died) = parse_for_each_clause_ref("creature that died this turn").unwrap();
        assert!(matches!(
            died,
            QuantityRef::ZoneChangeCountThisTurn {
                to: Some(Zone::Graveyard),
                ..
            }
        ));
    }

    /// CR 700.4: plural "creatures that died this turn" must parse for both
    /// for-each and "the number of" quantity surfaces (Spymaster's Vault).
    #[test]
    fn parse_creatures_died_this_turn_plural_and_number_of() {
        for phrase in [
            "creatures that died this turn",
            "creature that died this turn",
        ] {
            let (_, for_each) = parse_for_each_clause_ref(phrase)
                .unwrap_or_else(|_| panic!("for-each {phrase:?} should parse"));
            let (_, number_of) = parse_quantity_ref(&format!("the number of {phrase}"))
                .unwrap_or_else(|_| panic!("number-of {phrase:?} should parse"));
            for q in [for_each, number_of] {
                assert!(
                    matches!(
                        q,
                        QuantityRef::ZoneChangeCountThisTurn {
                            from: Some(Zone::Battlefield),
                            to: Some(Zone::Graveyard),
                            ..
                        }
                    ),
                    "{phrase:?} got {q:?}"
                );
                // CR 700.4: unqualified "creatures that died this turn" counts
                // every player's deaths — controller must stay unscoped.
                let QuantityRef::ZoneChangeCountThisTurn {
                    filter: TargetFilter::Typed(tf),
                    ..
                } = q
                else {
                    unreachable!()
                };
                assert_eq!(tf.controller, None, "{phrase:?} must not scope controller");
            }
        }
    }

    /// CR 404.1 + CR 111.7 + CR 303.4b (issue #5947): Fraying Sanity's where-X
    /// phrase — "the number of cards put into their graveyard from anywhere
    /// this turn" — must bind to `ZoneChangeCountThisTurn` scoped by
    /// `Owned { EnchantedPlayer }` (curse anaphor) + `NonToken`, with
    /// `from: None` ("from anywhere"). The "your" possessive is the controller-
    /// owned sibling.
    #[test]
    fn parse_cards_put_into_graveyard_from_anywhere_this_turn() {
        let cases = [
            (
                "cards put into their graveyard from anywhere this turn",
                ControllerRef::EnchantedPlayer,
            ),
            (
                "cards put into his or her graveyard from anywhere this turn",
                ControllerRef::EnchantedPlayer,
            ),
            (
                "cards put into enchanted player's graveyard from anywhere this turn",
                ControllerRef::EnchantedPlayer,
            ),
            (
                "cards put into your graveyard from anywhere this turn",
                ControllerRef::You,
            ),
        ];
        for (phrase, owner) in cases {
            let (_, q) = parse_quantity_ref(&format!("the number of {phrase}"))
                .unwrap_or_else(|_| panic!("number-of {phrase:?} should parse"));
            let QuantityRef::ZoneChangeCountThisTurn { from, to, filter } = q else {
                panic!("expected ZoneChangeCountThisTurn for {phrase:?}, got {q:?}");
            };
            assert_eq!(from, None, "{phrase:?}: from anywhere → from: None");
            assert_eq!(to, Some(Zone::Graveyard));
            assert_eq!(
                filter,
                TargetFilter::Typed(TypedFilter::default().properties(vec![
                    FilterProp::Owned {
                        controller: owner.clone(),
                    },
                    FilterProp::NonToken,
                ])),
                "{phrase:?}"
            );
        }
    }

    /// CR 109.5 + #1129: "creatures that died under your control" / "put into
    /// your graveyard" forms must scope the zone-change count to the source's
    /// controller (`ControllerRef::You`) for BOTH the for-each and "the number
    /// of" surfaces, while unqualified forms leave the controller unset. Mirrors
    /// `parse_for_each_creature_left_battlefield_under_your_control`.
    #[test]
    fn parse_creatures_died_under_your_control_scopes_controller() {
        let qualified = [
            "creatures that died under your control this turn",
            "creature that died under your control",
            "creatures put into your graveyard from the battlefield this turn",
        ];
        for phrase in qualified {
            let (_, for_each) = parse_for_each_clause_ref(phrase)
                .unwrap_or_else(|_| panic!("for-each {phrase:?} should parse"));
            let (_, number_of) = parse_quantity_ref(&format!("the number of {phrase}"))
                .unwrap_or_else(|_| panic!("number-of {phrase:?} should parse"));
            for q in [for_each, number_of] {
                let QuantityRef::ZoneChangeCountThisTurn {
                    from: Some(Zone::Battlefield),
                    to: Some(Zone::Graveyard),
                    filter: TargetFilter::Typed(tf),
                } = q
                else {
                    panic!("expected graveyard ZoneChangeCountThisTurn for {phrase:?}, got {q:?}");
                };
                assert!(tf.type_filters.contains(&TypeFilter::Creature));
                assert_eq!(
                    tf.controller,
                    Some(ControllerRef::You),
                    "{phrase:?} must scope to the controller"
                );
            }
        }

        let unqualified = [
            "creatures that died this turn",
            "creatures put into a graveyard from the battlefield",
        ];
        for phrase in unqualified {
            let (_, for_each) = parse_for_each_clause_ref(phrase)
                .unwrap_or_else(|_| panic!("for-each {phrase:?} should parse"));
            let (_, number_of) = parse_quantity_ref(&format!("the number of {phrase}"))
                .unwrap_or_else(|_| panic!("number-of {phrase:?} should parse"));
            for q in [for_each, number_of] {
                let QuantityRef::ZoneChangeCountThisTurn {
                    filter: TargetFilter::Typed(tf),
                    ..
                } = q
                else {
                    panic!("expected ZoneChangeCountThisTurn for {phrase:?}, got {q:?}");
                };
                assert_eq!(tf.controller, None, "{phrase:?} must not scope controller");
            }
        }
    }

    /// CR 700.4 + CR 400.7 + CR 608.2h: "the number of <type> that were put
    /// into graveyards from the battlefield this turn" counts every
    /// battlefield→graveyard move of a matching object, unscoped by controller
    /// (Anzrag's Rampage, Structural Assault).
    #[test]
    fn parse_number_of_typed_objects_put_into_graveyards_from_battlefield() {
        let artifact = TargetFilter::Typed(TypedFilter::new(TypeFilter::Artifact));
        let cases = [
            // Anzrag's Rampage where-X and Structural Assault's "equal to the
            // number of …" fragment.
            "the number of artifacts that were put into graveyards from the battlefield this turn",
            // The "was … a graveyard" form of the shared tail.
            "the number of artifacts that was put into a graveyard from the battlefield this turn",
            "the number of artifacts were put into graveyards from the battlefield this turn",
        ];
        for phrase in cases {
            let (rest, q) =
                parse_quantity_ref(phrase).unwrap_or_else(|_| panic!("{phrase:?} should parse"));
            assert_eq!(rest, "", "{phrase:?} must be fully consumed");
            assert_eq!(
                q,
                QuantityRef::ZoneChangeCountThisTurn {
                    from: Some(Zone::Battlefield),
                    to: Some(Zone::Graveyard),
                    filter: artifact.clone(),
                },
                "{phrase:?}"
            );
        }

        // Grammar-boundary case (no printed card): a type word beginning with
        // "were" is never read as the verb.
        let (rest, q) = parse_quantity_ref(
            "the number of artifacts or werewolves that were put into graveyards from the battlefield this turn",
        )
        .expect("compound type phrase should parse");
        assert_eq!(rest, "");
        let QuantityRef::ZoneChangeCountThisTurn {
            from: Some(Zone::Battlefield),
            to: Some(Zone::Graveyard),
            filter: TargetFilter::Or { filters },
        } = q
        else {
            panic!("expected Or filter battlefield→graveyard count, got {q:?}");
        };
        assert_eq!(filters.len(), 2, "{filters:?}");

        // Grammar-boundary negatives (no printed card): the owner-scoped
        // graveyard and a from-anywhere phrasing are not this arm's to claim,
        // and without "this turn" the phrase is not a this-turn count.
        assert!(
            parse_number_of_objects_put_into_graveyards_from_battlefield(
                "artifacts that were put into graveyards from the battlefield"
            )
            .is_err()
        );
        assert!(
            parse_number_of_objects_put_into_graveyards_from_battlefield(
                "artifacts that were put into your graveyard from the battlefield this turn"
            )
            .is_err()
        );
        assert!(
            parse_number_of_objects_put_into_graveyards_from_battlefield(
                "artifacts that were put into graveyards from anywhere this turn"
            )
            .is_err()
        );

        // Nearest printed card, Fresh Meat: "…for each creature put into your
        // graveyard from the battlefield this turn." keeps its creature-arm
        // lowering, scoped to "your" graveyard.
        assert_eq!(
            parse_for_each_clause(
                "creature put into your graveyard from the battlefield this turn"
            ),
            Some(creatures_died_this_turn_ref(
                Some(ControllerRef::You),
                false
            )),
        );
    }

    #[test]
    fn parse_number_of_times_you_descended_this_turn() {
        let (rest, q) = parse_quantity_ref("the number of times you descended this turn").unwrap();
        assert_eq!(rest, "");
        let QuantityRef::ZoneChangeCountThisTurn { from, to, filter } = q else {
            panic!("expected ZoneChangeCountThisTurn, got {q:?}");
        };
        assert_eq!(from, None);
        assert_eq!(to, Some(Zone::Graveyard));
        let TargetFilter::Typed(tf) = filter else {
            panic!("expected Typed permanent filter, got {filter:?}");
        };
        assert!(tf.type_filters.contains(&TypeFilter::Permanent));
        assert_eq!(tf.controller, None);
        assert!(tf.properties.contains(&FilterProp::NonToken));
        assert!(tf.properties.contains(&FilterProp::Owned {
            controller: ControllerRef::You,
        }));
    }

    // CR 700.2d + CR 601.2b: Riku of Many Paths' "the number of times you chose a
    // mode for that spell" → the new event-context mode-count ref. Revert probe:
    // delete `parse_number_of_times_you_chose_a_mode` (or drop it from the
    // parse_number_of_inner nest) → the phrase falls through, `rest` is non-empty
    // / the ref is wrong, failing these assertions.
    #[test]
    fn parse_number_of_times_you_chose_a_mode_for_that_spell() {
        let (rest, q) =
            parse_quantity_ref("the number of times you chose a mode for that spell").unwrap();
        assert_eq!(rest, "");
        assert_eq!(q, QuantityRef::EventContextSourceModesChosen);
        // Bare form (optional " for that spell" tail) also resolves.
        let (rest, q) = parse_quantity_ref("the number of times you chose a mode").unwrap();
        assert_eq!(rest, "");
        assert_eq!(q, QuantityRef::EventContextSourceModesChosen);
    }

    #[test]
    fn test_parse_for_each_creature_blocking_it() {
        let (rest, q) = parse_for_each("for each creature blocking it").unwrap();
        match q {
            QuantityRef::ObjectCount { filter } => match filter {
                TargetFilter::Typed(tf) => {
                    assert_eq!(tf.type_filters, vec![TypeFilter::Creature]);
                    assert_eq!(tf.controller, None);
                    assert_eq!(tf.properties, vec![FilterProp::BlockingSource]);
                }
                _ => panic!("expected Typed filter"),
            },
            _ => panic!("expected ObjectCount"),
        }
        assert_eq!(rest, "");

        let (rest, q) = parse_for_each("for each creature blocking ~").unwrap();
        assert_eq!(rest, "");
        assert!(matches!(
            q,
            QuantityRef::ObjectCount {
                filter: TargetFilter::Typed(TypedFilter {
                    properties,
                    ..
                })
            } if properties == vec![FilterProp::BlockingSource]
        ));
    }

    #[test]
    fn test_parse_for_each_attacking_creature_other_than_source() {
        let (rest, q) = parse_for_each("for each attacking creature other than ~").unwrap();
        assert_eq!(rest, "");
        assert!(matches!(
            q,
            QuantityRef::ObjectCount {
                filter: TargetFilter::Typed(TypedFilter {
                    type_filters,
                    controller: None,
                    properties,
                    ..
                })
            } if type_filters == vec![TypeFilter::Creature]
                && properties == vec![FilterProp::Attacking { scope: Default::default(), defender: None }, FilterProp::Another]
        ));
    }

    #[test]
    fn test_parse_for_each_attacking_creature_they_control() {
        let (rest, q) = parse_for_each("for each attacking creature they control").unwrap();
        assert_eq!(rest, "");
        assert!(matches!(
            q,
            QuantityRef::ObjectCount {
                filter: TargetFilter::Typed(TypedFilter {
                    type_filters,
                    properties,
                    ..
                })
            } if type_filters == vec![TypeFilter::Creature]
                && properties == vec![FilterProp::Attacking { scope: Default::default(), defender: None }]
        ));
    }

    #[test]
    fn test_parse_for_each_attacking_creature_they_control_uses_context() {
        let ctx = ParseContext {
            relative_player_scope: Some(ControllerRef::TargetPlayer),
            ..Default::default()
        };
        let (rest, q) =
            parse_for_each_clause_ref_with_context("attacking creature they control", &ctx)
                .unwrap();
        assert_eq!(rest, "");
        assert!(matches!(
            q,
            QuantityRef::ObjectCount {
                filter: TargetFilter::Typed(TypedFilter {
                    controller: Some(ControllerRef::TargetPlayer),
                    ..
                })
            }
        ));
    }

    /// CR 608.2c + CR 109.5: the creature-type for-each arm keeps a literal
    /// "you control" / "you own" / "your graveyard" population under a supplied
    /// player antecedent, and declines the anaphoric control, ownership and
    /// zone-owner framings its population grammar cannot bind to that
    /// antecedent.
    #[test]
    fn for_each_creature_types_among_discriminates_controller_from_antecedent() {
        let ctx = ParseContext {
            relative_player_scope: Some(ControllerRef::TargetPlayer),
            ..Default::default()
        };
        let (rest, q) = parse_for_each_clause_ref_with_context(
            "creature types among non-borg creatures you control",
            &ctx,
        )
        .unwrap();
        assert_eq!(rest, "");
        assert!(matches!(
            q,
            QuantityRef::DistinctSubtypes {
                source: CardTypeSetSource::Objects {
                    filter: TargetFilter::Typed(TypedFilter {
                        controller: Some(ControllerRef::You),
                        ..
                    })
                },
                restrict: Some(SubtypeSet::Creature),
                ..
            }
        ));
        for direct in [
            "creature types among creatures you own",
            "creature types among creature cards in your graveyard",
        ] {
            let parsed = parse_for_each_clause_ref_with_context(direct, &ctx);
            assert!(
                matches!(
                    parsed,
                    Ok((
                        "",
                        QuantityRef::DistinctSubtypes {
                            restrict: Some(SubtypeSet::Creature),
                            ..
                        }
                    ))
                ),
                "{direct}: a direct player stays accepted, got {parsed:?}"
            );
        }
        for anaphoric in [
            "creature types among non-borg creatures they control",
            "creature types among creatures that player controls",
            "creature types among creatures they own",
            "creature types among creatures owned by that player",
            "creature types among creature cards in their graveyard",
            "creature types among creature cards in that player's graveyard",
        ] {
            let parsed = parse_for_each_clause_ref_with_context(anaphoric, &ctx);
            assert!(
                !matches!(parsed, Ok((_, QuantityRef::DistinctSubtypes { .. }))),
                "{anaphoric}: must not bind a subtype count, got {parsed:?}"
            );
            assert!(
                !matches!(
                    parse_for_each_clause_ref(anaphoric),
                    Ok((_, QuantityRef::DistinctSubtypes { .. }))
                ),
                "{anaphoric}: unscoped reader must decline too"
            );
        }
    }

    #[test]
    fn test_parse_for_each_attacking_creature_you_control_ignores_they_context() {
        let ctx = ParseContext {
            relative_player_scope: Some(ControllerRef::TargetPlayer),
            ..Default::default()
        };
        let (rest, q) =
            parse_for_each_clause_ref_with_context("attacking creature you control", &ctx).unwrap();
        assert_eq!(rest, "");
        assert!(matches!(
            q,
            QuantityRef::ObjectCount {
                filter: TargetFilter::Typed(TypedFilter {
                    controller: Some(ControllerRef::You),
                    ..
                })
            }
        ));
    }

    #[test]
    fn test_parse_for_each_equipped_attacking_creature_you_control() {
        let (rest, q) =
            parse_for_each_clause_ref("equipped attacking creature you control").unwrap();
        assert_eq!(rest, "");
        assert!(matches!(
            q,
            QuantityRef::ObjectCount {
                filter: TargetFilter::Typed(TypedFilter {
                    type_filters,
                    controller: Some(ControllerRef::You),
                    properties,
                })
            } if type_filters == vec![TypeFilter::Creature]
                && properties == vec![
                    FilterProp::EquippedBy,
                    FilterProp::Attacking { scope: Default::default(), defender: None },
                ]
        ));
    }

    #[test]
    fn test_parse_half_permanents_they_control_uses_scoped_player() {
        let (rest, q) = parse_half_rounded("half the permanents they control").unwrap();
        assert_eq!(rest, "");
        assert!(matches!(
            q,
            QuantityExpr::DivideRounded {
                inner,
                ..
            } if matches!(
                *inner,
                QuantityExpr::Ref {
                    qty: QuantityRef::ObjectCount {
                        filter: TargetFilter::Typed(TypedFilter {
                            controller: Some(ControllerRef::ScopedPlayer),
                            ..
                        })
                    }
                }
            )
        ));
    }

    #[test]
    fn test_parse_half_non_demon_permanents_you_control_preserves_full_filter() {
        let (rest, q) =
            parse_half_rounded("half the non-Demon permanents you control, rounded up").unwrap();
        assert_eq!(rest, "");
        let QuantityExpr::DivideRounded {
            inner,
            divisor: 2,
            rounding: RoundingMode::Up,
        } = q
        else {
            panic!("expected DivideRounded(Up), got {q:?}");
        };
        let QuantityExpr::Ref {
            qty:
                QuantityRef::ObjectCount {
                    filter:
                        TargetFilter::Typed(TypedFilter {
                            type_filters,
                            controller: Some(ControllerRef::You),
                            ..
                        }),
                },
        } = *inner
        else {
            panic!("expected ObjectCount with You controller");
        };
        assert_eq!(
            type_filters,
            vec![
                TypeFilter::Permanent,
                TypeFilter::Non(Box::new(TypeFilter::Subtype("Demon".to_string()))),
            ]
        );
    }

    #[test]
    fn test_parse_half_non_god_creatures_they_control_preserves_scoped_filter() {
        let (rest, q) =
            parse_half_rounded("half the non-God creatures they control, rounded down").unwrap();
        assert_eq!(rest, "");
        let QuantityExpr::DivideRounded {
            inner,
            divisor: 2,
            rounding: RoundingMode::Down,
        } = q
        else {
            panic!("expected DivideRounded(Down), got {q:?}");
        };
        let QuantityExpr::Ref {
            qty:
                QuantityRef::ObjectCount {
                    filter:
                        TargetFilter::Typed(TypedFilter {
                            type_filters,
                            controller: Some(ControllerRef::ScopedPlayer),
                            ..
                        }),
                },
        } = *inner
        else {
            panic!("expected ObjectCount with ScopedPlayer controller");
        };
        assert_eq!(
            type_filters,
            vec![
                TypeFilter::Creature,
                TypeFilter::Non(Box::new(TypeFilter::Subtype("God".to_string()))),
            ]
        );
    }

    #[test]
    fn test_parse_third_and_tenth_object_fractions() {
        let (rest, third) =
            parse_fraction_rounded("a third of the lands they control, rounded down").unwrap();
        assert_eq!(rest, "");
        assert!(matches!(
            third,
            QuantityExpr::DivideRounded {
                divisor: 3,
                rounding: RoundingMode::Down,
                ..
            }
        ));

        let (rest, tenth) =
            parse_fraction_rounded("a tenth of the creatures they control, rounded up").unwrap();
        assert_eq!(rest, "");
        assert!(matches!(
            tenth,
            QuantityExpr::DivideRounded {
                divisor: 10,
                rounding: RoundingMode::Up,
                ..
            }
        ));
    }

    #[test]
    fn test_parse_for_each_blocking_creatures_other_than_this_creature() {
        let (rest, q) =
            parse_for_each("for each blocking creatures other than this creature").unwrap();
        assert_eq!(rest, "");
        assert!(matches!(
            q,
            QuantityRef::ObjectCount {
                filter: TargetFilter::Typed(TypedFilter {
                    type_filters,
                    controller: None,
                    properties,
                    ..
                })
            } if type_filters == vec![TypeFilter::Creature]
                && properties == vec![FilterProp::Blocking, FilterProp::Another]
        ));
    }

    #[test]
    fn test_parse_devotion() {
        let (rest, q) = parse_quantity_ref("your devotion to red").unwrap();
        assert_eq!(
            q,
            QuantityRef::Devotion {
                colors: DevotionColors::Fixed(vec![ManaColor::Red])
            }
        );
        assert_eq!(rest, "");
    }

    /// CR 700.5: the Chroma wording for devotion — "the number of <color> mana
    /// symbols in the mana costs of permanents you control" (Outrage Shaman,
    /// Primalcrux) — maps to the same `Devotion` quantity as "your devotion to
    /// <color>".
    #[test]
    fn test_parse_chroma_devotion() {
        let (rest, q) = parse_quantity_ref(
            "the number of green mana symbols in the mana costs of permanents you control",
        )
        .unwrap();
        assert_eq!(
            q,
            QuantityRef::Devotion {
                colors: DevotionColors::Fixed(vec![ManaColor::Green])
            }
        );
        assert_eq!(rest, "");

        let (_, red) = parse_quantity_ref(
            "the number of red mana symbols in the mana costs of permanents you control",
        )
        .unwrap();
        assert_eq!(
            red,
            QuantityRef::Devotion {
                colors: DevotionColors::Fixed(vec![ManaColor::Red])
            }
        );
    }

    /// CR 700.5: the "for each" form of the Chroma permanents count (Springjack
    /// Shepherd) is the same devotion quantity, singular or plural; the arm is
    /// exact about the population, so other Chroma scopes stay off `Devotion`.
    #[test]
    fn test_parse_chroma_for_each_devotion() {
        let (rest, q) = parse_for_each_clause_ref(
            "white mana symbol in the mana costs of permanents you control",
        )
        .unwrap();
        assert_eq!(
            q,
            QuantityRef::Devotion {
                colors: DevotionColors::Fixed(vec![ManaColor::White])
            }
        );
        assert_eq!(rest, "");

        let (rest, q) = parse_for_each_clause_ref(
            "green mana symbols in the mana costs of permanents you control",
        )
        .unwrap();
        assert_eq!(
            q,
            QuantityRef::Devotion {
                colors: DevotionColors::Fixed(vec![ManaColor::Green])
            }
        );
        assert_eq!(rest, "");

        for other_population in [
            "green mana symbol in the mana costs of permanents your opponents control",
            "blue mana symbol in the mana costs of the revealed cards",
        ] {
            assert!(
                !matches!(
                    parse_for_each_clause_ref(other_population),
                    Ok((_, QuantityRef::Devotion { .. }))
                ),
                "{other_population:?} must not parse as devotion"
            );
        }
    }

    #[test]
    fn test_parse_devotion_chosen_color() {
        let (rest, q) = parse_quantity_ref("your devotion to that color").unwrap();
        assert_eq!(
            q,
            QuantityRef::Devotion {
                colors: DevotionColors::ChosenColor
            }
        );
        assert_eq!(rest, "");
    }

    /// CR 202.1 + CR 404.2: graveyard-scope Chroma — "the number of <color> mana symbols in
    /// the mana costs of cards in your graveyard" (Umbra Stalker).
    #[test]
    fn test_parse_graveyard_chroma() {
        let (rest, q) = parse_quantity_ref(
            "the number of black mana symbols in the mana costs of cards in your graveyard",
        )
        .unwrap();
        assert_eq!(
            q,
            QuantityRef::PropertyAggregate(
                crate::types::ability::PropertyAggregate::new(
                    AggregateFunction::Sum,
                    ObjectProperty::ManaSymbolCount(ManaColor::Black),
                    crate::types::ability::CardTypeSetSource::Objects {
                        filter: TargetFilter::Typed(TypedFilter::card().properties(vec![
                            FilterProp::Owned {
                                controller: ControllerRef::You,
                            },
                            FilterProp::InZone {
                                zone: Zone::Graveyard,
                            },
                        ]))
                    }
                )
                .expect("statically valid property aggregate")
            )
        );
        assert_eq!(rest, "");
    }

    #[test]
    fn test_parse_devotion_multicolor() {
        let (rest, q) = parse_quantity_ref("your devotion to white and black").unwrap();
        assert_eq!(
            q,
            QuantityRef::Devotion {
                colors: DevotionColors::Fixed(vec![ManaColor::White, ManaColor::Black])
            }
        );
        assert_eq!(rest, "");
    }

    #[test]
    fn test_parse_target_power() {
        let (rest, q) = parse_quantity_ref("target creature's power").unwrap();
        assert_eq!(
            q,
            QuantityRef::Power {
                scope: crate::types::ability::ObjectScope::Target,
                target_slot: crate::types::ability::PowerTargetSlot::Derived,
            }
        );
        assert_eq!(rest, "");
    }

    /// CR 202.3 + CR 115.1: "mana value of target <filter>" lowers to the
    /// object-axis `TargetObjectManaValue` (Fateful Handoff, Knollspine Dragon),
    /// carrying the parsed target filter. The bare possessive "target creature's
    /// mana value" stays `ObjectManaValue { Target }` (test below).
    #[test]
    fn test_parse_target_object_mana_value_of_form() {
        let (rest, q) =
            parse_quantity_ref("mana value of target artifact or creature you control").unwrap();
        match q {
            QuantityRef::TargetObjectManaValue { filter } => {
                assert_ne!(
                    *filter,
                    TargetFilter::Any,
                    "the carried slot filter must be the parsed 'artifact or creature you control'",
                );
            }
            other => panic!("expected TargetObjectManaValue, got {other:?}"),
        }
        assert_eq!(rest, "");
    }

    /// The bare possessive must NOT route to the of-form variant.
    #[test]
    fn test_parse_target_creature_possessive_mana_value_unchanged() {
        let (rest, q) = parse_quantity_ref("target creature's mana value").unwrap();
        assert_eq!(
            q,
            QuantityRef::ObjectManaValue {
                scope: crate::types::ability::ObjectScope::Target,
            }
        );
        assert_eq!(rest, "");
    }

    /// CR 701.9 + CR 115.1: "cards target opponent discarded this turn" lowers to
    /// the player-axis Target scope (Dream Salvage).
    #[test]
    fn test_parse_cards_target_opponent_discarded_this_turn() {
        let (rest, q) =
            parse_quantity_ref("the number of cards target opponent discarded this turn").unwrap();
        assert_eq!(
            q,
            QuantityRef::CardsDiscardedThisTurn {
                player: PlayerScope::Target,
            }
        );
        assert_eq!(rest, "");
    }

    /// CR 701.9 + CR 702.29: Hollow One's compound cycled-or-discarded phrase
    /// lowers to the controller-scoped `CardsDiscardedThisTurn`, in both
    /// orderings, reached via the bare "card(s) …" for-each path.
    #[test]
    fn test_parse_cards_cycled_or_discarded_this_turn_controller() {
        for phrase in [
            "card you've cycled or discarded this turn",
            "card you've discarded or cycled this turn",
            "cards you've cycled or discarded this turn",
        ] {
            let (rest, q) = parse_number_of_cards_discarded_this_turn(phrase)
                .unwrap_or_else(|e| panic!("phrase {phrase:?} should parse, got {e:?}"));
            assert_eq!(
                q,
                QuantityRef::CardsDiscardedThisTurn {
                    player: PlayerScope::Controller,
                },
                "phrase {phrase:?} must lower to controller-scoped discard count"
            );
            assert_eq!(rest, "", "phrase {phrase:?} must be fully consumed");
        }
    }

    /// Negative: the new compound arm must NOT match an unrelated "drawn or
    /// discarded" phrase (only "cycled or discarded" / "discarded or cycled"
    /// are recognized), so the function returns `Err` and does not silently
    /// coerce a draws-flavored phrase into a discard count.
    #[test]
    fn test_parse_cards_drawn_or_discarded_this_turn_rejected() {
        assert!(
            parse_number_of_cards_discarded_this_turn("cards you've drawn or discarded this turn")
                .is_err(),
            "'drawn or discarded' must not match the cycled-or-discarded arm"
        );
    }

    /// Serde round-trip for the new object-axis variant.
    #[test]
    fn test_target_object_mana_value_serde_round_trip() {
        let qty = QuantityRef::TargetObjectManaValue {
            filter: Box::new(TargetFilter::Typed(TypedFilter::creature())),
        };
        let json = serde_json::to_string(&qty).expect("serialize");
        let back: QuantityRef = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(qty, back);
    }

    #[test]
    fn test_parse_basic_land_type_count() {
        let (rest, q) =
            parse_quantity_ref("the number of basic land types among lands you control").unwrap();
        assert_eq!(
            q,
            QuantityRef::BasicLandTypeCount {
                controller: ControllerRef::You,
            }
        );
        assert_eq!(rest, "");
    }

    #[test]
    fn test_parse_basic_land_type_count_singular_for_each_suffix() {
        let (rest, q) = parse_quantity_ref("basic land type among lands you control").unwrap();
        assert_eq!(
            q,
            QuantityRef::BasicLandTypeCount {
                controller: ControllerRef::You,
            }
        );
        assert_eq!(rest, "");
    }

    #[test]
    fn test_parse_basic_land_type_count_target_player_suffix() {
        let (rest, q) = parse_quantity_ref("basic land type among lands they control").unwrap();
        assert_eq!(
            q,
            QuantityRef::BasicLandTypeCount {
                controller: ControllerRef::TargetPlayer,
            }
        );
        assert_eq!(rest, "");
    }

    /// CR 608.2i: a past-tense "they controlled" is a look-back, not the
    /// present-tense carrier arm, so it is not half-consumed as "they control".
    #[test]
    fn for_each_combat_creature_carrier_stops_at_word_boundary() {
        let antecedents = PlayerAntecedents::for_each_iteration_unscoped();
        // Positive guard: the carrier is reached and consumes the phrase.
        let (rest, _) = parse_for_each_combat_creature_controlled(
            "attacking creature they control",
            &antecedents,
        )
        .expect("present-tense carrier should parse");
        assert_eq!(rest, "");
        assert!(parse_for_each_combat_creature_controlled(
            "attacking creature they controlled",
            &antecedents
        )
        .is_err());
    }

    #[test]
    fn parse_quantity_controller_suffix_admits_its_base_set() {
        for (text, expected) in [
            (" you control", ControllerRef::You),
            (" your opponents control", ControllerRef::Opponent),
            (
                " the chosen player controls",
                ControllerRef::SourceChosenPlayer,
            ),
        ] {
            let (rest, c) = parse_quantity_controller_suffix(text)
                .unwrap_or_else(|e| panic!("{text:?} should parse: {e:?}"));
            assert_eq!(c, expected, "{text:?}");
            assert_eq!(rest, "", "{text:?}");
        }
        for rejected in [
            " an opponent controls",
            " you don't control",
            // CR 608.2i: a look-back is not "you control" + "led".
            " you controlled",
        ] {
            assert!(
                parse_quantity_controller_suffix(rejected).is_err(),
                "{rejected:?} is not a quantity controller suffix"
            );
        }
    }

    /// CR 305.6 + CR 601.2f: domain must be reachable through the `for each`
    /// clause path (not just `parse_quantity_ref`), so domain-scaled cost
    /// reducers — "costs {1} less to activate for each basic land type among
    /// lands you control" (Jodah's Codex, Wandering Treefolk, Scion of Draco) —
    /// resolve their reduction quantity instead of dropping to `Unimplemented`.
    #[test]
    fn parse_for_each_clause_ref_handles_domain() {
        let (rest, q) =
            parse_for_each_clause_ref_complete("basic land type among lands you control").unwrap();
        assert_eq!(
            q,
            QuantityRef::BasicLandTypeCount {
                controller: ControllerRef::You,
            }
        );
        assert_eq!(rest, "");

        // Inside a `for each` clause, "they control" binds to the iterating/scoped
        // player (the default `they_controller`), NOT a target player — so
        // per-player/per-opponent domain reducers count the right player's lands.
        let (_, q_they) =
            parse_for_each_clause_ref_complete("basic land type among lands they control").unwrap();
        assert_eq!(
            q_they,
            QuantityRef::BasicLandTypeCount {
                controller: ControllerRef::ScopedPlayer,
            }
        );
    }

    #[test]
    fn test_parse_for_each_commander_cast_count() {
        let (rest, q) = parse_for_each_clause_ref(
            "times you've cast your commander from the command zone this game",
        )
        .unwrap();
        assert_eq!(q, QuantityRef::CommanderCastFromCommandZoneCount);
        assert_eq!(rest, "");

        let (rest, q) = parse_for_each_clause_ref(
            "time youve cast your commander from the command zone this game",
        )
        .unwrap();
        assert_eq!(q, QuantityRef::CommanderCastFromCommandZoneCount);
        assert_eq!(rest, "");
    }

    #[test]
    fn test_parse_for_each_commander_cast_count_a_commander() {
        for text in [
            "time you've cast a commander from the command zone this game",
            "times you've cast a commander from the command zone this game",
            "times youve cast a commander from the command zone this game",
        ] {
            let (rest, q) = parse_for_each_clause_ref(text).unwrap();
            assert_eq!(q, QuantityRef::CommanderCastFromCommandZoneCount, "{text}");
            assert_eq!(rest, "");
        }
        assert!(parse_for_each_clause_ref(
            "times you've cast an artifact from the command zone this game"
        )
        .is_err());
    }

    #[test]
    fn test_parse_devotion_wedge_clan() {
        use ManaColor::*;
        for (clan, colors) in [
            ("abzan", vec![White, Black, Green]),
            ("jeskai", vec![White, Blue, Red]),
            ("mardu", vec![White, Black, Red]),
            ("sultai", vec![Blue, Black, Green]),
            ("temur", vec![Blue, Red, Green]),
        ] {
            let text = format!("your devotion to {clan}");
            let (rest, q) = parse_quantity_ref(&text).unwrap();
            assert_eq!(
                q,
                QuantityRef::Devotion {
                    colors: DevotionColors::Fixed(colors)
                },
                "{clan}"
            );
            assert_eq!(rest, "");
        }
        assert!(parse_quantity_ref("your devotion to khans").is_err());
    }

    // --- Half-rounded fractional expressions (CR 107.1a) ---

    #[test]
    fn test_parse_half_their_library_rounded_down() {
        let (rest, q) = parse_quantity("half their library, rounded down").unwrap();
        assert_eq!(
            q,
            QuantityExpr::DivideRounded {
                inner: Box::new(QuantityExpr::Ref {
                    qty: QuantityRef::TargetZoneCardCount {
                        zone: ZoneRef::Library,
                        scope: crate::types::ability::ControllerRef::TargetPlayer,
                        binding: CountBinding::Anaphoric,
                    },
                }),
                divisor: 2,
                rounding: RoundingMode::Down,
            }
        );
        assert_eq!(rest, "");
    }

    #[test]
    fn test_parse_half_their_life_rounded_up() {
        let (rest, q) = parse_quantity("half their life, rounded up").unwrap();
        assert_eq!(
            q,
            QuantityExpr::DivideRounded {
                inner: Box::new(QuantityExpr::Ref {
                    qty: QuantityRef::LifeTotal {
                        player: PlayerScope::Target
                    },
                }),
                divisor: 2,
                rounding: RoundingMode::Up,
            }
        );
        assert_eq!(rest, "");
    }

    #[test]
    fn test_parse_half_their_life_total_rounded_up() {
        let (rest, q) = parse_quantity("half their life total, rounded up").unwrap();
        assert_eq!(
            q,
            QuantityExpr::DivideRounded {
                inner: Box::new(QuantityExpr::Ref {
                    qty: QuantityRef::LifeTotal {
                        player: PlayerScope::Target
                    },
                }),
                divisor: 2,
                rounding: RoundingMode::Up,
            }
        );
        assert_eq!(rest, "");
    }

    /// CR 400.7: "its power" resolves to the source object's power via
    /// `SelfPower`. "half its power" composes over the existing ref.
    #[test]
    fn test_parse_half_its_power_rounded_up() {
        let (rest, q) = parse_quantity("half its power, rounded up").unwrap();
        assert_eq!(
            q,
            QuantityExpr::DivideRounded {
                inner: Box::new(QuantityExpr::Ref {
                    qty: QuantityRef::Power {
                        scope: crate::types::ability::ObjectScope::Source,
                        target_slot: crate::types::ability::PowerTargetSlot::Derived,
                    },
                }),
                divisor: 2,
                rounding: RoundingMode::Up,
            }
        );
        assert_eq!(rest, "");
    }

    #[test]
    fn test_parse_half_your_life_rounded_up() {
        let (rest, q) = parse_quantity("half your life, rounded up").unwrap();
        assert_eq!(
            q,
            QuantityExpr::DivideRounded {
                inner: Box::new(QuantityExpr::Ref {
                    qty: QuantityRef::LifeTotal {
                        player: PlayerScope::Controller
                    },
                }),
                divisor: 2,
                rounding: RoundingMode::Up,
            }
        );
        assert_eq!(rest, "");
    }

    #[test]
    fn test_parse_half_your_library_rounded_up() {
        let (rest, q) = parse_quantity("half your library, rounded up").unwrap();
        assert_eq!(
            q,
            QuantityExpr::DivideRounded {
                inner: Box::new(QuantityExpr::Ref {
                    qty: QuantityRef::ZoneCardCount {
                        zone: ZoneRef::Library,
                        card_types: Vec::new(),
                        scope: CountScope::Controller,
                        filter: None,
                    }
                }),
                divisor: 2,
                rounding: RoundingMode::Up,
            }
        );
        assert_eq!(rest, "");
    }

    /// Legacy Oracle text for life-loss cards used "his or her life" before
    /// the 2014 "their" reword. Resolves to the same `TargetLifeTotal` ref.
    #[test]
    fn test_parse_half_his_or_her_life_rounded_up() {
        let (rest, q) = parse_quantity("half his or her life, rounded up").unwrap();
        assert_eq!(
            q,
            QuantityExpr::DivideRounded {
                inner: Box::new(QuantityExpr::Ref {
                    qty: QuantityRef::LifeTotal {
                        player: PlayerScope::Target
                    },
                }),
                divisor: 2,
                rounding: RoundingMode::Up,
            }
        );
        assert_eq!(rest, "");
    }

    /// CR 107.1a: Oracle text must specify rounding. When absent (duration
    /// stripped upstream, or malformed text), we fall back to `Down`.
    #[test]
    fn test_parse_half_default_rounding_is_down() {
        let (rest, q) = parse_quantity("half their library").unwrap();
        assert_eq!(
            q,
            QuantityExpr::DivideRounded {
                inner: Box::new(QuantityExpr::Ref {
                    qty: QuantityRef::TargetZoneCardCount {
                        zone: ZoneRef::Library,
                        scope: crate::types::ability::ControllerRef::TargetPlayer,
                        binding: CountBinding::Anaphoric,
                    },
                }),
                divisor: 2,
                rounding: RoundingMode::Down,
            }
        );
        assert_eq!(rest, "");
    }

    #[test]
    fn test_parse_half_round_up_variant() {
        // "round up" variant (no "-ed") — less common but present in some text.
        let (rest, q) = parse_quantity("half their life, round up").unwrap();
        assert_eq!(
            q,
            QuantityExpr::DivideRounded {
                inner: Box::new(QuantityExpr::Ref {
                    qty: QuantityRef::LifeTotal {
                        player: PlayerScope::Target
                    },
                }),
                divisor: 2,
                rounding: RoundingMode::Up,
            }
        );
        assert_eq!(rest, "");
    }

    #[test]
    fn test_parse_half_preserves_trailing_text() {
        // After the rounding suffix, remaining text should be passed through
        // unchanged so callers can consume it (e.g., the period at end-of-line).
        let (rest, q) = parse_quantity("half their library, rounded down.").unwrap();
        assert!(matches!(q, QuantityExpr::DivideRounded { .. }));
        assert_eq!(rest, ".");
    }

    #[test]
    fn test_parse_possessive_ref_their_hand() {
        let (rest, q) = parse_possessive_quantity_ref("their hand").unwrap();
        assert_eq!(
            q,
            QuantityRef::TargetZoneCardCount {
                zone: ZoneRef::Hand,
                scope: crate::types::ability::ControllerRef::TargetPlayer,
                binding: CountBinding::Anaphoric,
            }
        );
        assert_eq!(rest, "");
    }

    #[test]
    fn test_parse_possessive_ref_your_hand() {
        let (rest, q) = parse_possessive_quantity_ref("your hand").unwrap();
        assert_eq!(
            q,
            QuantityRef::ZoneCardCount {
                zone: ZoneRef::Hand,
                card_types: Vec::new(),
                scope: CountScope::Controller,
                filter: None,
            }
        );
        assert_eq!(rest, "");
    }

    /// CR 122.1: typed player-counter quantity refs cover every kind × scope
    /// permutation through composed nom alts (no string permutation matrix).
    #[test]
    fn parses_player_counter_ref_for_each_kind_and_scope() {
        let cases: &[(&str, PlayerCounterKind, CountScope)] = &[
            (
                "the number of experience counters you have",
                PlayerCounterKind::Experience,
                CountScope::Controller,
            ),
            (
                "the number of poison counters you have",
                PlayerCounterKind::Poison,
                CountScope::Controller,
            ),
            (
                "the number of rad counters you have",
                PlayerCounterKind::Rad,
                CountScope::Controller,
            ),
            (
                "the number of ticket counters you have",
                PlayerCounterKind::Ticket,
                CountScope::Controller,
            ),
            (
                "the number of experience counters each opponent has",
                PlayerCounterKind::Experience,
                CountScope::Opponents,
            ),
            (
                "the number of poison counters each player has",
                PlayerCounterKind::Poison,
                CountScope::All,
            ),
            (
                "the number of poison counters that player has",
                PlayerCounterKind::Poison,
                CountScope::ScopedPlayer,
            ),
            (
                "the number of rad counters that player has",
                PlayerCounterKind::Rad,
                CountScope::ScopedPlayer,
            ),
        ];
        for (phrase, kind, scope) in cases {
            let (rest, q) = parse_quantity_ref(phrase).unwrap_or_else(|e| {
                panic!("phrase `{phrase}` failed to parse: {e:?}");
            });
            assert_eq!(
                q,
                QuantityRef::PlayerCounter {
                    kind: *kind,
                    scope: scope.clone(),
                },
                "{phrase}"
            );
            assert_eq!(rest, "", "{phrase}");
        }
    }

    /// CR 122.1 + CR 109.4: "<kind> counter[s] <recipient-controller subject> has"
    /// reads the counters of the controller of the object the quantity is
    /// evaluated against, for every kind and every recipient-controller subject,
    /// through both the for-each and "the number of" entries.
    #[test]
    fn parses_recipient_controller_player_counter_ref() {
        let recipient = |kind| QuantityRef::SinglePlayerCounter {
            kind,
            player: PlayerScope::RecipientController,
        };
        let cases: &[(&str, PlayerCounterKind)] = &[
            (
                "poison counter its controller has",
                PlayerCounterKind::Poison,
            ),
            (
                "poison counters that creature's controller has",
                PlayerCounterKind::Poison,
            ),
            (
                "experience counters enchanted creature's controller has",
                PlayerCounterKind::Experience,
            ),
            ("rad counters their controller has", PlayerCounterKind::Rad),
            (
                "ticket counters that permanent's controller has",
                PlayerCounterKind::Ticket,
            ),
            (
                "poison counters equipped creature's controller has",
                PlayerCounterKind::Poison,
            ),
        ];
        for (phrase, kind) in cases {
            let (rest, q) = parse_for_each_clause_ref(phrase).unwrap_or_else(|e| {
                panic!("phrase `{phrase}` failed to parse: {e:?}");
            });
            assert_eq!(q, recipient(*kind), "{phrase}");
            assert_eq!(rest, "", "{phrase}");
        }

        let (rest, q) =
            parse_quantity_ref("the number of poison counters its controller has").unwrap();
        assert_eq!(q, recipient(PlayerCounterKind::Poison));
        assert_eq!(rest, "");

        // Not recipient-controller subjects: never a `SinglePlayerCounter`.
        for phrase in [
            "poison counters its owner has",
            "poison counters target creature's controller has",
        ] {
            let parsed = parse_for_each_clause_ref(phrase);
            assert!(
                !matches!(parsed, Ok((_, QuantityRef::SinglePlayerCounter { .. }))),
                "{phrase}: {parsed:?}"
            );
        }

        // Past tense is outside the arm: never a full-phrase parse.
        let parsed = parse_for_each_clause_ref("poison counters its controller had");
        assert!(!matches!(parsed, Ok(("", _))), "{parsed:?}");

        // CR 122.1: "you have" keeps the canonical controller-relative form.
        let (rest, q) = parse_for_each_clause_ref("poison counters you have").unwrap();
        assert_eq!(
            q,
            QuantityRef::PlayerCounter {
                kind: PlayerCounterKind::Poison,
                scope: CountScope::Controller,
            }
        );
        assert_eq!(rest, "");
    }

    /// CR 109.4: the possessive accepts exactly the recipient-controller
    /// subjects followed by "'s ", returning the matched span.
    #[test]
    fn recipient_controller_possessive_accepts_exactly_its_subjects() {
        for phrase in [
            "its controller's ",
            "their controller's ",
            "enchanted creature's controller's ",
            "equipped creature's controller's ",
            "that creature's controller's ",
            "that permanent's controller's ",
        ] {
            let (rest, matched) = parse_recipient_controller_possessive(phrase)
                .unwrap_or_else(|e| panic!("phrase `{phrase}` failed to parse: {e:?}"));
            assert_eq!(rest, "", "{phrase}");
            assert_eq!(matched, phrase);
        }
        for phrase in [
            "its owner's ",
            "target creature's controller's ",
            "its controller ",
        ] {
            assert!(
                parse_recipient_controller_possessive(phrase).is_err(),
                "{phrase}"
            );
        }

        let (rest, q) = parse_recipient_controller_graveyard_count(
            "the number of cards in that permanent's controller's graveyard",
        )
        .unwrap();
        assert_eq!(
            q,
            QuantityRef::GraveyardSize {
                player: PlayerScope::RecipientController,
            }
        );
        assert_eq!(rest, "");
    }

    /// CR 122.1: the public entry point accepts the full "the number of …"
    /// phrase so the imperative-side `parse_earthbend_count_expr` can hook in.
    #[test]
    fn parses_player_counter_via_public_entry_point() {
        let (rest, q) =
            parse_the_number_of_player_counters("the number of experience counters you have")
                .unwrap();
        assert_eq!(
            q,
            QuantityRef::PlayerCounter {
                kind: PlayerCounterKind::Experience,
                scope: CountScope::Controller,
            }
        );
        assert_eq!(rest, "");
    }

    #[test]
    fn parses_player_counter_for_each_singular_and_plural() {
        let cases: &[(&str, PlayerCounterKind, CountScope)] = &[
            (
                "experience counter you have",
                PlayerCounterKind::Experience,
                CountScope::Controller,
            ),
            (
                "rad counters each opponent has",
                PlayerCounterKind::Rad,
                CountScope::Opponents,
            ),
            (
                "poison counter your opponents have",
                PlayerCounterKind::Poison,
                CountScope::Opponents,
            ),
        ];
        for (phrase, kind, scope) in cases {
            let (rest, q) = parse_for_each_clause_ref(phrase).unwrap_or_else(|e| {
                panic!("for-each phrase `{phrase}` failed to parse: {e:?}");
            });
            assert_eq!(
                q,
                QuantityRef::PlayerCounter {
                    kind: *kind,
                    scope: scope.clone(),
                },
                "{phrase}"
            );
            assert_eq!(rest, "", "{phrase}");
        }
    }

    #[test]
    fn test_parse_linked_exile_mana_value_ref() {
        for phrase in [
            "the mana value of the exiled card",
            "the converted mana cost of the exiled card",
            "the exiled card's mana value",
            "the exiled card's converted mana cost",
        ] {
            let (rest, q) = parse_quantity_ref(phrase).unwrap();
            assert_eq!(rest, "");
            assert_eq!(
                q,
                QuantityRef::PropertyAggregate(
                    crate::types::ability::PropertyAggregate::new(
                        AggregateFunction::Sum,
                        ObjectProperty::ManaValue,
                        crate::types::ability::CardTypeSetSource::Objects {
                            filter: TargetFilter::And {
                                filters: vec![
                                    TargetFilter::ExiledBySource,
                                    TargetFilter::Typed(TypedFilter::default().properties(vec![
                                        FilterProp::Owned {
                                            controller: ControllerRef::You,
                                        },
                                    ])),
                                ],
                            }
                        }
                    )
                    .expect("statically valid property aggregate")
                )
            );
        }
    }

    #[test]
    fn test_parse_greatest_commander_mana_value_ref() {
        // Test the greatest pattern (CR 202.3 aggregate-max)
        let phrase = "the greatest mana value of a commander you own on the battlefield or in the command zone";
        let (rest, q) = parse_quantity_ref(phrase).unwrap();
        assert_eq!(rest, "", "phrase should be fully consumed");

        // Verify it produces Aggregate with Max function
        let QuantityRef::PropertyAggregate(aggregate) = q else {
            panic!("Expected Aggregate, got {q:?}");
        };

        assert_eq!(aggregate.function(), AggregateFunction::Max);
        assert_eq!(aggregate.property(), ObjectProperty::ManaValue);
        let CardTypeSetSource::Objects { filter } = aggregate.source() else {
            panic!("Expected object source, got {:?}", aggregate.source());
        };

        // Verify the filter uses InAnyZone for multi-zone disjunction
        let TargetFilter::Typed(tf) = filter else {
            panic!("Expected Typed filter, got {filter:?}");
        };

        assert!(tf.properties.contains(&FilterProp::IsCommander));
    }

    #[test]
    fn test_parse_commander_mana_value_ref() {
        // Test the non-greatest pattern (Stinging Study)
        let phrase =
            "the mana value of a commander you own on the battlefield or in the command zone";
        let (rest, q) = parse_quantity_ref(phrase).unwrap();
        assert_eq!(rest, "", "phrase should be fully consumed");

        // Verify it produces CommanderManaValue
        let QuantityRef::CommanderManaValue { owner, zones } = q else {
            panic!("Expected CommanderManaValue, got {q:?}");
        };

        assert_eq!(owner, ControllerRef::You);
        assert_eq!(zones, vec![Zone::Battlefield, Zone::Command]);
    }

    #[test]
    fn test_parse_possessive_commander_mana_value_ref() {
        // Test the possessive pattern (You Will Know True Suffering): no zone
        // disjunction is stated, so the population is widened to every zone
        // (CR 903.3e) and recorded explicitly.
        let phrase = "your commander's mana value";
        let (rest, q) = parse_quantity_ref(phrase).unwrap();
        assert_eq!(rest, "", "phrase should be fully consumed");

        let QuantityRef::CommanderManaValue { owner, zones } = q else {
            panic!("Expected CommanderManaValue, got {q:?}");
        };

        assert_eq!(owner, ControllerRef::You);
        assert_eq!(zones, Zone::ALL.to_vec());
    }

    /// Reads a fully consumed object aggregate as its function, property and
    /// population.
    fn object_aggregate(phrase: &str) -> (AggregateFunction, ObjectProperty, TargetFilter) {
        let (rest, qty) = parse_quantity_ref_complete(phrase).unwrap();
        assert_eq!(rest, "", "{phrase}");
        let QuantityRef::PropertyAggregate(aggregate) = qty else {
            panic!("{phrase}: expected a property aggregate, got {qty:?}");
        };
        let CardTypeSetSource::Objects { filter } = aggregate.source() else {
            panic!(
                "{phrase}: expected an object population, got {:?}",
                aggregate.source()
            );
        };
        (aggregate.function(), aggregate.property(), filter.clone())
    }

    fn typed_population(
        controller: Option<ControllerRef>,
        properties: Vec<FilterProp>,
    ) -> TargetFilter {
        TargetFilter::Typed(TypedFilter {
            controller,
            properties,
            ..Default::default()
        })
    }

    /// CR 903.3e: an aggregate over your commanders reads every zone. The first
    /// row is the printed text of Tangleweave Armor ("Equipped creature gets
    /// +X/+X, where X is the greatest mana value among your commanders.") and
    /// Cactus Preserve. No printed card exhibits the shape of the other rows,
    /// which vary the aggregate head and the ownership wording; the nearest
    /// printed card is Tangleweave Armor.
    #[test]
    fn your_commanders_aggregate_reads_every_zone() {
        let every_zone = || FilterProp::InAnyZone {
            zones: Zone::ALL.to_vec(),
        };
        let owned = || FilterProp::Owned {
            controller: ControllerRef::You,
        };
        for (phrase, function, property) in [
            (
                "the greatest mana value among your commanders",
                AggregateFunction::Max,
                ObjectProperty::ManaValue,
            ),
            (
                "the highest mana value among your commanders",
                AggregateFunction::Max,
                ObjectProperty::ManaValue,
            ),
            (
                "the greatest power among your commanders",
                AggregateFunction::Max,
                ObjectProperty::Power,
            ),
            (
                "the greatest toughness among your commanders",
                AggregateFunction::Max,
                ObjectProperty::Toughness,
            ),
            (
                "the total mana value of your commanders",
                AggregateFunction::Sum,
                ObjectProperty::ManaValue,
            ),
        ] {
            let (parsed_function, parsed_property, filter) = object_aggregate(phrase);
            assert_eq!(
                (parsed_function, parsed_property),
                (function, property),
                "{phrase}"
            );
            assert_eq!(
                filter,
                typed_population(None, vec![owned(), FilterProp::IsCommander, every_zone()]),
                "{phrase}"
            );
        }
        let (_, _, filter) = object_aggregate("the greatest mana value among commanders you own");
        assert_eq!(
            filter,
            typed_population(None, vec![FilterProp::IsCommander, owned(), every_zone()])
        );
    }

    /// CR 903.3d + CR 109.2 + CR 110.5d: every other commander population stays as
    /// written, and CR 903.3e's "your commander" does not reach another player's
    /// commander.
    #[test]
    fn other_commander_readings_keep_their_population() {
        let owned_by = |controller| FilterProp::Owned { controller };
        for (phrase, expected) in [
            // CR 903.3d, "controlling a commander". Command Chair: "{T}: Add X mana
            // of any one color, where X is the greatest mana value among commanders
            // you control."
            (
                "the greatest mana value among commanders you control",
                typed_population(Some(ControllerRef::You), vec![FilterProp::IsCommander]),
            ),
            // No printed card exhibits this shape; the nearest printed card is
            // Command Chair.
            (
                "the greatest mana value among commanders you own and control",
                typed_population(
                    Some(ControllerRef::You),
                    vec![FilterProp::IsCommander, owned_by(ControllerRef::You)],
                ),
            ),
            // CR 903.3d, "a commander in a specific zone". No printed card exhibits
            // this shape; the nearest printed card is Command Beacon ("Put your
            // commander into your hand from the command zone.").
            (
                "the greatest mana value among your commanders in the command zone",
                typed_population(
                    None,
                    vec![
                        owned_by(ControllerRef::You),
                        FilterProp::IsCommander,
                        FilterProp::InZone {
                            zone: Zone::Command,
                        },
                    ],
                ),
            ),
            // CR 903.3d, named zones. Cloudkill: "All creatures get -X/-X until end
            // of turn, where X is the greatest mana value of a commander you own on
            // the battlefield or in the command zone."
            (
                "the greatest mana value of a commander you own on the battlefield or in the command zone",
                typed_population(
                    None,
                    vec![
                        FilterProp::IsCommander,
                        FilterProp::InAnyZone {
                            zones: vec![Zone::Battlefield, Zone::Command],
                        },
                        owned_by(ControllerRef::You),
                    ],
                ),
            ),
            // Kept only to pin the population as written; this reading is not derived
            // from a printed card. No printed card exhibits this shape; the nearest
            // printed card is Command Chair.
            (
                "the greatest mana value among commanders",
                typed_population(None, vec![FilterProp::IsCommander]),
            ),
            // CR 109.2: a card type makes it a permanent on the battlefield. No printed
            // card exhibits this shape; the nearest printed card is Raised by Giants
            // ("Commander creatures you own have base power and toughness 10/10 and are
            // Giants in addition to their other types.").
            (
                "the greatest power among commander creatures you own",
                TargetFilter::Typed(TypedFilter {
                    type_filters: vec![TypeFilter::Creature],
                    controller: None,
                    properties: vec![FilterProp::IsCommander, owned_by(ControllerRef::You)],
                }),
            ),
            // CR 110.5d: only permanents have status; cards not on the battlefield are
            // neither tapped nor untapped. The population stays as written, and with
            // no zone it reads the battlefield. No printed card exhibits this shape;
            // the nearest printed card is Tangleweave Armor.
            (
                "the greatest mana value among untapped commanders you own",
                typed_population(
                    None,
                    vec![
                        FilterProp::Untapped,
                        FilterProp::IsCommander,
                        owned_by(ControllerRef::You),
                    ],
                ),
            ),
            // Not "your commander" (CR 903.3e). No printed card exhibits this shape; the
            // nearest printed card is Imposing Grandeur ("Each player may discard their
            // hand and draw cards equal to the greatest mana value of a commander they
            // own on the battlefield or in the command zone.").
            (
                "the greatest mana value among commanders an opponent owns",
                typed_population(
                    None,
                    vec![FilterProp::IsCommander, owned_by(ControllerRef::Opponent)],
                ),
            ),
            // Not "your commander" (CR 903.3e). No printed card exhibits this shape; the
            // nearest printed card is Imposing Grandeur.
            (
                "the greatest mana value among commanders they own",
                typed_population(
                    None,
                    vec![
                        FilterProp::IsCommander,
                        owned_by(ControllerRef::ScopedPlayer),
                    ],
                ),
            ),
        ] {
            assert_eq!(object_aggregate(phrase).2, expected, "{phrase}");
        }

        // Tome of Legends: "Whenever your commander enters or attacks, put a page
        // counter on this artifact." The shared type-phrase grammar is not widened,
        // so the trigger subject names no zone.
        let (filter, rest) = parse_type_phrase_folding("your commander enters or attacks");
        assert_eq!(
            filter,
            typed_population(
                None,
                vec![owned_by(ControllerRef::You), FilterProp::IsCommander]
            )
        );
        assert_eq!(rest, "enters or attacks");
    }

    /// CR 701.17a + CR 701.17c: "the milled card's mana value" routes through
    /// `parse_cost_paid_object_ref` (participle = "milled") and yields
    /// `ObjectManaValue { CostPaidObject }`. Covers Heed the Mists and the
    /// broader class of "milled card's <property>" CDA patterns.
    #[test]
    fn test_parse_milled_card_mana_value_ref() {
        for phrase in [
            "the milled card's mana value",
            "the milled card's converted mana cost",
            "milled card's mana value",
        ] {
            let (rest, q) = parse_quantity_ref(phrase)
                .unwrap_or_else(|_| panic!("parse_quantity_ref({phrase:?}) should succeed"));
            assert_eq!(rest, "", "phrase {phrase:?} should be fully consumed");
            assert_eq!(
                q,
                QuantityRef::ObjectManaValue {
                    scope: ObjectScope::CostPaidObject,
                },
                "phrase {phrase:?} must yield ObjectManaValue{{CostPaidObject}}"
            );
        }
    }

    /// CR 700.12: "the number of outlaws you control" counts every permanent
    /// with an outlaw creature type (Assassin/Mercenary/Pirate/Rogue/Warlock).
    /// Laughing Jasper Flint. Routes through `parse_number_of_controlled_type`
    /// once `parse_type_filter_word` recognizes the "outlaws" head noun.
    #[test]
    fn parse_quantity_ref_the_number_of_outlaws_you_control() {
        let outlaws = TypeFilter::AnyOf(
            ["Assassin", "Mercenary", "Pirate", "Rogue", "Warlock"]
                .iter()
                .map(|s| TypeFilter::Subtype((*s).to_string()))
                .collect(),
        );
        let (rest, q) = parse_quantity_ref("the number of outlaws you control").unwrap();
        assert_eq!(rest, "");
        assert_eq!(
            q,
            QuantityRef::ObjectCount {
                filter: TargetFilter::Typed(TypedFilter {
                    type_filters: vec![outlaws],
                    controller: Some(ControllerRef::You),
                    properties: Vec::new(),
                }),
            }
        );
    }

    /// CR 205.2b: "permanents you control that are creatures and/or Vehicles"
    /// restricts the controlled population to the listed types, merged into an
    /// `AnyOf` disjunction so a creature-Vehicle is counted once. Collision
    /// Course.
    #[test]
    fn parse_quantity_ref_controlled_type_disjunction_clause() {
        let (rest, q) = parse_quantity_ref(
            "the number of permanents you control that are creatures and/or vehicles",
        )
        .unwrap();
        assert_eq!(rest, "");
        assert_eq!(
            q,
            QuantityRef::ObjectCount {
                filter: TargetFilter::Typed(TypedFilter {
                    type_filters: vec![TypeFilter::AnyOf(vec![
                        TypeFilter::Creature,
                        TypeFilter::Subtype("Vehicle".to_string()),
                    ])],
                    controller: Some(ControllerRef::You),
                    properties: Vec::new(),
                }),
            }
        );
    }

    /// Regression: a plain controlled-type count without a "that are" clause
    /// keeps the single head type.
    ///
    /// The exact `properties: Vec::new()` below is also what holds the line that the
    /// keyword arm must not shadow the bare arm — a leaked `FilterProp::WithKeyword`
    /// predicate fails this assertion.
    #[test]
    fn parse_quantity_ref_controlled_type_no_clause_keeps_head() {
        let (rest, q) = parse_quantity_ref("the number of creatures you control").unwrap();
        assert_eq!(rest, "");
        assert_eq!(
            q,
            QuantityRef::ObjectCount {
                filter: TargetFilter::Typed(TypedFilter {
                    type_filters: vec![TypeFilter::Creature],
                    controller: Some(ControllerRef::You),
                    properties: Vec::new(),
                }),
            }
        );
    }

    /// A single-type "that are" clause replaces the head with that one type
    /// (no `AnyOf` wrapper).
    #[test]
    fn parse_quantity_ref_controlled_type_single_clause() {
        let (rest, q) =
            parse_quantity_ref("the number of permanents you control that are artifacts").unwrap();
        assert_eq!(rest, "");
        assert_eq!(
            q,
            QuantityRef::ObjectCount {
                filter: TargetFilter::Typed(TypedFilter {
                    type_filters: vec![TypeFilter::Artifact],
                    controller: Some(ControllerRef::You),
                    properties: Vec::new(),
                }),
            }
        );
    }

    /// Test the object-property aggregate parser for "where X is the total
    /// mana value" patterns.
    #[test]
    fn parse_object_property_aggregate_total_mana_value_basic() {
        let (rest, q) =
            parse_object_property_aggregate_ref("the total mana value of cards in your graveyard")
                .unwrap();
        assert_eq!(rest, "");
        match q {
            QuantityRef::PropertyAggregate(aggregate)
                if aggregate.function() == AggregateFunction::Sum
                    && aggregate.property() == ObjectProperty::ManaValue =>
            {
                assert!(matches!(
                    aggregate.source(),
                    CardTypeSetSource::Objects {
                        filter: TargetFilter::Typed(_)
                    }
                ));
            }
            _ => panic!("expected Aggregate with Sum and ManaValue"),
        }
    }

    /// Test parse_number_of_counters_on_object for counter count patterns.
    #[test]
    fn parse_number_of_counters_on_object_it() {
        let (rest, q) = parse_number_of_counters_on_object("charge counters on it").unwrap();
        assert_eq!(rest, "");
        match q {
            QuantityRef::CountersOn {
                scope,
                counter_type,
            } => {
                assert_eq!(scope, ObjectScope::Source);
                assert!(counter_type.is_some());
            }
            _ => panic!("expected CountersOn"),
        }
    }

    /// CR 608.2k: `~` is an EXPLICIT self-reference, not a pronoun, so it binds
    /// to the source immediately and must never follow the clause subject. This
    /// is the distinction that lets one static read counters on both `~` and on
    /// its recipient without either read stealing the other's referent.
    #[test]
    fn parse_number_of_counters_on_object_tilde_stays_source() {
        let (rest, q) = parse_number_of_counters_on_object("charge counters on ~").unwrap();
        assert_eq!(rest, "");
        assert_eq!(
            q,
            QuantityRef::CountersOn {
                scope: ObjectScope::Source,
                counter_type: Some(crate::types::counter::CounterType::Generic(
                    "charge".to_string()
                )),
            }
        );
    }

    /// Test parse_number_of_counters_on_object with "that creature".
    #[test]
    fn parse_number_of_counters_on_object_that_creature() {
        let (rest, q) =
            parse_number_of_counters_on_object("+1/+1 counters on that creature").unwrap();
        assert_eq!(rest, "");
        match q {
            QuantityRef::CountersOn {
                scope,
                counter_type,
            } => {
                assert_eq!(scope, ObjectScope::Target);
                assert!(counter_type.is_some());
            }
            _ => panic!("expected CountersOn"),
        }
    }

    /// CR 603.10a + CR 122.2: Past-tense "it had" names the zone-change
    /// event subject rather than the triggered ability's source. Keep both
    /// optional surface forms and a typed count pinned to the exact AST.
    #[test]
    fn parse_quantity_ref_past_tense_counters_it_had_uses_event_source() {
        for phrase in [
            "the number of counters it had",
            "the number of counters it had on it",
        ] {
            let (_, qty) = parse_quantity_ref_complete(phrase)
                .unwrap_or_else(|_| panic!("{phrase:?} should parse completely"));
            assert_eq!(
                qty,
                QuantityRef::CountersOn {
                    scope: ObjectScope::EventSource,
                    counter_type: None,
                },
                "{phrase:?}"
            );
        }

        let (_, typed) = parse_quantity_ref_complete("the number of +1/+1 counters it had on it")
            .expect("typed past-tense counter count should parse completely");
        assert_eq!(
            typed,
            QuantityRef::CountersOn {
                scope: ObjectScope::EventSource,
                counter_type: Some(crate::types::counter::CounterType::Plus1Plus1),
            }
        );
    }

    /// Present-tense quantities remain source-relative; past-tense support
    /// must not steal the long-standing "counters on it" grammar.
    #[test]
    fn parse_quantity_ref_present_tense_counters_on_it_stays_source() {
        let (_, qty) = parse_quantity_ref_complete("the number of charge counters on it")
            .expect("present-tense counter count should parse completely");
        assert_eq!(
            qty,
            QuantityRef::CountersOn {
                scope: ObjectScope::Source,
                counter_type: Some(crate::types::counter::CounterType::Generic(
                    "charge".to_string(),
                )),
            }
        );
    }

    /// Test parse_equal_to_sum for two-way sum expressions.
    #[test]
    fn parse_equal_to_sum_two_way() {
        let (rest, expr) = parse_equal_to_sum(
            "the number of creatures you control and the number of artifacts you control",
        )
        .unwrap();
        assert_eq!(rest, "");
        match expr {
            QuantityExpr::Sum { exprs } => {
                assert_eq!(exprs.len(), 2);
            }
            _ => panic!("expected Sum"),
        }
    }

    /// Test parse_equal_to_sum for three-way sum expressions.
    #[test]
    fn parse_equal_to_sum_three_way() {
        let (rest, expr) = parse_equal_to_sum(
            "the number of creatures you control and the number of artifacts you control and the number of enchantments you control",
        )
        .unwrap();
        assert_eq!(rest, "");
        match expr {
            QuantityExpr::Sum { exprs } => {
                assert_eq!(exprs.len(), 3);
            }
            _ => panic!("expected Sum"),
        }
    }

    /// A single quantity must stay on the normal parse_quantity path.
    #[test]
    fn parse_equal_to_sum_rejects_single_quantity() {
        assert!(parse_equal_to_sum("the number of creatures you control").is_err());
    }

    /// Test parse_for_each_differently_named for distinct-by-name iteration.
    #[test]
    fn parse_for_each_differently_named_basic() {
        let (rest, q) = parse_for_each_differently_named("differently named basic land").unwrap();
        assert_eq!(rest, "");
        match q {
            QuantityRef::ObjectCountDistinct { filter, qualities } => {
                assert!(matches!(filter, TargetFilter::Typed(_)));
                assert_eq!(qualities, vec![SharedQuality::Name]);
            }
            _ => panic!("expected ObjectCountDistinct"),
        }
    }

    /// Test parse_for_each_differently_named with a simple type phrase.
    #[test]
    fn parse_for_each_differently_named_creature() {
        let (rest, q) = parse_for_each_differently_named("differently named creature").unwrap();
        assert_eq!(rest, "");
        match q {
            QuantityRef::ObjectCountDistinct { filter, qualities } => {
                assert!(matches!(filter, TargetFilter::Typed(_)));
                assert_eq!(qualities, vec![SharedQuality::Name]);
            }
            _ => panic!("expected ObjectCountDistinct"),
        }
    }

    /// CR 201.2: "named <card name>" ends before the controller suffix in a
    /// controlled object-count quantity. Food Fight.
    #[test]
    fn parse_quantity_ref_controlled_named_type_keeps_controller_out_of_name() {
        let (rest, q) =
            parse_quantity_ref("the number of permanents named food fight you control").unwrap();
        assert_eq!(rest, "");
        assert_eq!(
            q,
            QuantityRef::ObjectCount {
                filter: TargetFilter::Typed(TypedFilter {
                    type_filters: vec![TypeFilter::Permanent],
                    controller: Some(ControllerRef::You),
                    properties: vec![FilterProp::Named {
                        name: "food fight".to_string(),
                    }],
                }),
            }
        );
    }

    /// A non-type "that are" clause (e.g. "that are tapped") must NOT be
    /// consumed by the optional type-list clause — the `opt` returns `None` and
    /// the count keeps the head type, leaving the clause for a later parser.
    #[test]
    fn parse_quantity_ref_controlled_type_non_type_clause_falls_through() {
        let (rest, q) =
            parse_number_of_controlled_type("creatures you control that are tapped").unwrap();
        assert_eq!(rest, " that are tapped");
        assert_eq!(
            q,
            QuantityRef::ObjectCount {
                filter: TargetFilter::Typed(TypedFilter {
                    type_filters: vec![TypeFilter::Creature],
                    controller: Some(ControllerRef::You),
                    properties: Vec::new(),
                }),
            }
        );
    }

    /// CR 120.9 + CR 115.1: "(the) damage dealt to target opponent this turn"
    /// parses to a target-player-scoped, all-damage Sum reference so the
    /// count-derived trigger target slot resolves against `ability.targets`.
    #[test]
    fn test_parse_damage_dealt_target_opponent_this_turn() {
        let (rest, q) =
            parse_damage_dealt_this_turn_ref("damage dealt to target opponent this turn").unwrap();
        assert_eq!(rest, "");
        assert_eq!(
            q,
            QuantityRef::DamageDealtThisTurn {
                source: Box::new(TargetFilter::Any),
                target: Box::new(TargetFilter::And {
                    filters: vec![
                        TargetFilter::Player,
                        TargetFilter::Typed(
                            TypedFilter::default().controller(ControllerRef::TargetPlayer),
                        ),
                    ],
                }),
                aggregate: AggregateFunction::Sum,
                group_by: None,
                damage_kind: DamageKindFilter::Any,

                channel: DamageChannel::Total,
                window: TurnWindow::ThisTurn,
            }
        );

        // The optional "the " prefix is absorbed by the shared combinator.
        let (rest, q_the) =
            parse_damage_dealt_this_turn_ref("the damage dealt to target opponent this turn")
                .unwrap();
        assert_eq!(rest, "");
        assert_eq!(q_the, q);
    }

    /// Regression: Chandra's Incinerator phrasing still parses to the
    /// Opponent-scoped, noncombat-only Sum reference.
    #[test]
    fn test_parse_damage_dealt_chandra_noncombat_unchanged() {
        let (rest, q) = parse_damage_dealt_this_turn_ref(
            "the total amount of noncombat damage dealt to your opponents this turn",
        )
        .unwrap();
        assert_eq!(rest, "");
        assert_eq!(
            q,
            QuantityRef::DamageDealtThisTurn {
                source: Box::new(TargetFilter::Any),
                target: Box::new(TargetFilter::And {
                    filters: vec![
                        TargetFilter::Player,
                        TargetFilter::Typed(
                            TypedFilter::default().controller(ControllerRef::Opponent),
                        ),
                    ],
                }),
                aggregate: AggregateFunction::Sum,
                group_by: None,
                damage_kind: DamageKindFilter::NoncombatOnly,

                channel: DamageChannel::Total,
                window: TurnWindow::ThisTurn,
            }
        );
    }

    #[test]
    fn parse_nontoken_creature_died_this_turn_for_each() {
        let (_, q) =
            parse_for_each_creature_died_this_turn("nontoken creature that died this turn")
                .unwrap();
        let QuantityRef::ZoneChangeCountThisTurn { filter, .. } = q else {
            panic!("expected ZoneChangeCountThisTurn, got {q:?}");
        };
        let TargetFilter::Typed(tf) = filter else {
            panic!("expected typed filter");
        };
        assert!(tf.properties.contains(&FilterProp::NonToken));
    }

    #[test]
    fn parse_that_equipments_mana_value_is_cost_paid_object() {
        // CR 608.2k + CR 202.3: Captain America's Throw — "that Equipment's mana
        // value" back-references the unattached (cost-paid) Equipment.
        let (rest, q) = parse_quantity_ref("that equipment's mana value").unwrap();
        assert_eq!(rest, "");
        assert_eq!(
            q,
            QuantityRef::ObjectManaValue {
                scope: ObjectScope::CostPaidObject,
            }
        );
    }

    #[test]
    fn parse_that_creature_is_not_cost_paid_demonstrative() {
        // Negative: the demonstrative cost-paid ref is restricted to attachment
        // subtypes, so "that creature's mana value" must NOT resolve to a
        // CostPaidObject demonstrative (it would otherwise shadow target refs).
        let parsed = parse_quantity_ref("that creature's mana value");
        assert!(
            parsed.is_err()
                || !matches!(
                    parsed,
                    Ok((
                        _,
                        QuantityRef::ObjectManaValue {
                            scope: ObjectScope::CostPaidObject
                        }
                    ))
                ),
            "\"that creature\" must not become a cost-paid demonstrative: {parsed:?}"
        );
    }

    #[test]
    fn parse_that_typed_cards_mana_value_is_target_scope() {
        // CR 202.3 + CR 608.2c: Lady Loki, Agent of Chaos — "that nonland card's
        // mana value" refers to the exile-until hit (injected into
        // `ability.targets`), so it lowers to the `Target` object scope. The type
        // word between "that " and "card's" is grammatical only and is DISCARDED,
        // so every type-qualified phrase lowers to the identical
        // `ObjectManaValue { scope: Target }` node. The `non` prefix is composed
        // over the core-type set, so "nonartifact"/"noncreature"/… are covered by
        // the same node set as "nonland" — reverting the type-word set in
        // `parse_card_type_qualifier` makes these phrases fail to bind here.
        //
        // This is also the positive reach-guard paired with
        // `bare_that_card_mana_value_is_not_target_scope`: it proves the arm is
        // live, so the negative case there is a real exclusion, not a vacuous miss.
        for phrase in [
            "that nonland card's mana value",
            "that noncreature card's mana value",
            "that nonartifact card's mana value",
            "that creature card's mana value",
            "that instant card's mana value",
            "that sorcery card's mana value",
            "that planeswalker card's mana value",
            "that battle card's mana value",
        ] {
            let (rest, q) = parse_quantity_ref(phrase)
                .unwrap_or_else(|e| panic!("{phrase:?} must bind: {e:?}"));
            assert_eq!(rest, "", "{phrase:?} must fully consume");
            assert_eq!(
                q,
                QuantityRef::ObjectManaValue {
                    scope: ObjectScope::Target,
                },
                "{phrase:?} -> {q:?}"
            );
        }
    }

    #[test]
    fn bare_of_that_card_mana_value_is_not_target_scope() {
        // CR 202.3: honesty guard for the O-Kagachi Made Manifest parse blast
        // radius. O-Kagachi's "…where X is the mana value of that card" names a card
        // the defending player CHOSE from a graveyard — NOT a threaded target — so
        // the bare, UNQUALIFIED prepositional "of that card" must not lower to the
        // `Target` object scope. This is the exact form the PR's prepositional
        // `that <type> card` arm widened; requiring the type qualifier reverts it so
        // O-Kagachi stays an honest `where_x_binding` gap rather than a dishonest
        // `Pump (+target's mana value)`.
        //
        // Scope note: the POSSESSIVE bare "that card's mana value" is deliberately
        // NOT asserted here — it binds to `Target` through a separate, pre-existing
        // path (`oracle_target::parse_mana_value_reference_qty`) that this PR does
        // not touch and O-Kagachi does not use, and is correct in a genuinely
        // targeted context. Paired positive reach-guard:
        // `parse_that_typed_cards_mana_value_is_target_scope`.
        let parsed = parse_quantity_ref("mana value of that card");
        assert!(
            !matches!(
                parsed,
                Ok((
                    "",
                    QuantityRef::ObjectManaValue {
                        scope: ObjectScope::Target,
                    }
                ))
            ),
            "bare \"mana value of that card\" must NOT bind to a Target-scope mana \
             value: {parsed:?}"
        );
    }

    #[test]
    fn parse_that_spells_mana_value_stays_event_source() {
        // Regression guard: the new "that <type?> card's" arm is placed AFTER the
        // "that spell's" → EventSource arm and must not shadow it.
        //
        // Consumer: Dusty Parlor — the SpellCast event's source object is the spell,
        // so "that spell's mana value" reads its CMC via the `EventSource` scope.
        let (rest, q) = parse_quantity_ref("that spell's mana value").unwrap();
        assert_eq!(rest, "");
        assert_eq!(
            q,
            QuantityRef::ObjectManaValue {
                scope: ObjectScope::EventSource,
            }
        );
    }

    #[test]
    fn parse_of_form_that_nonland_card_is_target_scope() {
        // CR 202.3: the prepositional "of that (nonland) card" mirror binds the
        // same `Target` scope as the possessive form.
        let (rest, q) = parse_quantity_ref("mana value of that nonland card")
            .unwrap_or_else(|e| panic!("of-form must bind: {e:?}"));
        assert_eq!(rest, "");
        assert_eq!(
            q,
            QuantityRef::ObjectManaValue {
                scope: ObjectScope::Target,
            }
        );
    }

    // ---------------------------------------------------------------------
    // t78 class D + C(ii): bindable quantity expressions whose typed home and
    // live resolver both already exist. Each witness below is a full-pool face
    // that currently fails to bind (honest red) or, worse, silently swallows
    // its count.
    // ---------------------------------------------------------------------

    /// CR 202.3: "the HIGHEST mana value among <filter>" — the extremum
    /// adjective is an independent axis from the property. Verdant
    /// Rejuvenation prints "highest"; only "greatest" was recognized, so the
    /// whole where-X clause fell to an honest red.
    #[test]
    fn aggregate_extremum_adjective_synonyms_bind() {
        for phrase in [
            "the highest mana value among creatures you control",
            "the greatest mana value among creatures you control",
            "the largest mana value among creatures you control",
        ] {
            let (rest, q) = parse_quantity_ref(phrase)
                .unwrap_or_else(|e| panic!("{phrase:?} must bind: {e:?}"));
            assert_eq!(rest, "", "{phrase:?} must fully consume");
            assert!(
                matches!(
                    q,
                    QuantityRef::PropertyAggregate(ref aggregate)
                        if aggregate.function() == AggregateFunction::Max
                            && aggregate.property() == ObjectProperty::ManaValue
                ),
                "{phrase:?} -> {q:?}"
            );
        }
    }

    /// CR 608.2c: the "<noun> <participle> this way" anaphor names the chain
    /// tracked set the immediately-preceding effect published. The participle
    /// axis is independent of the noun axis; only `exiled` was recognized, so
    /// `discarded` / `sacrificed` fell to honest reds.
    ///
    /// Restricted to causes the engine actually STAMPS
    /// (`ThisWayCause::{Exiled,Discarded,Sacrificed,Milled}`). "goaded" is
    /// deliberately absent — `effects/goad.rs` publishes no tracked set, so
    /// binding it would resolve against a stale/empty set (a lying-green).
    #[test]
    fn tracked_set_anaphor_participle_axis_binds() {
        // Ill-Timed Explosion (discarded), Sword of the Ages / Reign of the
        // Pit (sacrificed), and the pre-existing exile forms.
        for (phrase, function, property) in [
            (
                "the greatest mana value among cards discarded this way",
                AggregateFunction::Max,
                ObjectProperty::ManaValue,
            ),
            (
                "the total power of the creatures sacrificed this way",
                AggregateFunction::Sum,
                ObjectProperty::Power,
            ),
            (
                "the total power of the cards exiled this way",
                AggregateFunction::Sum,
                ObjectProperty::Power,
            ),
        ] {
            let (rest, q) = parse_quantity_ref(phrase)
                .unwrap_or_else(|e| panic!("{phrase:?} must bind: {e:?}"));
            assert_eq!(rest, "", "{phrase:?} must fully consume");
            match q {
                // Test asserts the ChainSet binding; the phrases carry no
                // agent, so no restriction is expected or asserted.
                QuantityRef::PropertyAggregate(aggregate)
                    if matches!(
                        aggregate.source(),
                        CardTypeSetSource::TrackedSet {
                            set: crate::types::ability::TrackedAnaphorSource::ChainSet,
                            ..
                        }
                    ) =>
                {
                    assert_eq!(
                        aggregate.function(),
                        function,
                        "{phrase:?} aggregate function"
                    );
                    assert_eq!(aggregate.property(), property, "{phrase:?} property");
                }
                other => panic!("{phrase:?} must be a ChainSet TrackedSetAggregate, got {other:?}"),
            }
        }
    }

    /// CR 608.2c: a SINGULAR "this way" referent with no aggregate adjective —
    /// "the mana value of the permanent exiled this way" (Ruinous Intrusion),
    /// "the power of the creature exiled this way" (Astarion's Thirst). The
    /// established precedent (`the card exiled this way`) reads these through
    /// the chain tracked set; `Sum` over a one-member set is that member's
    /// value.
    #[test]
    fn tracked_set_anaphor_singular_property_of_binds() {
        for (phrase, property) in [
            (
                "the mana value of the permanent exiled this way",
                ObjectProperty::ManaValue,
            ),
            (
                "the power of the creature exiled this way",
                ObjectProperty::Power,
            ),
        ] {
            let (rest, q) = parse_quantity_ref(phrase)
                .unwrap_or_else(|e| panic!("{phrase:?} must bind: {e:?}"));
            assert_eq!(rest, "", "{phrase:?} must fully consume");
            match q {
                // As above: ChainSet binding assertion over agentless
                // phrases; no restriction expected.
                QuantityRef::PropertyAggregate(aggregate)
                    if aggregate.function() == AggregateFunction::Sum
                        && matches!(
                            aggregate.source(),
                            CardTypeSetSource::TrackedSet {
                                set: crate::types::ability::TrackedAnaphorSource::ChainSet,
                                ..
                            }
                        ) =>
                {
                    assert_eq!(aggregate.property(), property, "{phrase:?} property")
                }
                other => panic!("{phrase:?} must be a ChainSet TrackedSetAggregate, got {other:?}"),
            }
        }
    }

    /// CR 202.3 + CR 608.2c (issue #1718 — Ovika, Enigma Goliath): the
    /// prepositional "the mana value of that spell" of-form must bind to the
    /// SAME referent as the possessive front-form "that spell's mana value".
    /// Before the fix the of-form required a "target" keyword and errored out,
    /// dropping the whole "create X … tokens, where X is the mana value of that
    /// spell" effect to `Unimplemented`.
    #[test]
    fn mana_value_of_form_mirrors_possessive_scope() {
        // Each of-form phrase must produce the same ObjectManaValue scope as its
        // possessive counterpart (asserted by `parse_object_possessive_scope`).
        let cases = [
            ("the mana value of that spell", ObjectScope::EventSource),
            ("mana value of that spell", ObjectScope::EventSource),
            (
                "the mana value of the triggering spell",
                ObjectScope::EventSource,
            ),
            ("the mana value of that creature", ObjectScope::Target),
            ("the mana value of that permanent", ObjectScope::Target),
            ("the mana value of this spell", ObjectScope::Source),
            ("the mana value of this creature", ObjectScope::Source),
            // Sibling recipient forms inherited from the shared prepositional
            // object-scope table (`parse_object_prepositional_scope`) — these
            // are the forms a mana-value-only anaphor table would have missed.
            ("the mana value of it", ObjectScope::Recipient),
            (
                "the mana value of the enchanted creature",
                ObjectScope::Recipient,
            ),
            (
                "the mana value of the equipped creature",
                ObjectScope::Recipient,
            ),
        ];
        for (phrase, expected_scope) in cases {
            let (rest, q) = parse_quantity_ref(phrase)
                .unwrap_or_else(|_| panic!("of-form {phrase:?} should bind"));
            assert_eq!(rest, "", "of-form {phrase:?} left residue {rest:?}");
            assert_eq!(
                q,
                QuantityRef::ObjectManaValue {
                    scope: expected_scope,
                },
                "of-form {phrase:?} must bind ObjectManaValue{{{expected_scope:?}}}, got {q:?}"
            );
        }

        // Negative control: the "target" of-form still routes to the target-slot
        // reference (`TargetObjectManaValue`), never the demonstrative anaphor.
        let (_, q) = parse_quantity_ref("mana value of target creature")
            .expect("targeted of-form must still bind");
        assert!(
            matches!(q, QuantityRef::TargetObjectManaValue { .. }),
            "targeted of-form must stay TargetObjectManaValue, got {q:?}"
        );
    }

    /// CR 608.2c + CR 701.9a: both anaphors for the live seat's own discards
    /// bind the discard-caused tracked members that seat owns, never the
    /// table-wide tracked-set size.
    #[test]
    fn live_seat_discard_anaphors_count_that_seats_own_cards() {
        for phrase in [
            "cards they discarded this way",
            "card they discarded this way",
            "cards that player discarded",
        ] {
            let (rest, qty) = parse_number_of_cards_that_player_discarded(phrase).unwrap();
            assert_eq!(rest, "", "{phrase}");
            let QuantityRef::FilteredTrackedSetSize {
                filter,
                caused_by: Some(ThisWayCause::Discarded),
                destination: None,
            } = qty
            else {
                panic!("{phrase}: expected a discard-caused filtered count, got {qty:?}");
            };
            assert_eq!(
                *filter,
                TargetFilter::Typed(TypedFilter::card().properties(vec![FilterProp::Owned {
                    controller: ControllerRef::ScopedPlayer,
                }])),
                "{phrase}"
            );
        }
        assert!(parse_number_of_cards_that_player_discarded("cards they discarded").is_err());
    }

    /// V7b — CR 608.2c + CR 608.2i: the widened "greatest number of cards a
    /// player discarded this way" grammar, exercised where it lives.
    ///
    /// Both widenings over the deleted legacy arm are pinned here: the
    /// superlative axis (`largest`, which the legacy `alt((greatest, highest))`
    /// rejected) and the now-optional determiner. Revert
    /// `parse_max_extremum_adjective` to `alt((greatest, highest))` and the
    /// first two FAIL; make `tag("the ")` mandatory and the first FAILS.
    #[test]
    fn greatest_discarded_this_way_reports_the_max_aggregate() {
        let max_ref = QuantityRef::PreviousEffectAmount {
            channel: DamageChannel::Total,
            aggregate: AggregateFunction::Max,
        };

        // Determiner-less AND widened adjective, both at once.
        assert_eq!(
            parse_greatest_discarded_this_way(
                "largest number of cards a player discarded this way"
            )
            .expect("determiner-less widened form must bind"),
            ("", max_ref.clone())
        );
        assert_eq!(
            parse_greatest_discarded_this_way(
                "the largest number of cards any player discarded this way"
            )
            .expect("widened adjective with determiner must bind"),
            ("", max_ref.clone())
        );
        // The shipped production phrase.
        assert_eq!(
            parse_greatest_discarded_this_way(
                "the greatest number of cards a player discarded this way"
            )
            .expect("production Windfall phrase must bind"),
            ("", max_ref)
        );
    }

    /// V7b negative — the combinator cannot capture the superlative-free
    /// `TrackedSetSize` phrase. Direct proof that adding this arm does not
    /// steal "the number of cards a player discarded this way", which parses to
    /// a tracked-set shape elsewhere.
    #[test]
    fn greatest_discarded_this_way_rejects_the_superlative_free_phrase() {
        assert!(
            parse_greatest_discarded_this_way("the number of cards a player discarded this way")
                .is_err(),
            "no superlative means no aggregate axis — must not match"
        );
    }

    /// P-1. CR 706.2 + CR 706.4: the die-result leaf reads one die's result and
    /// the surviving dice's total, and leaves any suffix for its caller, which
    /// takes the whole phrase only. The quantity-ref authority does not include
    /// it, so the CDA authority stays blind to a bare die result.
    #[test]
    fn die_result_ref_reads_one_die_and_the_total() {
        for phrase in ["the result", "the total of those results"] {
            assert_eq!(
                parse_die_result_ref(phrase).expect("binds"),
                ("", QuantityRef::EventContextAmount),
                "{phrase}"
            );
        }
        assert_eq!(
            parse_die_result_ref("the total of those results plus one").expect("binds"),
            (" plus one", QuantityRef::EventContextAmount)
        );
        assert!(parse_die_result_ref("the number of results").is_err());
        assert!(!matches!(
            parse_quantity_ref("the total of those results"),
            Ok(("", _))
        ));
    }

    // ── Counter census over a population: `parse_counters_on_population`
    // (CR 122.1 + CR 109.2). Exercised through the for-each entry, the
    // "the number of" head and the bare-suffix slot.

    fn census(qty: QuantityRef) -> (Option<CounterType>, TargetFilter) {
        match qty {
            QuantityRef::CountersOnObjects {
                counter_type,
                filter,
            } => (counter_type, filter),
            other => panic!("expected CountersOnObjects, got {other:?}"),
        }
    }

    fn for_each_census(text: &str) -> (Option<CounterType>, TargetFilter) {
        let (rest, qty) = parse_for_each_clause_ref_complete(text)
            .unwrap_or_else(|e| panic!("{text:?} must parse: {e:?}"));
        assert_eq!(rest, "", "{text:?}");
        census(qty)
    }

    fn creatures_you_control() -> TargetFilter {
        TargetFilter::Typed(TypedFilter::creature().controller(ControllerRef::You))
    }

    fn other_creatures_you_control() -> TargetFilter {
        TargetFilter::Typed(
            TypedFilter::creature()
                .controller(ControllerRef::You)
                .properties(vec![FilterProp::Another]),
        )
    }

    fn permanents_you_control() -> TargetFilter {
        TargetFilter::Typed(TypedFilter::permanent().controller(ControllerRef::You))
    }

    #[test]
    fn for_each_typed_counter_on_a_controlled_population() {
        assert_eq!(
            for_each_census("+1/+1 counter on creatures you control"),
            (Some(CounterType::Plus1Plus1), creatures_you_control())
        );
        assert_eq!(
            for_each_census("loyalty counter on planeswalkers you control"),
            (
                Some(CounterType::Loyalty),
                TargetFilter::Typed(
                    TypedFilter::new(TypeFilter::Planeswalker).controller(ControllerRef::You)
                )
            )
        );
    }

    #[test]
    fn for_each_counter_census_on_and_among_read_the_same_other_population() {
        assert_eq!(
            for_each_census("+1/+1 counter on other creatures you control"),
            (Some(CounterType::Plus1Plus1), other_creatures_you_control())
        );
        assert_eq!(
            for_each_census("+1/+1 counter among other creatures you control"),
            (Some(CounterType::Plus1Plus1), other_creatures_you_control())
        );
    }

    #[test]
    fn for_each_counter_census_subtype_population_and_untyped_kind() {
        let (sagas, _) = parse_type_phrase_folding("sagas you control");
        assert_eq!(
            for_each_census("lore counter among sagas you control"),
            (Some(CounterType::Lore), sagas)
        );
        assert_eq!(
            for_each_census("counter on creatures you control"),
            (None, creatures_you_control())
        );
    }

    #[test]
    fn for_each_counter_census_they_control_binds_the_iterating_player() {
        assert_eq!(
            for_each_census("+1/+1 counter on creatures they control"),
            (
                Some(CounterType::Plus1Plus1),
                TargetFilter::Typed(
                    TypedFilter::creature().controller(ControllerRef::ScopedPlayer)
                )
            )
        );
    }

    #[test]
    fn for_each_counter_census_declines_determiner_and_quantifier_led_phrases() {
        // Reach guard: the population form itself parses.
        for_each_census("+1/+1 counter on creatures you control");
        for text in [
            "+1/+1 counter on target creature",
            "+1/+1 counter on a creature you control",
            "+1/+1 counter on another creature you control",
            "counters on any creature you control",
        ] {
            assert!(
                parse_counters_on_population(text, Some(ControllerRef::ScopedPlayer)).is_err(),
                "{text:?} is determiner- or quantifier-led and must not read as a population"
            );
            assert!(
                !matches!(
                    parse_for_each_clause_ref_complete(text),
                    Ok((_, QuantityRef::CountersOnObjects { .. }))
                ),
                "{text:?} must not reach a counter census"
            );
        }
    }

    #[test]
    fn counter_census_declines_an_unanchored_object_relative_population() {
        // Reach guard: the folded filter passes the content and zone guards, so
        // only the anchoring guard can be what declines it.
        let (filter, rest) = parse_type_phrase_folding("enchanted creature");
        assert_eq!(rest, "");
        assert!(quantity_filter_has_meaningful_content(&filter));
        assert!(objects_filter_zone_is_unambiguous(&filter));
        assert!(
            parse_counters_on_population(
                "+1/+1 counter on enchanted creature",
                Some(ControllerRef::ScopedPlayer)
            )
            .is_err(),
            "an object-relative phrase is not a population"
        );
    }

    #[test]
    fn counter_census_declines_player_populations() {
        // Lumbering Megasloth's player-and-permanent census has no object-only
        // reading. Reach guard: the same head over a permanent population parses.
        assert!(parse_counters_on_population("counter among permanents you control", None).is_ok());
        assert!(
            parse_counters_on_population("counter among players and permanents", None).is_err()
        );
    }

    #[test]
    fn for_each_counter_on_a_single_object_keeps_its_object_scope() {
        for (text, scope) in [
            ("+1/+1 counter on ~", ObjectScope::Source),
            ("+1/+1 counter on it", ObjectScope::Source),
            (
                "+1/+1 counter on the creature it targets",
                ObjectScope::Target,
            ),
            (
                "+1/+1 counter on a creature it targets",
                ObjectScope::Target,
            ),
        ] {
            assert_eq!(
                parse_for_each_clause_ref_complete(text),
                Ok((
                    "",
                    QuantityRef::CountersOn {
                        scope,
                        counter_type: Some(CounterType::Plus1Plus1),
                    }
                )),
                "{text:?}"
            );
        }
    }

    /// CR 608.2k: the counter-kind census of a pronoun has no reading on
    /// either complete entry — which object "it" names is the clause context's
    /// to decide — so both decline it (the combat-tax consumer of the deferred
    /// entry reads a self tax's census itself). The explicit self-reference
    /// keeps the type-phrase path, which declines "~".
    #[test]
    fn for_each_kind_of_counter_on_a_pronoun_is_bound_only_by_a_context() {
        // Reach guard: the non-pronoun census still parses on the same entry.
        assert!(matches!(
            parse_for_each_clause_ref_complete("kind of counter on permanents you control"),
            Ok(("", QuantityRef::DistinctCounterKindsAmong { .. }))
        ));
        for text in ["kind of counter on it", "kind of counter among them"] {
            assert!(
                parse_for_each_clause_ref_complete(text).is_err(),
                "{text:?}: no context-free antecedent"
            );
            assert!(
                parse_for_each_clause_ref(text).is_err(),
                "{text:?}: the type-phrase fallback must not reinterpret the pronoun"
            );
            assert!(
                parse_for_each_clause_ref_complete_deferred(text).is_err(),
                "{text:?}: the deferred entry has no antecedent either"
            );
        }
        assert!(parse_for_each_clause_ref_complete("kind of counter on ~").is_err());
        assert!(parse_for_each_clause_ref_complete_deferred("kind of counter on ~").is_err());
    }

    /// CR 608.2k: the pronoun census reports the pronoun's number and leaves
    /// the referent to the caller; a longer word is not a pronoun.
    #[test]
    fn counter_kinds_on_object_pronoun_reports_the_pronoun_number() {
        for (text, number) in [
            ("kind of counter on it", AnaphorNumber::Singular),
            ("kind of counter on him", AnaphorNumber::Singular),
            ("kind of counter on her", AnaphorNumber::Singular),
            ("kind of counter on them", AnaphorNumber::Plural),
            ("kind of counter among them", AnaphorNumber::Plural),
        ] {
            assert_eq!(
                parse_counter_kinds_on_object_pronoun(text),
                Ok(("", number)),
                "{text:?}"
            );
        }
        assert!(parse_counter_kinds_on_object_pronoun("kind of counter on items").is_err());
        assert!(
            parse_counter_kinds_on_object_pronoun("kind of counter on permanents you control")
                .is_err()
        );
    }

    #[test]
    fn number_of_counters_on_or_among_a_population() {
        for text in [
            "the number of counters on permanents you control",
            "the number of counters among permanents you control",
        ] {
            let (rest, qty) = parse_quantity_ref(text).unwrap();
            assert_eq!(rest, "", "{text:?}");
            assert_eq!(census(qty), (None, permanents_you_control()), "{text:?}");
        }
        let (rest, kate) =
            parse_quantity_ref("the number of time counters among permanents you control").unwrap();
        assert_eq!(rest, "");
        assert_eq!(
            census(kate),
            (
                Some(crate::types::counter::parse_counter_type("time")),
                permanents_you_control()
            )
        );
        // Single-object reading is unchanged.
        assert_eq!(
            parse_quantity_ref("the number of charge counters on it"),
            Ok((
                "",
                QuantityRef::CountersOn {
                    scope: ObjectScope::Source,
                    counter_type: Some(crate::types::counter::parse_counter_type("charge")),
                }
            ))
        );
    }

    #[test]
    fn number_of_counters_on_an_anaphoric_population_declines_without_context() {
        // Reach guard: the controller-anchored form parses context-free.
        assert!(
            parse_quantity_ref("the number of +1/+1 counters on creatures you control").is_ok()
        );
        assert!(
            all_consuming(parse_quantity_ref)
                .parse("the number of +1/+1 counters on creatures they control")
                .is_err(),
            "context-free head has no referent for 'they control'"
        );
        // Every anaphoric controller phrase the type-phrase reader knows
        // declines the same way, present or past tense.
        for anaphoric in [
            "the number of +1/+1 counters on creatures that player controls",
            "the number of +1/+1 counters on creatures controlled by that player",
            "the number of +1/+1 counters on creatures they controlled",
        ] {
            assert!(
                all_consuming(parse_quantity_ref).parse(anaphoric).is_err(),
                "{anaphoric:?} has no referent context-free"
            );
        }
    }

    #[test]
    fn bare_counter_census_suffix_reads_kind_population_and_remainder() {
        let (sagas, _) = parse_type_phrase_folding("sagas you control");
        let (rest, lore) = parse_quantity_ref("lore counters among sagas you control").unwrap();
        assert_eq!(rest, "");
        assert_eq!(census(lore), (Some(CounterType::Lore), sagas));

        let (rest, untyped) =
            parse_quantity_ref("counters among artifacts and creatures you control, rest").unwrap();
        assert_eq!(rest, ", rest");
        let (artifacts_and_creatures, _) =
            parse_type_phrase_folding("artifacts and creatures you control");
        assert_eq!(census(untyped), (None, artifacts_and_creatures));

        // CR 608.2c: the context-free bare suffix has no antecedent for an
        // anaphoric "they control", so the all-consuming read declines it
        // instead of inventing a target player. An explicitly scoped census
        // binds the same phrase to the caller's player.
        assert!(
            !matches!(
                all_consuming(parse_quantity_ref)
                    .parse("+1/+1 counters among creatures they control"),
                Ok((_, QuantityRef::CountersOnObjects { .. }))
            ),
            "an unbound anaphoric census must not invent a player"
        );
        let (rest, scoped) = parse_counters_on_population(
            "+1/+1 counters among creatures they control",
            Some(ControllerRef::ScopedPlayer),
        )
        .unwrap();
        assert_eq!(rest, "");
        assert_eq!(
            census(scoped),
            (
                Some(CounterType::Plus1Plus1),
                TargetFilter::Typed(
                    TypedFilter::creature().controller(ControllerRef::ScopedPlayer)
                )
            )
        );
    }

    /// CR 608.2i: a census population under past-tense control ("creatures
    /// you controlled") looks back in time, but `CountersOnObjects` counts the
    /// objects that match now, so the census declines it. Each historical row
    /// is paired with the identical present-tense phrase, which the census
    /// reads — directly, under a scoped "they", through the bare suffix and
    /// through the "for each" head.
    #[test]
    fn counter_census_declines_a_historical_controller_population() {
        let present_and_past = [
            (
                "+1/+1 counters on creatures you control",
                "+1/+1 counters on creatures you controlled",
            ),
            (
                "counters among permanents you control",
                "counters among permanents you controlled",
            ),
        ];
        for (present, past) in present_and_past {
            assert!(
                matches!(
                    parse_counters_on_population(present, None),
                    Ok(("", QuantityRef::CountersOnObjects { .. }))
                ),
                "direct control: {present:?}"
            );
            assert!(
                parse_counters_on_population(past, None).is_err(),
                "direct: {past:?}"
            );
        }

        let scoped = |text| parse_counters_on_population(text, Some(ControllerRef::ScopedPlayer));
        assert!(
            matches!(
                scoped("+1/+1 counters on creatures they control"),
                Ok(("", QuantityRef::CountersOnObjects { .. }))
            ),
            "scoped control"
        );
        assert!(scoped("+1/+1 counters on creatures they controlled").is_err());

        let bare = |text| all_consuming(parse_quantity_ref).parse(text);
        assert!(
            matches!(
                bare("lore counters among sagas you control"),
                Ok((_, QuantityRef::CountersOnObjects { .. }))
            ),
            "bare control"
        );
        assert!(
            !matches!(
                bare("lore counters among sagas you controlled"),
                Ok((_, QuantityRef::CountersOnObjects { .. }))
            ),
            "bare historical census"
        );

        assert_eq!(
            for_each_census("+1/+1 counter on creatures you control"),
            (Some(CounterType::Plus1Plus1), creatures_you_control()),
            "for-each control"
        );
        assert!(
            !matches!(
                parse_for_each_clause_ref_complete("+1/+1 counter on creatures you controlled"),
                Ok((_, QuantityRef::CountersOnObjects { .. }))
            ),
            "for-each historical census"
        );
    }

    #[test]
    fn bare_counter_census_suffix_declines_players_and_keeps_distinct_kinds() {
        // Reach guard: the same counter kind over an object population parses.
        assert!(matches!(
            parse_quantity_ref("rad counters among creatures you control"),
            Ok((_, QuantityRef::CountersOnObjects { .. }))
        ));
        assert!(!matches!(
            parse_quantity_ref("rad counters among players"),
            Ok((_, QuantityRef::CountersOnObjects { .. }))
        ));
        assert!(matches!(
            parse_quantity_ref("different kinds of counters among creatures you control"),
            Ok(("", QuantityRef::DistinctCounterKindsAmong { .. }))
        ));
    }
}
